//! Renderer-independent boundary between OSD content and icon providers.
//!
//! Content describes *what it is showing* in semantic terms. A provider turns
//! that description into a finished Cairo surface. This keeps the renderer
//! free of DIP names, parameter validation, theme discovery, and SVG parsing:
//! it only positions and composites the returned raster.
//!
//! [`NoIcons`] is the null provider used by the existing `build_frame` entry
//! point and by tests that only care about built-in glyphs.

use std::fmt;

use cairo::ImageSurface;

/// Semantic description of a desired icon.
///
/// Variants carry user-visible state, never protocol parameter names. Adding a
/// notification type adds a variant here; the renderer does not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconRequest<'a> {
    /// The current keyboard layout acronym (for example `BR` or `かな`).
    KeyboardLayout { layout: &'a str },
    /// Audio output level and its explicit mute state.
    ///
    /// `level` is the retained percentage and `muted` is independent of it.
    Volume { level: u8, muted: bool },
    /// Display brightness percentage.
    ///
    /// The warm tint is a theme/config concern and is applied by the provider,
    /// not carried as notification state.
    Brightness { level: u8 },
}

/// Coarse failure category, independent of any icon backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconFailureKind {
    /// Icon rendering is deliberately off.
    Disabled,
    /// The theme or collection could not be discovered.
    Theme,
    /// The collection manifest was missing or invalid.
    Manifest,
    /// The requested icon is not part of the collection.
    Resolution,
    /// An asset could not be read, parsed, or prepared.
    Preparation,
    /// A prepared icon could not be rasterized at the requested size.
    Rasterization,
    /// The caller supplied an unusable request (for example a zero size).
    InvalidRequest,
}

/// A recorded icon failure.
///
/// Providers keep the most recent failure so the OSD can report it even
/// though the visual result is the normal fallback chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconFailure {
    kind: IconFailureKind,
    message: String,
}

impl IconFailure {
    pub fn new(kind: IconFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Coarse category for callers that branch on failure class.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn kind(&self) -> IconFailureKind {
        self.kind
    }

    /// Human-readable reason.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for IconFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Turns semantic icon requests into finished raster surfaces.
///
/// Implementations may cache aggressively; the renderer treats the returned
/// surface as read-only and never inspects its origin.
pub trait IconProvider {
    /// Draws `request` at exactly `width` x `height` device pixels.
    ///
    /// Returns `None` when the icon is unavailable. Implementations record the
    /// reason through [`IconProvider::last_failure`] and must not panic on
    /// invalid state.
    fn provide(
        &mut self,
        request: IconRequest<'_>,
        width: u32,
        height: u32,
    ) -> Option<ImageSurface>;

    /// Most recent failure, cleared on the next success.
    #[cfg_attr(not(test), allow(dead_code))]
    fn last_failure(&self) -> Option<&IconFailure>;
}

/// Provider that never produces an icon.
#[derive(Debug, Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct NoIcons;

impl IconProvider for NoIcons {
    fn provide(
        &mut self,
        _request: IconRequest<'_>,
        _width: u32,
        _height: u32,
    ) -> Option<ImageSurface> {
        None
    }

    fn last_failure(&self) -> Option<&IconFailure> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_icons_always_falls_back_without_a_failure() {
        let mut provider = NoIcons;
        assert!(provider
            .provide(IconRequest::KeyboardLayout { layout: "BR" }, 32, 32)
            .is_none());
        assert!(provider.last_failure().is_none());
    }

    #[test]
    fn failure_display_is_the_message() {
        let failure = IconFailure::new(IconFailureKind::Preparation, "bad svg");
        assert_eq!(failure.kind(), IconFailureKind::Preparation);
        assert_eq!(failure.message(), "bad svg");
        assert_eq!(failure.to_string(), "bad svg");
    }
}
