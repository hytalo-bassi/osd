//! Complete OSD configuration loading from `theos-sessiond` snapshot.
//!
//! This module loads the full OSD configuration from the sessiond snapshot file
//! at `$XDG_RUNTIME_DIR/sessiond/snapshot-config.json`. All configuration fields
//! are supported.
//!
//! **Configuration Priority:**
//! 1. `config.ui.*` — System-wide UI tokens (HIGHEST - for cross-component consistency)
//! 2. `config.osd.*` — OSD-specific configuration
//! 3. User YAML file (`~/.config/osd/config.yaml`)
//! 4. Built-in defaults
//!
//! Snapshot keys follow the pattern:
//! - `config.ui.accent` → System-wide accent color (highest priority)
//! - `config.osd.colors.primary` → OSD-specific primary color
//! - `config.osd.level.slider_height` → OSD-specific slider height
//! - `config.osd.material` → OSD material type
//!
//! Reads directly without D-Bus or zbus. If the file is missing or unreadable,
//! the caller falls back to YAML config and then built-in defaults.

use std::env;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

/// Complete OSD configuration snapshot extracted from sessiond.
///
/// All fields are optional. Present values override YAML config; absent values
/// fall back to YAML or defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    // Material
    pub material: Option<String>,

    // Colors
    pub colors_background: Option<String>,
    pub colors_foreground: Option<String>,
    pub colors_primary: Option<String>,
    pub colors_secondary: Option<String>,
    pub colors_border: Option<String>,
    pub colors_shadow: Option<String>,

    // Typography
    pub typography_family: Option<String>,
    pub typography_acronym_size: Option<f64>,
    pub typography_full_name_size: Option<f64>,
    pub typography_acronym_weight: Option<i32>,
    pub typography_full_name_weight: Option<i32>,

    // Icon
    pub icon_size: Option<i32>,
    pub icon_path: Option<String>,
    pub icon_theme: Option<String>,
    pub icon_theme_path: Option<String>,

    // Geometry (keyboard layout panel)
    pub geometry_width: Option<i32>,
    pub geometry_height: Option<i32>,
    pub geometry_padding: Option<i32>,
    pub geometry_radius: Option<i32>,
    pub geometry_icon_container_size: Option<i32>,
    pub geometry_icon_size: Option<i32>,
    pub geometry_spacing: Option<i32>,

    // Position
    pub position_horizontal: Option<String>,
    pub position_vertical: Option<String>,
    pub position_x: Option<i32>,
    pub position_y: Option<i32>,
    pub position_monitor: Option<String>,

    // Animation
    pub animation_kind: Option<String>,
    pub animation_duration_ms: Option<u64>,

    // Timer
    pub timer_duration_ms: Option<u64>,

    // Level configuration
    pub level_width: Option<i32>,
    pub level_height: Option<i32>,
    pub level_padding: Option<i32>,
    pub level_radius: Option<i32>,
    pub level_icon_container_size: Option<i32>,
    pub level_icon_size: Option<i32>,

    // Level slider
    pub level_slider_width: Option<i32>,
    pub level_slider_height: Option<i32>,
    pub level_slider_radius: Option<i32>,
    pub level_slider_gap: Option<i32>,
    pub level_slider_track: Option<String>,
    pub level_slider_fill: Option<String>,

    // Level text
    pub level_text_size: Option<f64>,
    pub level_text_weight: Option<i32>,
    pub level_text_gap: Option<i32>,

    // Level brightness colors
    pub level_brightness_warm: Option<String>,

    // Level boolean flags
    pub level_volume_show_mute_mark: Option<bool>,

    // System-wide UI tokens (HIGHEST PRIORITY - for cross-component consistency)
    // These override OSD-specific colors when present
    pub ui_accent: Option<String>,
    pub ui_foreground: Option<String>,
    pub ui_muted: Option<String>,
    pub ui_background: Option<String>,
    pub ui_border: Option<String>,
}

/// Legacy structure for backward compatibility during refactor.
/// Will be removed once config.rs is updated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiTokens {
    pub accent: Option<String>,
    pub foreground: Option<String>,
    pub muted: Option<String>,
    pub background: Option<String>,
    pub border: Option<String>,
}

impl From<&Snapshot> for UiTokens {
    fn from(snapshot: &Snapshot) -> Self {
        UiTokens {
            accent: snapshot.ui_accent.clone(),
            foreground: snapshot.ui_foreground.clone(),
            muted: snapshot.ui_muted.clone(),
            background: snapshot.ui_background.clone(),
            border: snapshot.ui_border.clone(),
        }
    }
}

#[derive(Deserialize)]
struct SnapshotFile {
    #[serde(default)]
    config: serde_json::Value,
}

/// Reads the complete OSD configuration from the sessiond snapshot file.
pub fn fetch() -> Result<Snapshot, String> {
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "XDG_RUNTIME_DIR is not set or empty".to_string())?;
    if !runtime_dir.is_absolute() {
        return Err("XDG_RUNTIME_DIR is not absolute".to_string());
    }
    let path = runtime_dir.join("sessiond/snapshot-config.json");
    let bytes = fs::read(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if bytes.len() > 1024 * 1024 {
        return Err("snapshot file exceeds 1 MiB limit".to_string());
    }
    let file: SnapshotFile = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid snapshot JSON: {error}"))?;
    let Some(obj) = file.config.as_object() else {
        return Err("snapshot config is not a JSON object".to_string());
    };

    Ok(Snapshot {
        // Material
        material: get_string(obj, "config.osd.material"),

        // Colors
        colors_background: get_string(obj, "config.osd.colors.background"),
        colors_foreground: get_string(obj, "config.osd.colors.foreground"),
        colors_primary: get_string(obj, "config.osd.colors.primary"),
        colors_secondary: get_string(obj, "config.osd.colors.secondary"),
        colors_border: get_string(obj, "config.osd.colors.border"),
        colors_shadow: get_string(obj, "config.osd.colors.shadow"),

        // Typography
        typography_family: get_string(obj, "config.osd.typography.family"),
        typography_acronym_size: get_f64(obj, "config.osd.typography.acronym_size"),
        typography_full_name_size: get_f64(obj, "config.osd.typography.full_name_size"),
        typography_acronym_weight: get_i32(obj, "config.osd.typography.acronym_weight"),
        typography_full_name_weight: get_i32(obj, "config.osd.typography.full_name_weight"),

        // Icon
        icon_size: get_i32(obj, "config.osd.icon.size"),
        icon_path: get_string(obj, "config.osd.icon.path"),
        icon_theme: get_string(obj, "config.osd.icon.theme"),
        icon_theme_path: get_string(obj, "config.osd.icon.theme_path"),

        // Geometry
        geometry_width: get_i32(obj, "config.osd.geometry.width"),
        geometry_height: get_i32(obj, "config.osd.geometry.height"),
        geometry_padding: get_i32(obj, "config.osd.geometry.padding"),
        geometry_radius: get_i32(obj, "config.osd.geometry.radius"),
        geometry_icon_container_size: get_i32(obj, "config.osd.geometry.icon_container_size"),
        geometry_icon_size: get_i32(obj, "config.osd.geometry.icon_size"),
        geometry_spacing: get_i32(obj, "config.osd.geometry.spacing"),

        // Position
        position_horizontal: get_string(obj, "config.osd.position.horizontal"),
        position_vertical: get_string(obj, "config.osd.position.vertical"),
        position_x: get_i32(obj, "config.osd.position.x"),
        position_y: get_i32(obj, "config.osd.position.y"),
        position_monitor: get_string(obj, "config.osd.position.monitor"),

        // Animation
        animation_kind: get_string(obj, "config.osd.animation.kind"),
        animation_duration_ms: get_u64(obj, "config.osd.animation.duration_ms"),

        // Timer
        timer_duration_ms: get_u64(obj, "config.osd.timer.duration_ms"),

        // Level
        level_width: get_i32(obj, "config.osd.level.width"),
        level_height: get_i32(obj, "config.osd.level.height"),
        level_padding: get_i32(obj, "config.osd.level.padding"),
        level_radius: get_i32(obj, "config.osd.level.radius"),
        level_icon_container_size: get_i32(obj, "config.osd.level.icon_container_size"),
        level_icon_size: get_i32(obj, "config.osd.level.icon_size"),

        // Level slider. The schema keeps these as second-level keys
        // (`level.slider_width`) because sessiond's D-Bus schema depth limit
        // cannot represent a third nested object.
        level_slider_width: get_i32(obj, "config.osd.level.slider_width"),
        level_slider_height: get_i32(obj, "config.osd.level.slider_height"),
        level_slider_radius: get_i32(obj, "config.osd.level.slider_radius"),
        level_slider_gap: get_i32(obj, "config.osd.level.slider_gap"),
        level_slider_track: get_string(obj, "config.osd.level.slider_track"),
        level_slider_fill: get_string(obj, "config.osd.level.slider_fill"),

        // Level text
        level_text_size: get_f64(obj, "config.osd.level.text_size"),
        level_text_weight: get_i32(obj, "config.osd.level.text_weight"),
        level_text_gap: get_i32(obj, "config.osd.level.text_gap"),

        // Level brightness
        level_brightness_warm: get_string(obj, "config.osd.level.brightness_warm"),

        // Level flags
        level_volume_show_mute_mark: get_bool(obj, "config.osd.level.volume_show_mute_mark"),

        // Legacy UI tokens (backward compatibility)
        ui_accent: get_string(obj, "config.ui.accent"),
        ui_foreground: get_string(obj, "config.ui.foreground"),
        ui_muted: get_string(obj, "config.ui.muted"),
        ui_background: get_string(obj, "config.ui.background"),
        ui_border: get_string(obj, "config.ui.border"),
    })
}

fn get_string(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<String> {
    let value = obj.get(key)?.as_str()?;
    (!value.is_empty()).then(|| value.to_owned())
}

fn get_i32(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<i32> {
    obj.get(key)?.as_i64().and_then(|v| i32::try_from(v).ok())
}

fn get_u64(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<u64> {
    obj.get(key)?.as_u64()
}

fn get_f64(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<f64> {
    obj.get(key)?.as_f64()
}

fn get_bool(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<bool> {
    obj.get(key)?.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ui_tokens_from_json_map() {
        let json = serde_json::json!({
            "format_version": 1,
            "revision": 1,
            "instance_id": "test",
            "config": {
                "config.ui.accent": "#8BC7A0",
                "config.ui.foreground": "#E8E8E8",
                "config.ui.muted": "",
                "config.ui.border": "#333333"
            }
        });
        let bytes = serde_json::to_vec(&json).unwrap();
        let tmp = env::temp_dir().join(format!("osd-test-runtime-{}", std::process::id()));
        let sessiond_dir = tmp.join("sessiond");
        fs::create_dir_all(&sessiond_dir).unwrap();
        fs::write(sessiond_dir.join("snapshot-config.json"), bytes).unwrap();

        let old = env::var_os("XDG_RUNTIME_DIR");
        env::set_var("XDG_RUNTIME_DIR", &tmp);
        let result = fetch();
        if let Some(val) = old {
            env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            env::remove_var("XDG_RUNTIME_DIR");
        }

        fs::remove_dir_all(&tmp).ok();

        let snapshot = result.expect("should parse snapshot");
        let ui_tokens: UiTokens = (&snapshot).into();
        assert_eq!(ui_tokens.accent, Some("#8BC7A0".to_string()));
        assert_eq!(ui_tokens.foreground, Some("#E8E8E8".to_string()));
        assert_eq!(ui_tokens.muted, None); // Empty string → None
        assert_eq!(ui_tokens.border, Some("#333333".to_string()));
    }

    #[test]
    fn parses_complete_osd_config_from_snapshot() {
        let json = serde_json::json!({
            "format_version": 1,
            "revision": 42,
            "instance_id": "test",
            "config": {
                "config.osd.material": "glass",
                "config.osd.colors.background": "#1A1D24",
                "config.osd.colors.foreground": "#E6E8EF",
                "config.osd.typography.family": "Inter",
                "config.osd.typography.acronym_size": 32.0,
                "config.osd.icon.size": 48,
                "config.osd.geometry.width": 320,
                "config.osd.position.horizontal": "center",
                "config.osd.position.y": 50,
                "config.osd.animation.kind": "fade",
                "config.osd.timer.duration_ms": 2000,
                "config.osd.level.width": 300,
                "config.osd.level.slider_height": 8,
                "config.osd.level.text_size": 18.0,
                "config.osd.level.volume_show_mute_mark": true,
                "config.ui.accent": "#89B4FA"
            }
        });
        let bytes = serde_json::to_vec(&json).unwrap();
        let tmp = env::temp_dir().join(format!("osd-test-snapshot-{}", std::process::id()));
        let sessiond_dir = tmp.join("sessiond");
        fs::create_dir_all(&sessiond_dir).unwrap();
        fs::write(sessiond_dir.join("snapshot-config.json"), bytes).unwrap();

        let old = env::var_os("XDG_RUNTIME_DIR");
        env::set_var("XDG_RUNTIME_DIR", &tmp);
        let result = fetch();
        if let Some(val) = old {
            env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            env::remove_var("XDG_RUNTIME_DIR");
        }

        fs::remove_dir_all(&tmp).ok();

        let snapshot = result.expect("should parse complete snapshot");
        assert_eq!(snapshot.material, Some("glass".to_string()));
        assert_eq!(snapshot.colors_background, Some("#1A1D24".to_string()));
        assert_eq!(snapshot.typography_family, Some("Inter".to_string()));
        assert_eq!(snapshot.typography_acronym_size, Some(32.0));
        assert_eq!(snapshot.icon_size, Some(48));
        assert_eq!(snapshot.geometry_width, Some(320));
        assert_eq!(snapshot.position_horizontal, Some("center".to_string()));
        assert_eq!(snapshot.position_y, Some(50));
        assert_eq!(snapshot.animation_kind, Some("fade".to_string()));
        assert_eq!(snapshot.timer_duration_ms, Some(2000));
        assert_eq!(snapshot.level_width, Some(300));
        assert_eq!(snapshot.level_slider_height, Some(8));
        assert_eq!(snapshot.level_text_size, Some(18.0));
        assert_eq!(snapshot.level_volume_show_mute_mark, Some(true));
        assert_eq!(snapshot.ui_accent, Some("#89B4FA".to_string()));
    }

    #[test]
    fn empty_strings_are_treated_as_absent() {
        let json = serde_json::json!({
            "config": {
                "config.osd.material": "",
                "config.osd.colors.background": "#1A1D24"
            }
        });
        let bytes = serde_json::to_vec(&json).unwrap();
        let tmp = env::temp_dir().join(format!("osd-test-empty-{}", std::process::id()));
        let sessiond_dir = tmp.join("sessiond");
        fs::create_dir_all(&sessiond_dir).unwrap();
        fs::write(sessiond_dir.join("snapshot-config.json"), bytes).unwrap();

        let old = env::var_os("XDG_RUNTIME_DIR");
        env::set_var("XDG_RUNTIME_DIR", &tmp);
        let result = fetch();
        if let Some(val) = old {
            env::set_var("XDG_RUNTIME_DIR", val);
        } else {
            env::remove_var("XDG_RUNTIME_DIR");
        }

        fs::remove_dir_all(&tmp).ok();

        let snapshot = result.expect("should parse");
        assert_eq!(snapshot.material, None); // Empty string → None
        assert_eq!(snapshot.colors_background, Some("#1A1D24".to_string()));
    }
}
