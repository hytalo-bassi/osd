//! Session-wide colour tokens from `theos-sessiond`.
//!
//! `config.ui` is the canonical, session-wide colour namespace. `osd` is
//! transient, so it reads the namespace once when it becomes the OSD server
//! rather than keeping a watcher alive for the overlay's short lifetime.
//!
//! A missing daemon, an absent namespace or an unset token is not an error:
//! the caller falls back to the YAML colour layer and then the built-in
//! defaults. A daemon that accepts the call but does not answer within
//! [`FETCH_TIMEOUT`] is also treated as unavailable so the overlay can never
//! be blocked indefinitely.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use zbus::OwnedVariant;

/// Well-known service name from the session protocol.
const SERVICE_NAME: &str = "org.theos.Session1";
/// Manager object path from the session protocol.
const OBJECT_PATH: &str = "/org/theos/Session1/Manager";
/// Manager interface from the session protocol.
const MANAGER_INTERFACE: &str = "org.theos.Session1.Manager";
/// Namespace that carries session-wide UI tokens.
const UI_NAMESPACE: &str = "config.ui";
/// Upper bound on how long the OSD may wait for sessiond at startup.
///
/// The first layout notification after login may trigger D-Bus activation, so
/// this is intentionally larger than a warm round trip while still keeping a
/// broken daemon from delaying the overlay noticeably.
const FETCH_TIMEOUT: Duration = Duration::from_millis(500);

/// Optional session-wide colour tokens.
///
/// `None` means "not set" (the daemon serves an empty string for unset
/// tokens). Values are passed through unchanged; colour parsing and fallback
/// happen in [`crate::config`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiTokens {
    pub accent: Option<String>,
    pub foreground: Option<String>,
    pub muted: Option<String>,
    pub background: Option<String>,
    pub border: Option<String>,
}

/// Reads `config.ui` from sessiond, bounded by [`FETCH_TIMEOUT`].
///
/// The D-Bus call runs on a helper thread because zbus is asynchronous while
/// the OSD's renderer is synchronous. A timed-out helper is detached; the OSD
/// process exits after the notification, so it cannot accumulate.
pub fn fetch() -> Result<UiTokens, String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(zbus::block_on(query()));
    });
    match receiver.recv_timeout(FETCH_TIMEOUT) {
        Ok(result) => result,
        Err(_) => Err(format!(
            "sessiond did not answer within {} ms",
            FETCH_TIMEOUT.as_millis()
        )),
    }
}

async fn query() -> Result<UiTokens, String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| format!("cannot connect to the session bus: {error}"))?;
    let reply = connection
        .call_method(
            Some(SERVICE_NAME),
            OBJECT_PATH,
            Some(MANAGER_INTERFACE),
            "GetSnapshot",
            &(vec![UI_NAMESPACE.to_string()],),
        )
        .await
        .map_err(|error| format!("GetSnapshot({UI_NAMESPACE}) failed: {error}"))?;
    let (_instance_id, _revision, _namespace_revisions, data): (
        String,
        u64,
        BTreeMap<String, u64>,
        BTreeMap<String, OwnedVariant>,
    ) = reply
        .body()
        .deserialize()
        .map_err(|error| format!("cannot decode the {UI_NAMESPACE} snapshot: {error}"))?;
    Ok(tokens_from_map(&data))
}

fn tokens_from_map(data: &BTreeMap<String, OwnedVariant>) -> UiTokens {
    UiTokens {
        accent: token(data, "config.ui.accent"),
        foreground: token(data, "config.ui.foreground"),
        muted: token(data, "config.ui.muted"),
        background: token(data, "config.ui.background"),
        border: token(data, "config.ui.border"),
    }
}

fn token(data: &BTreeMap<String, OwnedVariant>, path: &str) -> Option<String> {
    let variant = data.get(path)?;
    let value = <&str>::try_from(variant).ok()?;
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Str;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, OwnedVariant> {
        entries
            .iter()
            .map(|(path, value)| ((*path).to_string(), OwnedVariant::from(Str::from(*value))))
            .collect()
    }

    #[test]
    fn reads_tokens_by_full_path() {
        let tokens = tokens_from_map(&map(&[
            ("config.ui.accent", "#8BC7A0"),
            ("config.ui.foreground", "#E8E8E8"),
            ("config.ui.muted", "#A6ADC8"),
            ("config.ui.background", "#101010"),
            ("config.ui.border", "#333333"),
        ]));
        assert_eq!(tokens.accent.as_deref(), Some("#8BC7A0"));
        assert_eq!(tokens.foreground.as_deref(), Some("#E8E8E8"));
        assert_eq!(tokens.muted.as_deref(), Some("#A6ADC8"));
        assert_eq!(tokens.background.as_deref(), Some("#101010"));
        assert_eq!(tokens.border.as_deref(), Some("#333333"));
    }

    #[test]
    fn absent_and_empty_tokens_are_unset() {
        let tokens = tokens_from_map(&map(&[
            ("config.ui.accent", ""),
            ("config.ui.foreground", "#E8E8E8"),
        ]));
        assert_eq!(tokens.accent, None);
        assert_eq!(tokens.muted, None);
        assert_eq!(tokens.background, None);
        assert_eq!(tokens.border, None);
        assert_eq!(tokens.foreground.as_deref(), Some("#E8E8E8"));
    }
}
