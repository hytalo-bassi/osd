//! Panel backgrounds, borders, and shadows.

use cairo::Context;

use crate::config::Color;

use super::draw::{rounded_rect, ColorExt};
use super::geometry::{Rect, UiScale};

const BORDER_WIDTH: f64 = 1.0;
const BORDER_INSET: f64 = BORDER_WIDTH / 2.0;

const SHADOW_LAYERS: u32 = 5;
const SHADOW_LAYER_SPREAD: f64 = 1.1; // logical px per layer
const SHADOW_LAYER_ALPHA: f64 = 0.10; // fraction of the base alpha
const SHADOW_Y_OFFSET: f64 = 1.0; // logical px
const SHADOW_RADIUS: f64 = 16.0; // logical px

/// Colors used by a panel background and border.
#[derive(Clone, Copy)]
pub(crate) struct PanelColors {
    pub(crate) background: Color,
    pub(crate) border: Color,
}

/// Device-space border metrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PanelStyle {
    pub(crate) border_width: f64,
    pub(crate) border_inset: f64,
}

impl PanelStyle {
    /// Standard border inset by half its stroke width.
    pub(crate) fn inset(scale: UiScale) -> Self {
        Self {
            border_width: scale.apply(BORDER_WIDTH),
            border_inset: scale.apply(BORDER_INSET),
        }
    }

    /// Border stroked directly on the panel edge.
    pub(crate) fn flush(scale: UiScale) -> Self {
        Self {
            border_width: scale.apply(BORDER_WIDTH),
            border_inset: 0.0,
        }
    }
}

/// Draws a panel background and its border.
///
/// Geometry and radius are expressed in device pixels.
pub(crate) fn draw_panel(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
    style: PanelStyle,
) -> Result<(), cairo::Error> {
    if !colors.background.is_transparent() {
        rounded_rect(cr, panel, radius);
        cr.set_source_rgba_color(colors.background);
        cr.fill()?;
    }

    if !colors.border.is_transparent() {
        let border_rect = panel.inset(style.border_inset);
        rounded_rect(cr, border_rect, (radius - style.border_inset).max(0.0));
        cr.set_source_rgba_color(colors.border);
        cr.set_line_width(style.border_width);
        cr.stroke()?;
    }

    Ok(())
}

/// Draws a panel shadow using progressively expanded rounded rectangles.
///
/// Panel geometry is expressed in device pixels. Shadow dimensions and
/// offsets are defined in logical pixels and converted through `UiScale`.
pub(crate) fn draw_shadow(
    cr: &Context,
    panel: Rect,
    color: Color,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    if color.is_transparent() {
        return Ok(());
    }

    let (r, g, b, a) = color.rgba_f64();

    for layer in (0..SHADOW_LAYERS).rev() {
        let expand = scale.apply(f64::from(layer) * SHADOW_LAYER_SPREAD);

        let rect = Rect {
            x: panel.x - expand,
            y: panel.y - expand + scale.apply(SHADOW_Y_OFFSET),
            w: panel.w + expand * 2.0,
            h: panel.h + expand * 2.0,
        };

        rounded_rect(cr, rect, scale.apply(SHADOW_RADIUS));
        cr.set_source_rgba(r, g, b, a * SHADOW_LAYER_ALPHA);
        cr.fill()?;
    }

    Ok(())
}
