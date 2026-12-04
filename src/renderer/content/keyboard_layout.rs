//! Keyboard-layout content rendering.
//!
//! This file owns everything specific to the keyboard OSD: its geometry, text
//! block, built-in fallback glyph, and `RenderableContent` implementation.

use std::borrow::Cow;

use cairo::Context;
use pango::Alignment;

use crate::config::{Config, Geometry};
use crate::keyboard_layout::Content as KeyboardContent;
use crate::renderer::{
    clip_icon_container, draw_icon_container, draw_text, rounded_rect, Align, ColorExt,
    IconContainerStyle, IconSlot, Insets, PanelStyle, Rect, RenderError, Renderer, Stack,
    StackItem, TextBlock, TextLine, TextStyle, UiScale, MIN_CONTAINER_SIZE,
};

use super::RenderableContent;

/// Width kept free for the text column when the icon container has to shrink,
/// in logical pixels.
const MIN_TEXT_WIDTH: f64 = 8.0;

/// Floor applied when shrinking the container to make room for the text
/// column, in logical pixels.
const MIN_KEYBOARD_CONTAINER_SIZE: f64 = 6.0;

/// Relative spacing between the acronym and full name.
const TEXT_GAP_RATIO: f64 = 0.06;

/// Minimum text gap, in logical pixels.
const MIN_TEXT_GAP: f64 = 1.0;

/// Maximum text gap, in logical pixels.
const MAX_TEXT_GAP: f64 = 6.0;

/// Minimum distance between text and the panel's top edge, in logical pixels.
const MIN_TOP_MARGIN: f64 = 1.0;

/// Keyboard geometry inside an already-computed panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct KeyboardLayout {
    pub(crate) slot: IconSlot,
    pub(crate) text: Rect,
}

/// Computes keyboard geometry inside an existing panel rectangle.
pub(crate) fn compute_keyboard_layout(
    config: &Geometry,
    panel: Rect,
    scale: UiScale,
) -> KeyboardLayout {
    let padding = scale.apply(config.padding);
    let spacing = scale.apply(config.spacing);
    let content = panel.inset_by(Insets::all(padding));

    let container_size = scale
        .apply(config.icon_container_size)
        .min(content.h)
        .min(
            (content.w - spacing - scale.apply(MIN_TEXT_WIDTH))
                .max(scale.apply(MIN_KEYBOARD_CONTAINER_SIZE)),
        )
        .max(scale.apply(MIN_CONTAINER_SIZE));

    let parts = Stack::horizontal().split(
        content,
        &[
            StackItem::fixed(container_size),
            StackItem::fill().gap_before(spacing),
        ],
    );

    let slot = IconSlot::new(
        parts[0].centered(container_size, container_size),
        scale.apply(config.icon_size),
    );

    KeyboardLayout {
        slot,
        text: parts[1],
    }
}

fn text_block<'a>(
    config: &'a Config,
    panel: Rect,
    content: &'a KeyboardContent,
    scale: UiScale,
) -> TextBlock<'a> {
    let acronym_size = scale.apply(config.typography.acronym_size);

    let acronym = TextLine {
        text: Cow::Borrowed(&content.acronym),
        style: TextStyle {
            font: &config.typography.family,
            size: acronym_size,
            weight: config.typography.acronym_weight,
            color: config.colors.foreground,
        },
        align: Alignment::Left,
    };

    let name = TextLine {
        text: Cow::Borrowed(&content.full_name),
        style: TextStyle {
            font: &config.typography.family,
            size: scale.apply(config.typography.full_name_size),
            weight: config.typography.full_name_weight,
            color: config.colors.secondary,
        },
        align: Alignment::Left,
    };

    let gap =
        (acronym_size * TEXT_GAP_RATIO).clamp(scale.apply(MIN_TEXT_GAP), scale.apply(MAX_TEXT_GAP));

    TextBlock::new(vec![acronym, name], gap, Align::Center)
        .with_min_y(panel.y + scale.apply(MIN_TOP_MARGIN))
}

impl RenderableContent for KeyboardContent {
    fn surface_size(&self, config: &Config) -> (i32, i32) {
        (config.geometry.width, config.geometry.height)
    }

    fn render(
        &self,
        renderer: &mut Renderer,
        cr: &Context,
        panel: Rect,
        scale: UiScale,
    ) -> Result<(), RenderError> {
        let layout = compute_keyboard_layout(&renderer.config().geometry, panel, scale);
        let radius = scale.apply(renderer.config().geometry.radius);
        renderer.draw_panel(cr, panel, radius, PanelStyle::inset(scale))?;

        let style = {
            let config = renderer.config();
            IconContainerStyle::tinted(config.colors.primary, 0.20, 0.40, scale.apply(1.0))
        };
        draw_icon_container(cr, layout.slot, style)?;
        clip_icon_container(cr, layout.slot)?;

        if !renderer.icon_mut().draw(cr, layout.slot.icon)? {
            let config = renderer.config();
            draw_builtin_keyboard(
                cr,
                layout.slot.icon,
                config.colors.background,
                config.colors.primary,
                scale,
            )?;
        }
        cr.restore()?;

        let config = renderer.config();
        let block = text_block(config, panel, self, scale);
        for draw in block.layout(cr, layout.text) {
            draw_text(cr, &draw);
        }

        Ok(())
    }

    fn clone_box(&self) -> Box<dyn RenderableContent> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn eq_content(&self, other: &dyn RenderableContent) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }

    fn type_name(&self) -> &'static str {
        "Keyboard"
    }
}

fn draw_builtin_keyboard(
    cr: &Context,
    rect: Rect,
    body_color: crate::config::Color,
    key_color: crate::config::Color,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    let body = Rect {
        x: rect.x,
        y: rect.y + rect.h * 0.15,
        w: rect.w,
        h: rect.h * 0.70,
    };
    let radius = (body.h * 0.18).max(scale.factor());
    rounded_rect(cr, body, radius);
    cr.set_source_rgba_color(body_color);
    cr.fill()?;

    // Bright accent keys make the keyboard read clearly at small sizes.
    let inset = body.h * 0.16;
    let gap = body.h * 0.07;
    let key_w = (body.w - inset * 2.0 - gap * 3.0) / 4.0;
    let key_h = (body.h - inset * 2.0 - gap * 2.0) / 3.0;
    if key_w <= 0.0 || key_h <= 0.0 {
        return Ok(());
    }
    for row in 0..3 {
        for column in 0..4 {
            if row == 2 && column == 1 {
                continue;
            }
            let key = Rect {
                x: body.x + inset + column as f64 * (key_w + gap),
                y: body.y + inset + row as f64 * (key_h + gap),
                w: key_w,
                h: key_h,
            };
            rounded_rect(cr, key, (key_h * 0.2).max(0.5 * scale.factor()));
            cr.set_source_rgba_color(key_color);
            cr.fill()?;
        }
    }
    // Space bar.
    let space = Rect {
        x: body.x + inset + (key_w + gap),
        y: body.y + inset + 2.0 * (key_h + gap),
        w: key_w * 2.0 + gap,
        h: key_h,
    };
    rounded_rect(cr, space, (key_h * 0.2).max(0.5 * scale.factor()));
    cr.set_source_rgba_color(key_color);
    cr.fill()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::compute_panel_rect;

    fn panel(width: i32, height: i32, scale: f64) -> (Rect, UiScale) {
        let scale = UiScale::new(scale);
        (compute_panel_rect(width, height, scale, false), scale)
    }

    fn keyboard(scale: f64) -> KeyboardLayout {
        let (panel, scale) = panel(300, 90, scale);
        compute_keyboard_layout(&Config::default().geometry, panel, scale)
    }

    #[test]
    fn keyboard_layout_is_balanced() {
        let l = keyboard(1.0);
        assert_eq!(
            l.slot.container,
            Rect {
                x: 16.0,
                y: 18.0,
                w: 54.0,
                h: 54.0
            }
        );
        assert_eq!(l.text.x, 84.0);
        assert_eq!(l.text.w, 200.0);
        assert_eq!(l.slot.icon.w, 30.0);
        assert_eq!(l.slot.icon.x, 28.0);
        assert_eq!(l.slot.icon.y, 30.0);
    }

    #[test]
    fn keyboard_layout_scales_uniformly() {
        let one = keyboard(1.0);
        let two = keyboard(2.0);
        assert_eq!(two.slot.container.x, one.slot.container.x * 2.0);
        assert_eq!(two.text.w, one.text.w * 2.0);
        assert_eq!(two.slot.icon.w, one.slot.icon.w * 2.0);
    }

    #[test]
    fn tiny_keyboard_geometry_stays_positive() {
        let mut config = Config::default();
        config.geometry.padding = 16;
        config.geometry.icon_container_size = 54;
        let (panel, scale) = panel(80, 40, 1.0);
        let l = compute_keyboard_layout(&config.geometry, panel, scale);
        assert!(l.slot.container.w > 0.0);
        assert!(l.text.w > 0.0);
        assert!(l.slot.icon.w > 0.0);
        assert!(l.slot.container.bottom() <= panel.bottom() + 0.01);
    }
}
