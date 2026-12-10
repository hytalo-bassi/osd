//! Configuration loading, defaulting, validation, and colour/path parsing.
//!
//! Configuration is intentionally forgiving: a broken value produces a warning
//! and falls back to a sensible default instead of preventing the OSD from
//! appearing. A syntactically invalid YAML file falls back to the full defaults.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::sessiond::{Snapshot, UiTokens};

pub const DEFAULT_FILENAME: &str = "config.yaml";
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

pub use crate::color::Color;

// ---------------------------------------------------------------------------
// Validated configuration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationKind {
    Fade,
    Slide,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    Blur,
    Transparent,
    Solid,
    /// Simulated "liquid glass": tinted gradient, specular rim, inner glow.
    Glass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Horizontal {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vertical {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Monitor {
    Focused,
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Colors {
    pub background: Color,
    pub foreground: Color,
    pub primary: Color,
    pub secondary: Color,
    pub border: Color,
    pub shadow: Option<Color>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Typography {
    pub family: String,
    pub acronym_size: f64,
    pub full_name_size: f64,
    pub acronym_weight: i32,
    pub full_name_weight: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    /// Rendered icon edge length, in logical pixels, used by the level OSD
    /// unless `level.icon_size` overrides it. Typical values: 16, 24, 32, 42.
    pub size: i32,
    /// Optional single custom PNG/SVG icon (legacy path).
    pub path: Option<PathBuf>,
    /// Optional DIP collection name; `None` means `theos-default`.
    pub theme: Option<String>,
    /// Optional explicit DIP collection directory.
    pub theme_path: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub padding: i32,
    pub radius: i32,
    pub icon_container_size: i32,
    pub icon_size: i32,
    pub spacing: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    pub horizontal: Horizontal,
    pub vertical: Vertical,
    pub x: i32,
    pub y: i32,
    pub monitor: Monitor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Animation {
    pub kind: AnimationKind,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timer {
    pub duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LevelSlider {
    /// Legacy preferred width. The horizontal level layout fills the space
    /// remaining after the icon and gap; use `LevelConfig::width` to size it.
    pub width: i32,
    pub height: i32,
    pub radius: i32,
    pub gap: i32,
    pub track: Color,
    pub fill: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LevelText {
    pub size: f64,
    pub weight: i32,
    pub gap: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LevelColors {
    /// Colour the brightness sun lerps toward at 100%.
    pub warm: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LevelConfig {
    pub width: i32,
    pub height: i32,
    pub padding: i32,
    pub radius: i32,
    pub icon_container_size: i32,
    pub icon_size: i32,
    pub slider: LevelSlider,
    pub text: LevelText,
    pub brightness: LevelColors,
    pub volume_show_mute_mark: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub colors: Colors,
    pub typography: Typography,
    pub icon: Icon,
    pub geometry: Geometry,
    pub position: Position,
    pub animation: Animation,
    pub timer: Timer,
    pub level: LevelConfig,
    pub material: Material,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            colors: Colors {
                background: Color::parse("#20232B").unwrap(),
                foreground: Color::parse("#E6E8EF").unwrap(),
                primary: Color::parse("#89B4FA").unwrap(),
                secondary: Color::parse("#A6ADC8").unwrap(),
                border: Color::parse("#313543").unwrap(),
                shadow: None,
            },
            typography: Typography {
                family: "Sans".to_owned(),
                acronym_size: 30.0,
                full_name_size: 14.0,
                acronym_weight: 700,
                full_name_weight: 400,
            },
            icon: Icon {
                size: 42,
                path: None,
                theme: None,
                theme_path: None,
            },
            geometry: Geometry {
                width: 300,
                height: 90,
                padding: 16,
                radius: 14,
                icon_container_size: 54,
                icon_size: 30,
                spacing: 14,
            },
            position: Position {
                horizontal: Horizontal::Center,
                vertical: Vertical::Top,
                x: 0,
                y: 40,
                monitor: Monitor::Focused,
            },
            animation: Animation {
                kind: AnimationKind::Fade,
                duration_ms: 180,
            },
            timer: Timer { duration_ms: 1200 },
            level: LevelConfig {
                width: 280,
                height: 220,
                padding: 20,
                radius: 28,
                icon_container_size: 120,
                icon_size: 42,
                slider: LevelSlider {
                    width: 150,
                    height: 6,
                    radius: 3,
                    gap: 16,
                    track: Color::parse("#313543").unwrap(),
                    fill: Color::parse("#89B4FA").unwrap(),
                },
                text: LevelText {
                    size: 16.0,
                    weight: 600,
                    gap: 10,
                },
                brightness: LevelColors {
                    warm: Color::parse("#FFD479").unwrap(),
                },
                volume_show_mute_mark: true,
            },
            material: Material::Solid,
        }
    }
}

// ---------------------------------------------------------------------------
// Raw YAML representation
// ---------------------------------------------------------------------------
#[derive(Deserialize, Default)]
#[serde(default)]
struct RawConfig {
    colors: Option<RawColors>,
    typography: Option<RawTypography>,
    icon: Option<RawIcon>,
    geometry: Option<RawGeometry>,
    position: Option<RawPosition>,
    animation: Option<RawAnimation>,
    timer: Option<RawTimer>,
    level: Option<RawLevel>,
    material: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawColors {
    background: Option<String>,
    foreground: Option<String>,
    primary: Option<String>,
    secondary: Option<String>,
    border: Option<String>,
    shadow: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawTypography {
    family: Option<String>,
    acronym_size: Option<f64>,
    full_name_size: Option<f64>,
    acronym_weight: Option<String>,
    full_name_weight: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawIcon {
    size: Option<i64>,
    path: Option<String>,
    theme: Option<String>,
    theme_path: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGeometry {
    width: Option<i64>,
    height: Option<i64>,
    padding: Option<i64>,
    radius: Option<i64>,
    icon_container_size: Option<i64>,
    icon_size: Option<i64>,
    spacing: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawPosition {
    horizontal: Option<String>,
    vertical: Option<String>,
    /// Accepted for compatibility with the schema sketch in the project brief.
    /// It is only used as a fallback for `vertical`.
    anchor: Option<String>,
    x: Option<i64>,
    y: Option<i64>,
    monitor: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawAnimation {
    #[serde(rename = "type")]
    kind: Option<String>,
    duration_ms: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawTimer {
    duration_ms: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLevel {
    width: Option<i64>,
    height: Option<i64>,
    padding: Option<i64>,
    radius: Option<i64>,
    icon_container_size: Option<i64>,
    icon_size: Option<i64>,
    slider: Option<RawLevelSlider>,
    text: Option<RawLevelText>,
    brightness: Option<RawLevelBrightness>,
    volume_show_mute_mark: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLevelSlider {
    width: Option<i64>,
    height: Option<i64>,
    radius: Option<i64>,
    gap: Option<i64>,
    track: Option<String>,
    fill: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLevelText {
    size: Option<f64>,
    weight: Option<String>,
    gap: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawLevelBrightness {
    warm: Option<String>,
}

// ---------------------------------------------------------------------------
// Loading and validation
// ---------------------------------------------------------------------------

/// `$XDG_CONFIG_HOME/osd/config.yaml`, falling back to `$HOME/.config/...`.
pub fn default_path(home: &Path) -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("osd").join(DEFAULT_FILENAME),
        _ => home.join(".config").join("osd").join(DEFAULT_FILENAME),
    }
}

/// Load a configuration file and resolve it against session-wide tokens.
///
/// This is the pre-snapshot entry point kept for token-only callers and tests.
#[cfg(test)]
pub fn load_with_ui(path: &Path, home: &Path, ui: &UiTokens) -> (Config, Vec<String>) {
    load_config(path, |raw| resolve(raw, home, ui))
}

/// Load a configuration file with the complete `theos-sessiond` snapshot
/// applied on top of the YAML layer.
///
/// Precedence, lowest to highest: built-in defaults, YAML file,
/// `config.osd.*` snapshot values, `config.ui.*` system tokens.
///
/// The snapshot always contains every schema default, so a value equal to the
/// built-in default is treated as "not overridden" to keep a user YAML file
/// effective for fields that were never changed through `theosctl`.
pub fn load_with_snapshot(path: &Path, home: &Path, snapshot: &Snapshot) -> (Config, Vec<String>) {
    let ui = UiTokens::from(snapshot);
    load_config(path, |mut raw| {
        apply_snapshot(&mut raw, snapshot);
        resolve(raw, home, &ui)
    })
}

fn load_config(
    path: &Path,
    resolve_raw: impl Fn(RawConfig) -> (Config, Vec<String>),
) -> (Config, Vec<String>) {
    let fallback = |warning: Option<String>| {
        let (config, mut warnings) = resolve_raw(RawConfig::default());
        if let Some(warning) = warning {
            warnings.insert(0, warning);
        }
        (config, warnings)
    };

    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return fallback(Some(format!(
                "{} is not a regular file; using defaults",
                path.display()
            )));
        }
        Ok(meta) if meta.len() > MAX_CONFIG_BYTES => {
            return fallback(Some(format!(
                "{} is larger than {} bytes; using defaults",
                path.display(),
                MAX_CONFIG_BYTES
            )));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return fallback(None);
        }
        Err(err) => {
            return fallback(Some(format!(
                "cannot read {}: {err}; using defaults",
                path.display()
            )));
        }
    }

    match std::fs::read_to_string(path) {
        Ok(text) => parse_text(&text, resolve_raw),
        Err(err) => fallback(Some(format!(
            "cannot read {}: {err}; using defaults",
            path.display()
        ))),
    }
}

fn parse_text(
    text: &str,
    resolve_raw: impl Fn(RawConfig) -> (Config, Vec<String>),
) -> (Config, Vec<String>) {
    match serde_yaml_ng::from_str::<RawConfig>(text) {
        Ok(raw) => resolve_raw(raw),
        Err(err) => {
            let (config, mut warnings) = resolve_raw(RawConfig::default());
            warnings.insert(0, format!("invalid YAML ({err}); using defaults"));
            (config, warnings)
        }
    }
}

/// Parse configuration text without session-wide tokens. Test-only helper.
#[cfg(test)]
pub fn parse_str(text: &str, home: &Path) -> (Config, Vec<String>) {
    parse_text(text, |raw| resolve(raw, home, &UiTokens::default()))
}

/// Parse configuration text with the complete snapshot overlay. Test helper.
#[cfg(test)]
fn parse_str_with_snapshot(text: &str, home: &Path, snapshot: &Snapshot) -> (Config, Vec<String>) {
    let ui = UiTokens::from(snapshot);
    parse_text(text, |mut raw| {
        apply_snapshot(&mut raw, snapshot);
        resolve(raw, home, &ui)
    })
}

/// Overlay non-default snapshot values onto the raw YAML layer.
///
/// Values equal to the built-in default are skipped so the YAML layer stays
/// meaningful; schema defaults are always published in the snapshot and would
/// otherwise shadow every user setting.
fn apply_snapshot(raw: &mut RawConfig, snapshot: &Snapshot) {
    let defaults = Config::default();

    macro_rules! overlay {
        ($target:expr, $value:expr) => {
            if let Some(value) = $value {
                $target = Some(value);
            }
        };
    }

    overlay!(raw.material, differs_enum(&snapshot.material, "solid"));

    let colors = raw.colors.get_or_insert_with(RawColors::default);
    overlay!(
        colors.background,
        differs_color(&snapshot.colors_background, defaults.colors.background)
    );
    overlay!(
        colors.foreground,
        differs_color(&snapshot.colors_foreground, defaults.colors.foreground)
    );
    overlay!(
        colors.primary,
        differs_color(&snapshot.colors_primary, defaults.colors.primary)
    );
    overlay!(
        colors.secondary,
        differs_color(&snapshot.colors_secondary, defaults.colors.secondary)
    );
    overlay!(
        colors.border,
        differs_color(&snapshot.colors_border, defaults.colors.border)
    );
    overlay!(
        colors.shadow,
        differs_optional_color(&snapshot.colors_shadow)
    );

    let typography = raw.typography.get_or_insert_with(RawTypography::default);
    overlay!(
        typography.family,
        differs_str(&snapshot.typography_family, &defaults.typography.family)
    );
    overlay!(
        typography.acronym_size,
        differs_f64(
            snapshot.typography_acronym_size,
            defaults.typography.acronym_size,
        )
    );
    overlay!(
        typography.full_name_size,
        differs_f64(
            snapshot.typography_full_name_size,
            defaults.typography.full_name_size,
        )
    );
    overlay!(
        typography.acronym_weight,
        differs_i32(
            snapshot.typography_acronym_weight,
            defaults.typography.acronym_weight,
        )
        .map(|value| value.to_string())
    );
    overlay!(
        typography.full_name_weight,
        differs_i32(
            snapshot.typography_full_name_weight,
            defaults.typography.full_name_weight,
        )
        .map(|value| value.to_string())
    );

    let icon = raw.icon.get_or_insert_with(RawIcon::default);
    overlay!(
        icon.size,
        differs_i32(snapshot.icon_size, defaults.icon.size)
    );
    overlay!(icon.path, differs_optional_str(&snapshot.icon_path));
    overlay!(icon.theme, differs_optional_str(&snapshot.icon_theme));
    overlay!(
        icon.theme_path,
        differs_optional_str(&snapshot.icon_theme_path)
    );

    let geometry = raw.geometry.get_or_insert_with(RawGeometry::default);
    overlay!(
        geometry.width,
        differs_i32(snapshot.geometry_width, defaults.geometry.width)
    );
    overlay!(
        geometry.height,
        differs_i32(snapshot.geometry_height, defaults.geometry.height)
    );
    overlay!(
        geometry.padding,
        differs_i32(snapshot.geometry_padding, defaults.geometry.padding)
    );
    overlay!(
        geometry.radius,
        differs_i32(snapshot.geometry_radius, defaults.geometry.radius)
    );
    overlay!(
        geometry.icon_container_size,
        differs_i32(
            snapshot.geometry_icon_container_size,
            defaults.geometry.icon_container_size,
        )
    );
    overlay!(
        geometry.icon_size,
        differs_i32(snapshot.geometry_icon_size, defaults.geometry.icon_size)
    );
    overlay!(
        geometry.spacing,
        differs_i32(snapshot.geometry_spacing, defaults.geometry.spacing)
    );

    let position = raw.position.get_or_insert_with(RawPosition::default);
    overlay!(
        position.horizontal,
        differs_enum(
            &snapshot.position_horizontal,
            horizontal_name(defaults.position.horizontal),
        )
    );
    overlay!(
        position.vertical,
        differs_enum(
            &snapshot.position_vertical,
            vertical_name(defaults.position.vertical),
        )
    );
    overlay!(
        position.x,
        differs_i32(snapshot.position_x, defaults.position.x)
    );
    overlay!(
        position.y,
        differs_i32(snapshot.position_y, defaults.position.y)
    );
    overlay!(
        position.monitor,
        differs_monitor(&snapshot.position_monitor)
    );

    let animation = raw.animation.get_or_insert_with(RawAnimation::default);
    overlay!(
        animation.kind,
        differs_enum(
            &snapshot.animation_kind,
            animation_kind_name(defaults.animation.kind),
        )
    );
    overlay!(
        animation.duration_ms,
        differs_u64(
            snapshot.animation_duration_ms,
            defaults.animation.duration_ms,
        )
    );

    let timer = raw.timer.get_or_insert_with(RawTimer::default);
    overlay!(
        timer.duration_ms,
        differs_u64(snapshot.timer_duration_ms, defaults.timer.duration_ms)
    );

    let level = raw.level.get_or_insert_with(RawLevel::default);
    overlay!(
        level.width,
        differs_i32(snapshot.level_width, defaults.level.width)
    );
    overlay!(
        level.height,
        differs_i32(snapshot.level_height, defaults.level.height)
    );
    overlay!(
        level.padding,
        differs_i32(snapshot.level_padding, defaults.level.padding)
    );
    overlay!(
        level.radius,
        differs_i32(snapshot.level_radius, defaults.level.radius)
    );
    overlay!(
        level.icon_container_size,
        differs_i32(
            snapshot.level_icon_container_size,
            defaults.level.icon_container_size,
        )
    );
    overlay!(
        level.icon_size,
        differs_i32(snapshot.level_icon_size, defaults.level.icon_size)
    );

    let slider = level.slider.get_or_insert_with(RawLevelSlider::default);
    overlay!(
        slider.width,
        differs_i32(snapshot.level_slider_width, defaults.level.slider.width)
    );
    overlay!(
        slider.height,
        differs_i32(snapshot.level_slider_height, defaults.level.slider.height)
    );
    overlay!(
        slider.radius,
        differs_i32(snapshot.level_slider_radius, defaults.level.slider.radius)
    );
    overlay!(
        slider.gap,
        differs_i32(snapshot.level_slider_gap, defaults.level.slider.gap)
    );
    overlay!(
        slider.track,
        differs_color(&snapshot.level_slider_track, defaults.level.slider.track)
    );
    overlay!(
        slider.fill,
        differs_color(&snapshot.level_slider_fill, defaults.level.slider.fill)
    );

    let text = level.text.get_or_insert_with(RawLevelText::default);
    overlay!(
        text.size,
        differs_f64(snapshot.level_text_size, defaults.level.text.size)
    );
    overlay!(
        text.weight,
        differs_i32(snapshot.level_text_weight, defaults.level.text.weight)
            .map(|value| value.to_string())
    );
    overlay!(
        text.gap,
        differs_i32(snapshot.level_text_gap, defaults.level.text.gap)
    );

    let brightness = level
        .brightness
        .get_or_insert_with(RawLevelBrightness::default);
    overlay!(
        brightness.warm,
        differs_color(
            &snapshot.level_brightness_warm,
            defaults.level.brightness.warm,
        )
    );

    overlay!(
        level.volume_show_mute_mark,
        differs_bool(
            snapshot.level_volume_show_mute_mark,
            defaults.level.volume_show_mute_mark,
        )
    );
}

fn differs_str(value: &Option<String>, default: &str) -> Option<String> {
    let value = value.as_deref()?.trim();
    (!value.is_empty() && value != default).then(|| value.to_owned())
}

fn differs_optional_str(value: &Option<String>) -> Option<String> {
    let value = value.as_deref()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn differs_enum(value: &Option<String>, default: &str) -> Option<String> {
    let value = value.as_deref()?.trim();
    (!value.is_empty() && !value.eq_ignore_ascii_case(default)).then(|| value.to_owned())
}

fn differs_monitor(value: &Option<String>) -> Option<String> {
    let value = value.as_deref()?.trim();
    (!value.is_empty() && !value.eq_ignore_ascii_case("focused")).then(|| value.to_owned())
}

fn differs_color(value: &Option<String>, default: Color) -> Option<String> {
    let value = value.as_deref()?.trim();
    if value.is_empty() {
        return None;
    }
    if Color::parse(value).is_ok_and(|color| color == default) {
        return None;
    }
    Some(value.to_owned())
}

fn differs_optional_color(value: &Option<String>) -> Option<String> {
    let value = value.as_deref()?.trim();
    if value.is_empty()
        || value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("transparent")
    {
        return None;
    }
    Some(value.to_owned())
}

fn differs_i32(value: Option<i32>, default: i32) -> Option<i64> {
    value.filter(|value| *value != default).map(i64::from)
}

fn differs_u64(value: Option<u64>, default: u64) -> Option<i64> {
    value
        .filter(|value| *value != default)
        .and_then(|value| i64::try_from(value).ok())
}

fn differs_f64(value: Option<f64>, default: f64) -> Option<f64> {
    value.filter(|value| *value != default)
}

fn differs_bool(value: Option<bool>, default: bool) -> Option<bool> {
    value.filter(|value| *value != default)
}

fn horizontal_name(value: Horizontal) -> &'static str {
    match value {
        Horizontal::Left => "left",
        Horizontal::Center => "center",
        Horizontal::Right => "right",
    }
}

fn vertical_name(value: Vertical) -> &'static str {
    match value {
        Vertical::Top => "top",
        Vertical::Center => "center",
        Vertical::Bottom => "bottom",
    }
}

fn animation_kind_name(value: AnimationKind) -> &'static str {
    match value {
        AnimationKind::Fade => "fade",
        AnimationKind::Slide => "slide",
        AnimationKind::None => "none",
    }
}

fn resolve(raw: RawConfig, home: &Path, ui: &UiTokens) -> (Config, Vec<String>) {
    let defaults = Config::default();
    let mut warnings = Vec::new();

    let raw_colors = raw.colors.unwrap_or_default();
    let global_accent = sessiond_color(ui.accent.as_deref(), "config.ui.accent", &mut warnings);
    let global_foreground = sessiond_color(
        ui.foreground.as_deref(),
        "config.ui.foreground",
        &mut warnings,
    );
    let global_muted = sessiond_color(ui.muted.as_deref(), "config.ui.muted", &mut warnings);
    let global_background = sessiond_color(
        ui.background.as_deref(),
        "config.ui.background",
        &mut warnings,
    );
    let global_border = sessiond_color(ui.border.as_deref(), "config.ui.border", &mut warnings);

    let colors = Colors {
        background: color_with_global(
            raw_colors.background.as_deref(),
            global_background,
            defaults.colors.background,
            "colors.background",
            &mut warnings,
        ),
        foreground: color_with_global(
            raw_colors.foreground.as_deref(),
            global_foreground,
            defaults.colors.foreground,
            "colors.foreground",
            &mut warnings,
        ),
        primary: color_with_global(
            raw_colors.primary.as_deref(),
            global_accent,
            defaults.colors.primary,
            "colors.primary",
            &mut warnings,
        ),
        secondary: color_with_global(
            raw_colors.secondary.as_deref(),
            global_muted,
            defaults.colors.secondary,
            "colors.secondary",
            &mut warnings,
        ),
        border: color_with_global(
            raw_colors.border.as_deref(),
            global_border,
            defaults.colors.border,
            "colors.border",
            &mut warnings,
        ),
        shadow: optional_color(raw_colors.shadow.as_deref(), "colors.shadow", &mut warnings),
    };

    let raw_typo = raw.typography.unwrap_or_default();
    let mut family = raw_typo
        .family
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| defaults.typography.family.clone())
        .trim()
        .to_owned();
    if family.chars().count() > 128 {
        warnings.push("typography.family is too long; truncating".to_owned());
        family = family.chars().take(128).collect();
    }
    let typography = Typography {
        family,
        acronym_size: float_in_range(
            raw_typo.acronym_size,
            defaults.typography.acronym_size,
            6.0,
            512.0,
            "typography.acronym_size",
            &mut warnings,
        ),
        full_name_size: float_in_range(
            raw_typo.full_name_size,
            defaults.typography.full_name_size,
            6.0,
            512.0,
            "typography.full_name_size",
            &mut warnings,
        ),
        acronym_weight: weight(
            raw_typo.acronym_weight.as_deref(),
            defaults.typography.acronym_weight,
            "typography.acronym_weight",
            &mut warnings,
        ),
        full_name_weight: weight(
            raw_typo.full_name_weight.as_deref(),
            defaults.typography.full_name_weight,
            "typography.full_name_weight",
            &mut warnings,
        ),
    };

    let raw_icon = raw.icon.unwrap_or_default();
    let icon_size = int_in_range(
        raw_icon.size,
        defaults.icon.size,
        4,
        512,
        "icon.size",
        &mut warnings,
    );
    let icon = Icon {
        size: icon_size,
        path: raw_icon
            .path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("none"))
            .map(|p| expand_path(p, home)),
        theme: raw_icon
            .theme
            .as_deref()
            .map(str::trim)
            .filter(|theme| !theme.is_empty() && !theme.eq_ignore_ascii_case("none"))
            .map(str::to_owned),
        theme_path: raw_icon
            .theme_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty() && !path.eq_ignore_ascii_case("none"))
            .map(|path| expand_path(path, home)),
    };

    let raw_geo = raw.geometry.unwrap_or_default();
    let width = int_in_range(
        raw_geo.width,
        defaults.geometry.width,
        80,
        4096,
        "geometry.width",
        &mut warnings,
    );
    let height = int_in_range(
        raw_geo.height,
        defaults.geometry.height,
        40,
        2048,
        "geometry.height",
        &mut warnings,
    );
    // Keep at least 8 logical pixels of usable content area.
    let max_padding = ((width.min(height) - 8).max(0)) / 2;
    let padding = int_in_range(
        raw_geo.padding,
        defaults.geometry.padding.min(max_padding),
        0,
        max_padding,
        "geometry.padding",
        &mut warnings,
    );
    let radius = int_in_range(
        raw_geo.radius,
        defaults.geometry.radius.min(height / 2),
        0,
        height / 2,
        "geometry.radius",
        &mut warnings,
    );
    let icon_container_size = int_in_range(
        raw_geo.icon_container_size,
        defaults
            .geometry
            .icon_container_size
            .min(height - 2 * padding),
        8,
        (height - 2 * padding).max(8),
        "geometry.icon_container_size",
        &mut warnings,
    );
    let icon_size = int_in_range(
        raw_geo.icon_size,
        defaults.geometry.icon_size.min(icon_container_size),
        4,
        icon_container_size,
        "geometry.icon_size",
        &mut warnings,
    );
    let spacing = int_in_range(
        raw_geo.spacing,
        defaults.geometry.spacing,
        0,
        width / 2,
        "geometry.spacing",
        &mut warnings,
    );
    let geometry = Geometry {
        width,
        height,
        padding,
        radius,
        icon_container_size,
        icon_size,
        spacing,
    };

    let raw_pos = raw.position.unwrap_or_default();
    let horizontal = raw_pos
        .horizontal
        .as_deref()
        .map(|v| parse_horizontal(v, &mut warnings))
        .unwrap_or(defaults.position.horizontal);
    let vertical_raw = raw_pos.vertical.as_deref().or(raw_pos.anchor.as_deref());
    let vertical = vertical_raw
        .map(|v| parse_vertical(v, &mut warnings))
        .unwrap_or(defaults.position.vertical);
    let monitor = match raw_pos.monitor.as_deref().map(str::trim) {
        None => defaults.position.monitor,
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case("focused") => Monitor::Focused,
        Some(v) if v.chars().count() > 128 => {
            warnings.push("position.monitor is too long; using focused monitor".to_owned());
            Monitor::Focused
        }
        Some(v) => Monitor::Named(v.to_owned()),
    };
    let position = Position {
        horizontal,
        vertical,
        x: int_in_range(
            raw_pos.x,
            defaults.position.x,
            -16384,
            16384,
            "position.x",
            &mut warnings,
        ),
        y: int_in_range(
            raw_pos.y,
            defaults.position.y,
            -16384,
            16384,
            "position.y",
            &mut warnings,
        ),
        monitor,
    };

    let raw_anim = raw.animation.unwrap_or_default();
    let kind = raw_anim
        .kind
        .as_deref()
        .map(|v| parse_animation(v, &mut warnings))
        .unwrap_or(defaults.animation.kind);
    let animation_duration = match raw_anim.duration_ms {
        None => defaults.animation.duration_ms,
        Some(v) if v < 0 => {
            warnings.push("animation.duration_ms is negative; using default".to_owned());
            defaults.animation.duration_ms
        }
        Some(v) => (v as u64).min(5000),
    };
    let animation = Animation {
        kind,
        duration_ms: animation_duration,
    };

    let raw_timer = raw.timer.unwrap_or_default();
    let timer_ms = match raw_timer.duration_ms {
        None => defaults.timer.duration_ms,
        Some(v) if v <= 0 => {
            warnings.push("timer.duration_ms must be positive; using default".to_owned());
            defaults.timer.duration_ms
        }
        Some(v) => (v as u64).min(60000),
    };

    let raw_level = raw.level.unwrap_or_default();
    let level = resolve_level(
        raw_level,
        &Config::default(),
        global_accent,
        icon.size,
        home,
        &mut warnings,
    );

    let material = raw
        .material
        .as_deref()
        .map(|v| parse_material(v, &mut warnings))
        .unwrap_or(defaults.material);

    (
        Config {
            colors,
            typography,
            icon,
            geometry,
            position,
            animation,
            timer: Timer {
                duration_ms: timer_ms,
            },
            level,
            material,
        },
        warnings,
    )
}

/// Resolve the optional `level:` block. The slider fill defaults to the
/// session-wide accent (`config.ui.accent`) exactly like the keyboard OSD's
/// `colors.primary`, so an unchanged config inherits the global accent.
#[allow(clippy::too_many_arguments)]
fn resolve_level(
    raw: RawLevel,
    defaults: &Config,
    global_accent: Option<Color>,
    default_icon_size: i32,
    _home: &Path,
    warnings: &mut Vec<String>,
) -> LevelConfig {
    let d = &defaults.level;
    let width = int_in_range(raw.width, d.width, 80, 2048, "level.width", warnings);
    let height = int_in_range(raw.height, d.height, 80, 2048, "level.height", warnings);
    let max_padding = ((width.min(height) - 8).max(0)) / 2;
    let padding = int_in_range(
        raw.padding,
        d.padding.min(max_padding),
        0,
        max_padding,
        "level.padding",
        warnings,
    );
    let radius = int_in_range(
        raw.radius,
        d.radius.min(height / 2),
        0,
        height / 2,
        "level.radius",
        warnings,
    );
    let icon_container_size = int_in_range(
        raw.icon_container_size,
        d.icon_container_size.min(height - 2 * padding),
        8,
        (height - 2 * padding).max(8),
        "level.icon_container_size",
        warnings,
    );
    let icon_size = int_in_range(
        raw.icon_size,
        default_icon_size.min(icon_container_size),
        4,
        icon_container_size,
        "level.icon_size",
        warnings,
    );

    let raw_slider = raw.slider.unwrap_or_default();
    let ds = &d.slider;
    // Fill inherits the global accent when left at the built-in default, just
    // like colors.primary; track inherits the border token via its default.
    let fill = color_with_global(
        raw_slider.fill.as_deref(),
        global_accent,
        ds.fill,
        "level.slider.fill",
        warnings,
    );
    let slider = LevelSlider {
        width: int_in_range(
            raw_slider.width,
            ds.width,
            4,
            width,
            "level.slider.width",
            warnings,
        ),
        height: int_in_range(
            raw_slider.height,
            ds.height,
            1,
            height,
            "level.slider.height",
            warnings,
        ),
        radius: int_in_range(
            raw_slider.radius,
            ds.radius,
            0,
            ds.height,
            "level.slider.radius",
            warnings,
        ),
        gap: int_in_range(
            raw_slider.gap,
            ds.gap,
            0,
            height,
            "level.slider.gap",
            warnings,
        ),
        track: color_with_global(
            raw_slider.track.as_deref(),
            None,
            ds.track,
            "level.slider.track",
            warnings,
        ),
        fill,
    };

    let raw_text = raw.text.unwrap_or_default();
    let dt = &d.text;
    let text = LevelText {
        size: float_in_range(
            raw_text.size,
            dt.size,
            6.0,
            512.0,
            "level.text.size",
            warnings,
        ),
        weight: weight(
            raw_text.weight.as_deref(),
            dt.weight,
            "level.text.weight",
            warnings,
        ),
        gap: int_in_range(raw_text.gap, dt.gap, 0, height, "level.text.gap", warnings),
    };

    let raw_bright = raw.brightness.unwrap_or_default();
    let warm = optional_color(
        raw_bright.warm.as_deref(),
        "level.brightness.warm",
        warnings,
    )
    .unwrap_or(d.brightness.warm);

    LevelConfig {
        width,
        height,
        padding,
        radius,
        icon_container_size,
        icon_size,
        slider,
        text,
        brightness: LevelColors { warm },
        volume_show_mute_mark: raw.volume_show_mute_mark.unwrap_or(d.volume_show_mute_mark),
    }
}

/// Parses one `config.ui` colour token.
///
/// Empty tokens mean "unset". An invalid token is reported and ignored so a
/// bad daemon value can never prevent the OSD from rendering.
fn sessiond_color(raw: Option<&str>, field: &str, warnings: &mut Vec<String>) -> Option<Color> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("transparent") {
        return Some(Color::TRANSPARENT);
    }
    match Color::parse(value) {
        Ok(color) => Some(color),
        Err(err) => {
            warnings.push(format!("sessiond {field}: {err}; ignoring"));
            None
        }
    }
}

/// Resolves one colour field against the YAML layer and session-wide tokens.
///
/// Precedence is: a distinct YAML value, then the `config.ui` token, then the
/// built-in default. A YAML value equal to the built-in default is treated as
/// "unset" because the shipped example file spells out those defaults; this is
/// the same rule the launcher and topbar use, and it lets session-wide tokens
/// reach an unchanged local file.
fn color_with_global(
    raw: Option<&str>,
    global: Option<Color>,
    default: Color,
    field: &str,
    warnings: &mut Vec<String>,
) -> Color {
    let Some(value) = raw else {
        return global.unwrap_or(default);
    };
    let value = value.trim();
    if value.is_empty() {
        return global.unwrap_or(default);
    }
    let explicit =
        if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("transparent") {
            Color::TRANSPARENT
        } else {
            match Color::parse(value) {
                Ok(color) => color,
                Err(err) => {
                    let fallback = global.unwrap_or(default);
                    warnings.push(format!("{field}: {err}; using {fallback:?}"));
                    return fallback;
                }
            }
        };
    if explicit == default {
        global.unwrap_or(default)
    } else {
        explicit
    }
}

fn optional_color(raw: Option<&str>, field: &str, warnings: &mut Vec<String>) -> Option<Color> {
    let value = raw?.trim();
    if value.is_empty()
        || value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("transparent")
    {
        return None;
    }
    match Color::parse(value) {
        Ok(color) if !color.is_transparent() => Some(color),
        Ok(_) => None,
        Err(err) => {
            warnings.push(format!("{field}: {err}; shadow disabled"));
            None
        }
    }
}

fn int_in_range(
    raw: Option<i64>,
    default: i32,
    min: i32,
    max: i32,
    field: &str,
    warnings: &mut Vec<String>,
) -> i32 {
    let Some(value) = raw else {
        return default;
    };
    if value < i64::from(min) || value > i64::from(max) {
        warnings.push(format!(
            "{field}: {value} out of range [{min}, {max}]; clamping"
        ));
        value.clamp(i64::from(min), i64::from(max)) as i32
    } else {
        value as i32
    }
}

fn float_in_range(
    raw: Option<f64>,
    default: f64,
    min: f64,
    max: f64,
    field: &str,
    warnings: &mut Vec<String>,
) -> f64 {
    let Some(value) = raw else {
        return default;
    };
    if !value.is_finite() || value < min || value > max {
        warnings.push(format!(
            "{field}: {value} out of range [{min}, {max}]; clamping"
        ));
        if value.is_finite() {
            value.clamp(min, max)
        } else {
            default
        }
    } else {
        value
    }
}

fn weight(raw: Option<&str>, default: i32, field: &str, warnings: &mut Vec<String>) -> i32 {
    let Some(value) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return default;
    };
    let lowered = value.to_ascii_lowercase().replace(['_', ' '], "-");
    let named = match lowered.as_str() {
        "thin" | "hairline" => Some(100),
        "ultralight" | "extra-light" | "ultra-light" => Some(200),
        "light" => Some(300),
        "semilight" | "semi-light" | "demilight" => Some(350),
        "book" => Some(380),
        "normal" | "regular" => Some(400),
        "medium" => Some(500),
        "semibold" | "semi-bold" | "demibold" => Some(600),
        "bold" => Some(700),
        "ultrabold" | "extra-bold" | "ultra-bold" => Some(800),
        "heavy" | "black" => Some(900),
        "ultraheavy" | "ultra-heavy" => Some(1000),
        _ => None,
    };
    if let Some(weight) = named {
        return weight;
    }
    match value.parse::<i32>() {
        Ok(weight) if (1..=1000).contains(&weight) => weight,
        _ => {
            warnings.push(format!(
                "{field}: `{value}` is not a valid weight; using {default}"
            ));
            default
        }
    }
}

fn parse_horizontal(value: &str, warnings: &mut Vec<String>) -> Horizontal {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" => Horizontal::Left,
        "center" | "centre" => Horizontal::Center,
        "right" => Horizontal::Right,
        other => {
            warnings.push(format!(
                "position.horizontal: `{other}` is invalid; using center"
            ));
            Horizontal::Center
        }
    }
}

fn parse_vertical(value: &str, warnings: &mut Vec<String>) -> Vertical {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => Vertical::Top,
        "center" | "centre" | "middle" => Vertical::Center,
        "bottom" => Vertical::Bottom,
        other => {
            warnings.push(format!(
                "position.vertical: `{other}` is invalid; using top"
            ));
            Vertical::Top
        }
    }
}

fn parse_animation(value: &str, warnings: &mut Vec<String>) -> AnimationKind {
    match value.trim().to_ascii_lowercase().as_str() {
        "fade" => AnimationKind::Fade,
        "slide" => AnimationKind::Slide,
        "none" | "disabled" | "off" => AnimationKind::None,
        other => {
            warnings.push(format!("animation.kind: `{other}` is invalid; using fade"));
            AnimationKind::Fade
        }
    }
}

fn parse_material(value: &str, warnings: &mut Vec<String>) -> Material {
    match value.trim().to_ascii_lowercase().as_str() {
        "blur" => Material::Blur,
        "transparent" => Material::Transparent,
        "solid" => Material::Solid,
        "glass" => Material::Glass,
        other => {
            warnings.push(format!("material: `{other}` is invalid; using solid"));
            Material::Solid
        }
    }
}

/// Expand a leading `~` or `~/` against the supplied home directory.
pub fn expand_path(path: &str, home: &Path) -> PathBuf {
    let path = path.trim();
    if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/test")
    }

    fn parse(text: &str) -> (Config, Vec<String>) {
        parse_str(text, &home())
    }

    fn parse_with_tokens(text: &str, ui: &UiTokens) -> (Config, Vec<String>) {
        parse_text(text, |raw| resolve(raw, &home(), ui))
    }

    fn tokens() -> UiTokens {
        UiTokens {
            accent: Some("#8BC7A0".to_owned()),
            foreground: Some("#E8E8E8".to_owned()),
            muted: Some("#B0B0B0".to_owned()),
            background: Some("#101010".to_owned()),
            border: Some("#333333".to_owned()),
        }
    }

    #[test]
    fn sessiond_tokens_apply_to_an_absent_config() {
        let (cfg, warnings) = parse_with_tokens("{}", &tokens());
        assert_eq!(cfg.colors.primary, Color::parse("#8BC7A0").unwrap());
        assert_eq!(cfg.colors.foreground, Color::parse("#E8E8E8").unwrap());
        assert_eq!(cfg.colors.secondary, Color::parse("#B0B0B0").unwrap());
        assert_eq!(cfg.colors.background, Color::parse("#101010").unwrap());
        assert_eq!(cfg.colors.border, Color::parse("#333333").unwrap());
        assert!(warnings.is_empty());
    }

    #[test]
    fn yaml_default_values_inherit_sessiond_tokens() {
        // The shipped example spells out the built-in defaults. Those values
        // must not mask the session-wide token.
        let text = "colors:\n  primary: \"#89B4FA\"\n  foreground: \"#E6E8EF\"\n";
        let (cfg, warnings) = parse_with_tokens(text, &tokens());
        assert_eq!(cfg.colors.primary, Color::parse("#8BC7A0").unwrap());
        assert_eq!(cfg.colors.foreground, Color::parse("#E8E8E8").unwrap());
        assert!(warnings.is_empty());
    }

    #[test]
    fn distinct_yaml_colours_override_sessiond_tokens() {
        let text = "colors:\n  primary: \"#FF9900\"\n  border: \"none\"\n";
        let (cfg, warnings) = parse_with_tokens(text, &tokens());
        assert_eq!(cfg.colors.primary, Color::parse("#FF9900").unwrap());
        assert!(cfg.colors.border.is_transparent());
        assert!(warnings.is_empty());
    }

    #[test]
    fn unset_and_invalid_sessiond_tokens_fall_back() {
        let ui = UiTokens {
            accent: Some(String::new()),
            foreground: Some("not-a-colour".to_owned()),
            ..UiTokens::default()
        };
        let (cfg, warnings) = parse_with_tokens("{}", &ui);
        assert_eq!(cfg.colors.primary, Config::default().colors.primary);
        assert_eq!(cfg.colors.foreground, Config::default().colors.foreground);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("config.ui.foreground"));
    }

    #[test]
    fn a_local_ui_block_is_not_a_token_source() {
        // Global tokens travel only through sessiond. A leftover `ui:` block
        // in the OSD file must be ignored entirely.
        let text = "ui:\n  accent: \"#123456\"\n  foreground: \"#654321\"\n";
        let (cfg, warnings) = parse(text);
        assert_eq!(cfg.colors.primary, Config::default().colors.primary);
        assert_eq!(cfg.colors.foreground, Config::default().colors.foreground);
        assert!(warnings.is_empty());

        let (cfg, _) = parse_with_tokens(text, &tokens());
        assert_eq!(cfg.colors.primary, Color::parse("#8BC7A0").unwrap());
        assert_eq!(cfg.colors.foreground, Color::parse("#E8E8E8").unwrap());
    }

    #[test]
    fn sessiond_tokens_survive_a_malformed_yaml_file() {
        let (cfg, warnings) = parse_with_tokens("colors: [not a map", &tokens());
        assert_eq!(cfg.colors.primary, Color::parse("#8BC7A0").unwrap());
        assert!(warnings[0].contains("invalid YAML"));
    }

    #[test]
    fn snapshot_overlay_covers_every_declared_field() {
        let snapshot = Snapshot {
            material: Some("glass".to_owned()),
            colors_background: Some("#101112".to_owned()),
            colors_foreground: Some("#E0E0E0".to_owned()),
            colors_primary: Some("#112233".to_owned()),
            colors_secondary: Some("#445566".to_owned()),
            colors_border: Some("#778899".to_owned()),
            colors_shadow: Some("#00000080".to_owned()),
            typography_family: Some("Inter".to_owned()),
            typography_acronym_size: Some(40.0),
            typography_full_name_size: Some(18.0),
            typography_acronym_weight: Some(800),
            typography_full_name_weight: Some(500),
            icon_size: Some(64),
            icon_path: Some("/tmp/icon.svg".to_owned()),
            icon_theme: Some("custom".to_owned()),
            icon_theme_path: Some("/tmp/icons".to_owned()),
            geometry_width: Some(360),
            geometry_height: Some(120),
            geometry_padding: Some(8),
            geometry_radius: Some(20),
            geometry_icon_container_size: Some(72),
            geometry_icon_size: Some(40),
            geometry_spacing: Some(6),
            position_horizontal: Some("left".to_owned()),
            position_vertical: Some("bottom".to_owned()),
            position_x: Some(12),
            position_y: Some(24),
            position_monitor: Some("DP-1".to_owned()),
            animation_kind: Some("slide".to_owned()),
            animation_duration_ms: Some(260),
            timer_duration_ms: Some(1500),
            level_width: Some(320),
            level_height: Some(260),
            level_padding: Some(12),
            level_radius: Some(24),
            level_icon_container_size: Some(140),
            level_icon_size: Some(48),
            level_slider_width: Some(180),
            level_slider_height: Some(10),
            level_slider_radius: Some(5),
            level_slider_gap: Some(4),
            level_slider_track: Some("#222222".to_owned()),
            level_slider_fill: Some("#333333".to_owned()),
            level_text_size: Some(20.0),
            level_text_weight: Some(700),
            level_text_gap: Some(8),
            level_brightness_warm: Some("#FFAA00".to_owned()),
            level_volume_show_mute_mark: Some(false),
            ..Snapshot::default()
        };

        let (cfg, warnings) = parse_str_with_snapshot("{}", &home(), &snapshot);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        assert_eq!(cfg.material, Material::Glass);
        assert_eq!(cfg.colors.background, Color::parse("#101112").unwrap());
        assert_eq!(cfg.colors.foreground, Color::parse("#E0E0E0").unwrap());
        assert_eq!(cfg.colors.primary, Color::parse("#112233").unwrap());
        assert_eq!(cfg.colors.secondary, Color::parse("#445566").unwrap());
        assert_eq!(cfg.colors.border, Color::parse("#778899").unwrap());
        assert_eq!(cfg.colors.shadow, Some(Color::parse("#00000080").unwrap()));

        assert_eq!(cfg.typography.family, "Inter");
        assert_eq!(cfg.typography.acronym_size, 40.0);
        assert_eq!(cfg.typography.full_name_size, 18.0);
        assert_eq!(cfg.typography.acronym_weight, 800);
        assert_eq!(cfg.typography.full_name_weight, 500);

        assert_eq!(cfg.icon.size, 64);
        assert_eq!(cfg.icon.path.as_deref(), Some(Path::new("/tmp/icon.svg")));
        assert_eq!(cfg.icon.theme.as_deref(), Some("custom"));
        assert_eq!(
            cfg.icon.theme_path.as_deref(),
            Some(Path::new("/tmp/icons"))
        );

        assert_eq!(cfg.geometry.width, 360);
        assert_eq!(cfg.geometry.height, 120);
        assert_eq!(cfg.geometry.padding, 8);
        assert_eq!(cfg.geometry.radius, 20);
        assert_eq!(cfg.geometry.icon_container_size, 72);
        assert_eq!(cfg.geometry.icon_size, 40);
        assert_eq!(cfg.geometry.spacing, 6);

        assert_eq!(cfg.position.horizontal, Horizontal::Left);
        assert_eq!(cfg.position.vertical, Vertical::Bottom);
        assert_eq!(cfg.position.x, 12);
        assert_eq!(cfg.position.y, 24);
        assert_eq!(cfg.position.monitor, Monitor::Named("DP-1".to_owned()));

        assert_eq!(cfg.animation.kind, AnimationKind::Slide);
        assert_eq!(cfg.animation.duration_ms, 260);
        assert_eq!(cfg.timer.duration_ms, 1500);

        assert_eq!(cfg.level.width, 320);
        assert_eq!(cfg.level.height, 260);
        assert_eq!(cfg.level.padding, 12);
        assert_eq!(cfg.level.radius, 24);
        assert_eq!(cfg.level.icon_container_size, 140);
        assert_eq!(cfg.level.icon_size, 48);
        assert_eq!(cfg.level.slider.width, 180);
        assert_eq!(cfg.level.slider.height, 10);
        assert_eq!(cfg.level.slider.radius, 5);
        assert_eq!(cfg.level.slider.gap, 4);
        assert_eq!(cfg.level.slider.track, Color::parse("#222222").unwrap());
        assert_eq!(cfg.level.slider.fill, Color::parse("#333333").unwrap());
        assert_eq!(cfg.level.text.size, 20.0);
        assert_eq!(cfg.level.text.weight, 700);
        assert_eq!(cfg.level.text.gap, 8);
        assert_eq!(cfg.level.brightness.warm, Color::parse("#FFAA00").unwrap());
        assert!(!cfg.level.volume_show_mute_mark);
    }

    #[test]
    fn snapshot_non_default_values_override_yaml() {
        let snapshot = Snapshot {
            geometry_width: Some(320),
            ..Snapshot::default()
        };
        let (cfg, warnings) =
            parse_str_with_snapshot("geometry:\n  width: 420\n", &home(), &snapshot);
        assert!(warnings.is_empty());
        assert_eq!(cfg.geometry.width, 320);
    }

    #[test]
    fn snapshot_defaults_leave_yaml_values_effective() {
        let snapshot = Snapshot {
            geometry_width: Some(300),
            material: Some("solid".to_owned()),
            ..Snapshot::default()
        };
        let (cfg, warnings) = parse_str_with_snapshot(
            "geometry:\n  width: 420\nmaterial: glass\n",
            &home(),
            &snapshot,
        );
        assert!(warnings.is_empty());
        assert_eq!(cfg.geometry.width, 420);
        assert_eq!(cfg.material, Material::Glass);
    }

    #[test]
    fn default_snapshot_icon_paths_leave_yaml_values_effective() {
        // The schema publishes empty strings for the icon fields. Those are
        // defaults, not overrides, and must not clobber a YAML icon block.
        let snapshot = Snapshot {
            icon_path: Some(String::new()),
            icon_theme: Some(String::new()),
            icon_theme_path: Some(String::new()),
            icon_size: Some(42),
            ..Snapshot::default()
        };
        let (cfg, warnings) = parse_str_with_snapshot(
            "icon:\n  size: 64\n  path: /tmp/yaml.svg\n  theme: yaml-theme\n  theme_path: /tmp/yaml-icons\n",
            &home(),
            &snapshot,
        );
        assert!(warnings.is_empty());
        assert_eq!(cfg.icon.size, 64);
        assert_eq!(cfg.icon.path.as_deref(), Some(Path::new("/tmp/yaml.svg")));
        assert_eq!(cfg.icon.theme.as_deref(), Some("yaml-theme"));
        assert_eq!(
            cfg.icon.theme_path.as_deref(),
            Some(Path::new("/tmp/yaml-icons"))
        );
    }

    #[test]
    fn invalid_snapshot_values_warn_and_fall_back() {
        let snapshot = Snapshot {
            colors_background: Some("not-a-colour".to_owned()),
            position_vertical: Some("upside-down".to_owned()),
            ..Snapshot::default()
        };
        let (cfg, warnings) = parse_str_with_snapshot("{}", &home(), &snapshot);
        assert_eq!(cfg.colors.background, Config::default().colors.background);
        assert_eq!(cfg.position.vertical, Config::default().position.vertical);
        assert!(warnings.iter().any(|w| w.contains("colors.background")));
        assert!(warnings.iter().any(|w| w.contains("position.vertical")));
    }

    #[test]
    fn snapshot_ui_token_wins_when_osd_colour_is_the_default() {
        let snapshot = Snapshot {
            ui_accent: Some("#8BC7A0".to_owned()),
            colors_primary: Some("#89B4FA".to_owned()),
            ..Snapshot::default()
        };
        let (cfg, warnings) = parse_str_with_snapshot("{}", &home(), &snapshot);
        assert!(warnings.is_empty());
        assert_eq!(cfg.colors.primary, Color::parse("#8BC7A0").unwrap());
    }

    #[test]
    fn defaults_are_sensible() {
        let cfg = Config::default();
        assert_eq!(cfg.geometry.width, 300);
        assert_eq!(cfg.geometry.height, 90);
        assert_eq!(cfg.animation.kind, AnimationKind::Fade);
        assert_eq!(cfg.animation.duration_ms, 180);
        assert_eq!(cfg.timer.duration_ms, 1200);
        assert_eq!(cfg.position.vertical, Vertical::Top);
        assert_eq!(cfg.position.horizontal, Horizontal::Center);
        assert!(cfg.icon.path.is_none());
        assert!(cfg.icon.theme.is_none());
        assert!(cfg.icon.theme_path.is_none());
        assert!(cfg.colors.shadow.is_none());
    }

    #[test]
    fn loads_dip_theme_configuration() {
        let (cfg, warnings) = parse(
            r##"
icon:
  theme: "theos-default"
  theme_path: "~/icons/theos-default"
"##,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.icon.theme.as_deref(), Some("theos-default"));
        assert_eq!(
            cfg.icon.theme_path,
            Some(PathBuf::from("/home/test/icons/theos-default"))
        );
    }

    #[test]
    fn empty_or_none_theme_values_are_disabled_fields() {
        for yaml in [
            "icon:\n  theme: \"\"\n  theme_path: \"\"\n",
            "icon:\n  theme: none\n  theme_path: none\n",
            "icon:\n  theme: \"  \"\n  theme_path: \"  \"\n",
        ] {
            let (cfg, warnings) = parse(yaml);
            assert!(warnings.is_empty(), "{warnings:?}");
            assert!(cfg.icon.theme.is_none(), "{yaml:?}");
            assert!(cfg.icon.theme_path.is_none(), "{yaml:?}");
        }
    }

    #[test]
    fn theme_configuration_preserves_the_existing_icon_path() {
        let (cfg, warnings) = parse(
            r##"
icon:
  path: "~/custom.svg"
  theme: "custom"
  theme_path: "/tmp/custom"
"##,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.icon.path, Some(PathBuf::from("/home/test/custom.svg")));
        assert_eq!(cfg.icon.theme.as_deref(), Some("custom"));
        assert_eq!(cfg.icon.theme_path, Some(PathBuf::from("/tmp/custom")));
    }

    #[test]
    fn empty_yaml_uses_defaults() {
        let (cfg, warnings) = parse("{}");
        assert_eq!(cfg, Config::default());
        assert!(warnings.is_empty());
    }

    #[test]
    fn loads_all_fields() {
        let (cfg, warnings) = parse(
            r##"
colors:
  background: "#101010"
  foreground: "#F0F0F0"
  primary: "#FF8800"
  secondary: "#CCCCCC"
  border: "#333333"
  shadow: "#00000066"
typography:
  family: "Noto Sans"
  acronym_size: 32
  full_name_size: 13
  acronym_weight: 800
  full_name_weight: light
icon:
  path: "~/.config/osd/kb.png"
geometry:
  width: 320
  height: 96
  padding: 12
  radius: 20
  icon_container_size: 60
  icon_size: 34
  spacing: 10
position:
  horizontal: right
  vertical: bottom
  x: 8
  y: 12
  monitor: "eDP-1"
animation:
  type: slide
  duration_ms: 250
timer:
  duration_ms: 2000
"##,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.colors.background, Color::parse("#101010").unwrap());
        assert_eq!(cfg.colors.shadow, Color::parse("#00000066").ok());
        assert_eq!(cfg.typography.family, "Noto Sans");
        assert_eq!(cfg.typography.acronym_weight, 800);
        assert_eq!(cfg.typography.full_name_weight, 300);
        assert_eq!(
            cfg.icon.path,
            Some(PathBuf::from("/home/test/.config/osd/kb.png"))
        );
        assert_eq!(cfg.geometry.radius, 20);
        assert_eq!(cfg.position.horizontal, Horizontal::Right);
        assert_eq!(cfg.position.vertical, Vertical::Bottom);
        assert_eq!(cfg.position.monitor, Monitor::Named("eDP-1".into()));
        assert_eq!(cfg.animation.kind, AnimationKind::Slide);
        assert_eq!(cfg.animation.duration_ms, 250);
        assert_eq!(cfg.timer.duration_ms, 2000);
    }

    #[test]
    fn anchor_is_accepted_as_vertical_fallback() {
        let (cfg, _) = parse("position:\n  anchor: bottom\n  horizontal: left\n");
        assert_eq!(cfg.position.vertical, Vertical::Bottom);
        assert_eq!(cfg.position.horizontal, Horizontal::Left);
    }

    #[test]
    fn invalid_colors_fall_back_individually() {
        let (cfg, warnings) =
            parse("colors:\n  background: \"oops\"\n  foreground: \"#fff\"\n  border: \"none\"\n");
        assert_eq!(cfg.colors.background, Config::default().colors.background);
        assert_eq!(cfg.colors.foreground, Color::parse("#ffffff").unwrap());
        assert!(cfg.colors.border.is_transparent());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("colors.background"));
    }

    #[test]
    fn invalid_animation_falls_back_to_fade() {
        let (cfg, warnings) = parse("animation:\n  type: sparkle\n");
        assert_eq!(cfg.animation.kind, AnimationKind::Fade);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn every_material_variant_parses() {
        for (text, expected) in [
            ("solid", Material::Solid),
            ("transparent", Material::Transparent),
            ("blur", Material::Blur),
            ("glass", Material::Glass),
        ] {
            let (cfg, warnings) = parse(&format!("material: {text}\n"));
            assert!(warnings.is_empty(), "{text}: {warnings:?}");
            assert_eq!(cfg.material, expected, "{text}");
        }
    }

    #[test]
    fn unknown_material_warns_and_falls_back_to_solid() {
        let (cfg, warnings) = parse("material: frosted\n");
        assert_eq!(cfg.material, Material::Solid);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("material"));
    }

    #[test]
    fn invalid_position_falls_back() {
        let (cfg, warnings) = parse("position:\n  horizontal: sideways\n  vertical: upwards\n");
        assert_eq!(cfg.position.horizontal, Horizontal::Center);
        assert_eq!(cfg.position.vertical, Vertical::Top);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn invalid_timer_values_fall_back_or_clamp() {
        let (cfg, warnings) = parse("timer:\n  duration_ms: 0\n");
        assert_eq!(cfg.timer.duration_ms, 1200);
        assert_eq!(warnings.len(), 1);

        let (cfg, warnings) = parse("timer:\n  duration_ms: -5\n");
        assert_eq!(cfg.timer.duration_ms, 1200);
        assert_eq!(warnings.len(), 1);

        let (cfg, warnings) = parse("timer:\n  duration_ms: 999999\n");
        assert_eq!(cfg.timer.duration_ms, 60000);
        assert_eq!(warnings.len(), 0);
    }

    #[test]
    fn invalid_weights_fall_back() {
        let (cfg, warnings) = parse("typography:\n  acronym_weight: chunky\n");
        assert_eq!(cfg.typography.acronym_weight, 700);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn geometry_is_clamped_consistently() {
        let (cfg, warnings) = parse(
            "geometry:\n  width: 20\n  height: 20\n  padding: 100\n  icon_container_size: 1000\n  icon_size: 2000\n  spacing: 9999\n",
        );
        assert_eq!(cfg.geometry.width, 80);
        assert_eq!(cfg.geometry.height, 40);
        assert_eq!(cfg.geometry.padding, 16);
        assert!(cfg.geometry.icon_container_size <= cfg.geometry.height - 2 * cfg.geometry.padding);
        assert!(cfg.geometry.icon_size <= cfg.geometry.icon_container_size);
        assert_eq!(cfg.geometry.spacing, 40);
        assert!(!warnings.is_empty());
    }

    #[test]
    fn malformed_yaml_falls_back_to_defaults() {
        let (cfg, warnings) = parse("colors: [this is not a map");
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("invalid YAML"));
    }

    #[test]
    fn wrong_scalar_type_falls_back_to_defaults() {
        let (cfg, warnings) = parse("geometry:\n  width: wide\n");
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn shadow_none_disables_shadow() {
        let (cfg, warnings) = parse("colors:\n  shadow: none\n");
        assert!(cfg.colors.shadow.is_none());
        assert!(warnings.is_empty());
    }

    #[test]
    fn monitor_defaults_to_focused() {
        let (cfg, _) = parse("position:\n  monitor: focused\n");
        assert_eq!(cfg.position.monitor, Monitor::Focused);
        let (cfg, _) = parse("position:\n  monitor: \"\"\n");
        assert_eq!(cfg.position.monitor, Monitor::Focused);
    }

    #[test]
    fn expands_home_paths() {
        assert_eq!(
            expand_path("~/x.png", &home()),
            PathBuf::from("/home/test/x.png")
        );
        assert_eq!(expand_path("~", &home()), PathBuf::from("/home/test"));
        assert_eq!(
            expand_path("/abs/x.png", &home()),
            PathBuf::from("/abs/x.png")
        );
        assert_eq!(
            expand_path("relative.png", &home()),
            PathBuf::from("relative.png")
        );
    }

    #[test]
    fn colour_mix_interpolates_and_clamps() {
        let black = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let white = Color {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        assert_eq!(black.mix(white, 0.0), black);
        assert_eq!(black.mix(white, 1.0), white);
        assert_eq!(black.mix(white, -2.0), black);
        assert_eq!(black.mix(white, 2.0), white);
        assert_eq!(
            black.mix(white, 0.5),
            Color {
                r: 128,
                g: 128,
                b: 128,
                a: 255
            }
        );
    }

    #[test]
    fn colour_to_hex_formats_opaque_and_translucent() {
        assert_eq!(
            Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255
            }
            .to_hex(),
            "#010203"
        );
        assert_eq!(
            Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 0x44
            }
            .to_hex(),
            "#11223344"
        );
    }

    #[test]
    fn parses_all_colour_formats() {
        assert_eq!(
            Color::parse("#abc").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xff
            }
        );
        assert_eq!(
            Color::parse("#abcd").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xdd
            }
        );
        assert_eq!(
            Color::parse("#11223344").unwrap(),
            Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 0x44
            }
        );
        assert!(Color::parse("112233").is_err());
        assert!(Color::parse("#12345").is_err());
        assert!(Color::parse("#gggggg").is_err());
        assert!(Color::parse("#１２３").is_err());
    }

    #[test]
    fn missing_file_returns_defaults_without_warning() {
        let dir = std::env::temp_dir().join(format!("osd-config-test-{}", std::process::id()));
        let path = dir.join("does-not-exist.yaml");
        let (cfg, warnings) = load_with_ui(&path, &home(), &UiTokens::default());
        assert_eq!(cfg, Config::default());
        assert!(warnings.is_empty());
    }

    #[test]
    fn level_defaults_match_builtin() {
        let (cfg, warnings) = parse("{}");
        assert_eq!(cfg.level, Config::default().level);
        assert!(warnings.is_empty());
    }

    #[test]
    fn level_slider_fill_inherits_sessiond_accent() {
        // An absent level block uses the global accent for the slider fill,
        // exactly like colors.primary.
        let (cfg, warnings) = parse_with_tokens("{}", &tokens());
        assert_eq!(cfg.level.slider.fill, Color::parse("#8BC7A0").unwrap());
        assert!(warnings.is_empty());
    }

    #[test]
    fn level_distinct_fill_overrides_accent() {
        let (cfg, warnings) =
            parse_with_tokens("level:\n  slider:\n    fill: \"#FF9900\"\n", &tokens());
        assert_eq!(cfg.level.slider.fill, Color::parse("#FF9900").unwrap());
        assert!(warnings.is_empty());
    }

    #[test]
    fn icon_size_sets_the_level_icon_default() {
        let (cfg, warnings) = parse("icon:\n  size: 24\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.icon.size, 24);
        assert_eq!(cfg.level.icon_size, 24);
    }

    #[test]
    fn level_icon_size_overrides_global_icon_size() {
        let (cfg, warnings) = parse("icon:\n  size: 24\nlevel:\n  icon_size: 32\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.icon.size, 24);
        assert_eq!(cfg.level.icon_size, 32);
    }

    #[test]
    fn global_icon_size_is_clamped() {
        let (cfg, warnings) = parse("icon:\n  size: 9999\n");
        assert!(!warnings.is_empty());
        assert_eq!(cfg.icon.size, 512);
        assert_eq!(cfg.level.icon_size, cfg.level.icon_container_size.min(512));
    }

    #[test]
    fn loads_full_level_block() {
        let (cfg, warnings) = parse(
            r##"
level:
  width: 200
  height: 200
  padding: 18
  radius: 24
  icon_container_size: 110
  icon_size: 80
  slider:
    width: 140
    height: 8
    radius: 4
    gap: 14
    track: "#222222"
    fill: "#00FF00"
  text:
    size: 18
    weight: 700
    gap: 12
  brightness:
    warm: "#FFAA00"
  volume_show_mute_mark: false
"##,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.level.width, 200);
        assert_eq!(cfg.level.height, 200);
        assert_eq!(cfg.level.radius, 24);
        assert_eq!(cfg.level.slider.width, 140);
        assert_eq!(cfg.level.slider.height, 8);
        assert_eq!(cfg.level.slider.fill, Color::parse("#00FF00").unwrap());
        assert_eq!(cfg.level.slider.track, Color::parse("#222222").unwrap());
        assert_eq!(cfg.level.text.size, 18.0);
        assert_eq!(cfg.level.text.weight, 700);
        assert_eq!(cfg.level.brightness.warm, Color::parse("#FFAA00").unwrap());
        assert!(!cfg.level.volume_show_mute_mark);
    }

    #[test]
    fn shipped_example_config_parses() {
        // The documented example must always load without warnings.
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("config.example.yaml");
        let (cfg, warnings) = load_with_ui(&path, &home(), &UiTokens::default());
        assert!(warnings.is_empty(), "example warnings: {warnings:?}");
        // Sanity: the level block is present and within bounds.
        assert!(cfg.level.icon_size <= cfg.level.icon_container_size);
        assert_eq!(cfg.level.slider.fill, Config::default().level.slider.fill);
    }

    #[test]
    fn level_geometry_is_clamped() {
        let (cfg, warnings) = parse(
            "level:\n  width: 10\n  height: 10\n  padding: 999\n  icon_container_size: 5000\n  icon_size: 9000\n",
        );
        assert_eq!(cfg.level.width, 80);
        assert_eq!(cfg.level.height, 80);
        assert!(cfg.level.icon_size <= cfg.level.icon_container_size);
        assert!(cfg.level.icon_container_size <= cfg.level.height - 2 * cfg.level.padding);
        assert!(!warnings.is_empty());
    }
}
