//! Renderer-independent DIP icon service.
//!
//! The service owns one collection, a bounded prepared-icon cache, a bounded
//! raster cache, and per-icon parameter state. It deliberately exposes no
//! renderer types: callers receive a Cairo [`ImageSurface`] and the current
//! [`ParameterValues`].
//!
//! Construction is explicit:
//! - [`IconService::disabled`] performs no discovery and no parsing;
//! - [`IconService::from_config`] follows the documented theme discovery
//!   order using the process environment;
//! - [`IconService::from_config_with_env`] takes an explicit environment
//!   snapshot for deterministic callers and tests;
//! - [`IconService::with_theme_path`] selects a collection directory directly.
//!
//! Parameter updates are atomic. A failed update leaves the previously
//! committed state untouched.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use cairo::ImageSurface;

use super::cache::CacheStats;
use super::prepare::{prepare_dip_svg, ParameterUpdate, PreparedDipIcon};
use super::prepared_cache::{PreparedCache, PreparedKey};
use super::protocol::ParameterValues;
use super::raster_cache::{RasterCache, RasterKey, StateFingerprint};
use super::resolve::{resolve_icon, Collection};
use super::template::generate_svg;
use super::theme::{discover_theme, Env, Theme, ThemeRequest, DEFAULT_THEME_NAME};
use crate::config::Config;

/// Coarse failure category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconErrorKind {
    Disabled,
    Theme,
    Manifest,
    Resolution,
    Preparation,
    Rasterization,
    InvalidRequest,
}

/// Failure returned by [`IconService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconServiceError {
    kind: IconErrorKind,
    message: String,
}

impl IconServiceError {
    fn new(kind: IconErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Coarse category for callers that branch on failure class.
    pub fn kind(&self) -> IconErrorKind {
        self.kind
    }

    /// Human-readable reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for IconServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for IconServiceError {}

/// Result of one render request.
#[derive(Debug, Clone)]
pub struct RenderedIcon {
    /// Rasterized icon. Cache hits return a clone that shares Cairo pixel
    /// storage with the cache, so callers must treat it as read-only.
    pub surface: ImageSurface,
    /// Complete parameter state used for this render.
    pub state: ParameterValues,
    /// Whether the prepared icon came from the prepared cache.
    pub prepared_cache_hit: bool,
    /// Whether the surface came from the raster cache.
    pub raster_cache_hit: bool,
}

enum Mode {
    Disabled,
    Enabled {
        collection: Box<Collection>,
        theme: Box<Theme>,
    },
}

struct IconState {
    key: PreparedKey,
    values: ParameterValues,
}

/// Whether text rendering must be abandoned because no font resolved.
fn fonts_unavailable(svg: &str, database: &resvg::usvg::fontdb::Database) -> bool {
    super::fonts::has_text(svg) && database.faces().next().is_none()
}

/// Resolves the fonts an SVG needs, rejecting text that would render blank.
fn prepare_fonts(svg: &str) -> Result<Arc<resvg::usvg::fontdb::Database>, IconServiceError> {
    prepare_fonts_with(svg, super::fonts::database_for_svg(svg))
}

fn prepare_fonts_with(
    svg: &str,
    fonts: Arc<resvg::usvg::fontdb::Database>,
) -> Result<Arc<resvg::usvg::fontdb::Database>, IconServiceError> {
    if fonts_unavailable(svg, &fonts) {
        return Err(IconServiceError::new(
            IconErrorKind::Preparation,
            "no usable font is available to render SVG text".to_string(),
        ));
    }
    Ok(fonts)
}

/// `usvg` options for DIP rendering, backed by the fonts the SVG references.
fn usvg_options(database: Arc<resvg::usvg::fontdb::Database>) -> resvg::usvg::Options<'static> {
    let mut options = resvg::usvg::Options::default();
    if let Some(family) = database
        .faces()
        .next()
        .and_then(|face| face.families.first())
    {
        options.font_family = family.0.clone();
    }
    options.fontdb = database;
    options
}

/// Renderer-independent DIP icon service.
pub struct IconService {
    mode: Mode,
    prepared: PreparedCache,
    raster: RasterCache,
    states: HashMap<String, IconState>,
}

impl fmt::Debug for IconService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("IconService");
        match &self.mode {
            Mode::Disabled => debug.field("mode", &"disabled"),
            Mode::Enabled { theme, .. } => debug.field("mode", &"enabled").field("theme", theme.as_ref()),
        };
        debug
            .field("prepared", &self.prepared.stats())
            .field("raster", &self.raster.stats())
            .field("states", &self.states.len())
            .finish()
    }
}

impl IconService {
    /// Construct a disabled service. No filesystem access or parsing occurs.
    pub fn disabled() -> Self {
        Self {
            mode: Mode::Disabled,
            prepared: PreparedCache::with_default_capacity(),
            raster: RasterCache::with_defaults(),
            states: HashMap::new(),
        }
    }

    /// Construct from application configuration using the process environment.
    pub fn from_config(config: &Config) -> Result<Self, IconServiceError> {
        Self::from_config_with_env(config, &Env::from_process())
    }

    /// Construct from application configuration and an explicit environment.
    pub fn from_config_with_env(config: &Config, env: &Env) -> Result<Self, IconServiceError> {
        let name = config
            .icon
            .theme
            .clone()
            .unwrap_or_else(|| DEFAULT_THEME_NAME.to_owned());
        let request = match &config.icon.theme_path {
            Some(path) => ThemeRequest::explicit(path, name),
            None => ThemeRequest::named(name),
        };
        let theme = discover_theme(&request, env)
            .map_err(|error| IconServiceError::new(IconErrorKind::Theme, error.to_string()))?;
        Self::from_theme(theme)
    }

    /// Construct an enabled service from an explicit collection directory.
    pub fn with_theme_path(path: impl AsRef<Path>) -> Result<Self, IconServiceError> {
        let path = path.as_ref();
        let name = match path.file_name() {
            Some(name) => name.to_str().unwrap_or("explicit"),
            None => "explicit",
        };
        let theme = match Theme::explicit(path, name) {
            Ok(theme) => theme,
            Err(error) => {
                return Err(IconServiceError::new(
                    IconErrorKind::Theme,
                    error.to_string(),
                ));
            }
        };
        Self::from_theme(theme)
    }

    fn from_theme(theme: Theme) -> Result<Self, IconServiceError> {
        let collection = Collection::open(theme.root())
            .map_err(|error| IconServiceError::new(IconErrorKind::Manifest, error.to_string()))?;
        Ok(Self {
            mode: Mode::Enabled {
                collection: Box::new(collection),
                theme: Box::new(theme),
            },
            prepared: PreparedCache::with_default_capacity(),
            raster: RasterCache::with_defaults(),
            states: HashMap::new(),
        })
    }

    /// Whether discovery succeeded and rendering is available.
    pub fn is_enabled(&self) -> bool {
        matches!(self.mode, Mode::Enabled { .. })
    }

    /// The discovered collection, if enabled.
    pub fn theme(&self) -> Option<&Theme> {
        match &self.mode {
            Mode::Enabled { theme, .. } => Some(theme.as_ref()),
            Mode::Disabled => None,
        }
    }

    /// Render the current state of `icon_id`.
    pub fn render(
        &mut self,
        icon_id: &str,
        width: u32,
        height: u32,
    ) -> Result<RenderedIcon, IconServiceError> {
        self.require_enabled()?;
        if !super::dimensions_ok(width, height) {
            return Err(IconServiceError::new(
                IconErrorKind::InvalidRequest,
                format!(
                    "icon dimensions must be between 1 and {} pixels, got {width}x{height}",
                    super::MAX_ICON_DIMENSION
                ),
            ));
        }

        let (key, prepared, prepared_cache_hit) = self.prepare_for(icon_id)?;

        let values = match self.states.get(icon_id) {
            Some(state) if state.key == key => state.values.clone(),
            _ => {
                // A new asset revision may change defaults or parameters, so
                // start from the prepared defaults instead of stale state.
                let defaults = prepared.values().clone();
                self.states.insert(
                    icon_id.to_owned(),
                    IconState {
                        key: key.clone(),
                        values: defaults.clone(),
                    },
                );
                defaults
            }
        };

        let svg = match generate_svg(&prepared, &values) {
            Ok(svg) => svg,
            Err(error) => {
                return Err(IconServiceError::new(
                    IconErrorKind::Preparation,
                    error.to_string(),
                ));
            }
        };
        let fonts = prepare_fonts(&svg)?;
        let options = usvg_options(fonts);
        let tree = match resvg::usvg::Tree::from_str(&svg, &options) {
            Ok(tree) => tree,
            Err(error) => {
                return Err(IconServiceError::new(
                    IconErrorKind::Preparation,
                    format!("generated DIP SVG is invalid: {error}"),
                ));
            }
        };

        let raster_key = RasterKey {
            prepared: key,
            width,
            height,
            state: StateFingerprint::new(&values),
        };

        let (surface, raster_cache_hit) = match self.raster.get(&raster_key) {
            Some(surface) => (surface, true),
            None => {
                let surface = match super::raster::rasterize_svg(&tree, width, height) {
                    Some(surface) => surface,
                    None => {
                        return Err(IconServiceError::new(
                            IconErrorKind::Rasterization,
                            format!("could not rasterize '{icon_id}' at {width}x{height}"),
                        ));
                    }
                };
                self.raster.insert(raster_key, surface.clone());
                (surface, false)
            }
        };

        Ok(RenderedIcon {
            surface,
            state: values,
            prepared_cache_hit,
            raster_cache_hit,
        })
    }

    /// Apply an atomic partial parameter patch to `icon_id`.
    pub fn update(
        &mut self,
        icon_id: &str,
        patch: &ParameterValues,
    ) -> Result<ParameterUpdate, IconServiceError> {
        self.require_enabled()?;
        let (key, prepared, _) = self.prepare_for(icon_id)?;

        let base = match self.states.get(icon_id) {
            Some(state) if state.key == key => state.values.clone(),
            _ => prepared.values().clone(),
        };

        let (candidate, update) = prepared.evaluate_patch(&base, patch).map_err(|error| {
            IconServiceError::new(IconErrorKind::Preparation, error.to_string())
        })?;

        if update.changed_parameters.is_empty() {
            self.states
                .entry(icon_id.to_owned())
                .or_insert(IconState { key, values: base });
        } else {
            self.states.insert(
                icon_id.to_owned(),
                IconState {
                    key,
                    values: candidate,
                },
            );
        }

        Ok(update)
    }

    fn enabled_collection(&self) -> Result<&Collection, IconServiceError> {
        match &self.mode {
            Mode::Enabled { collection, .. } => Ok(collection.as_ref()),
            Mode::Disabled => Err(IconServiceError::new(
                IconErrorKind::Disabled,
                "DIP icon rendering is disabled",
            )),
        }
    }

    fn require_enabled(&self) -> Result<(), IconServiceError> {
        self.enabled_collection().map(|_| ())
    }

    fn prepare_for(
        &mut self,
        icon_id: &str,
    ) -> Result<(PreparedKey, Arc<PreparedDipIcon>, bool), IconServiceError> {
        let resolved = {
            let collection = self.enabled_collection()?;
            resolve_icon(collection, icon_id).map_err(|error| {
                IconServiceError::new(IconErrorKind::Resolution, error.to_string())
            })?
        };

        let key = PreparedKey {
            theme_root: self
                .theme()
                .expect("enabled service always has a theme")
                .root()
                .to_path_buf(),
            icon_id: resolved.icon_id.clone(),
            asset: resolved.asset.clone(),
        };

        if let Some(prepared) = self.prepared.get(&key) {
            return Ok((key, prepared, true));
        }

        let data = super::load::read_icon_data(&resolved.asset.path).ok_or_else(|| {
            IconServiceError::new(
                IconErrorKind::Preparation,
                format!(
                    "could not read DIP asset '{}' for icon '{}'",
                    resolved.asset.path.display(),
                    icon_id
                ),
            )
        })?;

        let prepared = Arc::new(
            prepare_dip_svg(
                &data,
                &resolved.asset.path,
                &resolved.icon_id,
                &resolved.definition,
            )
            .map_err(|error| {
                IconServiceError::new(IconErrorKind::Preparation, error.to_string())
            })?,
        );

        self.prepared.insert(key.clone(), prepared.clone());
        Ok((key, prepared, false))
    }

    /// Current committed parameter state, if the icon has been used.
    pub fn state(&self, icon_id: &str) -> Option<&ParameterValues> {
        self.states.get(icon_id).map(|state| &state.values)
    }

    /// Drop every prepared icon, raster, and committed state.
    pub fn clear_caches(&mut self) {
        self.prepared.clear();
        self.raster.clear();
        self.states.clear();
    }

    /// Prepared-cache counters.
    pub fn prepared_stats(&self) -> CacheStats {
        self.prepared.stats()
    }

    /// Raster-cache counters.
    pub fn raster_stats(&self) -> CacheStats {
        self.raster.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{values, TempDir};
    use super::*;
    use crate::config::Config;
    use std::fs;
    use std::path::PathBuf;

    const MANIFEST: &str = r##"{
        "protocol": "DIP",
        "protocol_version": "1.0",
        "name": "Service Test Collection",
        "author": { "name": "Test" },
        "description": "Service fixture collection",
        "icons": {
            "example": {
                "file": "status/example.svg",
                "type": "dynamic",
                "parameters": {
                    "color": { "type": "color", "default": "#FF0000" },
                    "level": { "type": "number", "min": 0, "max": 100, "default": 50 }
                }
            },
            "static-example": {
                "file": "status/static.svg",
                "type": "static",
                "parameters": {}
            }
        }
    }"##;

    const DYNAMIC_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">
        <rect id="r" width="10" height="10" dip:bind="color" dip:target="fill"/>
        <rect id="l" x="0" y="8" width="5" height="2" dip:bind="level" dip:target="width" dip:output-min="0" dip:output-max="10"/>
    </svg>"##;

    const STATIC_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
        <rect width="10" height="10" fill="#00FF00"/>
    </svg>"##;

    const TEXT_MANIFEST: &str = r##"{
        "protocol": "DIP",
        "protocol_version": "1.0",
        "name": "Text Test Collection",
        "author": { "name": "Test" },
        "description": "Text binding fixture",
        "icons": {
            "keyboard-layout": {
                "file": "keyboard-layout.svg",
                "type": "dynamic",
                "parameters": {
                    "layout": {
                        "type": "string",
                        "min_length": 1,
                        "max_length": 8,
                        "max_bytes": 32,
                        "default": "EN"
                    }
                }
            }
        }
    }"##;

    const TEXT_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 64 64">
        <rect width="64" height="64" fill="#000000"/>
        <text x="32" y="42" text-anchor="middle" font-family="sans-serif"
              font-size="26" fill="#FFFFFF" dip:bind="layout" dip:target="text">EN</text>
    </svg>"##;

    fn collection(label: &str) -> TempDir {
        let dir = TempDir::new(label);
        dir.write("manifest.json", MANIFEST);
        dir.write("status/example.svg", DYNAMIC_SVG);
        dir.write("status/static.svg", STATIC_SVG);
        dir
    }

    fn service(label: &str) -> (TempDir, IconService) {
        let dir = collection(label);
        let mut config = Config::default();
        config.icon.theme_path = Some(dir.path().to_path_buf());
        let service = IconService::from_config(&config).expect("service");
        (dir, service)
    }

    fn first_pixel(surface: &ImageSurface) -> [u8; 4] {
        let mut pixel = [0_u8; 4];
        surface
            .with_data(|data| pixel.copy_from_slice(&data[..4]))
            .unwrap();
        pixel
    }

    #[test]
    fn disabled_service_does_no_discovery_or_parsing() {
        let mut service = IconService::disabled();
        assert!(!service.is_enabled());
        assert!(service.theme().is_none());
        assert!(service.state("example").is_none());

        let error = service.render("example", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Disabled);
        let error = service.update("example", &values(&[])).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Disabled);

        assert_eq!(service.prepared_stats(), CacheStats::default());
        assert_eq!(service.raster_stats(), CacheStats::default());
        service.clear_caches();
        assert_eq!(service.prepared_stats(), CacheStats::default());
    }

    #[test]
    fn explicit_theme_path_enables_the_service() {
        let (dir, service) = service("service-explicit");
        assert!(service.is_enabled());
        let theme = service.theme().expect("theme");
        assert_eq!(theme.root(), dir.path().canonicalize().unwrap());
        assert_eq!(
            theme.source(),
            super::super::theme::ThemeSource::ExplicitPath
        );
    }

    #[test]
    fn environment_discovery_constructs_a_service() {
        let root = TempDir::new("service-env");
        let theme = root.path().join("theos-default");
        fs::create_dir_all(theme.join("status")).unwrap();
        fs::write(theme.join("manifest.json"), MANIFEST).unwrap();
        fs::write(theme.join("status/example.svg"), DYNAMIC_SVG).unwrap();
        fs::write(theme.join("status/static.svg"), STATIC_SVG).unwrap();

        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        let service = IconService::from_config_with_env(&Config::default(), &env)
            .expect("environment service");
        assert_eq!(
            service.theme().unwrap().source(),
            super::super::theme::ThemeSource::Environment
        );
    }

    #[test]
    fn missing_theme_and_invalid_manifest_are_construction_errors() {
        let missing = TempDir::new("service-missing-theme");
        let mut config = Config::default();
        config.icon.theme_path = Some(missing.path().join("absent"));
        let error = IconService::from_config(&config).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Theme);

        let invalid = TempDir::new("service-invalid-manifest");
        invalid.write("manifest.json", b"{not json");
        let mut config = Config::default();
        config.icon.theme_path = Some(invalid.path().to_path_buf());
        let error = IconService::from_config(&config).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Manifest);
    }

    #[test]
    fn with_theme_path_constructs_and_validates() {
        let dir = collection("service-with-path");
        let service = IconService::with_theme_path(dir.path()).expect("service");
        assert!(service.is_enabled());

        let missing = TempDir::new("service-with-missing-path");
        let error = IconService::with_theme_path(missing.path().join("absent")).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Theme);

        // A path with no final component exercises the fallback diagnostic
        // name; the root still has no manifest, so construction fails.
        let error = IconService::with_theme_path("/").unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Theme);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_assets_are_preparation_errors() {
        use std::os::unix::fs::PermissionsExt;

        let dir = collection("service-unreadable-asset");
        let asset = dir.path().join("status/example.svg");
        fs::set_permissions(&asset, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&asset).is_ok() {
            // Running as root bypasses permission checks; nothing to verify.
            return;
        }

        let mut service = IconService::with_theme_path(dir.path()).unwrap();
        let error = service.render("example", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Preparation);
    }

    #[test]
    fn renders_dynamic_icons_with_defaults() {
        let (_dir, mut service) = service("service-render-dynamic");
        let rendered = service.render("example", 16, 16).expect("render");
        assert_eq!(rendered.surface.width(), 16);
        assert_eq!(rendered.surface.height(), 16);
        assert_eq!(first_pixel(&rendered.surface), [0, 0, 255, 255]);
        assert!(!rendered.prepared_cache_hit);
        assert!(!rendered.raster_cache_hit);
        assert_eq!(
            rendered.state.get("color"),
            Some(&super::super::protocol::ParameterValue::String(
                "#FF0000".into()
            ))
        );
    }

    #[test]
    fn renders_static_icons() {
        let (_dir, mut service) = service("service-render-static");
        let rendered = service.render("static-example", 16, 16).expect("render");
        assert_eq!(first_pixel(&rendered.surface), [0, 255, 0, 255]);
        assert!(!rendered.prepared_cache_hit);
    }

    #[test]
    fn repeated_renders_hit_both_caches() {
        let (_dir, mut service) = service("service-cache-hit");
        let first = service.render("example", 16, 16).expect("first");
        assert!(!first.prepared_cache_hit);
        assert!(!first.raster_cache_hit);

        let second = service.render("example", 16, 16).expect("second");
        assert!(second.prepared_cache_hit);
        assert!(second.raster_cache_hit);
        assert_eq!(first_pixel(&second.surface), [0, 0, 255, 255]);
    }

    #[test]
    fn dimension_changes_miss_the_raster_cache() {
        let (_dir, mut service) = service("service-dimensions");
        service.render("example", 16, 16).expect("first");
        let second = service.render("example", 32, 32).expect("second");
        assert!(second.prepared_cache_hit);
        assert!(!second.raster_cache_hit);
        assert_eq!(second.surface.width(), 32);
    }

    #[test]
    fn updates_change_pixels_and_state() {
        let (_dir, mut service) = service("service-update");
        service.render("example", 16, 16).expect("initial");
        let update = service
            .update(
                "example",
                &values(&[(
                    "color",
                    super::super::protocol::ParameterValue::String("#0000FF".into()),
                )]),
            )
            .expect("update");
        assert_eq!(update.changed_parameters, vec!["color".to_owned()]);

        let rendered = service.render("example", 16, 16).expect("render");
        assert_eq!(first_pixel(&rendered.surface), [255, 0, 0, 255]);
        assert_eq!(
            service.state("example").unwrap().get("color"),
            Some(&super::super::protocol::ParameterValue::String(
                "#0000FF".into()
            ))
        );
    }

    #[test]
    fn partial_updates_preserve_other_values() {
        let (_dir, mut service) = service("service-partial");
        service
            .update(
                "example",
                &values(&[(
                    "level",
                    super::super::protocol::ParameterValue::Number(75.0),
                )]),
            )
            .expect("update");
        let state = service.state("example").expect("state");
        assert_eq!(
            state.get("level"),
            Some(&super::super::protocol::ParameterValue::Number(75.0))
        );
        assert_eq!(
            state.get("color"),
            Some(&super::super::protocol::ParameterValue::String(
                "#FF0000".into()
            ))
        );
    }

    #[test]
    fn invalid_updates_are_atomic() {
        let (_dir, mut service) = service("service-atomic");
        service
            .update(
                "example",
                &values(&[(
                    "level",
                    super::super::protocol::ParameterValue::Number(50.0),
                )]),
            )
            .expect("valid update");
        let error = service
            .update(
                "example",
                &values(&[(
                    "level",
                    super::super::protocol::ParameterValue::Number(101.0),
                )]),
            )
            .unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Preparation);
        assert_eq!(
            service.state("example").unwrap().get("level"),
            Some(&super::super::protocol::ParameterValue::Number(50.0))
        );
    }

    #[test]
    fn identical_updates_are_empty() {
        let (_dir, mut service) = service("service-identical");
        let update = service
            .update(
                "example",
                &values(&[(
                    "level",
                    super::super::protocol::ParameterValue::Number(50.0),
                )]),
            )
            .expect("update");
        assert!(update.changed_parameters.is_empty());
        assert!(update.affected_bindings.is_empty());
    }

    #[test]
    fn render_after_update_uses_the_new_state() {
        let (_dir, mut service) = service("service-render-after-update");
        service
            .update(
                "example",
                &values(&[("level", super::super::protocol::ParameterValue::Number(0.0))]),
            )
            .expect("update");
        let rendered = service.render("example", 16, 16).expect("render");
        assert_eq!(
            rendered.state.get("level"),
            Some(&super::super::protocol::ParameterValue::Number(0.0))
        );
    }

    #[test]
    fn unknown_and_invalid_icons_are_resolution_errors() {
        let (_dir, mut service) = service("service-unknown");
        let error = service.render("missing", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Resolution);
        let error = service.render("Bad", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Resolution);
    }

    #[test]
    fn missing_assets_are_resolution_errors() {
        let dir = collection("service-missing-asset");
        fs::remove_file(dir.path().join("status/example.svg")).unwrap();
        let mut service = IconService::with_theme_path(dir.path()).unwrap();
        let error = service.render("example", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Resolution);
    }

    #[test]
    fn invalid_svgs_are_preparation_errors() {
        let dir = collection("service-invalid-svg");
        dir.write("status/example.svg", b"<svg><not-closed>");
        let mut service = IconService::with_theme_path(dir.path()).unwrap();
        let error = service.render("example", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Preparation);
    }

    #[test]
    fn dimensions_are_validated() {
        let (_dir, mut service) = service("service-dimensions-validation");
        for (width, height) in [(0, 16), (16, 0), (8193, 16), (16, 8193)] {
            let error = service.render("example", width, height).unwrap_err();
            assert_eq!(error.kind(), IconErrorKind::InvalidRequest);
        }
        let rendered = service.render("example", 1, 1).expect("minimum");
        assert_eq!(rendered.surface.width(), 1);
        assert_eq!(rendered.surface.height(), 1);
    }

    #[test]
    fn clear_caches_resets_stats_and_state() {
        let (_dir, mut service) = service("service-clear");
        service.render("example", 16, 16).expect("render");
        assert!(service.prepared_stats().entries > 0);
        assert!(service.raster_stats().entries > 0);
        assert!(service.state("example").is_some());

        service.clear_caches();
        assert_eq!(service.prepared_stats(), CacheStats::default());
        assert_eq!(service.raster_stats(), CacheStats::default());
        assert!(service.state("example").is_none());

        let rendered = service.render("example", 16, 16).expect("render");
        assert!(!rendered.prepared_cache_hit);
        assert!(!rendered.raster_cache_hit);
    }

    #[test]
    fn stats_are_observable_and_exact() {
        let (_dir, mut service) = service("service-stats");
        service.render("example", 16, 16).expect("first");
        service.render("example", 16, 16).expect("second");
        service.render("example", 32, 32).expect("third");

        let prepared = service.prepared_stats();
        assert_eq!(prepared.hits, 2);
        assert_eq!(prepared.misses, 1);
        assert_eq!(prepared.entries, 1);

        let raster = service.raster_stats();
        assert_eq!(raster.hits, 1);
        assert_eq!(raster.misses, 2);
        assert_eq!(raster.entries, 2);
    }

    #[test]
    fn services_are_independent() {
        let (first_dir, mut first) = service("service-independent-a");
        let (second_dir, _second) = service("service-independent-b");
        fs::write(
            second_dir.path().join("manifest.json"),
            MANIFEST.replace("#FF0000", "#0000FF"),
        )
        .unwrap();
        // Reopen so the manifest change is picked up by resolution.
        let mut second = IconService::with_theme_path(second_dir.path()).unwrap();

        let a = first.render("example", 16, 16).expect("a");
        let b = second.render("example", 16, 16).expect("b");
        assert_eq!(first_pixel(&a.surface), [0, 0, 255, 255]);
        assert_eq!(first_pixel(&b.surface), [255, 0, 0, 255]);
        assert_ne!(first_dir.path(), second_dir.path());
    }

    #[test]
    fn asset_changes_invalidate_prepared_entries() {
        let (dir, mut service) = service("service-asset-change");
        service.render("example", 16, 16).expect("first");
        fs::write(
            dir.path().join("status/example.svg"),
            format!("{DYNAMIC_SVG}<!-- revision two -->"),
        )
        .unwrap();

        let rendered = service.render("example", 16, 16).expect("second");
        assert!(!rendered.prepared_cache_hit);
        assert!(!rendered.raster_cache_hit);
    }

    #[test]
    fn updates_after_an_asset_change_ignore_stale_state() {
        let (dir, mut service) = service("service-update-asset-change");
        service.render("example", 16, 16).expect("first");
        fs::write(
            dir.path().join("status/example.svg"),
            format!("{DYNAMIC_SVG}<!-- revision two -->"),
        )
        .unwrap();

        service
            .update(
                "example",
                &values(&[(
                    "level",
                    super::super::protocol::ParameterValue::Number(10.0),
                )]),
            )
            .expect("update after asset change");
        assert_eq!(
            service.state("example").unwrap().get("level"),
            Some(&super::super::protocol::ParameterValue::Number(10.0))
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_theme_paths_use_the_fallback_name() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let dir = TempDir::new("service-non-utf8-path");
        let path = dir.path().join(OsString::from_vec(vec![0xff]));
        let error = IconService::with_theme_path(&path).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Theme);
    }

    #[test]
    fn static_icons_accept_empty_updates_and_reject_unknown_parameters() {
        let (_dir, mut service) = service("service-static-update");
        let update = service
            .update("static-example", &values(&[]))
            .expect("empty");
        assert!(update.changed_parameters.is_empty());

        let error = service
            .update(
                "static-example",
                &values(&[(
                    "color",
                    super::super::protocol::ParameterValue::String("#000000".into()),
                )]),
            )
            .unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Preparation);
    }

    #[test]
    fn errors_expose_kind_message_and_display() {
        let (_dir, mut service) = service("service-errors");
        let error = service.render("missing", 16, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::Resolution);
        assert!(!error.message().is_empty());
        assert_eq!(error.to_string(), error.message());

        let error = service.render("example", 0, 16).unwrap_err();
        assert_eq!(error.kind(), IconErrorKind::InvalidRequest);
        assert!(!error.message().is_empty());
    }

    fn pixels(surface: &ImageSurface) -> Vec<u8> {
        let mut copy = Vec::new();
        surface
            .with_data(|data| copy.extend_from_slice(data))
            .unwrap();
        copy
    }

    #[test]
    #[ignore]
    fn timing_probe() {
        let dir = TempDir::new("service-text-timing");
        dir.write("manifest.json", TEXT_MANIFEST);
        dir.write("keyboard-layout.svg", TEXT_SVG);
        let mut service = IconService::with_theme_path(dir.path()).unwrap();
        let start = std::time::Instant::now();
        service.render("keyboard-layout", 32, 32).expect("render");
        eprintln!("first render: {:?}", start.elapsed());
        let start = std::time::Instant::now();
        service.render("keyboard-layout", 32, 32).expect("render");
        eprintln!("second render: {:?}", start.elapsed());
    }

    #[test]
    fn g05_prepare_fonts_rejects_text_without_faces() {
        let error = prepare_fonts_with(TEXT_SVG, Arc::new(resvg::usvg::fontdb::Database::new()))
            .expect_err("text without fonts must fail");
        assert_eq!(error.kind(), IconErrorKind::Preparation);
        assert!(!error.message().is_empty());

        // Without text there is nothing to render, so an empty database is fine.
        assert!(prepare_fonts_with(
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            Arc::new(resvg::usvg::fontdb::Database::new())
        )
        .is_ok());
    }

    #[test]
    fn g03_text_without_fonts_is_unavailable() {
        let database = resvg::usvg::fontdb::Database::new();
        assert!(fonts_unavailable(TEXT_SVG, &database));
        assert!(!fonts_unavailable("<svg><rect/></svg>", &database));
    }

    #[test]
    fn g04_usvg_options_without_faces_keeps_the_default_family() {
        let database = Arc::new(resvg::usvg::fontdb::Database::new());
        let options = usvg_options(database);
        assert_eq!(
            options.font_family,
            resvg::usvg::Options::default().font_family
        );
    }

    #[test]
    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn g01_text_bindings_render_visible_pixels() {
        let dir = TempDir::new("service-text-visible");
        dir.write("manifest.json", TEXT_MANIFEST);
        dir.write("keyboard-layout.svg", TEXT_SVG);
        let mut service = IconService::with_theme_path(dir.path()).unwrap();

        let rendered = service.render("keyboard-layout", 32, 32).expect("render");
        let data = pixels(&rendered.surface);

        // The background is opaque black. Text pixels are brighter.
        assert!(
            data.chunks_exact(4)
                .any(|pixel| pixel[0] > 0 || pixel[1] > 0 || pixel[2] > 0),
            "text binding rendered no visible pixels"
        );
    }

    #[test]
    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn g02_layout_values_change_rendered_pixels() {
        let dir = TempDir::new("service-text-values");
        dir.write("manifest.json", TEXT_MANIFEST);
        dir.write("keyboard-layout.svg", TEXT_SVG);
        let mut service = IconService::with_theme_path(dir.path()).unwrap();

        let first = service
            .render("keyboard-layout", 32, 32)
            .expect("default render");
        service
            .update(
                "keyboard-layout",
                &values(&[(
                    "layout",
                    super::super::protocol::ParameterValue::String("BR".into()),
                )]),
            )
            .expect("update");
        let second = service
            .render("keyboard-layout", 32, 32)
            .expect("updated render");

        assert_ne!(
            pixels(&first.surface),
            pixels(&second.surface),
            "different layout text must change the raster"
        );
    }

    #[test]
    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn renders_the_real_default_collection_when_present() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../icons/theos-default");
        if !root.join("manifest.json").is_file() {
            return;
        }

        let mut service = IconService::with_theme_path(&root).expect("real collection");
        for icon_id in ["battery", "wifi", "clock", "airplane-mode"] {
            let rendered = service
                .render(icon_id, 32, 32)
                .unwrap_or_else(|error| panic!("{icon_id}: {error}"));
            assert_eq!(rendered.surface.width(), 32);
            assert_eq!(rendered.surface.height(), 32);
            let mut visible = false;
            rendered
                .surface
                .with_data(|data| {
                    visible = data.chunks_exact(4).any(|pixel| pixel[3] != 0);
                })
                .unwrap();
            assert!(visible, "{icon_id} rendered no visible pixels");
        }
    }

    #[test]
    fn debug_output_reports_mode_and_counters() {
        let disabled = IconService::disabled();
        let text = format!("{disabled:?}");
        assert!(text.contains("disabled"));

        let (_dir, mut service) = service("service-debug");
        service.render("example", 16, 16).expect("render");
        let text = format!("{service:?}");
        assert!(text.contains("enabled"));
        assert!(text.contains("prepared"));
        assert!(text.contains("raster"));
    }

    #[test]
    fn theme_name_and_source_are_exposed() {
        let dir = collection("service-theme-accessors");
        let mut config = Config::default();
        config.icon.theme = Some("custom-name".into());
        config.icon.theme_path = Some(PathBuf::from(dir.path()));
        let service = IconService::from_config(&config).expect("service");
        let theme = service.theme().unwrap();
        assert_eq!(theme.name(), "custom-name");
        assert_eq!(
            theme.source(),
            super::super::theme::ThemeSource::ExplicitPath
        );
    }
}
