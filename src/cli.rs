//! Minimal, dependency-free command-line parsing.

use std::path::PathBuf;

use thiserror::Error;

use crate::level::{LevelContent, LevelError, LevelKind, MuteState};
use crate::renderer::content::KeyboardContent;

pub const USAGE: &str = "\
Usage:
  osd [OPTIONS] keyboard-layout <ACRONYM> <FULL_NAME>
  osd [OPTIONS] volume <0-100> [--muted]
  osd [OPTIONS] brightness <0-100>
  osd --help
  osd --version

Options:
  -c, --config <PATH>   Use an alternate configuration file
  -h, --help            Print this help
  -V, --version         Print version information

Examples:
  osd keyboard-layout BR \"Português (Brasil)\"
  osd volume 73
  osd brightness 40
  osd --config ~/.config/osd/test.yaml keyboard-layout US \"English (US)\"";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    KeyboardLayout(KeyboardContent),
    Level(LevelContent),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub config: Option<PathBuf>,
    pub command: Command,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliError {
    #[error("missing command (expected `keyboard-layout`)")]
    MissingCommand,
    #[error("unknown command `{0}`")]
    UnknownCommand(String),
    #[error("unknown option `{0}`")]
    UnknownOption(String),
    #[error("option `{0}` requires a value")]
    MissingOptionValue(String),
    #[error("`keyboard-layout` requires an acronym and a full layout name")]
    MissingLayoutArguments,
    #[error("`{0}` requires a percentage from 0 to 100")]
    MissingLevelArgument(String),
    #[error("`{0}` percentage `{1}` is not a number from 0 to 100")]
    InvalidLevelPercent(String, String),
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
    #[error("`{0}` does not support `--muted`")]
    MuteNotSupported(String),
    #[error("`--muted` was supplied more than once")]
    DuplicateMute,
    #[error(transparent)]
    InvalidContent(#[from] crate::keyboard_layout::ContentError),
    #[error(transparent)]
    InvalidLevel(#[from] LevelError),
}

/// Parse arguments *without* the program name.
pub fn parse<I, S>(args: I) -> Result<Args, CliError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut config = None;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(Args {
                    config,
                    command: Command::Help,
                });
            }
            "-V" | "--version" => {
                return Ok(Args {
                    config,
                    command: Command::Version,
                });
            }
            "-c" | "--config" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| CliError::MissingOptionValue(arg.to_owned()))?;
                config = Some(PathBuf::from(value));
                index += 2;
            }
            _ if arg.starts_with("--config=") => {
                let value = &arg["--config=".len()..];
                if value.is_empty() {
                    return Err(CliError::MissingOptionValue("--config".to_owned()));
                }
                config = Some(PathBuf::from(value));
                index += 1;
            }
            _ if arg.starts_with('-') => {
                return Err(CliError::UnknownOption(arg.to_owned()));
            }
            _ => break,
        }
    }

    if index >= args.len() {
        return Err(CliError::MissingCommand);
    }

    let command = match args[index].as_str() {
        "keyboard-layout" => {
            let rest = &args[index + 1..];
            if rest.len() < 2 {
                return Err(CliError::MissingLayoutArguments);
            }
            if rest.len() > 2 {
                return Err(CliError::UnexpectedArgument(rest[2].clone()));
            }
            Command::KeyboardLayout(KeyboardContent::new(rest[0].clone(), rest[1].clone())?)
        }
        "volume" | "brightness" => {
            let kind = if args[index] == "volume" {
                LevelKind::Volume
            } else {
                LevelKind::Brightness
            };
            let name = args[index].clone();
            Command::Level(parse_level(&name, kind, &args[index + 1..])?)
        }
        "help" => Command::Help,
        "version" => Command::Version,
        other => return Err(CliError::UnknownCommand(other.to_owned())),
    };

    Ok(Args { config, command })
}

/// Parse the arguments that follow `volume` or `brightness`.
///
/// The percentage is required; `--muted` is optional for volume only and may
/// appear before or after the percentage. Brightness rejects it explicitly
/// rather than silently ignoring a state it cannot represent.
fn parse_level(name: &str, kind: LevelKind, args: &[String]) -> Result<LevelContent, CliError> {
    let mut percent = None;
    let mut mute = MuteState::Unmuted;

    for arg in args {
        if arg == "--muted" {
            if kind == LevelKind::Brightness {
                return Err(CliError::MuteNotSupported(name.to_owned()));
            }
            if mute == MuteState::Muted {
                return Err(CliError::DuplicateMute);
            }
            mute = MuteState::Muted;
        } else if percent.is_none() {
            percent = Some(parse_percent(name, arg)?);
        } else {
            return Err(CliError::UnexpectedArgument(arg.clone()));
        }
    }

    let percent = percent.ok_or_else(|| CliError::MissingLevelArgument(name.to_owned()))?;
    Ok(LevelContent::new(kind, percent).with_mute(mute))
}

/// Parse a `0..=100` percentage, accepting values above 100 by clamping them
/// (a helper may report 150% for over-volume) but rejecting non-numbers and
/// negatives.
fn parse_percent(name: &str, raw: &str) -> Result<u8, CliError> {
    let value: i64 = raw
        .trim()
        .parse()
        .map_err(|_| CliError::InvalidLevelPercent(name.to_owned(), raw.to_owned()))?;
    if value < 0 {
        return Err(CliError::InvalidLevelPercent(
            name.to_owned(),
            raw.to_owned(),
        ));
    }
    Ok(value.min(100) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard_layout::ContentError;

    fn parse_str(args: &[&str]) -> Result<Args, CliError> {
        parse(args.iter().copied())
    }

    #[test]
    fn parses_keyboard_layout() {
        let args = parse_str(&["keyboard-layout", "BR", "Português (Brasil)"]).unwrap();
        assert_eq!(args.config, None);
        assert_eq!(
            args.command,
            Command::KeyboardLayout(KeyboardContent {
                acronym: "BR".into(),
                full_name: "Português (Brasil)".into()
            })
        );
    }

    #[test]
    fn preserves_spaces_in_full_name() {
        let args = parse_str(&["keyboard-layout", "US", "English (United States)"]).unwrap();
        match args.command {
            Command::KeyboardLayout(c) => assert_eq!(c.full_name, "English (United States)"),
            _ => panic!("wrong command"),
        }
    }

    #[test]
    fn parses_help_and_version() {
        assert_eq!(parse_str(&["--help"]).unwrap().command, Command::Help);
        assert_eq!(parse_str(&["-h"]).unwrap().command, Command::Help);
        assert_eq!(parse_str(&["--version"]).unwrap().command, Command::Version);
        assert_eq!(parse_str(&["-V"]).unwrap().command, Command::Version);
        assert_eq!(parse_str(&["help"]).unwrap().command, Command::Help);
    }

    #[test]
    fn parses_config_option() {
        let a = parse_str(&["--config", "/tmp/a.yaml", "keyboard-layout", "BR", "Brasil"]).unwrap();
        assert_eq!(
            a.config.as_deref(),
            Some(std::path::Path::new("/tmp/a.yaml"))
        );
        let b = parse_str(&["-c", "/tmp/b.yaml", "keyboard-layout", "BR", "Brasil"]).unwrap();
        assert_eq!(
            b.config.as_deref(),
            Some(std::path::Path::new("/tmp/b.yaml"))
        );
        let c = parse_str(&["--config=/tmp/c.yaml", "keyboard-layout", "BR", "Brasil"]).unwrap();
        assert_eq!(
            c.config.as_deref(),
            Some(std::path::Path::new("/tmp/c.yaml"))
        );
    }

    #[test]
    fn accepts_spaces_in_acronym() {
        assert!(parse_str(&["keyboard-layout", "US intl", "English"]).is_ok());
    }

    #[test]
    fn rejects_missing_arguments() {
        assert_eq!(
            parse_str(&["keyboard-layout"]).unwrap_err(),
            CliError::MissingLayoutArguments
        );
        assert_eq!(
            parse_str(&["keyboard-layout", "BR"]).unwrap_err(),
            CliError::MissingLayoutArguments
        );
    }

    #[test]
    fn rejects_missing_command() {
        assert_eq!(parse_str(&[]).unwrap_err(), CliError::MissingCommand);
        assert_eq!(
            parse_str(&["--config", "/tmp/x"]).unwrap_err(),
            CliError::MissingCommand
        );
    }

    #[test]
    fn rejects_unknown_command() {
        assert_eq!(
            parse_str(&["keyboard_layout", "BR", "Brasil"]).unwrap_err(),
            CliError::UnknownCommand("keyboard_layout".into())
        );
    }

    #[test]
    fn rejects_extra_arguments() {
        assert_eq!(
            parse_str(&["keyboard-layout", "BR", "Brasil", "extra"]).unwrap_err(),
            CliError::UnexpectedArgument("extra".into())
        );
    }

    #[test]
    fn rejects_unknown_option() {
        assert_eq!(
            parse_str(&["--nope", "keyboard-layout", "BR", "Brasil"]).unwrap_err(),
            CliError::UnknownOption("--nope".into())
        );
    }

    #[test]
    fn rejects_empty_content_through_cli() {
        assert!(matches!(
            parse_str(&["keyboard-layout", "", "Brasil"]).unwrap_err(),
            CliError::InvalidContent(ContentError::EmptyAcronym)
        ));
    }

    #[test]
    fn parses_volume_and_brightness() {
        assert_eq!(
            parse_str(&["volume", "73"]).unwrap().command,
            Command::Level(LevelContent::new(LevelKind::Volume, 73))
        );
        assert_eq!(
            parse_str(&["brightness", "40"]).unwrap().command,
            Command::Level(LevelContent::new(LevelKind::Brightness, 40))
        );
    }

    #[test]
    fn clamps_over_100_and_accepts_zero() {
        assert_eq!(
            parse_str(&["volume", "150"]).unwrap().command,
            Command::Level(LevelContent::new(LevelKind::Volume, 100))
        );
        assert_eq!(
            parse_str(&["brightness", "0"]).unwrap().command,
            Command::Level(LevelContent::new(LevelKind::Brightness, 0))
        );
    }

    #[test]
    fn rejects_bad_level_input() {
        assert_eq!(
            parse_str(&["volume"]).unwrap_err(),
            CliError::MissingLevelArgument("volume".into())
        );
        assert_eq!(
            parse_str(&["brightness", "abc"]).unwrap_err(),
            CliError::InvalidLevelPercent("brightness".into(), "abc".into())
        );
        assert_eq!(
            parse_str(&["volume", "-5"]).unwrap_err(),
            CliError::InvalidLevelPercent("volume".into(), "-5".into())
        );
        assert_eq!(
            parse_str(&["volume", "50", "extra"]).unwrap_err(),
            CliError::UnexpectedArgument("extra".into())
        );
    }

    // ------------------------------------------------------------------
    // Phase 3: explicit mute transport
    // ------------------------------------------------------------------

    fn level_command(args: &[&str]) -> LevelContent {
        match parse_str(args).unwrap().command {
            Command::Level(content) => content,
            other => panic!("expected level command, got {other:?}"),
        }
    }

    #[test]
    fn b01_volume_defaults_to_unmuted() {
        let content = level_command(&["volume", "73"]);
        assert_eq!(content, LevelContent::new(LevelKind::Volume, 73));
        assert_eq!(content.mute, MuteState::Unmuted);
    }

    #[test]
    fn b02_accepts_muted_after_the_level() {
        let content = level_command(&["volume", "73", "--muted"]);
        assert_eq!(content.percent, 73);
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn b03_accepts_muted_before_the_level() {
        let content = level_command(&["volume", "--muted", "73"]);
        assert_eq!(content.percent, 73);
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn b04_zero_volume_can_be_explicitly_muted() {
        let content = level_command(&["volume", "0", "--muted"]);
        assert_eq!(content.percent, 0);
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn b05_zero_volume_defaults_to_unmuted() {
        let content = level_command(&["volume", "0"]);
        assert_eq!(content.percent, 0);
        assert_eq!(content.mute, MuteState::Unmuted);
    }

    #[test]
    fn b06_maximum_volume_can_be_muted() {
        let content = level_command(&["volume", "100", "--muted"]);
        assert_eq!(content.percent, 100);
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn b07_brightness_rejects_mute() {
        assert_eq!(
            parse_str(&["brightness", "40", "--muted"]).unwrap_err(),
            CliError::MuteNotSupported("brightness".into())
        );
        assert_eq!(
            parse_str(&["brightness", "--muted", "40"]).unwrap_err(),
            CliError::MuteNotSupported("brightness".into())
        );
    }

    #[test]
    fn b08_duplicate_mute_is_rejected() {
        assert_eq!(
            parse_str(&["volume", "50", "--muted", "--muted"]).unwrap_err(),
            CliError::DuplicateMute
        );
    }

    #[test]
    fn b09_unknown_level_flag_is_rejected() {
        assert_eq!(
            parse_str(&["volume", "50", "--quiet"]).unwrap_err(),
            CliError::UnexpectedArgument("--quiet".into())
        );
    }

    #[test]
    fn b10_legacy_clamping_is_unchanged() {
        let content = level_command(&["volume", "150"]);
        assert_eq!(content.percent, 100);
        assert_eq!(content.mute, MuteState::Unmuted);
    }

    #[test]
    fn b11_mute_without_a_level_is_rejected() {
        assert_eq!(
            parse_str(&["volume", "--muted"]).unwrap_err(),
            CliError::MissingLevelArgument("volume".into())
        );
    }

    #[test]
    fn b12_negative_level_with_mute_is_rejected() {
        assert_eq!(
            parse_str(&["volume", "-5", "--muted"]).unwrap_err(),
            CliError::InvalidLevelPercent("volume".into(), "-5".into())
        );
    }

    #[test]
    fn b13_non_numeric_brightness_is_still_rejected() {
        assert_eq!(
            parse_str(&["brightness", "abc"]).unwrap_err(),
            CliError::InvalidLevelPercent("brightness".into(), "abc".into())
        );
    }

    #[test]
    fn b14_usage_documents_the_mute_flag() {
        assert!(USAGE.contains("volume <0-100> [--muted]"));
        assert!(USAGE.contains("brightness <0-100>"));
    }
}
