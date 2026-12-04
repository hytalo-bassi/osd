//! Generic icon loading and rendering.

use std::path::Path;

use cairo::Context;
use log::warn;

use crate::config::Color;
use crate::icons::{self, IconSource};

use super::draw::circle;
use super::geometry::{IconSlot, Rect};

/// Visual styling for a circular icon container.
#[derive(Clone, Copy)]
pub(crate) struct IconContainerStyle {
    pub(crate) fill: Color,
    pub(crate) fill_alpha: f64,
    pub(crate) border: Color,
    pub(crate) border_alpha: f64,
    /// Stroke width in device pixels.
    pub(crate) border_width: f64,
    /// Inset applied to the border radius, in device pixels.
    pub(crate) border_inset: f64,
}

impl IconContainerStyle {
    /// A tinted container whose border is inset by half its stroke width.
    pub(crate) fn tinted(
        color: Color,
        fill_alpha: f64,
        border_alpha: f64,
        border_width: f64,
    ) -> Self {
        Self {
            fill: color,
            fill_alpha,
            border: color,
            border_alpha,
            border_width,
            border_inset: border_width / 2.0,
        }
    }
}

pub(crate) struct IconState {
    source: Option<IconSource>,
}

#[derive(Clone, Copy)]
struct CircleGeometry {
    x: f64,
    y: f64,
    radius: f64,
}

impl CircleGeometry {
    fn from_rect(rect: Rect) -> Self {
        Self {
            x: rect.x + rect.w / 2.0,
            y: rect.y + rect.h / 2.0,
            radius: rect.w.min(rect.h) / 2.0,
        }
    }
}

fn set_tinted_source(cr: &Context, color: Color, alpha: f64) {
    let (r, g, b, a) = color.rgba_f64();
    cr.set_source_rgba(r, g, b, a * alpha);
}

impl IconState {
    pub(crate) fn new(path: Option<&Path>) -> Self {
        Self {
            source: path.and_then(icons::load),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self) -> bool {
        self.source.is_some()
    }

    /// Draws the custom icon if one is loaded.
    ///
    /// Returns `false` when the caller should draw its built-in fallback.
    pub(crate) fn draw(&mut self, cr: &Context, rect: Rect) -> Result<bool, cairo::Error> {
        let Some(source) = self.source.as_ref() else {
            return Ok(false);
        };

        let width = rect.w.round().max(1.0) as u32;
        let height = rect.h.round().max(1.0) as u32;

        let Some(surface) = source.rasterize(width, height) else {
            warn!("Failed to rasterize icon; disabling it");
            self.source = None;
            return Ok(false);
        };

        cr.set_source_surface(&surface, rect.x, rect.y)?;
        cr.paint()?;

        Ok(true)
    }
}

pub(crate) fn draw_icon_container(
    cr: &Context,
    slot: IconSlot,
    style: IconContainerStyle,
) -> Result<(), cairo::Error> {
    let geometry = CircleGeometry::from_rect(slot.container);

    circle(cr, geometry.x, geometry.y, geometry.radius);
    set_tinted_source(cr, style.fill, style.fill_alpha);
    cr.fill()?;

    if style.border_width > 0.0 && style.border_alpha > 0.0 {
        circle(
            cr,
            geometry.x,
            geometry.y,
            (geometry.radius - style.border_inset).max(0.0),
        );
        set_tinted_source(cr, style.border, style.border_alpha);
        cr.set_line_width(style.border_width);
        cr.stroke()?;
    }

    Ok(())
}

/// Saves the context and clips to the circular icon container.
///
/// The caller is responsible for restoring the context.
pub(crate) fn clip_icon_container(cr: &Context, slot: IconSlot) -> Result<(), cairo::Error> {
    let geometry = CircleGeometry::from_rect(slot.container);

    cr.save()?;
    circle(cr, geometry.x, geometry.y, geometry.radius);
    cr.clip();

    Ok(())
}
