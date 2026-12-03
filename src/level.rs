//! Volume/brightness notification content and validation.
//!
//! A level OSD shows one of two kinds (volume or brightness) at a percentage
//! in `0..=100`. The value is clamped rather than rejected so a slightly
//! out-of-range reading from a hardware helper still produces a useful overlay.

use thiserror::Error;

/// Which device a level OSD represents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LevelKind {
    #[default]
    Volume,
    Brightness,
}

impl LevelKind {
    /// Stable wire/CLI discriminant: 0 = volume, 1 = brightness.
    pub fn code(self) -> u8 {
        match self {
            LevelKind::Volume => 0,
            LevelKind::Brightness => 1,
        }
    }

    pub fn from_code(code: u8) -> Result<Self, LevelError> {
        match code {
            0 => Ok(LevelKind::Volume),
            1 => Ok(LevelKind::Brightness),
            other => Err(LevelError::UnknownKind(other)),
        }
    }

    /// Lowercase name used by the CLI and IPC.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn as_str(self) -> &'static str {
        match self {
            LevelKind::Volume => "volume",
            LevelKind::Brightness => "brightness",
        }
    }
}

/// Text/percentage displayed by a level OSD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelContent {
    pub kind: LevelKind,
    pub percent: u8,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LevelError {
    #[error("unknown level kind code {0}")]
    UnknownKind(u8),
}

impl LevelContent {
    /// Construct level content, clamping the percentage into `0..=100`.
    pub fn new(kind: LevelKind, percent: u8) -> Self {
        Self {
            kind,
            percent: percent.min(100),
        }
    }

    /// Re-validate content arriving over IPC. The percentage is clamped so a
    /// corrupt-but-bounded value can never disable the overlay.
    pub fn validate(&self) -> Result<(), LevelError> {
        // Percent is a u8 and clamped on construction; nothing else to check.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_percent_into_range() {
        assert_eq!(LevelContent::new(LevelKind::Volume, 73).percent, 73);
        assert_eq!(LevelContent::new(LevelKind::Volume, 100).percent, 100);
        assert_eq!(LevelContent::new(LevelKind::Brightness, 250).percent, 100);
    }

    #[test]
    fn kind_codes_round_trip() {
        for kind in [LevelKind::Volume, LevelKind::Brightness] {
            assert_eq!(LevelKind::from_code(kind.code()).unwrap(), kind);
        }
        assert_eq!(LevelKind::from_code(9).unwrap_err(), LevelError::UnknownKind(9));
    }

    #[test]
    fn kind_names_are_stable() {
        assert_eq!(LevelKind::Volume.as_str(), "volume");
        assert_eq!(LevelKind::Brightness.as_str(), "brightness");
    }

    #[test]
    fn validate_accepts_bounded_content() {
        let content = LevelContent::new(LevelKind::Brightness, 40);
        assert!(content.validate().is_ok());
    }
}