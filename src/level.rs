//! Volume/brightness notification content and validation.
//!
//! A level OSD shows one of two kinds (volume or brightness) at a percentage
//! in `0..=100`. The value is clamped rather than rejected so a slightly
//! out-of-range reading from a hardware helper still produces a useful overlay.
//!
//! Volume additionally carries an explicit [`MuteState`]. Mute is never derived
//! from `percent == 0`: a zero level while unmuted and a zero level while muted
//! are different semantic states. Brightness has no mute state and rejects one.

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

/// Explicit audio mute state for volume OSDs.
///
/// This is deliberately independent of the volume percentage. In particular,
/// [`MuteState::Unmuted`] at `percent == 0` is not the same state as
/// [`MuteState::Muted`] at `percent == 0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MuteState {
    /// Audio output is not muted, even if the level is zero.
    #[default]
    Unmuted,
    /// Audio output is muted while the level is retained.
    Muted,
}

impl MuteState {
    /// Stable wire discriminant: 0 = unmuted, 1 = muted.
    pub fn code(self) -> u8 {
        match self {
            MuteState::Unmuted => 0,
            MuteState::Muted => 1,
        }
    }

    /// Decode a wire discriminant, rejecting values outside `0..=1`.
    pub fn from_code(code: u8) -> Result<Self, LevelError> {
        match code {
            0 => Ok(MuteState::Unmuted),
            1 => Ok(MuteState::Muted),
            other => Err(LevelError::UnknownMute(other)),
        }
    }

    /// Whether this state means muted.
    pub fn is_muted(self) -> bool {
        self == MuteState::Muted
    }
}

/// Text/percentage and semantic state displayed by a level OSD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelContent {
    pub kind: LevelKind,
    pub percent: u8,
    /// Explicit mute state. Always [`MuteState::Unmuted`] for brightness.
    pub mute: MuteState,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LevelError {
    #[error("unknown level kind code {0}")]
    UnknownKind(u8),
    #[error("unknown mute code {0}")]
    UnknownMute(u8),
    #[error("brightness does not support a mute state")]
    MuteNotSupported,
}

impl LevelContent {
    /// Construct level content, clamping the percentage into `0..=100`.
    ///
    /// The mute state defaults to [`MuteState::Unmuted`] so existing callers
    /// keep their behaviour; use [`Self::with_mute`] to be explicit.
    pub fn new(kind: LevelKind, percent: u8) -> Self {
        Self {
            kind,
            percent: percent.min(100),
            mute: MuteState::Unmuted,
        }
    }

    /// Set the explicit mute state.
    ///
    /// Validation is deferred to [`Self::validate`] so the same rule applies to
    /// CLI, IPC, and direct construction: brightness must remain unmuted.
    pub fn with_mute(mut self, mute: MuteState) -> Self {
        self.mute = mute;
        self
    }

    /// Whether this content represents muted audio.
    pub fn is_muted(&self) -> bool {
        self.mute.is_muted()
    }

    /// Re-validate content arriving over IPC. The percentage is clamped so a
    /// corrupt-but-bounded value can never disable the overlay.
    pub fn validate(&self) -> Result<(), LevelError> {
        if self.kind == LevelKind::Brightness && self.mute.is_muted() {
            return Err(LevelError::MuteNotSupported);
        }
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
        assert_eq!(
            LevelKind::from_code(9).unwrap_err(),
            LevelError::UnknownKind(9)
        );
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

    // ------------------------------------------------------------------
    // Phase 3: explicit mute state
    // ------------------------------------------------------------------

    #[test]
    fn a01_mute_codes_round_trip() {
        for mute in [MuteState::Unmuted, MuteState::Muted] {
            assert_eq!(MuteState::from_code(mute.code()).unwrap(), mute);
        }
        assert_eq!(MuteState::Unmuted.code(), 0);
        assert_eq!(MuteState::Muted.code(), 1);
    }

    #[test]
    fn a02_unknown_mute_codes_are_rejected() {
        assert_eq!(
            MuteState::from_code(2).unwrap_err(),
            LevelError::UnknownMute(2)
        );
        assert_eq!(
            MuteState::from_code(255).unwrap_err(),
            LevelError::UnknownMute(255)
        );
    }

    #[test]
    fn a03_new_level_content_defaults_to_unmuted() {
        let content = LevelContent::new(LevelKind::Volume, 50);
        assert_eq!(content.mute, MuteState::Unmuted);
        assert!(!content.is_muted());
    }

    #[test]
    fn a04_zero_volume_distinguishes_mute_from_unmuted() {
        let unmuted = LevelContent::new(LevelKind::Volume, 0);
        let muted = unmuted.with_mute(MuteState::Muted);
        assert_eq!(unmuted.percent, muted.percent);
        assert_ne!(unmuted, muted);
        assert!(unmuted.validate().is_ok());
        assert!(muted.validate().is_ok());
    }

    #[test]
    fn a05_nonzero_volume_can_be_muted() {
        let content = LevelContent::new(LevelKind::Volume, 37).with_mute(MuteState::Muted);
        assert_eq!(content.percent, 37);
        assert!(content.is_muted());
        assert!(content.validate().is_ok());
    }

    #[test]
    fn a06_brightness_rejects_mute_state() {
        let content = LevelContent::new(LevelKind::Brightness, 40).with_mute(MuteState::Muted);
        assert_eq!(
            content.validate().unwrap_err(),
            LevelError::MuteNotSupported
        );
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn a07_volume_accepts_both_mute_states() {
        for mute in [MuteState::Unmuted, MuteState::Muted] {
            let content = LevelContent::new(LevelKind::Volume, 60).with_mute(mute);
            assert!(content.validate().is_ok(), "{mute:?}");
        }
    }

    #[test]
    fn a08_clamping_keeps_the_mute_state() {
        let content = LevelContent::new(LevelKind::Volume, 240).with_mute(MuteState::Muted);
        assert_eq!(content.percent, 100);
        assert_eq!(content.mute, MuteState::Muted);
    }

    #[test]
    fn a09_equality_includes_the_mute_state() {
        let unmuted = LevelContent::new(LevelKind::Volume, 50);
        let muted = LevelContent::new(LevelKind::Volume, 50).with_mute(MuteState::Muted);
        assert_ne!(unmuted, muted);
        assert_eq!(unmuted, LevelContent::new(LevelKind::Volume, 50));
    }

    #[test]
    fn a10_default_content_is_unmuted() {
        let content = LevelContent::default();
        assert_eq!(content.kind, LevelKind::Volume);
        assert_eq!(content.percent, 0);
        assert_eq!(content.mute, MuteState::Unmuted);
    }
}
