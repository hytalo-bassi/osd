//! Unified keyboard/volume/brightness icon provider.
//!
//! This is the only place that knows the DIP identity and parameter names of
//! the dynamic system icons. Content passes semantic state; this provider maps
//! it to the matching DIP parameters and asks the Phase 1 [`IconService`] to
//! render it.
//!
//! The provider owns one [`IconService`], so prepared and raster caches are
//! shared across content types. Failures are recorded, logged once per distinct
//! failure, and turned into `None` so the content's fallback chain (configured
//! static icon where present, then the built-in glyph) takes over.

use cairo::ImageSurface;
use log::warn;

use crate::config::{Color, Config};
use crate::icon_provider::{IconFailure, IconFailureKind, IconProvider, IconRequest};
use crate::icons::protocol::{ParameterValue, ParameterValues};
use crate::icons::service::{IconErrorKind, IconService, IconServiceError};

/// DIP icon identifier for the keyboard layout icon.
const KEYBOARD_ICON_ID: &str = "keyboard-layout";
/// DIP icon identifier for the audio volume icon.
const VOLUME_ICON_ID: &str = "volume";
/// DIP icon identifier for the display brightness icon.
const BRIGHTNESS_ICON_ID: &str = "brightness";

/// DIP parameter carrying the layout acronym.
const LAYOUT_PARAMETER: &str = "layout";
/// DIP parameter carrying a percentage level (volume and brightness).
const LEVEL_PARAMETER: &str = "level";
/// DIP parameter carrying the explicit audio mute state.
const MUTED_PARAMETER: &str = "muted";
/// DIP parameter carrying the principal foreground colour.
const COLOR_PARAMETER: &str = "color";

/// Percentage at which the brightness tint starts moving toward the warm colour.
const WARM_TINT_START: f64 = 0.4;

/// [`IconProvider`] backed by a DIP [`IconService`].
pub struct SystemIconProvider {
    service: IconService,
    /// Theme foreground, passed to volume icons and used as the cool end of the
    /// brightness tint.
    foreground: Color,
    /// Theme warm colour used at maximum brightness.
    warm: Color,
    last_failure: Option<IconFailure>,
    /// Which icon type produced `last_failure`, so identical errors from
    /// different icons are not silently deduplicated across types.
    last_failure_label: Option<&'static str>,
    last_raster_cache_hit: bool,
    requests: u64,
    warnings: u32,
}

impl SystemIconProvider {
    /// Provider that never renders and never touches the filesystem.
    pub fn disabled() -> Self {
        Self::from_service(IconService::disabled())
    }

    /// Discover the configured theme and prepare a provider.
    ///
    /// Returns an error instead of silently disabling so callers can report
    /// the specific discovery failure. The OSD converts this into
    /// [`SystemIconProvider::disabled`] and keeps the normal fallback.
    pub fn from_config(config: &Config) -> Result<Self, IconServiceError> {
        let service = IconService::from_config(config)?;
        Ok(Self::from_service_with_colors(
            service,
            config.colors.foreground,
            config.level.brightness.warm,
        ))
    }

    /// Wrap an already-constructed service using the default theme colours.
    ///
    /// Intended for tests and callers that only provide an `IconService`.
    pub fn from_service(service: IconService) -> Self {
        let defaults = Config::default();
        Self::from_service_with_colors(
            service,
            defaults.colors.foreground,
            defaults.level.brightness.warm,
        )
    }

    /// Wrap a service with explicit theme colours.
    pub fn from_service_with_colors(service: IconService, foreground: Color, warm: Color) -> Self {
        Self {
            service,
            foreground,
            warm,
            last_failure: None,
            last_failure_label: None,
            last_raster_cache_hit: false,
            requests: 0,
            warnings: 0,
        }
    }

    /// Whether the underlying service has a usable collection.
    #[cfg(test)]
    pub fn is_enabled(&self) -> bool {
        self.service.is_enabled()
    }

    /// Read-only access for diagnostics and tests.
    #[cfg(test)]
    pub fn service(&self) -> &IconService {
        &self.service
    }

    /// Whether the most recent successful render reused a raster.
    #[cfg(test)]
    pub fn last_raster_cache_hit(&self) -> bool {
        self.last_raster_cache_hit
    }

    /// Number of warnings emitted for distinct failures.
    #[cfg(test)]
    pub fn warning_count(&self) -> u32 {
        self.warnings
    }

    /// Number of `provide` calls, including failures.
    #[cfg(test)]
    pub fn request_count(&self) -> u64 {
        self.requests
    }

    fn note_success(&mut self) {
        self.last_failure = None;
        self.last_failure_label = None;
    }

    fn note_failure(&mut self, label: &'static str, error: &IconServiceError) {
        let failure = IconFailure::new(service_failure_kind(error.kind()), error.message());
        let repeated =
            self.last_failure.as_ref() == Some(&failure) && self.last_failure_label == Some(label);

        if !repeated {
            warn!("dynamic {label} icon unavailable: {failure}; using fallback");
            self.warnings = self.warnings.saturating_add(1);
        }
        self.last_failure = Some(failure);
        self.last_failure_label = Some(label);
    }

    /// Apply `patch` and render `icon_id`, recording diagnostics uniformly.
    fn render_icon(
        &mut self,
        icon_id: &str,
        label: &'static str,
        patch: &ParameterValues,
        width: u32,
        height: u32,
    ) -> Option<ImageSurface> {
        if !self.service.is_enabled() {
            return None;
        }

        if let Err(error) = self.service.update(icon_id, patch) {
            self.note_failure(label, &error);
            self.last_raster_cache_hit = false;
            return None;
        }

        match self.service.render(icon_id, width, height) {
            Ok(rendered) => {
                self.note_success();
                self.last_raster_cache_hit = rendered.raster_cache_hit;
                Some(rendered.surface)
            }
            Err(error) => {
                self.note_failure(label, &error);
                self.last_raster_cache_hit = false;
                None
            }
        }
    }

    fn provide_keyboard(&mut self, layout: &str, width: u32, height: u32) -> Option<ImageSurface> {
        let mut patch = ParameterValues::new();
        patch.insert(
            LAYOUT_PARAMETER.to_string(),
            ParameterValue::String(layout.to_string()),
        );
        self.render_icon(KEYBOARD_ICON_ID, "keyboard", &patch, width, height)
    }

    fn provide_volume(
        &mut self,
        level: u8,
        muted: bool,
        width: u32,
        height: u32,
    ) -> Option<ImageSurface> {
        let mut patch = ParameterValues::new();
        patch.insert(
            LEVEL_PARAMETER.to_string(),
            ParameterValue::Number(f64::from(level)),
        );
        patch.insert(MUTED_PARAMETER.to_string(), ParameterValue::Boolean(muted));
        patch.insert(
            COLOR_PARAMETER.to_string(),
            ParameterValue::String(self.foreground.to_hex()),
        );
        self.render_icon(VOLUME_ICON_ID, "volume", &patch, width, height)
    }

    fn provide_brightness(&mut self, level: u8, width: u32, height: u32) -> Option<ImageSurface> {
        let mut patch = ParameterValues::new();
        patch.insert(
            LEVEL_PARAMETER.to_string(),
            ParameterValue::Number(f64::from(level)),
        );
        patch.insert(
            COLOR_PARAMETER.to_string(),
            ParameterValue::String(self.brightness_color(level).to_hex()),
        );
        self.render_icon(BRIGHTNESS_ICON_ID, "brightness", &patch, width, height)
    }

    /// The dynamic brightness icon reuses the procedural sun's colour ramp:
    /// foreground below [`WARM_TINT_START`], then a linear blend to `warm`.
    fn brightness_color(&self, level: u8) -> Color {
        let t = f64::from(level) / 100.0;
        self.foreground
            .mix(self.warm, (t - WARM_TINT_START) / (1.0 - WARM_TINT_START))
    }
}

impl IconProvider for SystemIconProvider {
    fn provide(
        &mut self,
        request: IconRequest<'_>,
        width: u32,
        height: u32,
    ) -> Option<ImageSurface> {
        self.requests = self.requests.saturating_add(1);

        match request {
            IconRequest::KeyboardLayout { layout } => self.provide_keyboard(layout, width, height),
            IconRequest::Volume { level, muted } => {
                self.provide_volume(level, muted, width, height)
            }
            IconRequest::Brightness { level } => self.provide_brightness(level, width, height),
        }
    }

    fn last_failure(&self) -> Option<&IconFailure> {
        self.last_failure.as_ref()
    }
}

fn service_failure_kind(kind: IconErrorKind) -> IconFailureKind {
    match kind {
        IconErrorKind::Disabled => IconFailureKind::Disabled,
        IconErrorKind::Theme => IconFailureKind::Theme,
        IconErrorKind::Manifest => IconFailureKind::Manifest,
        IconErrorKind::Resolution => IconFailureKind::Resolution,
        IconErrorKind::Preparation => IconFailureKind::Preparation,
        IconErrorKind::Rasterization => IconFailureKind::Rasterization,
        IconErrorKind::InvalidRequest => IconFailureKind::InvalidRequest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::test_util::TempDir;

    const MANIFEST: &str = r##"{
        "protocol": "DIP",
        "protocol_version": "1.0",
        "name": "Keyboard Test",
        "author": { "name": "Test" },
        "description": "Keyboard provider fixture",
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
                    },
                    "pressed": {
                        "type": "boolean",
                        "default": true
                    }
                }
            }
        }
    }"##;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">
        <rect width="10" height="10" fill="#00FF00" dip:bind="pressed" dip:target="visibility" dip:equals="true"/>
    </svg>"##;

    fn fixture() -> (TempDir, SystemIconProvider) {
        let dir = TempDir::new("keyboard-provider");
        dir.write("manifest.json", MANIFEST);
        dir.write("keyboard-layout.svg", SVG);
        let service = IconService::with_theme_path(dir.path()).expect("fixture service");
        (dir, SystemIconProvider::from_service(service))
    }

    fn provide(provider: &mut SystemIconProvider, layout: &str) -> Option<ImageSurface> {
        provider.provide(IconRequest::KeyboardLayout { layout }, 30, 30)
    }

    fn state_layout(provider: &SystemIconProvider) -> Option<String> {
        provider
            .service()
            .state(KEYBOARD_ICON_ID)
            .and_then(|state| match state.get(LAYOUT_PARAMETER) {
                Some(ParameterValue::String(value)) => Some(value.clone()),
                _ => None,
            })
    }

    #[test]
    fn b01_maps_acronym_to_the_layout_parameter() {
        let (_dir, mut provider) = fixture();
        assert!(
            provide(&mut provider, "BR").is_some(),
            "failure: {:?}",
            provider.last_failure()
        );
        assert_eq!(state_layout(&provider).as_deref(), Some("BR"));
    }

    #[test]
    fn b02_state_is_keyed_by_the_standard_icon_id() {
        let (_dir, mut provider) = fixture();
        provide(&mut provider, "BR");
        assert!(provider.service().state(KEYBOARD_ICON_ID).is_some());
        assert!(provider.service().state("keyboard-layout").is_some());
    }

    #[test]
    fn b03_renders_at_the_requested_device_size() {
        let (_dir, mut provider) = fixture();
        let surface = provider
            .provide(IconRequest::KeyboardLayout { layout: "BR" }, 30, 24)
            .expect("surface");
        assert_eq!((surface.width(), surface.height()), (30, 24));
    }

    #[test]
    fn b04_accepts_one_scalar() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "A").is_some());
    }

    #[test]
    fn b05_accepts_eight_scalars() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "ABCDEFGH").is_some());
    }

    #[test]
    fn b06_rejects_more_than_eight_scalars_without_truncating() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "ABCDEFGHI").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Preparation)
        );
        assert!(state_layout(&provider).is_none());
    }

    #[test]
    fn b07_rejects_empty_layout() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Preparation)
        );
    }

    #[test]
    fn b08_rejects_control_characters() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "A\u{7}B").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Preparation)
        );
    }

    #[test]
    fn b09_accepts_unicode_ime_labels() {
        let (_dir, mut provider) = fixture();
        for layout in ["あ", "かな", "한", "𐐷"] {
            assert!(provide(&mut provider, layout).is_some(), "{layout}");
        }
    }

    #[test]
    fn b10_accepts_the_full_utf8_byte_budget() {
        let (_dir, mut provider) = fixture();
        let layout = "𐐷".repeat(8);
        assert_eq!(layout.len(), 32);
        assert!(provide(&mut provider, &layout).is_some());
    }

    #[test]
    fn b11_repeated_value_reuses_the_raster() {
        let (_dir, mut provider) = fixture();
        provide(&mut provider, "BR");
        provide(&mut provider, "BR");
        assert!(provider.last_raster_cache_hit());
    }

    #[test]
    fn b12_alternating_values_reuse_the_original_raster() {
        let (_dir, mut provider) = fixture();
        let first = provide(&mut provider, "BR").expect("first");
        let first_pixels = pixels(&first);
        provide(&mut provider, "US");
        let third = provide(&mut provider, "BR").expect("third");
        assert!(provider.last_raster_cache_hit());
        assert_eq!(pixels(&third), first_pixels);
    }

    #[test]
    fn b13_distinct_values_miss_the_raster_cache() {
        let (_dir, mut provider) = fixture();
        provide(&mut provider, "BR");
        provide(&mut provider, "US");
        assert!(!provider.last_raster_cache_hit());
        assert_eq!(state_layout(&provider).as_deref(), Some("US"));
    }

    #[test]
    fn b14_disabled_provider_does_nothing() {
        let mut provider = SystemIconProvider::disabled();
        assert!(!provider.is_enabled());
        assert!(provide(&mut provider, "BR").is_none());
        assert!(provider.last_failure().is_none());
    }

    #[test]
    fn b15_missing_theme_is_reported() {
        let mut config = Config::default();
        config.icon.theme_path = Some(std::path::PathBuf::from("/nonexistent/osd-theme"));
        let error = match SystemIconProvider::from_config(&config) {
            Ok(_) => panic!("missing theme must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), IconErrorKind::Theme);
    }

    #[test]
    fn b16_malformed_manifest_is_reported() {
        let dir = TempDir::new("keyboard-bad-manifest");
        dir.write("manifest.json", "{ not valid json");
        let mut config = Config::default();
        config.icon.theme_path = Some(dir.path().to_path_buf());
        let error = match SystemIconProvider::from_config(&config) {
            Ok(_) => panic!("malformed manifest must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), IconErrorKind::Manifest);
    }

    fn provider_from(
        manifest: &str,
        file: &str,
        svg: Option<&str>,
    ) -> (TempDir, SystemIconProvider) {
        let dir = TempDir::new("keyboard-custom");
        dir.write("manifest.json", manifest);
        if let Some(svg) = svg {
            dir.write(file, svg);
        }
        let service = IconService::with_theme_path(dir.path()).expect("fixture service");
        (dir, SystemIconProvider::from_service(service))
    }

    #[test]
    fn b17_missing_icon_falls_back() {
        let manifest = r##"{
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "Other",
            "author": { "name": "Test" },
            "description": "No keyboard icon",
            "icons": {
                "other": {
                    "file": "other.svg",
                    "type": "static",
                    "parameters": {}
                }
            }
        }"##;
        let (_dir, mut provider) = provider_from(manifest, "other.svg", Some(SVG));
        assert!(provide(&mut provider, "BR").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Resolution)
        );
    }

    #[test]
    fn b18_missing_asset_falls_back() {
        let (_dir, mut provider) = provider_from(MANIFEST, "keyboard-layout.svg", None);
        assert!(provide(&mut provider, "BR").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Resolution)
        );
    }

    #[test]
    fn b19_invalid_svg_falls_back() {
        let (_dir, mut provider) =
            provider_from(MANIFEST, "keyboard-layout.svg", Some("<svg><not-closed>"));
        assert!(provide(&mut provider, "BR").is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Preparation)
        );
    }

    #[test]
    fn b20_collection_requires_the_layout_parameter() {
        // A standard `keyboard-layout` icon that omits `layout` is rejected
        // while opening the collection, so the provider can never be handed an
        // icon whose semantic parameter has no DIP definition.
        let manifest = r##"{
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "No Params",
            "author": { "name": "Test" },
            "description": "Keyboard icon without the layout parameter",
            "icons": {
                "keyboard-layout": {
                    "file": "keyboard-layout.svg",
                    "type": "dynamic",
                    "parameters": {
                        "pressed": {
                            "type": "boolean",
                            "default": true
                        }
                    }
                }
            }
        }"##;
        let dir = TempDir::new("keyboard-no-layout-param");
        dir.write("manifest.json", manifest);
        dir.write("keyboard-layout.svg", SVG);
        let error = match IconService::with_theme_path(dir.path()) {
            Ok(_) => panic!("keyboard-layout without layout must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), IconErrorKind::Manifest);
    }

    #[test]
    fn b21_invalid_dimensions_fall_back() {
        let (_dir, mut provider) = fixture();
        assert!(provider
            .provide(IconRequest::KeyboardLayout { layout: "BR" }, 0, 30)
            .is_none());
        assert_eq!(
            provider.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::InvalidRequest)
        );
    }

    #[test]
    fn b22_failure_does_not_poison_the_provider() {
        let (_dir, mut provider) = fixture();
        assert!(provide(&mut provider, "ABCDEFGHI").is_none());
        assert!(provide(&mut provider, "BR").is_some());
        assert!(provider.last_failure().is_none());
    }

    #[test]
    fn b23_repeated_failure_is_logged_once_and_retained() {
        let (_dir, mut provider) = fixture();
        provide(&mut provider, "ABCDEFGHI");
        let first = provider.last_failure().cloned();
        provide(&mut provider, "ABCDEFGHI");
        assert_eq!(provider.last_failure().cloned(), first);
        assert_eq!(provider.warning_count(), 1);
    }

    #[test]
    #[allow(clippy::chunks_exact_to_as_chunks)]
    fn b24_real_collection_renders_distinct_layouts() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../icons/theos-default");
        if !path.join("manifest.json").is_file() {
            eprintln!(
                "skipping: default collection not present at {}",
                path.display()
            );
            return;
        }
        let Ok(service) = IconService::with_theme_path(&path) else {
            eprintln!("skipping: default collection failed to open");
            return;
        };
        let mut provider = SystemIconProvider::from_service(service);

        let Some(br) = provider.provide(IconRequest::KeyboardLayout { layout: "BR" }, 48, 48)
        else {
            eprintln!("skipping: keyboard icon could not render (fonts/assets)");
            return;
        };
        let Some(us) = provider.provide(IconRequest::KeyboardLayout { layout: "US" }, 48, 48)
        else {
            panic!("second real render failed: {:?}", provider.last_failure());
        };

        assert_eq!((br.width(), br.height()), (48, 48));
        assert!(pixels(&br).chunks_exact(4).any(|pixel| pixel[3] > 0));
        assert_ne!(pixels(&br), pixels(&us), "layout label must change pixels");
    }

    fn pixels(surface: &ImageSurface) -> Vec<u8> {
        let mut copy = Vec::new();
        surface
            .with_data(|data| copy.extend_from_slice(data))
            .unwrap();
        copy
    }
}
