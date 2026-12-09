//! Keyboard-layout content rendering.
//!
//! This file owns everything specific to the keyboard OSD: its geometry, text
//! block, built-in fallback glyph, and `RenderableContent` implementation.

use std::borrow::Cow;

use cairo::Context;
use pango::Alignment;

use crate::config::{Config, Geometry};
use crate::icon_provider::IconRequest;
use crate::keyboard_layout::Content as KeyboardContent;
use crate::renderer::{
    clip_icon_container, draw_icon_container, draw_surface_fitted, rounded_rect, Align, ColorExt,
    IconContainerStyle, IconSlot, Insets, PanelStyle, Rect, RenderError, Renderer, Stack,
    StackItem, TextBlock, TextLine, TextStyle, UiScale, MIN_CONTAINER_SIZE,
};

use super::{RenderContext, RenderableContent};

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
        context: &mut RenderContext<'_>,
    ) -> Result<(), RenderError> {
        let layout = compute_keyboard_layout(&renderer.config().geometry, panel, scale);
        let radius = scale.apply(renderer.config().geometry.radius);
        renderer.draw_panel(cr, panel, radius, PanelStyle::inset(scale), scale)?;

        let style = {
            let config = renderer.config();
            IconContainerStyle::tinted(config.colors.primary, 0.20, 0.40, scale.apply(1.0))
        };
        draw_icon_container(cr, layout.slot, style)?;
        clip_icon_container(cr, layout.slot)?;

        // Dynamic icon first, then the configured static icon, then the
        // built-in glyph. Every step preserves the text column and panel.
        let width = layout.slot.icon.w.round().max(1.0) as u32;
        let height = layout.slot.icon.h.round().max(1.0) as u32;
        let dynamic = context.icons.provide(
            IconRequest::KeyboardLayout {
                layout: &self.acronym,
            },
            width,
            height,
        );

        let mut drawn = match dynamic {
            Some(surface) => draw_surface_fitted(cr, &surface, layout.slot.icon)?,
            None => false,
        };
        if !drawn {
            drawn = renderer.icon_mut().draw(cr, layout.slot.icon)?;
        }
        if !drawn {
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
            renderer.draw_text(cr, &draw, scale);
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

    // ------------------------------------------------------------------
    // Dynamic keyboard icon integration
    // ------------------------------------------------------------------

    use crate::icon_provider::{IconFailure, IconProvider, IconRequest};
    use crate::level::LevelKind;
    use crate::renderer::content::Content;
    use crate::renderer::Renderer;
    use cairo::{Format, ImageSurface};
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone, Copy)]
    enum Reply {
        Solid(f64, f64, f64),
        None,
    }

    struct MockProvider {
        replies: VecDeque<Reply>,
        default: Reply,
        calls: usize,
        request: Option<(String, u32, u32)>,
    }

    impl MockProvider {
        fn solid(r: f64, g: f64, b: f64) -> Self {
            Self {
                replies: VecDeque::new(),
                default: Reply::Solid(r, g, b),
                calls: 0,
                request: None,
            }
        }

        fn none() -> Self {
            Self {
                replies: VecDeque::new(),
                default: Reply::None,
                calls: 0,
                request: None,
            }
        }

        fn sequence(replies: impl IntoIterator<Item = Reply>) -> Self {
            Self {
                replies: replies.into_iter().collect(),
                default: Reply::None,
                calls: 0,
                request: None,
            }
        }
    }

    impl IconProvider for MockProvider {
        fn provide(
            &mut self,
            request: IconRequest<'_>,
            width: u32,
            height: u32,
        ) -> Option<ImageSurface> {
            self.calls += 1;
            let IconRequest::KeyboardLayout { layout } = request else {
                return None;
            };
            self.request = Some((layout.to_owned(), width, height));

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

    fn render_keyboard(
        provider: &mut dyn IconProvider,
        config: Config,
        content: &KeyboardContent,
        scale: u32,
    ) -> (ImageSurface, KeyboardLayout) {
        let (width, height) = (config.geometry.width, config.geometry.height);
        let mut renderer = Renderer::new(config.clone());
        let frame = renderer
            .build_frame_with_icons(
                &Content::Keyboard(content.clone()),
                width,
                height,
                scale,
                provider,
            )
            .expect("keyboard frame");

        let ui_scale = UiScale::new(scale as f64);
        let panel = compute_panel_rect(width, height, ui_scale, false);
        let layout = compute_keyboard_layout(&config.geometry, panel, ui_scale);
        (frame, layout)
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
                        // ARGB32 is stored as B, G, R, A on little-endian.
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

    struct TempSvg(PathBuf);

    impl Drop for TempSvg {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn green_static_icon() -> TempSvg {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "osd-kb-static-{}-{}.svg",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
                <rect width="10" height="10" fill="#00FF00"/>
            </svg>"##,
        )
        .unwrap();
        TempSvg(path)
    }

    fn keyboard_content(acronym: &str, name: &str) -> KeyboardContent {
        KeyboardContent::new(acronym, name).unwrap()
    }

    const GREEN: [u8; 3] = [0, 255, 0];
    const RED: [u8; 3] = [255, 0, 0];
    const PRIMARY: [u8; 3] = [137, 180, 250];
    const BACKGROUND: [u8; 3] = [32, 35, 43];

    #[test]
    fn c01_dynamic_surface_is_drawn() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        let (frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        assert!(
            count_color(&frame, layout.slot.icon, GREEN, 40) > 0,
            "dynamic icon must be visible"
        );
    }

    #[test]
    fn c02_requests_acronym_at_the_device_icon_size() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        let (_frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        let (layout_text, width, height) = provider.request.clone().expect("request");
        assert_eq!(layout_text, "BR");
        assert_eq!(width, layout.slot.icon.w.round() as u32);
        assert_eq!(height, layout.slot.icon.h.round() as u32);
    }

    #[test]
    fn c03_requests_device_pixels_at_hidpi_scale() {
        let content = keyboard_content("BR", "Brasil");
        let mut one = MockProvider::solid(0.0, 1.0, 0.0);
        let mut two = MockProvider::solid(0.0, 1.0, 0.0);
        render_keyboard(&mut one, Config::default(), &content, 1);
        render_keyboard(&mut two, Config::default(), &content, 2);
        let (_, w1, _) = one.request.expect("scale 1");
        let (_, w2, _) = two.request.expect("scale 2");
        assert_eq!(w2, w1 * 2);
    }

    #[test]
    fn c04_requests_once_per_frame() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        render_keyboard(&mut provider, Config::default(), &content, 1);
        assert_eq!(provider.calls, 1);
    }

    #[test]
    fn c05_unavailable_surface_uses_the_builtin_glyph() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::none();
        let (frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        assert!(
            count_color(&frame, layout.slot.icon, PRIMARY, 30) > 0,
            "built-in keyboard keys must be visible"
        );
    }

    #[test]
    fn c06_fallback_keeps_the_text_label() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::none();
        let (frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        assert!(
            count_not_color(&frame, layout.text, BACKGROUND) > 0,
            "text must remain visible after icon failure"
        );
    }

    #[test]
    fn c07_configured_static_icon_is_the_second_choice() {
        let mut config = Config::default();
        let icon = green_static_icon();
        config.icon.path = Some(icon.0.clone());
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::none();
        let (frame, layout) = render_keyboard(&mut provider, config, &content, 1);
        assert!(
            count_color(&frame, layout.slot.icon, GREEN, 40) > 0,
            "configured static icon must be drawn when dynamic icons fail"
        );
    }

    #[test]
    fn c08_dynamic_icon_takes_precedence_over_the_static_icon() {
        let mut config = Config::default();
        let icon = green_static_icon();
        config.icon.path = Some(icon.0.clone());
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(1.0, 0.0, 0.0);
        let (frame, layout) = render_keyboard(&mut provider, config, &content, 1);
        assert!(count_color(&frame, layout.slot.icon, RED, 40) > 0);
        assert_eq!(count_color(&frame, layout.slot.icon, GREEN, 40), 0);
    }

    #[test]
    fn c09_level_content_requests_its_own_semantic_icon() {
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        let mut renderer = Renderer::new(Config::default());
        renderer
            .build_frame_with_icons(
                &Content::level(LevelKind::Volume, 50),
                220,
                220,
                1,
                &mut provider,
            )
            .unwrap();
        // Phase 3 made levels dynamic: exactly one request per frame. The
        // keyboard-only mock returns None, so the built-in glyph still renders.
        assert_eq!(provider.calls, 1);
    }

    #[test]
    fn c10_each_frame_requests_again() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        render_keyboard(&mut provider, Config::default(), &content, 1);
        render_keyboard(&mut provider, Config::default(), &content, 1);
        assert_eq!(provider.calls, 2);
    }

    #[test]
    fn c11_unrepresentable_layout_falls_back() {
        let content = keyboard_content("ABCDEFGHI", "Long layout");
        let mut provider = MockProvider::none();
        let (frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        assert!(count_color(&frame, layout.slot.icon, PRIMARY, 30) > 0);
        assert!(count_not_color(&frame, layout.text, BACKGROUND) > 0);
    }

    #[test]
    fn c12_recovers_from_failure() {
        let mut provider = MockProvider::sequence([Reply::None, Reply::Solid(1.0, 0.0, 0.0)]);

        let long = keyboard_content("ABCDEFGHI", "Long layout");
        let (first, first_layout) = render_keyboard(&mut provider, Config::default(), &long, 1);
        assert!(count_color(&first, first_layout.slot.icon, PRIMARY, 30) > 0);

        let short = keyboard_content("BR", "Brasil");
        let (second, second_layout) = render_keyboard(&mut provider, Config::default(), &short, 1);
        assert!(count_color(&second, second_layout.slot.icon, RED, 40) > 0);
    }

    #[test]
    fn c14_label_remains_visible_with_a_dynamic_icon() {
        let content = keyboard_content("BR", "Brasil");
        let mut provider = MockProvider::solid(0.0, 1.0, 0.0);
        let (frame, layout) = render_keyboard(&mut provider, Config::default(), &content, 1);
        assert!(count_not_color(&frame, layout.text, BACKGROUND) > 0);
    }
}
