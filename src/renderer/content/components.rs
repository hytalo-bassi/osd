//! Reusable layout components (Spacer, Separator) for OSD layouts.

use crate::renderer::{Rect, UiScale};

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spacer {
    pub(crate) width: f64,
}

#[allow(dead_code)]
impl Spacer {
    pub(crate) fn new(width: f64) -> Self {
        Self { width }
    }

    pub(crate) fn layout(&self, scale: UiScale) -> f64 {
        scale.apply(self.width).max(0.0)
    }
}

/// A vertical dividing line, exactly one logical pixel wide.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Separator;

#[allow(dead_code)]
impl Separator {
    pub(crate) fn new() -> Self {
        Self
    }

    /// Computes the layout rect for the separator given the vertical content area and scale.
    pub(crate) fn layout(&self, content: Rect, scale: UiScale) -> Rect {
        let width = scale.apply(1.0).max(1.0);
        Rect {
            x: content.x + (content.w - width) / 2.0,
            y: content.y,
            w: width,
            h: content.h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacer_applies_scale() {
        let spacer = Spacer::new(12.0);
        assert_eq!(spacer.layout(UiScale::new(2.0)), 24.0);
        assert_eq!(spacer.layout(UiScale::new(1.0)), 12.0);
    }

    #[test]
    fn separator_geometry() {
        let content = Rect { x: 10.0, y: 20.0, w: 100.0, h: 50.0 };
        let sep = Separator::new();
        let rect = sep.layout(content, UiScale::new(1.0));
        assert_eq!(rect.w, 1.0);
        assert_eq!(rect.h, 50.0);
        assert_eq!(rect.y, 20.0);
    }
}
