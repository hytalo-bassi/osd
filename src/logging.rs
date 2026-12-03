//! Process-wide logging built on the `log` facade.
//!
//! The default level is `debug` in debug builds and `info` in release builds.
//! `RUST_LOG` overrides it with a global level (`off`, `error`, `warn`,
//! `info`, `debug`, or `trace`) or an `osd=<level>` directive, so a release
//! build can enable debug logging with `RUST_LOG=debug`.

use std::io::Write;

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Logger;

static LOGGER: Logger = Logger;

/// Install the process-wide logger. Calling this more than once is harmless.
pub fn init() {
    if log::set_logger(&LOGGER).is_err() {
        return;
    }
    log::set_max_level(filter());
}

fn filter() -> LevelFilter {
    std::env::var("RUST_LOG")
        .ok()
        .and_then(|value| parse_filter(&value))
        .unwrap_or(if cfg!(debug_assertions) {
            LevelFilter::Debug
        } else {
            LevelFilter::Info
        })
}

fn parse_filter(value: &str) -> Option<LevelFilter> {
    let mut selected = None;
    for directive in value.split(',') {
        let directive = directive.trim();
        if directive.is_empty() {
            continue;
        }
        let (target, level) = match directive.split_once('=') {
            Some((target, level)) => (Some(target.trim()), level.trim()),
            None => (None, directive),
        };
        // This crate is the only emitter, so accept a global directive or one
        // scoped to `osd` (including `osd::module`). Other targets are ignored.
        if target.is_some_and(|target| target != "osd" && !target.starts_with("osd::")) {
            continue;
        }
        if let Some(level) = parse_level(level) {
            selected = Some(level);
        }
    }
    selected
}

fn parse_level(value: &str) -> Option<LevelFilter> {
    match value.to_ascii_lowercase().as_str() {
        "off" => Some(LevelFilter::Off),
        "error" => Some(LevelFilter::Error),
        "warn" | "warning" => Some(LevelFilter::Warn),
        "info" => Some(LevelFilter::Info),
        "debug" => Some(LevelFilter::Debug),
        "trace" => Some(LevelFilter::Trace),
        _ => None,
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
            Level::Trace => "trace",
        };
        let stderr = std::io::stderr();
        let mut stderr = stderr.lock();
        let _ = writeln!(stderr, "osd: {level}: {}", record.args());
    }

    fn flush(&self) {
        let _ = std::io::stderr().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_levels() {
        assert_eq!(parse_filter("debug"), Some(LevelFilter::Debug));
        assert_eq!(parse_filter("WARN"), Some(LevelFilter::Warn));
        assert_eq!(parse_filter("warning"), Some(LevelFilter::Warn));
        assert_eq!(parse_filter("off"), Some(LevelFilter::Off));
    }

    #[test]
    fn parses_osd_scoped_levels() {
        assert_eq!(parse_filter("osd=debug"), Some(LevelFilter::Debug));
        assert_eq!(parse_filter("osd::ipc=warn"), Some(LevelFilter::Warn));
        assert_eq!(
            parse_filter("other=debug,osd=info"),
            Some(LevelFilter::Info)
        );
    }

    #[test]
    fn ignores_unknown_directives() {
        assert_eq!(parse_filter(""), None);
        assert_eq!(parse_filter("nonsense"), None);
        assert_eq!(parse_filter("other=debug"), None);
        assert_eq!(parse_filter("osd=nonsense"), None);
    }
}
