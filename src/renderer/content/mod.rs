//! Unified notification content shared by the CLI, IPC, renderer, and OSD.
//!
//! Content is type-erased at the pipeline boundary. Each concrete content type
//! implements `RenderableContent`, which owns its rendering behavior. This lets
//! `Renderer::build_frame` remain unchanged when new layouts are introduced.
//!
//! Content-specific layout and rendering live in sibling modules:
//! - [`keyboard_layout`] for the keyboard-layout OSD.
//! - [`level_layout`] for volume/brightness OSDs.

use std::any::Any;
use std::fmt;

use cairo::Context;

use crate::icon_provider::IconProvider;
use crate::level::{LevelContent, LevelKind};
use crate::renderer::{Rect, RenderError, Renderer, UiScale};

use crate::config::Config;

pub(crate) mod keyboard_layout;
pub(crate) mod level_layout;
pub(crate) mod components;

pub use crate::keyboard_layout::Content as KeyboardContent;

/// Per-frame services offered to content.
///
/// Content requests semantic icons through this boundary; it never learns
/// where an icon came from, which protocol it uses, or how it was rasterized.
pub(crate) struct RenderContext<'a> {
    pub(crate) icons: &'a mut dyn IconProvider,
}

/// Behavior required by a concrete OSD content type.
///
/// Implement this trait for a new content type, then expose a constructor on
/// `Content`. The renderer does not need another enum match arm.
pub(crate) trait RenderableContent: Any + fmt::Debug + Send + Sync {
    fn surface_size(&self, config: &Config) -> (i32, i32);

    fn render(
        &self,
        renderer: &mut Renderer,
        cr: &Context,
        panel: Rect,
        scale: UiScale,
        context: &mut RenderContext<'_>,
    ) -> Result<(), RenderError>;

    fn clone_box(&self) -> Box<dyn RenderableContent>;
    fn as_any(&self) -> &dyn Any;
    fn eq_content(&self, other: &dyn RenderableContent) -> bool;
    fn type_name(&self) -> &'static str;
}

/// Any notification the OSD can display.
///
/// This wrapper retains the old `Content::Keyboard(...)` and
/// `Content::Level(...)` construction syntax, but it is no longer an enum.
pub struct Content {
    inner: Box<dyn RenderableContent>,
}

impl Content {
    pub(crate) fn new<T>(content: T) -> Self
    where
        T: RenderableContent + 'static,
    {
        Self {
            inner: Box::new(content),
        }
    }

    /// Construct keyboard-layout notification content.
    pub fn keyboard(content: KeyboardContent) -> Self {
        Self::new(content)
    }

    /// Construct volume/brightness notification content.
    pub fn with_level(content: LevelContent) -> Self {
        Self::new(content)
    }

    /// Return the logical surface dimensions required by this content type.
    pub(crate) fn surface_size(&self, config: &Config) -> (i32, i32) {
        self.inner.surface_size(config)
    }

    /// Compatibility constructor for former enum-variant call sites.
    #[allow(non_snake_case)]
    pub fn Keyboard(content: KeyboardContent) -> Self {
        Self::keyboard(content)
    }

    /// Compatibility constructor for former enum-variant call sites.
    #[allow(non_snake_case)]
    pub fn Level(content: LevelContent) -> Self {
        Self::with_level(content)
    }

    /// Construct a level notification for `kind` at `percent` (clamped 0..=100).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn level(kind: LevelKind, percent: u8) -> Self {
        Self::with_level(LevelContent::new(kind, percent))
    }

    /// Render this content through its concrete layout implementation.
    pub(crate) fn render(
        &self,
        renderer: &mut Renderer,
        cr: &Context,
        panel: Rect,
        scale: UiScale,
        icons: &mut dyn IconProvider,
    ) -> Result<(), RenderError> {
        let mut context = RenderContext { icons };
        self.inner.render(renderer, cr, panel, scale, &mut context)
    }

    /// Stable type label for diagnostics and protocol adapters.
    pub fn type_name(&self) -> &'static str {
        self.inner.type_name()
    }

    /// Downcast to a concrete content type when a CLI or IPC adapter needs
    /// access to the payload rather than its rendering behavior.
    pub fn downcast_ref<T: 'static>(&self) -> Option<&T> {
        self.inner.as_any().downcast_ref::<T>()
    }

    /// Access keyboard content without depending on the erased representation.
    pub fn as_keyboard(&self) -> Option<&KeyboardContent> {
        self.downcast_ref::<KeyboardContent>()
    }

    /// Access level content without depending on the erased representation.
    pub fn as_level(&self) -> Option<&LevelContent> {
        self.downcast_ref::<LevelContent>()
    }
}

impl Clone for Content {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone_box(),
        }
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple(self.inner.type_name())
            .field(&self.inner)
            .finish()
    }
}

impl PartialEq for Content {
    fn eq(&self, other: &Self) -> bool {
        self.inner.as_any().type_id() == other.inner.as_any().type_id()
            && self.inner.eq_content(other.inner.as_ref())
    }
}

impl Eq for Content {}

impl From<KeyboardContent> for Content {
    fn from(content: KeyboardContent) -> Self {
        Self::keyboard(content)
    }
}

impl From<LevelContent> for Content {
    fn from(content: LevelContent) -> Self {
        Self::with_level(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_level_content() {
        let content = Content::level(LevelKind::Volume, 120);
        assert_eq!(
            content.as_level(),
            Some(&LevelContent {
                kind: LevelKind::Volume,
                percent: 100,
                mute: crate::level::MuteState::Unmuted,
            })
        );
        assert_eq!(content.type_name(), "Level");
    }

    #[test]
    fn keyboard_and_level_are_distinct() {
        let kb = Content::Keyboard(KeyboardContent::new("BR", "Brasil").unwrap());
        let lv = Content::level(LevelKind::Brightness, 10);
        assert_ne!(kb, lv);
        assert!(kb.as_keyboard().is_some());
        assert!(lv.as_keyboard().is_none());
        assert!(kb.as_level().is_none());
        assert!(lv.as_level().is_some());
    }

    #[test]
    fn content_clone_preserves_value_and_type() {
        let original = Content::level(LevelKind::Brightness, 42);
        let cloned = original.clone();
        assert_eq!(original, cloned);
        assert_eq!(original.type_name(), cloned.type_name());
    }
}
