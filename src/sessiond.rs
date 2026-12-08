//! Session-wide colour tokens from `theos-sessiond`.
//!
//! `config.ui` is the canonical, session-wide colour namespace. `osd` is
//! transient, so it reads the namespace once when it becomes the OSD server
//! rather than keeping a watcher alive for the overlay's short lifetime.
//!
//! Reads directly from `$XDG_RUNTIME_DIR/sessiond/snapshot-config.json` without
//! initializing D-Bus or zbus. If the file is missing or unreadable, the caller
//! falls back to the YAML colour layer and then the built-in defaults.

use std::env;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

/// Optional session-wide colour tokens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiTokens {
    pub accent: Option<String>,
    pub foreground: Option<String>,
    pub muted: Option<String>,
    pub background: Option<String>,
    pub border: Option<String>,
}

#[derive(Deserialize)]
struct SnapshotFile {
    #[serde(default)]
    config: serde_json::Value,
}

/// Reads `config.ui` tokens from the RAM configuration snapshot file.
pub fn fetch() -> Result<UiTokens, String> {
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

    Ok(UiTokens {
        accent: json_token(obj, "config.ui.accent"),
        foreground: json_token(obj, "config.ui.foreground"),
        muted: json_token(obj, "config.ui.muted"),
        background: json_token(obj, "config.ui.background"),
        border: json_token(obj, "config.ui.border"),
    })
}

fn json_token(obj: &serde_json::Map<String, serde_json::Value>, path: &str) -> Option<String> {
    let value = obj.get(path)?.as_str()?;
    (!value.is_empty()).then(|| value.to_owned())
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

        let tokens = result.expect("fetches successfully");
        assert_eq!(tokens.accent.as_deref(), Some("#8BC7A0"));
        assert_eq!(tokens.foreground.as_deref(), Some("#E8E8E8"));
        assert_eq!(tokens.muted, None);
        assert_eq!(tokens.background, None);
        assert_eq!(tokens.border.as_deref(), Some("#333333"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
