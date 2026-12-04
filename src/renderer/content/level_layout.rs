//! Volume/brightness level content rendering.
//!
//! This file owns everything specific to the level OSD: its geometry, text
//! block, sun/speaker glyphs, slider, and `RenderableContent` implementation.

use std::borrow::Cow;
use std::f64::consts::PI;

use cairo::Context;
use pango::Alignment;

use crate::config::{Color, Config, LevelConfig, LevelSlider};
use crate::level::{LevelContent, LevelKind};
use crate::renderer::{
    draw_icon_container, draw_text, rounded_rect, Align, ColorExt, IconContainerStyle, IconSlot,
    Insets, PanelStyle, Rect, RenderError, Renderer, Stack, StackItem, TextBlock, TextLine,
    TextStyle, UiScale, MIN_CONTAINER_SIZE,
};

use super::RenderableContent;

/// Minimum gap between the panel's top edge and its content, in logical pixels.
const MIN_TOP_MARGIN: f64 = 1.0;

/// Level geometry inside an already-computed panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LevelLayout {
    pub(crate) slot: IconSlot,
    pub(crate) slider: Rect,
    pub(crate) text: Rect,
}

/// Computes volume/brightness geometry inside an existing panel rectangle.
pub(crate) fn compute_level_layout(
    config: &LevelConfig,
    panel: Rect,
    scale: UiScale,
) -> LevelLayout {
    let padding = scale.apply(config.padding);
    let content = panel.inset_by(Insets::all(padding));

    let text_size = scale.apply(config.text.size);
    let text_gap = scale.apply(config.text.gap);
    let slider_h = scale.apply(config.slider.height).min(content.h);
    let slider_w = scale.apply(config.slider.width).min(content.w);
    let slider_gap = scale.apply(config.slider.gap);

    let container_size = scale
        .apply(config.icon_container_size)
        .min(content.h - slider_h - slider_gap - text_gap - text_size)
        .min(content.w)
        .max(scale.apply(MIN_CONTAINER_SIZE));

    let parts = Stack::vertical()
        .with_align(Align::Center)
        .with_min_start(panel.y + scale.apply(MIN_TOP_MARGIN))
        .split(
            content,
            &[
                StackItem::fixed(container_size),
                StackItem::fixed(slider_h).gap_before(slider_gap),
                StackItem::fixed(text_size).gap_before(text_gap),
            ],
        );

    let slot = IconSlot::new(
        parts[0].centered(container_size, container_size),
        scale.apply(config.icon_size),
    );

    LevelLayout {
        slot,
        slider: parts[1].centered(slider_w, slider_h),
        // The percentage is centred across the full panel width.
        text: Rect {
            x: panel.x,
            y: parts[2].y,
            w: panel.w,
            h: parts[2].h,
        },
    }
}

fn text_block<'a>(config: &'a Config, level: LevelContent, layout: LevelLayout) -> TextBlock<'a> {
    let line = TextLine {
        text: Cow::Owned(format!("{}%", level.percent)),
        style: TextStyle {
            font: &config.typography.family,
            size: layout.text.h,
            weight: config.level.text.weight,
            color: config.colors.foreground,
        },
        align: Alignment::Center,
    };

    TextBlock::new(vec![line], 0.0, Align::Start)
}

impl RenderableContent for LevelContent {
    fn surface_size(&self, config: &Config) -> (i32, i32) {
        (config.level.width, config.level.height)
    }

    fn render(
        &self,
        renderer: &mut Renderer,
        cr: &Context,
        panel: Rect,
        scale: UiScale,
    ) -> Result<(), RenderError> {
        let config = renderer.config();
        let layout = compute_level_layout(&config.level, panel, scale);
        let radius = scale.apply(config.level.radius);
        renderer.draw_panel(cr, panel, radius, PanelStyle::flush(scale))?;

        let style = IconContainerStyle {
            fill: config.colors.primary,
            fill_alpha: 1.0,
            border: config.colors.primary,
            border_alpha: 1.0,
            border_width: scale.apply(1.5),
            border_inset: 0.0,
        };
        draw_icon_container(cr, layout.slot, style)?;

        match self.kind {
            LevelKind::Brightness => draw_sun(
                cr,
                layout.slot.icon,
                self.percent,
                config.colors.foreground,
                config.level.brightness.warm,
                scale.factor(),
            ),
            LevelKind::Volume => draw_speaker(
                cr,
                layout.slot.icon,
                self.percent,
                config.colors.foreground,
                config.level.volume_show_mute_mark,
                scale.factor(),
            ),
        }

        draw_slider(cr, &config.level.slider, layout.slider, self.percent, scale)?;

        let block = text_block(config, *self, layout);
        for draw in block.layout(cr, layout.text) {
            draw_text(cr, &draw);
        }

        Ok(())
    }

    fn clone_box(&self) -> Box<dyn RenderableContent> {
        Box::new(*self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn eq_content(&self, other: &dyn RenderableContent) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }

    fn type_name(&self) -> &'static str {
        "Level"
    }
}

fn draw_slider(
    cr: &Context,
    slider: &LevelSlider,
    rect: Rect,
    percent: u8,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    let radius = (scale.apply(slider.height) / 2.0).min(scale.apply(slider.radius));

    // Track (empty portion).
    rounded_rect(cr, rect, radius);
    cr.set_source_rgba_color(slider.track);
    cr.fill()?;

    // Filled portion proportional to percent.
    let frac = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    if frac > 0.0 {
        let fill = Rect {
            x: rect.x,
            y: rect.y,
            w: rect.w * frac,
            h: rect.h,
        };
        rounded_rect(cr, fill, radius.min(fill.w / 2.0));
        cr.set_source_rgba_color(slider.fill);
        cr.fill()?;
    }
    Ok(())
}

/// Linear interpolation between two channel values.
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Mix two colours by `t` (0 = a, 1 = b).
fn mix_color(a: Color, b: Color, t: f64) -> Color {
    let ch = |x: u8, y: u8| -> u8 {
        (lerp(f64::from(x), f64::from(y), t))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color {
        r: ch(a.r, b.r),
        g: ch(a.g, b.g),
        b: ch(a.b, b.b),
        a: ch(a.a, b.a),
    }
}

/// A sun whose disc grows and whose rays fade in as `percent` rises. Near 10%
/// it is a plain circle; near 100% it is a full bright sun.
fn draw_sun(cr: &Context, icon: Rect, percent: u8, base: Color, warm: Color, scale: f64) {
    let t = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    let cx = icon.x + icon.w / 2.0;
    let cy = icon.y + icon.h / 2.0;
    let color = mix_color(base, warm, (t - 0.4) / 0.6);

    // Disc: 0.30 (dim) -> 0.55 (bright) of the icon box.
    let disc_r = icon.w * lerp(0.30, 0.55, t) / 2.0;

    // Rays fade in from ~25% and reach full length at 100%.
    let ray_t = ((t - 0.25) / 0.75).clamp(0.0, 1.0);
    if ray_t > 0.0 {
        let ray_len = icon.w * 0.22 * ray_t;
        let inner = disc_r + icon.w * 0.06;
        let outer = inner + ray_len;
        let ray_w = (icon.w * 0.045).max(scale);
        cr.set_source_rgba_color(color);
        cr.set_line_width(ray_w);
        cr.set_line_cap(cairo::LineCap::Round);
        let rays = 8;
        for i in 0..rays {
            let angle = 2.0 * PI * (i as f64) / (rays as f64);
            let (s, c) = angle.sin_cos();
            cr.move_to(cx + c * inner, cy + s * inner);
            cr.line_to(cx + c * outer, cy + s * outer);
        }
        cr.stroke().unwrap_or(());
    }

    cr.set_source_rgba_color(color);
    cr.arc(cx, cy, disc_r, 0.0, 2.0 * PI);
    cr.fill().unwrap_or(());
}

/// A speaker whose cone is constant and whose wave arcs appear (one, two,
/// three) as `percent` rises. At 0% an optional mute cross is drawn.
fn draw_speaker(
    cr: &Context,
    icon: Rect,
    percent: u8,
    color: Color,
    show_mute_mark: bool,
    scale: f64,
) {
    let t = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    let cx = icon.x + icon.w / 2.0;
    let cy = icon.y + icon.h / 2.0;
    let h = icon.h;

    // Speaker body: a rectangle plus a triangular cone, left of center.
    let body_w = icon.w * 0.16;
    let cone_w = icon.w * 0.20;
    let body_h = h * 0.34;
    let left = cx - icon.w * 0.30;
    cr.set_source_rgba_color(color);

    // Cone (triangle).
    let cone_left = left + body_w;
    let cone_right = cone_left + cone_w;
    cr.move_to(cone_left, cy - body_h / 2.0);
    cr.line_to(cone_right, cy - body_h);
    cr.line_to(cone_right, cy + body_h);
    cr.line_to(cone_left, cy + body_h / 2.0);
    cr.close_path();
    cr.fill().unwrap_or(());

    // Body (rectangle).
    let body = Rect {
        x: left,
        y: cy - body_h / 2.0,
        w: body_w,
        h: body_h,
    };
    rounded_rect(cr, body, (body_w * 0.15).max(0.5 * scale));
    cr.fill().unwrap_or(());

    if percent == 0 {
        if show_mute_mark {
            // Small × to the right of the cone.
            let mx = cone_right + icon.w * 0.10;
            let r = icon.w * 0.08;
            cr.set_source_rgba_color(color);
            cr.set_line_width((icon.w * 0.05).max(scale));
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(mx - r, cy - r);
            cr.line_to(mx + r, cy + r);
            cr.move_to(mx + r, cy - r);
            cr.line_to(mx - r, cy + r);
            cr.stroke().unwrap_or(());
        }
        return;
    }

    // Up to three arcs; the n-th arc appears once t passes its threshold and
    // fades in over a short band so the midterms are smooth.
    let thresholds = [0.33_f64, 0.66, 0.99];
    let arc_start = cone_right + icon.w * 0.02;
    let base_r = icon.w * 0.12;
    let step = icon.w * 0.10;
    cr.set_line_width((icon.w * 0.05).max(scale));
    cr.set_line_cap(cairo::LineCap::Round);
    for (i, threshold) in thresholds.iter().enumerate() {
        let fade = ((t - threshold) / 0.12).clamp(0.0, 1.0);
        if fade <= 0.0 {
            continue;
        }
        let radius = base_r + step * (i as f64);
        let c = color;
        cr.set_source_rgba(
            f64::from(c.r) / 255.0,
            f64::from(c.g) / 255.0,
            f64::from(c.b) / 255.0,
            (f64::from(c.a) / 255.0) * fade,
        );
        // Right-facing arc centered on the cone mouth.
        cr.arc(arc_start, cy, radius, -PI / 3.0, PI / 3.0);
        cr.stroke().unwrap_or(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::compute_panel_rect;

    const EPS: f64 = 0.001;

    fn panel(width: i32, height: i32, scale: f64) -> (Rect, UiScale) {
        let scale = UiScale::new(scale);
        (compute_panel_rect(width, height, scale, false), scale)
    }

    fn level(scale: f64) -> (Rect, LevelLayout) {
        let (panel, scale) = panel(220, 220, scale);
        (
            panel,
            compute_level_layout(&Config::default().level, panel, scale),
        )
    }

    #[test]
    fn level_layout_is_centered_and_ordered() {
        let (panel, l) = level(1.0);
        assert!(l.slot.icon.y < l.slider.y);
        assert!(l.slider.bottom() <= l.text.y + EPS);
        let cx = panel.x + panel.w / 2.0;
        assert!((l.slot.container.x + l.slot.container.w / 2.0 - cx).abs() < EPS);
        assert!((l.slider.x + l.slider.w / 2.0 - cx).abs() < EPS);
    }

    #[test]
    fn level_layout_scales_and_fits() {
        let (_, one) = level(1.0);
        let (_, two) = level(2.0);
        assert!((two.slot.icon.w - one.slot.icon.w * 2.0).abs() < 0.01);
        let (panel, l) = level(1.0);
        assert!(l.text.bottom() <= panel.bottom() + EPS);
    }
}
