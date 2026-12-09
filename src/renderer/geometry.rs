//! Geometry primitives and layout helpers for OSD panels.
//!
//! This module is independent of Cairo, Pango, and any specific content type.
//! It converts logical configuration values and device-space panel bounds into
//! rectangles consumed by the rendering layer.

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Lowest accepted UI scale factor.
const MIN_UI_SCALE: f64 = 1.0;

/// Smallest width or height a rectangle may have, in device pixels. Keeps
/// degenerate configurations from producing zero or negative extents.
const MIN_EXTENT: f64 = 1.0;

/// Space reserved around the panel for the drop shadow, in logical pixels.
const SHADOW_INSET: f64 = 6.0;

/// Smallest icon container, in logical pixels, for every OSD type.
pub(crate) const MIN_CONTAINER_SIZE: f64 = 4.0;

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

/// Converts logical dimensions into device pixels.
///
/// The factor is clamped to at least [`MIN_UI_SCALE`] on construction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiScale(f64);

impl UiScale {
    pub(crate) fn new(scale: f64) -> Self {
        Self(scale.max(MIN_UI_SCALE))
    }

    /// Converts a logical dimension into device pixels.
    pub(crate) fn apply(self, value: impl Into<f64>) -> f64 {
        value.into() * self.0
    }

    /// Returns the raw factor, for APIs that need a plain `f64`.
    pub(crate) fn factor(self) -> f64 {
        self.0
    }
}

/// Per-edge spacing, expressed in device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Insets {
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
    pub(crate) left: f64,
}

impl Insets {
    pub(crate) fn all(value: f64) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }
}

/// A rectangle expressed in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

impl Rect {
    pub(crate) fn right(self) -> f64 {
        self.x + self.w
    }

    pub(crate) fn bottom(self) -> f64 {
        self.y + self.h
    }

    /// Shrinks the rect by `amount` on every side.
    ///
    /// Guarantees positive extents (`w` and `h` are at least [`MIN_EXTENT`]),
    /// **not containment**: the origin always moves by `amount`, so for an
    /// `amount` larger than half of either dimension the result extends past
    /// the original rect's right and bottom edges. Callers that need the
    /// result to stay inside `self` must validate their padding first.
    pub(crate) fn inset(self, amount: f64) -> Rect {
        self.inset_by(Insets::all(amount))
    }

    /// Shrinks the rect by per-edge insets.
    ///
    /// Like [`Rect::inset`], this guarantees positive extents rather than
    /// containment.
    pub(crate) fn inset_by(self, insets: Insets) -> Rect {
        Rect {
            x: self.x + insets.left,
            y: self.y + insets.top,
            w: (self.w - insets.left - insets.right).max(MIN_EXTENT),
            h: (self.h - insets.top - insets.bottom).max(MIN_EXTENT),
        }
    }

    /// X coordinate at which an element of width `w` is centred in this rect.
    pub(crate) fn x_centered(self, w: f64) -> f64 {
        self.x + (self.w - w) / 2.0
    }

    /// Y coordinate at which an element of height `h` is centred in this rect.
    pub(crate) fn y_centered(self, h: f64) -> f64 {
        self.y + (self.h - h) / 2.0
    }

    /// A `w` x `h` rect centred inside `self`.
    pub(crate) fn centered(self, w: f64, h: f64) -> Rect {
        Rect {
            x: self.x_centered(w),
            y: self.y_centered(h),
            w,
            h,
        }
    }
}

/// The circular icon container and the glyph box centred inside it.
///
/// Shared by every OSD type, so badge drawing depends on this and not on a
/// specific layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct IconSlot {
    pub(crate) container: Rect,
    pub(crate) icon: Rect,
}

impl IconSlot {
    /// Builds a slot from a container rect and the desired glyph size, which
    /// is clamped so the glyph never exceeds the container.
    pub(crate) fn new(container: Rect, icon_size: f64) -> Self {
        let size = icon_size.min(container.w);
        Self {
            container,
            icon: container.centered(size, size),
        }
    }
}

// ---------------------------------------------------------------------------
// Stack layout
// ---------------------------------------------------------------------------

/// Main axis along which a [`Stack`] distributes items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum Axis {
    Horizontal,
    Vertical,
}

/// Alignment of a stack when no item fills the remaining space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Start,
    Center,
    #[allow(dead_code)]
    End,
}

impl Align {
    fn factor(self) -> f64 {
        match self {
            Align::Start => 0.0,
            Align::Center => 0.5,
            Align::End => 1.0,
        }
    }
}

/// How much main-axis space one stack item consumes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Track {
    Fixed(f64),
    Fill,
}

/// One item in a [`Stack`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StackItem {
    track: Track,
    gap_before: f64,
}

impl StackItem {
    pub(crate) fn fixed(size: f64) -> Self {
        Self {
            track: Track::Fixed(size),
            gap_before: 0.0,
        }
    }

    pub(crate) fn fill() -> Self {
        Self {
            track: Track::Fill,
            gap_before: 0.0,
        }
    }

    /// Adds space before this item on the main axis.
    pub(crate) fn gap_before(self, gap: f64) -> Self {
        Self {
            gap_before: self.gap_before.max(0.0) + gap.max(0.0),
            ..self
        }
    }
}

/// A simple one-dimensional layout that splits an area into item rectangles.
///
/// Items span the full cross axis. Content code can centre a fixed-size
/// element inside its slot with [`Rect::centered`] when it needs a smaller
/// cross-axis extent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stack {
    axis: Axis,
    align: Align,
    min_start: Option<f64>,
}

impl Stack {
    pub(crate) fn horizontal() -> Self {
        Self {
            axis: Axis::Horizontal,
            align: Align::Start,
            min_start: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn vertical() -> Self {
        Self {
            axis: Axis::Vertical,
            align: Align::Start,
            min_start: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn with_align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// Sets an absolute lower bound for the main-axis origin.
    #[allow(dead_code)]
    pub(crate) fn with_min_start(mut self, start: f64) -> Self {
        self.min_start = Some(start);
        self
    }

    /// Splits `area` along the stack axis into one rect per item.
    ///
    /// `Fixed` tracks keep their size; `Fill` tracks share the remaining
    /// space. When no track fills, `align` controls the main-axis position
    /// inside `area`.
    pub(crate) fn split(&self, area: Rect, items: &[StackItem]) -> Vec<Rect> {
        let (start, length, cross_start, cross_length) = match self.axis {
            Axis::Horizontal => (area.x, area.w, area.y, area.h),
            Axis::Vertical => (area.y, area.h, area.x, area.w),
        };

        let gaps: f64 = items.iter().map(|item| item.gap_before).sum();
        let fixed: f64 = items
            .iter()
            .filter_map(|item| match item.track {
                Track::Fixed(size) => Some(size.max(0.0)),
                Track::Fill => None,
            })
            .sum();
        let fill_count = items
            .iter()
            .filter(|item| matches!(item.track, Track::Fill))
            .count();

        let remaining = (length - fixed - gaps).max(0.0);
        let fill_size = if fill_count > 0 {
            remaining / fill_count as f64
        } else {
            0.0
        };
        let total = fixed + gaps + fill_size * fill_count as f64;

        let mut cursor = if fill_count > 0 {
            start
        } else {
            start + (length - total) * self.align.factor()
        };
        if let Some(min_start) = self.min_start {
            cursor = cursor.max(min_start);
        }

        items
            .iter()
            .map(|item| {
                cursor += item.gap_before;
                let size = match item.track {
                    Track::Fixed(size) => size.max(0.0),
                    Track::Fill => fill_size,
                };
                let rect = match self.axis {
                    Axis::Horizontal => Rect {
                        x: cursor,
                        y: cross_start,
                        w: size,
                        h: cross_length,
                    },
                    Axis::Vertical => Rect {
                        x: cross_start,
                        y: cursor,
                        w: cross_length,
                        h: size,
                    },
                };
                cursor += size;
                rect
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Panel computation
// ---------------------------------------------------------------------------

/// Computes the panel bounds in device pixels.
///
/// `width` and `height` are logical dimensions; `scale` converts them to
/// device pixels. The returned rectangle excludes the shadow inset.
pub(crate) fn compute_panel_rect(
    width: i32,
    height: i32,
    scale: UiScale,
    has_shadow: bool,
) -> Rect {
    let surface = Rect {
        x: 0.0,
        y: 0.0,
        w: scale.apply(width),
        h: scale.apply(height),
    };
    let inset = if has_shadow {
        scale.apply(SHADOW_INSET)
    } else {
        0.0
    };
    surface.inset(inset)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 0.001;

    #[test]
    fn ui_scale_is_clamped_to_minimum() {
        assert_eq!(UiScale::new(0.25).factor(), 1.0);
        assert_eq!(UiScale::new(2.0).apply(10), 20.0);
    }

    #[test]
    fn rect_inset_and_centered() {
        let r = Rect {
            x: 10.0,
            y: 10.0,
            w: 100.0,
            h: 50.0,
        };
        let i = r.inset(5.0);
        assert_eq!((i.x, i.y, i.w, i.h), (15.0, 15.0, 90.0, 40.0));
        let c = r.centered(20.0, 10.0);
        assert_eq!((c.x, c.y), (50.0, 30.0));
        assert!(r.inset(1000.0).w >= MIN_EXTENT);
    }

    #[test]
    fn panel_with_shadow_is_inset() {
        let p = compute_panel_rect(300, 90, UiScale::new(1.0), true);
        assert_eq!(p.x, SHADOW_INSET);
        assert_eq!(p.w, 288.0);
        assert_eq!(p.h, 78.0);
    }

    #[test]
    fn rect_inset_guarantees_extent_not_containment() {
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let i = r.inset(100.0);
        assert_eq!((i.w, i.h), (MIN_EXTENT, MIN_EXTENT));
        // Documented limitation: the origin still moved by `amount`.
        assert!(i.right() > r.right());
    }

    #[test]
    fn horizontal_stack_distributes_fixed_and_fill() {
        let area = Rect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 40.0,
        };
        let parts = Stack::horizontal().split(
            area,
            &[StackItem::fixed(30.0), StackItem::fill().gap_before(10.0)],
        );
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0],
            Rect {
                x: 10.0,
                y: 20.0,
                w: 30.0,
                h: 40.0
            }
        );
        assert_eq!(
            parts[1],
            Rect {
                x: 50.0,
                y: 20.0,
                w: 60.0,
                h: 40.0
            }
        );
    }

    #[test]
    fn vertical_stack_centres_fixed_content() {
        let area = Rect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 100.0,
        };
        let parts = Stack::vertical().with_align(Align::Center).split(
            area,
            &[
                StackItem::fixed(20.0),
                StackItem::fixed(10.0).gap_before(10.0),
            ],
        );
        assert_eq!(parts[0].y, 50.0);
        assert_eq!(parts[1].y, 80.0);
        assert!((parts[0].x - area.x).abs() < EPS);
        assert!((parts[0].w - area.w).abs() < EPS);
    }

    #[test]
    fn stack_respects_min_start() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let parts = Stack::vertical()
            .with_align(Align::Center)
            .with_min_start(5.0)
            .split(area, &[StackItem::fixed(10.0)]);
        assert_eq!(parts[0].y, 45.0);

        let parts = Stack::vertical()
            .with_min_start(60.0)
            .split(area, &[StackItem::fixed(10.0)]);
        assert_eq!(parts[0].y, 60.0);
    }

    #[test]
    fn icon_slot_centres_and_clamps_glyph() {
        let container = Rect {
            x: 0.0,
            y: 0.0,
            w: 50.0,
            h: 50.0,
        };
        let slot = IconSlot::new(container, 30.0);
        assert_eq!(
            slot.icon,
            Rect {
                x: 10.0,
                y: 10.0,
                w: 30.0,
                h: 30.0
            }
        );
        let clamped = IconSlot::new(container, 100.0);
        assert_eq!(clamped.icon, container);
    }
}
