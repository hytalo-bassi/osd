//! Volume/brightness level content rendering (horizontal icon + slider row).

use std::borrow::Cow;
use std::f64::consts::PI;

use cairo::{Context, Format, ImageSurface};
use pango::Alignment;

use crate::config::{Config, LevelConfig, LevelSlider};
use crate::icon_provider::IconRequest;
use crate::level::{LevelContent, LevelKind};
use crate::renderer::{
    draw_surface_fitted, rounded_rect, Align, ColorExt, Insets, PanelStyle, Rect, RenderError,
    Renderer, TextBlock, TextLine, TextStyle, UiScale,
};

use super::{RenderContext, RenderableContent};

/// Smallest slider extent, in logical pixels, so a narrow panel or an
/// oversized icon can never collapse the track to a non-renderable size.
const MIN_TRACK_EXTENT: f64 = 1.0;

/// Fraction removed from the configured `level.text.gap` before it is used
/// between the icon/slider row and the percentage caption.
///
/// The previous vertical gap was too large; this tightens it by one quarter
/// without changing the user-facing `text.gap` token.
const CAPTION_GAP_REDUCTION: f64 = 0.25;

/// Conservative line height used only when Cairo cannot provide a measuring
/// surface. Pango's logical height for common UI fonts is about 1.3–1.4 em.
const FALLBACK_LINE_HEIGHT: f64 = 1.4;

/// Effective row-to-caption gap, in device pixels.
fn caption_gap(config: &LevelConfig, scale: UiScale) -> f64 {
    scale.apply(config.text.gap) * (1.0 - CAPTION_GAP_REDUCTION)
}

/// Level geometry inside an already-computed panel.
///
/// The primary row holds the icon and slider track; the caption sits below that
/// row, horizontally centred on the slider track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LevelLayout {
    pub(crate) slot: crate::renderer::IconSlot,
    pub(crate) slider: Rect,
    /// Percentage caption, aligned with the slider's horizontal bounds.
    pub(crate) text: Rect,
}

/// Horizontal space available to content, in device pixels.
fn content_width(config: &LevelConfig, panel_width: f64, scale: UiScale) -> f64 {
    (panel_width - 2.0 * scale.apply(config.padding)).max(scale.apply(MIN_TRACK_EXTENT))
}

/// Icon edge length after reserving space for the slider and the icon gap.
///
/// Keeps the configured icon size when it fits, and shrinks it only when the
/// panel is too narrow to leave a usable slider.
fn icon_extent(config: &LevelConfig, content_width: f64, scale: UiScale) -> f64 {
    let gap = scale.apply(config.slider.gap);
    let available =
        (content_width - gap - scale.apply(MIN_TRACK_EXTENT)).max(scale.apply(MIN_TRACK_EXTENT));
    scale.apply(config.icon_size).min(available)
}

/// Height of the tallest element in the icon/slider row, in device pixels.
fn primary_row_height(config: &LevelConfig, icon_extent: f64, scale: UiScale) -> f64 {
    icon_extent.max(scale.apply(config.slider.height))
}

/// Builds the percentage caption with the configured text styling.
///
/// Pango alignment centres the glyphs inside the slider-width layout box.
fn caption_block<'a>(config: &'a Config, percent: u8, scale: UiScale) -> TextBlock<'a> {
    let line = TextLine {
        text: Cow::Owned(format!("{percent}%")),
        style: TextStyle {
            font: &config.typography.family,
            size: scale.apply(config.level.text.size),
            weight: config.level.text.weight,
            color: config.colors.foreground,
        },
        align: Alignment::Center,
    };

    TextBlock::new(vec![line], 0.0, Align::Start)
}

/// Measures the caption's rendered height for a slider-width layout box.
///
/// A 1x1 Cairo surface is enough for Pango layout metrics; it is never drawn
/// into. The fallback keeps the OSD usable if surface creation fails.
fn measure_caption_height(config: &Config, percent: u8, width: f64, scale: UiScale) -> f64 {
    let block = caption_block(config, percent, scale);
    let measured = ImageSurface::create(Format::ARgb32, 1, 1)
        .and_then(|surface| Context::new(&surface))
        .map(|cr| block.measure(&cr, width));

    match measured {
        Ok(height) if height > 0.0 => height,
        Ok(_) => scale.apply(config.level.text.size) * FALLBACK_LINE_HEIGHT,
        Err(err) => {
            log::warn!("failed to measure level caption: {err}");
            scale.apply(config.level.text.size) * FALLBACK_LINE_HEIGHT
        }
    }
}

/// Content-driven surface height for a level caption.
///
/// `primary_row_height + caption_gap + caption_height + 2 * padding_y`.
fn level_surface_height(config: &Config, percent: u8) -> i32 {
    let level = &config.level;
    let scale = UiScale::new(1.0);
    let content_w = content_width(level, scale.apply(level.width), scale);
    let icon = icon_extent(level, content_w, scale);
    let row_h = primary_row_height(level, icon, scale);
    let slider_w =
        (content_w - icon - scale.apply(level.slider.gap)).max(scale.apply(MIN_TRACK_EXTENT));
    let caption_h = measure_caption_height(config, percent, slider_w, scale);
    let content_h = row_h + caption_gap(level, scale) + caption_h;

    (content_h + 2.0 * scale.apply(level.padding)).ceil() as i32
}

/// Computes volume/brightness geometry inside an existing panel rectangle.
///
/// Spacing reuses the existing level tokens:
/// - `level.padding` for both the horizontal and vertical content insets,
/// - `level.slider.gap` for the icon-to-slider gap,
/// - `level.text.gap` for the slider-to-caption gap.
pub(crate) fn compute_level_layout(
    config: &Config,
    percent: u8,
    panel: Rect,
    scale: UiScale,
) -> LevelLayout {
    let level = &config.level;
    let padding_x = scale.apply(level.padding);
    let padding_y = scale.apply(level.padding);
    let gap_x = scale.apply(level.slider.gap);
    let row_to_caption_gap = caption_gap(level, scale);

    let content = panel.inset_by(Insets {
        top: padding_y,
        bottom: padding_y,
        left: padding_x,
        right: padding_x,
    });

    let icon_size = icon_extent(level, content.w, scale);
    let slider_h = scale
        .apply(level.slider.height)
        .min(content.h)
        .max(scale.apply(MIN_TRACK_EXTENT));
    let row_h = primary_row_height(level, icon_size, scale);

    let icon_rect = Rect {
        x: content.x,
        y: content.y + (row_h - icon_size) / 2.0,
        w: icon_size,
        h: icon_size,
    };
    let slot = crate::renderer::IconSlot {
        container: icon_rect,
        icon: icon_rect,
    };

    let slider_w = (content.w - icon_size - gap_x).max(scale.apply(MIN_TRACK_EXTENT));
    let slider_rect = Rect {
        x: content.x + icon_size + gap_x,
        y: content.y + (row_h - slider_h) / 2.0,
        w: slider_w,
        h: slider_h,
    };

    let caption_h = measure_caption_height(config, percent, slider_w, scale);
    let caption_rect = Rect {
        x: slider_rect.x,
        y: content.y + row_h + row_to_caption_gap,
        w: slider_rect.w,
        h: caption_h,
    };

    LevelLayout {
        slot,
        slider: slider_rect,
        text: caption_rect,
    }
}

impl RenderableContent for LevelContent {
    fn surface_size(&self, config: &Config) -> (i32, i32) {
        (
            config.level.width,
            level_surface_height(config, self.percent),
        )
    }

    fn render(
        &self,
        renderer: &mut Renderer,
        cr: &Context,
        panel: Rect,
        scale: UiScale,
        context: &mut RenderContext<'_>,
    ) -> Result<(), RenderError> {
        let config = renderer.config();
        let layout = compute_level_layout(config, self.percent, panel, scale);
        let radius = scale.apply(config.level.radius);
        renderer.draw_panel(cr, panel, radius, PanelStyle::flush(scale), scale)?;

        // Dynamic icon first; procedural fallback if unavailable.
        let width = layout.slot.icon.w.round().max(1.0) as u32;
        let height = layout.slot.icon.h.round().max(1.0) as u32;
        let request = match self.kind {
            LevelKind::Volume => IconRequest::Volume {
                level: self.percent,
                muted: self.is_muted(),
            },
            LevelKind::Brightness => IconRequest::Brightness {
                level: self.percent,
            },
        };
        let dynamic = context.icons.provide(request, width, height);
        let drawn = match dynamic {
            Some(surface) => draw_surface_fitted(cr, &surface, layout.slot.icon)?,
            None => false,
        };

        if !drawn {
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
                    self.is_muted(),
                    config.colors.foreground,
                    config.level.volume_show_mute_mark,
                    scale.factor(),
                ),
            }
        }

        draw_slider(cr, &config.level.slider, layout.slider, self.percent, scale)?;

        let block = caption_block(config, self.percent, scale);
        for draw in block.layout(cr, layout.text) {
            renderer.draw_text(cr, &draw, scale);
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

    rounded_rect(cr, rect, radius);
    cr.set_source_rgba_color(slider.track);
    cr.fill()?;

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

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn draw_sun(
    cr: &Context,
    icon: Rect,
    percent: u8,
    base: crate::config::Color,
    warm: crate::config::Color,
    scale: f64,
) {
    let t = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    let cx = icon.x + icon.w / 2.0;
    let cy = icon.y + icon.h / 2.0;
    let color = base.mix(warm, (t - 0.4) / 0.6);

    let disc_r = icon.w * lerp(0.30, 0.55, t) / 2.0;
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

fn draw_speaker(
    cr: &Context,
    icon: Rect,
    percent: u8,
    muted: bool,
    base: crate::config::Color,
    show_mute_mark: bool,
    scale: f64,
) {
    let _cx = icon.x + icon.w / 2.0;
    let cy = icon.y + icon.h / 2.0;
    let w = icon.w;
    let h = icon.h;

    cr.set_source_rgba_color(base);
    let body_w = w * 0.28;
    let body_h = h * 0.32;
    let body_x = icon.x + w * 0.12;
    let body_y = cy - body_h / 2.0;
    cr.rectangle(body_x, body_y, body_w, body_h);
    cr.fill().unwrap_or(());

    let cone_left = body_x + body_w;
    let cone_right = cone_left + w * 0.22;
    let cone_top = cy - h * 0.36;
    let cone_bot = cy + h * 0.36;
    cr.move_to(cone_left, body_y);
    cr.line_to(cone_right, cone_top);
    cr.line_to(cone_right, cone_bot);
    cr.line_to(cone_left, body_y + body_h);
    cr.close_path();
    cr.fill().unwrap_or(());

    let t = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    if muted {
        if show_mute_mark {
            let mx = cone_right + w * 0.12;
            let r = w * 0.16;
            cr.set_source_rgba_color(base);
            cr.set_line_width((w * 0.06).max(scale));
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(mx - r, cy - r);
            cr.line_to(mx + r, cy + r);
            cr.move_to(mx + r, cy - r);
            cr.line_to(mx - r, cy + r);
            cr.stroke().unwrap_or(());
        }
        return;
    }

    if percent == 0 {
        return;
    }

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
        let c = base;
        cr.set_source_rgba(
            f64::from(c.r) / 255.0,
            f64::from(c.g) / 255.0,
            f64::from(c.b) / 255.0,
            (f64::from(c.a) / 255.0) * fade,
        );
        cr.arc(arc_start, cy, radius, -PI / 3.0, PI / 3.0);
        cr.stroke().unwrap_or(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::LevelContent;
    use crate::renderer::compute_panel_rect;

    const EPS: f64 = 0.001;

    fn content(percent: u8) -> LevelContent {
        LevelContent::new(LevelKind::Volume, percent)
    }

    /// Layout for the surface size the content itself requests.
    fn rendered_layout(config: &Config, percent: u8) -> (Rect, UiScale, LevelLayout) {
        let (width, height) = content(percent).surface_size(config);
        let scale = UiScale::new(1.0);
        let panel = compute_panel_rect(width, height, scale, false);
        (
            panel,
            scale,
            compute_level_layout(config, percent, panel, scale),
        )
    }

    #[test]
    fn surface_height_is_content_driven() {
        let config = Config::default();
        let (width, height) = content(73).surface_size(&config);
        assert_eq!(width, config.level.width);
        assert!(
            height < config.level.height,
            "surface height {height} must be smaller than the configured square {}",
            config.level.height
        );
        assert!(height > 0, "surface height must be positive");
    }

    #[test]
    fn surface_height_tracks_padding_by_two() {
        let mut config = Config::default();
        let base = content(73).surface_size(&config).1;
        config.level.padding += 5;
        let padded = content(73).surface_size(&config).1;
        assert_eq!(
            padded - base,
            10,
            "adding 5px of vertical padding must add 10px of surface height"
        );
    }

    #[test]
    fn surface_height_is_independent_of_width_for_short_captions() {
        let mut config = Config::default();
        let base = content(73).surface_size(&config).1;
        config.level.width = 400;
        let wide = content(73).surface_size(&config).1;
        assert_eq!(
            base, wide,
            "a wider panel must not change the content-driven height"
        );
    }

    #[test]
    fn caption_is_below_and_centered_on_the_slider() {
        let config = Config::default();
        let (panel, scale, layout) = rendered_layout(&config, 73);
        let gap = caption_gap(&config.level, scale);
        let padding = f64::from(config.level.padding);
        let row_h = layout.slot.icon.h.max(layout.slider.h);
        let expected_y = panel.y + padding + row_h + gap;

        assert!(
            (layout.text.y - expected_y).abs() < EPS,
            "caption must sit one text gap below the icon/slider row"
        );
        assert!(
            layout.text.y >= layout.slider.y + layout.slider.h + gap - EPS,
            "caption must never overlap the slider track"
        );
        let slider_cx = layout.slider.x + layout.slider.w / 2.0;
        let text_cx = layout.text.x + layout.text.w / 2.0;
        assert!(
            (slider_cx - text_cx).abs() < EPS,
            "caption must be horizontally centered on the slider"
        );
        assert!((layout.text.x - layout.slider.x).abs() < EPS);
        assert!((layout.text.w - layout.slider.w).abs() < EPS);
        assert!(
            layout.text.y + layout.text.h <= panel.y + panel.h - padding + EPS,
            "caption must stay inside the content box"
        );
    }

    #[test]
    fn caption_height_uses_configured_text_size() {
        let config = Config::default();
        let (_, _, layout) = rendered_layout(&config, 73);
        let size = config.level.text.size;
        assert!(layout.text.h > 0.0, "caption must have a measured height");
        assert!(
            layout.text.h <= size * 2.0,
            "caption height {} must reflect the configured text size {size}",
            layout.text.h
        );
    }

    #[test]
    fn icon_uses_configured_size_and_centers_on_slider_track() {
        let config = Config::default();
        let (_, scale, layout) = rendered_layout(&config, 73);
        let expected = scale.apply(config.level.icon_size);
        assert!((layout.slot.icon.w - expected).abs() < EPS);
        assert!((layout.slot.icon.h - expected).abs() < EPS);

        let icon_cy = layout.slot.icon.y + layout.slot.icon.h / 2.0;
        let slider_cy = layout.slider.y + layout.slider.h / 2.0;
        assert!(
            (icon_cy - slider_cy).abs() < EPS,
            "icon must be vertically centered on the slider track"
        );
    }

    #[test]
    fn hi_dpi_layout_keeps_caption_inside_content() {
        let config = Config::default();
        let (width, height) = content(73).surface_size(&config);

        for factor in [1.0, 2.0, 3.0] {
            let scale = UiScale::new(factor);
            let panel = compute_panel_rect(width, height, scale, false);
            let layout = compute_level_layout(&config, 73, panel, scale);
            let padding = scale.apply(config.level.padding);

            assert!(
                layout.text.y + layout.text.h <= panel.y + panel.h - padding + EPS,
                "caption must stay inside the content box at scale {factor}"
            );
            let icon_cy = layout.slot.icon.y + layout.slot.icon.h / 2.0;
            let slider_cy = layout.slider.y + layout.slider.h / 2.0;
            assert!(
                (icon_cy - slider_cy).abs() < EPS,
                "icon and slider track must share a centre at scale {factor}"
            );
        }
    }

    #[test]
    fn caption_gap_is_three_quarters_of_the_token() {
        let config = Config::default();
        let scale = UiScale::new(1.0);

        assert!((caption_gap(&config.level, scale) - 7.5).abs() < EPS);
        assert!(
            (caption_gap(&config.level, scale) - scale.apply(config.level.text.gap) * 0.75).abs()
                < EPS
        );
    }

    #[test]
    fn configured_icon_size_is_rendered_verbatim() {
        for size in [16, 24, 32, 42] {
            let mut config = Config::default();
            config.level.icon_size = size;

            let (_, scale, layout) = rendered_layout(&config, 50);
            assert!((layout.slot.icon.w - scale.apply(size)).abs() < EPS);
            assert!((layout.slot.icon.h - scale.apply(size)).abs() < EPS);
        }
    }

    #[test]
    fn default_slider_width_is_in_the_recommended_range() {
        let config = Config::default();
        let (_, _, layout) = rendered_layout(&config, 50);

        assert!(
            (140.0..=220.0).contains(&layout.slider.w),
            "default slider width {} must be comfortably readable",
            layout.slider.w
        );
    }

    #[test]
    fn layout_reuses_padding_and_gap_tokens() {
        let config = Config::default();
        let (panel, scale, layout) = rendered_layout(&config, 73);
        let padding = scale.apply(config.level.padding);
        let gap = scale.apply(config.level.slider.gap);

        assert!((layout.slot.icon.x - (panel.x + padding)).abs() < EPS);
        assert!((layout.slider.x - (layout.slot.icon.right() + gap)).abs() < EPS);
        assert!((layout.slider.right() - (panel.x + panel.w - padding)).abs() < EPS);
    }
}
