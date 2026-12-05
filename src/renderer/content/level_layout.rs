//! Volume/brightness level content rendering.
//!
//! This file owns everything specific to the level OSD: its geometry, text
//! block, sun/speaker glyphs, slider, and `RenderableContent` implementation.

use std::borrow::Cow;
use std::f64::consts::PI;

use cairo::Context;
use pango::Alignment;

use crate::config::{Color, Config, LevelConfig, LevelSlider};
use crate::icon_provider::IconRequest;
use crate::level::{LevelContent, LevelKind};
use crate::renderer::{
    draw_icon_container, draw_surface_fitted, draw_text, rounded_rect, Align, ColorExt,
    IconContainerStyle, IconSlot, Insets, PanelStyle, Rect, RenderError, Renderer, Stack,
    StackItem, TextBlock, TextLine, TextStyle, UiScale, MIN_CONTAINER_SIZE,
};

use super::{RenderContext, RenderableContent};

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
        context: &mut RenderContext<'_>,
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

        // Dynamic icon first; the established procedural glyph is the fallback.
        // Content only describes semantic state; the provider owns DIP mapping.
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

/// A sun whose disc grows and whose rays fade in as `percent` rises. Near 10%
/// it is a plain circle; near 100% it is a full bright sun.
fn draw_sun(cr: &Context, icon: Rect, percent: u8, base: Color, warm: Color, scale: f64) {
    let t = (f64::from(percent) / 100.0).clamp(0.0, 1.0);
    let cx = icon.x + icon.w / 2.0;
    let cy = icon.y + icon.h / 2.0;
    let color = base.mix(warm, (t - 0.4) / 0.6);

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
/// three) as `percent` rises. An explicit mute state hides the waves and draws
/// an optional cross; a zero level while unmuted draws the body only.
fn draw_speaker(
    cr: &Context,
    icon: Rect,
    percent: u8,
    muted: bool,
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

    if muted {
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

    if percent == 0 {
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

    // ------------------------------------------------------------------
    // Phase 3: dynamic volume/brightness integration
    // ------------------------------------------------------------------

    use crate::icon_provider::{IconFailure, IconProvider, IconRequest};
    use crate::level::{LevelContent, MuteState};
    use crate::renderer::content::Content;
    use crate::renderer::Renderer;
    use cairo::{Format, ImageSurface};
    use std::collections::VecDeque;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Recorded {
        Volume { level: u8, muted: bool },
        Brightness { level: u8 },
        Other,
    }

    #[derive(Clone, Copy)]
    enum Reply {
        Solid(f64, f64, f64),
        None,
    }

    struct LevelMock {
        replies: VecDeque<Reply>,
        default: Reply,
        calls: usize,
        last_request: Option<Recorded>,
        last_size: Option<(u32, u32)>,
    }

    impl LevelMock {
        fn solid(r: f64, g: f64, b: f64) -> Self {
            Self {
                replies: VecDeque::new(),
                default: Reply::Solid(r, g, b),
                calls: 0,
                last_request: None,
                last_size: None,
            }
        }

        fn none() -> Self {
            Self {
                replies: VecDeque::new(),
                default: Reply::None,
                calls: 0,
                last_request: None,
                last_size: None,
            }
        }

        fn sequence(replies: impl IntoIterator<Item = Reply>) -> Self {
            Self {
                replies: replies.into_iter().collect(),
                default: Reply::None,
                calls: 0,
                last_request: None,
                last_size: None,
            }
        }
    }

    impl IconProvider for LevelMock {
        fn provide(
            &mut self,
            request: IconRequest<'_>,
            width: u32,
            height: u32,
        ) -> Option<ImageSurface> {
            self.calls += 1;
            self.last_size = Some((width, height));
            self.last_request = Some(match request {
                IconRequest::Volume { level, muted } => Recorded::Volume { level, muted },
                IconRequest::Brightness { level } => Recorded::Brightness { level },
                _ => Recorded::Other,
            });
            match self.replies.pop_front().unwrap_or(self.default) {
                Reply::Solid(r, g, b) => Some(solid_surface(width, height, r, g, b)),
                Reply::None => None,
            }
        }

        fn last_failure(&self) -> Option<&IconFailure> {
            None
        }
    }

    fn solid_surface(width: u32, height: u32, r: f64, g: f64, b: f64) -> ImageSurface {
        let surface = ImageSurface::create(Format::ARgb32, width as i32, height as i32).unwrap();
        let cr = Context::new(&surface).unwrap();
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(r, g, b, 1.0);
        cr.paint().unwrap();
        surface
    }

    fn render_level(
        provider: &mut dyn IconProvider,
        config: Config,
        content: LevelContent,
        scale: u32,
    ) -> (ImageSurface, LevelLayout) {
        let (width, height) = (config.level.width, config.level.height);
        let mut renderer = Renderer::new(config.clone());
        let frame = renderer
            .build_frame_with_icons(&Content::Level(content), width, height, scale, provider)
            .expect("level frame");
        let ui_scale = UiScale::new(scale as f64);
        let panel = compute_panel_rect(width, height, ui_scale, false);
        let layout = compute_level_layout(&config.level, panel, ui_scale);
        (frame, layout)
    }

    fn volume(percent: u8, mute: MuteState) -> LevelContent {
        LevelContent::new(LevelKind::Volume, percent).with_mute(mute)
    }

    fn brightness(percent: u8) -> LevelContent {
        LevelContent::new(LevelKind::Brightness, percent)
    }

    fn frame_pixels(frame: &ImageSurface) -> Vec<u8> {
        let mut copy = Vec::new();
        frame
            .with_data(|data| copy.extend_from_slice(data))
            .unwrap();
        copy
    }

    fn color_matches(pixel: [u8; 4], target: [u8; 3], tolerance: i32) -> bool {
        pixel[3] > 128
            && (i32::from(pixel[0]) - i32::from(target[0])).abs() <= tolerance
            && (i32::from(pixel[1]) - i32::from(target[1])).abs() <= tolerance
            && (i32::from(pixel[2]) - i32::from(target[2])).abs() <= tolerance
    }

    fn count_color(frame: &ImageSurface, rect: Rect, target: [u8; 3], tolerance: i32) -> usize {
        let stride = frame.stride() as usize;
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let mut count = 0;
        frame
            .with_data(|data| {
                for y in y_bounds(rect, height) {
                    for x in x_bounds(rect, width) {
                        let offset = y * stride + x * 4;
                        let pixel = [
                            data[offset + 2],
                            data[offset + 1],
                            data[offset],
                            data[offset + 3],
                        ];
                        if color_matches(pixel, target, tolerance) {
                            count += 1;
                        }
                    }
                }
            })
            .unwrap();
        count
    }

    fn count_not_color(frame: &ImageSurface, rect: Rect, background: [u8; 3]) -> usize {
        let stride = frame.stride() as usize;
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let mut count = 0;
        frame
            .with_data(|data| {
                for y in y_bounds(rect, height) {
                    for x in x_bounds(rect, width) {
                        let offset = y * stride + x * 4;
                        let alpha = data[offset + 3];
                        let pixel = [data[offset + 2], data[offset + 1], data[offset]];
                        let differs = (0..3).any(|channel| {
                            (i32::from(pixel[channel]) - i32::from(background[channel])).abs() > 16
                        });
                        if alpha > 128 && differs {
                            count += 1;
                        }
                    }
                }
            })
            .unwrap();
        count
    }

    fn x_bounds(rect: Rect, width: usize) -> std::ops::Range<usize> {
        let start = rect.x.max(0.0) as usize;
        let end = ((rect.x + rect.w).min(width as f64)).max(0.0) as usize;
        start.min(width)..end.min(width)
    }

    fn y_bounds(rect: Rect, height: usize) -> std::ops::Range<usize> {
        let start = rect.y.max(0.0) as usize;
        let end = ((rect.y + rect.h).min(height as f64)).max(0.0) as usize;
        start.min(height)..end.min(height)
    }

    const GREEN: [u8; 3] = [0, 255, 0];
    const RED: [u8; 3] = [255, 0, 0];
    const FOREGROUND: [u8; 3] = [230, 232, 239];
    const WARM: [u8; 3] = [255, 212, 121];
    const BACKGROUND: [u8; 3] = [32, 35, 43];

    #[test]
    fn e01_volume_dynamic_surface_is_drawn() {
        let mut provider = LevelMock::solid(0.0, 1.0, 0.0);
        let (frame, layout) = render_level(
            &mut provider,
            Config::default(),
            volume(50, MuteState::Unmuted),
            1,
        );
        assert!(
            count_color(&frame, layout.slot.icon, GREEN, 40) > 0,
            "dynamic volume icon must be visible"
        );
    }

    #[test]
    fn e02_volume_request_carries_level_and_mute() {
        for (level, mute, expected) in [
            (
                0,
                MuteState::Unmuted,
                Recorded::Volume {
                    level: 0,
                    muted: false,
                },
            ),
            (
                0,
                MuteState::Muted,
                Recorded::Volume {
                    level: 0,
                    muted: true,
                },
            ),
            (
                73,
                MuteState::Muted,
                Recorded::Volume {
                    level: 73,
                    muted: true,
                },
            ),
            (
                100,
                MuteState::Unmuted,
                Recorded::Volume {
                    level: 100,
                    muted: false,
                },
            ),
        ] {
            let mut provider = LevelMock::none();
            render_level(&mut provider, Config::default(), volume(level, mute), 1);
            assert_eq!(provider.last_request, Some(expected));
        }
    }

    #[test]
    fn e03_brightness_request_carries_level() {
        for level in [0, 40, 100] {
            let mut provider = LevelMock::none();
            render_level(&mut provider, Config::default(), brightness(level), 1);
            assert_eq!(provider.last_request, Some(Recorded::Brightness { level }));
        }
    }

    #[test]
    fn e04_brightness_dynamic_surface_is_drawn() {
        let mut provider = LevelMock::solid(0.0, 1.0, 0.0);
        let (frame, layout) = render_level(&mut provider, Config::default(), brightness(70), 1);
        assert!(count_color(&frame, layout.slot.icon, GREEN, 40) > 0);
    }

    #[test]
    fn e05_volume_fallback_draws_the_builtin_speaker() {
        let mut provider = LevelMock::none();
        let (frame, layout) = render_level(
            &mut provider,
            Config::default(),
            volume(50, MuteState::Unmuted),
            1,
        );
        assert!(
            count_color(&frame, layout.slot.icon, FOREGROUND, 20) > 0,
            "built-in speaker must be visible after icon failure"
        );
    }

    #[test]
    fn e06_zero_volume_unmuted_fallback_has_no_mute_cross() {
        let mut provider = LevelMock::none();
        let (frame, layout) = render_level(
            &mut provider,
            Config::default(),
            volume(0, MuteState::Unmuted),
            1,
        );
        assert!(count_color(&frame, layout.slot.icon, FOREGROUND, 20) > 0);
    }

    #[test]
    fn e07_zero_volume_muted_fallback_adds_the_mute_cross() {
        let mut provider = LevelMock::none();
        let (unmuted_frame, layout) = render_level(
            &mut provider,
            Config::default(),
            volume(0, MuteState::Unmuted),
            1,
        );
        let (muted_frame, _) = render_level(
            &mut provider,
            Config::default(),
            volume(0, MuteState::Muted),
            1,
        );
        let unmuted = count_color(&unmuted_frame, layout.slot.icon, FOREGROUND, 20);
        let muted = count_color(&muted_frame, layout.slot.icon, FOREGROUND, 20);
        assert!(
            muted > unmuted,
            "muted zero volume must draw an explicit cross ({muted} vs {unmuted})"
        );
    }

    #[test]
    fn e08_nonzero_muted_fallback_differs_from_unmuted() {
        let mut provider = LevelMock::none();
        let (unmuted, _) = render_level(
            &mut provider,
            Config::default(),
            volume(50, MuteState::Unmuted),
            1,
        );
        let (muted, _) = render_level(
            &mut provider,
            Config::default(),
            volume(50, MuteState::Muted),
            1,
        );
        assert_ne!(frame_pixels(&unmuted), frame_pixels(&muted));
    }

    #[test]
    fn e09_brightness_fallback_keeps_the_warm_tint() {
        let mut provider = LevelMock::none();
        let (frame, layout) = render_level(&mut provider, Config::default(), brightness(100), 1);
        assert!(
            count_color(&frame, layout.slot.icon, WARM, 24) > 0,
            "brightness fallback must retain the warm tint"
        );
    }

    #[test]
    fn e10_dim_brightness_fallback_uses_the_foreground_color() {
        let mut provider = LevelMock::none();
        let (frame, layout) = render_level(&mut provider, Config::default(), brightness(20), 1);
        assert!(count_color(&frame, layout.slot.icon, FOREGROUND, 20) > 0);
    }

    #[test]
    fn e11_percentage_label_remains_visible() {
        let mut provider = LevelMock::none();
        let (frame, layout) = render_level(
            &mut provider,
            Config::default(),
            volume(42, MuteState::Muted),
            1,
        );
        assert!(
            count_not_color(&frame, layout.text, BACKGROUND) > 0,
            "percentage text must remain visible after icon failure"
        );
    }

    #[test]
    fn e12_each_level_frame_requests_once() {
        let mut volume_provider = LevelMock::solid(0.0, 1.0, 0.0);
        render_level(
            &mut volume_provider,
            Config::default(),
            volume(30, MuteState::Unmuted),
            1,
        );
        assert_eq!(volume_provider.calls, 1);

        let mut brightness_provider = LevelMock::solid(0.0, 1.0, 0.0);
        render_level(
            &mut brightness_provider,
            Config::default(),
            brightness(30),
            1,
        );
        assert_eq!(brightness_provider.calls, 1);
    }

    #[test]
    fn e13_requests_device_pixels_at_hidpi_scale() {
        let mut one = LevelMock::none();
        let mut two = LevelMock::none();
        render_level(
            &mut one,
            Config::default(),
            volume(50, MuteState::Unmuted),
            1,
        );
        render_level(
            &mut two,
            Config::default(),
            volume(50, MuteState::Unmuted),
            2,
        );
        let (w1, h1) = one.last_size.expect("scale 1 request");
        let (w2, h2) = two.last_size.expect("scale 2 request");
        assert_eq!((w2, h2), (w1 * 2, h1 * 2));
    }

    #[test]
    fn e14_failure_recovers_on_the_next_frame() {
        let mut provider = LevelMock::sequence([Reply::None, Reply::Solid(1.0, 0.0, 0.0)]);
        let (first, first_layout) = render_level(
            &mut provider,
            Config::default(),
            volume(0, MuteState::Muted),
            1,
        );
        assert!(count_color(&first, first_layout.slot.icon, FOREGROUND, 20) > 0);

        let (second, second_layout) = render_level(
            &mut provider,
            Config::default(),
            volume(80, MuteState::Unmuted),
            1,
        );
        assert!(count_color(&second, second_layout.slot.icon, RED, 40) > 0);
    }

    #[test]
    fn e15_muted_fallback_respects_the_disabled_mute_mark() {
        let mut provider = LevelMock::none();
        let mut plain = Config::default();
        plain.level.volume_show_mute_mark = false;
        let (without_frame, layout) =
            render_level(&mut provider, plain, volume(0, MuteState::Muted), 1);
        let (with_frame, _) = render_level(
            &mut provider,
            Config::default(),
            volume(0, MuteState::Muted),
            1,
        );
        let without = count_color(&without_frame, layout.slot.icon, FOREGROUND, 20);
        let with = count_color(&with_frame, layout.slot.icon, FOREGROUND, 20);
        assert!(
            with > without,
            "the mute mark must remain configurable ({with} vs {without})"
        );
    }
}
