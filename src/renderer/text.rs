//! Generic text layout, measurement, and rendering for OSD panels.
//!
//! This module owns the Pango/Cairo text pipeline. It knows nothing about a
//! specific content type: callers describe styled lines and a block
//! alignment, then receive prepared drawing instructions.

use std::borrow::Cow;

use cairo::Context;
use pango::{Alignment, EllipsizeMode, FontDescription, Layout as PangoLayout, Weight};

use crate::config::{Color, Material};

use super::geometry::{Align, Rect, UiScale};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Minimum Pango layout width, in device pixels.
const MIN_LAYOUT_WIDTH: i32 = 1;

/// Negative Pango layout height means unlimited height.
const UNBOUNDED_LAYOUT_HEIGHT: i32 = -1;

/// Alpha of the legibility shadow drawn under text on translucent materials.
const TEXT_SHADOW_ALPHA: f64 = 0.35;

/// Shadow offset in logical pixels, converted through [`UiScale`].
const TEXT_SHADOW_OFFSET: f64 = 1.0;

// ---------------------------------------------------------------------------
// Text descriptions
// ---------------------------------------------------------------------------

/// Styling for one line of text. `size` is expressed in device pixels.
#[derive(Clone, Copy)]
pub(crate) struct TextStyle<'a> {
    pub(crate) font: &'a str,
    pub(crate) size: f64,
    pub(crate) weight: i32,
    pub(crate) color: Color,
}

/// One styled line inside a [`TextBlock`].
pub(crate) struct TextLine<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(crate) style: TextStyle<'a>,
    pub(crate) align: Alignment,
}

/// A group of lines laid out together inside a rectangle.
pub(crate) struct TextBlock<'a> {
    pub(crate) lines: Vec<TextLine<'a>>,
    pub(crate) gap: f64,
    pub(crate) align: Align,
    pub(crate) min_y: Option<f64>,
}

/// Configuration required to shape and render one text element.
///
/// `size` and `width` are expressed in device pixels.
pub(crate) struct TextParams<'a> {
    pub(crate) font: &'a str,
    pub(crate) size: f64,
    pub(crate) weight: i32,
    pub(crate) color: Color,
    pub(crate) width: f64,
    pub(crate) alignment: Alignment,
}

/// A prepared text drawing instruction.
pub(crate) struct TextDraw<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) params: TextParams<'a>,
}

impl<'a> TextBlock<'a> {
    pub(crate) fn new(lines: Vec<TextLine<'a>>, gap: f64, align: Align) -> Self {
        Self {
            lines,
            gap: gap.max(0.0),
            align,
            min_y: None,
        }
    }

    /// Clamps the block's top edge to at least `y` device pixels.
    pub(crate) fn with_min_y(mut self, y: f64) -> Self {
        self.min_y = Some(y);
        self
    }

    /// Total rendered height, including inter-line gaps.
    pub(crate) fn measure(&self, cr: &Context, width: f64) -> f64 {
        let mut total = 0.0;
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                total += self.gap;
            }
            let params = params_for(line, width);
            total += measure_text_height(cr, line.text.as_ref(), &params);
        }
        total
    }

    /// Measures and positions every line inside `area`.
    ///
    /// Each line uses `area.w` as its Pango layout width.
    pub(crate) fn layout(&self, cr: &Context, area: Rect) -> Vec<TextDraw<'a>> {
        let total = self.measure(cr, area.w);
        let aligned = match self.align {
            Align::Start => area.y,
            Align::Center => area.y + (area.h - total) / 2.0,
            Align::End => area.y + area.h - total,
        };
        let mut y = self.min_y.map_or(aligned, |minimum| aligned.max(minimum));

        let mut draws = Vec::with_capacity(self.lines.len());
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                y += self.gap;
            }
            let params = params_for(line, area.w);
            let height = measure_text_height(cr, line.text.as_ref(), &params);
            draws.push(TextDraw {
                text: line.text.clone(),
                x: area.x,
                y,
                params,
            });
            y += height;
        }
        draws
    }
}

fn params_for<'a>(line: &TextLine<'a>, width: f64) -> TextParams<'a> {
    TextParams {
        font: line.style.font,
        size: line.style.size,
        weight: line.style.weight,
        color: line.style.color,
        width,
        alignment: line.align,
    }
}

// ---------------------------------------------------------------------------
// Pango layout construction
// ---------------------------------------------------------------------------

/// Creates a Pango layout with the common OSD typography settings.
fn make_layout(
    cr: &Context,
    family: &str,
    text: &str,
    size: f64,
    weight: i32,
    width: f64,
) -> PangoLayout {
    let layout = pangocairo::functions::create_layout(cr);

    let mut description = FontDescription::new();
    description.set_family(family);
    description.set_weight(pango_weight(weight));
    description.set_absolute_size(size * f64::from(pango::SCALE));

    layout.set_font_description(Some(&description));
    layout.set_text(text);
    layout.set_width((width.round() as i32).max(MIN_LAYOUT_WIDTH) * pango::SCALE);
    layout.set_height(UNBOUNDED_LAYOUT_HEIGHT);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_single_paragraph_mode(true);
    layout.set_auto_dir(true);

    layout
}

/// Creates a configured Pango layout from a text description.
///
/// This is the common entry point for both measurement and drawing, ensuring
/// that the measured text uses the same configuration as the rendered text.
fn create_text_layout(cr: &Context, text: &str, params: &TextParams<'_>) -> PangoLayout {
    let layout = make_layout(
        cr,
        params.font,
        text,
        params.size,
        params.weight,
        params.width,
    );

    layout.set_alignment(params.alignment);

    layout
}

// ---------------------------------------------------------------------------
// Measurement
// ---------------------------------------------------------------------------

/// Measures the rendered text height in device pixels.
fn measure_text_height(cr: &Context, text: &str, params: &TextParams<'_>) -> f64 {
    let layout = create_text_layout(cr, text, params);
    f64::from(layout.pixel_extents().1.height())
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// Draws a prepared text instruction using the shared Pango layout pipeline.
pub(crate) fn draw_text(cr: &Context, draw: &TextDraw<'_>) {
    let layout = create_text_layout(cr, draw.text.as_ref(), &draw.params);

    let (r, g, b, a) = draw.params.color.rgba_f64();
    cr.set_source_rgba(r, g, b, a);
    cr.move_to(draw.x, draw.y);

    pangocairo::functions::update_layout(cr, &layout);
    pangocairo::functions::show_layout(cr, &layout);
}

/// Draws text with a material-appropriate legibility treatment.
///
/// Solid panels need no help; translucent and simulated materials get a
/// subtle dark offset pass underneath the glyphs.
pub(crate) fn draw_text_for_material(
    cr: &Context,
    draw: &TextDraw<'_>,
    material: Material,
    scale: UiScale,
) {
    if material != Material::Solid {
        draw_text_shadow(cr, draw, scale.apply(TEXT_SHADOW_OFFSET));
    }
    draw_text(cr, draw);
}

fn draw_text_shadow(cr: &Context, draw: &TextDraw<'_>, offset: f64) {
    let shadow = TextDraw {
        text: draw.text.clone(),
        x: draw.x + offset,
        y: draw.y + offset,
        params: TextParams {
            font: draw.params.font,
            size: draw.params.size,
            weight: draw.params.weight,
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: (TEXT_SHADOW_ALPHA * 255.0).round() as u8,
            },
            width: draw.params.width,
            alignment: draw.params.alignment,
        },
    };
    draw_text(cr, &shadow);
}

// ---------------------------------------------------------------------------
// Font conversion
// ---------------------------------------------------------------------------

/// Maps configured CSS-style font weights to Pango weights.
fn pango_weight(weight: i32) -> Weight {
    match weight {
        100 => Weight::Thin,
        200 => Weight::Ultralight,
        300 => Weight::Light,
        350 => Weight::Semilight,
        380 => Weight::Book,
        400 => Weight::Normal,
        500 => Weight::Medium,
        600 => Weight::Semibold,
        700 => Weight::Bold,
        800 => Weight::Ultrabold,
        900 => Weight::Heavy,
        1000 => Weight::Ultraheavy,
        other => Weight::__Unknown(other),
    }
}
