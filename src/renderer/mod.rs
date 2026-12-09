//! Cairo + Pango rendering of the notification panel.
//!
//! The panel is rendered once into an offscreen ARGB32 image for each content
//! or scale change. Animation frames only composite that image with a
//! different alpha, which keeps fade animations cheap and avoids re-shaping
//! text at 60 fps.
//!
//! Generic concerns live in sibling modules:
//! - [`draw`]: Cairo path and colour helpers.
//! - [`geometry`]: device-space rectangles and stack layout.
//! - [`icon`]: custom icon state and circular containers.
//! - [`panel`]: panel backgrounds, borders, and shadows.
//! - [`text`]: Pango text blocks and drawing.
//!
//! Content-specific geometry and rendering live under [`content`].

use cairo::{Context, Format, ImageSurface};
use thiserror::Error;

use crate::config::Config;

pub(crate) mod content;

use content::Content;

#[cfg(test)]
mod architecture_tests;

mod draw;
mod geometry;
mod icon;
mod panel;
mod surface;
mod text;

pub(crate) use draw::{rounded_rect, ColorExt};
pub(crate) use geometry::{
    compute_panel_rect, Align, IconSlot, Insets, Rect, Stack, StackItem, UiScale,
    MIN_CONTAINER_SIZE,
};
pub(crate) use icon::{clip_icon_container, draw_icon_container, IconContainerStyle, IconState};
pub(crate) use panel::PanelStyle;
pub(crate) use surface::draw_surface_fitted;
pub(crate) use text::{TextBlock, TextDraw, TextLine, TextStyle};

const MAX_DEVICE_PIXELS: i64 = 32 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Cairo error: {0}")]
    Cairo(#[from] cairo::Error),
    #[error("requested OSD surface is too large ({width}x{height})")]
    TooLarge { width: i32, height: i32 },
}

pub struct Renderer {
    config: Config,
    icon: IconState,
}

impl Renderer {
    pub fn new(config: Config) -> Self {
        let icon = IconState::new(config.icon.path.as_deref());
        Self { config, icon }
    }

    pub(crate) fn config(&self) -> &Config {
        &self.config
    }

    pub(crate) fn icon_mut(&mut self) -> &mut IconState {
        &mut self.icon
    }

    /// Draws the configured material for the panel.
    ///
    /// This is the only background entry point offered to content, so every
    /// current and future `RenderableContent` inherits the same material.
    pub(crate) fn draw_panel(
        &self,
        cr: &Context,
        panel: Rect,
        radius: f64,
        style: PanelStyle,
        scale: UiScale,
    ) -> Result<(), cairo::Error> {
        panel::draw_material_panel(
            cr,
            panel,
            radius,
            panel::PanelColors {
                background: self.config.colors.background,
                border: self.config.colors.border,
            },
            style,
            self.config.material,
            scale,
        )
    }

    /// Draws prepared text using the configured material.
    ///
    /// Translucent materials get a subtle dark offset pass so labels remain
    /// readable over bright wallpapers without making the panel opaque.
    pub(crate) fn draw_text(&self, cr: &Context, draw: &TextDraw<'_>, scale: UiScale) {
        text::draw_text_for_material(cr, draw, self.config.material, scale);
    }

    #[cfg(test)]
    pub fn has_custom_icon(&self) -> bool {
        self.icon.is_loaded()
    }

    /// Render the whole panel at `width` x `height` logical pixels and the
    /// given integer buffer scale, without dynamic icons.
    ///
    /// Kept as the provider-free entry point for tests and callers that only
    /// need built-in glyphs; the OSD itself uses [`Self::build_frame_with_icons`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn build_frame(
        &mut self,
        content: &Content,
        width: i32,
        height: i32,
        scale: u32,
    ) -> Result<ImageSurface, RenderError> {
        let mut no_icons = crate::icon_provider::NoIcons;
        self.build_frame_with_icons(content, width, height, scale, &mut no_icons)
    }

    /// Render the whole panel, letting content request dynamic icons.
    pub fn build_frame_with_icons(
        &mut self,
        content: &Content,
        width: i32,
        height: i32,
        scale: u32,
        icons: &mut dyn crate::icon_provider::IconProvider,
    ) -> Result<ImageSurface, RenderError> {
        let ui_scale = UiScale::new(scale.clamp(1, 8) as f64);
        let device_w = (ui_scale.apply(width)).round() as i32;
        let device_h = (ui_scale.apply(height)).round() as i32;
        if device_w <= 0
            || device_h <= 0
            || i64::from(device_w) * i64::from(device_h) > MAX_DEVICE_PIXELS
        {
            return Err(RenderError::TooLarge {
                width: device_w,
                height: device_h,
            });
        }

        let surface = ImageSurface::create(Format::ARgb32, device_w, device_h)?;
        let cr = Context::new(&surface)?;
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        cr.paint()?;
        cr.set_operator(cairo::Operator::Over);

        // Shared preparation. Content-specific rendering is delegated to the
        // concrete content type, so adding a layout does not change build_frame.
        let has_shadow = self.config.colors.shadow.is_some();
        let panel = compute_panel_rect(width, height, ui_scale, has_shadow);
        if let Some(shadow) = self.config.colors.shadow {
            panel::draw_shadow(&cr, panel, shadow, ui_scale)?;
        }

        content.render(self, &cr, panel, ui_scale, icons)?;

        surface.flush();
        Ok(surface)
    }
}

/// Composite a rendered panel into a shared-memory buffer with an opacity
/// multiplier. `data` must remain valid for the lifetime of the temporary
/// Cairo surface; it is dropped before this function returns.
pub fn composite(
    frame: &ImageSurface,
    data: &mut [u8],
    stride: i32,
    alpha: f64,
) -> Result<(), RenderError> {
    let width = frame.width();
    let height = frame.height();
    if width <= 0 || height <= 0 || stride < width * 4 {
        return Err(RenderError::TooLarge { width, height });
    }
    let needed = (height as usize)
        .checked_mul(stride as usize)
        .ok_or(RenderError::TooLarge { width, height })?;
    if data.len() < needed {
        return Err(RenderError::TooLarge { width, height });
    }

    // SAFETY: `data` points to a writable mapping of at least `needed` bytes
    // (checked above). The surface is dropped before this function returns and
    // is not retained by Cairo, so the borrow cannot outlive `data`.
    let target = unsafe {
        ImageSurface::create_for_data_unsafe(
            data.as_mut_ptr(),
            Format::ARgb32,
            width,
            height,
            stride,
        )?
    };
    let cr = Context::new(&target)?;
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint()?;
    cr.set_operator(cairo::Operator::Over);
    cr.set_source_surface(frame, 0.0, 0.0)?;
    cr.paint_with_alpha(alpha.clamp(0.0, 1.0))?;
    target.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::level::LevelKind;
    use crate::renderer::content::level_layout::compute_level_layout;
    use crate::renderer::content::Content;

    fn keyboard_content() -> Content {
        Content::Keyboard(crate::renderer::content::KeyboardContent::new("BR", "Brasil").unwrap())
    }

    fn kb(acronym: &str, name: &str) -> Content {
        Content::Keyboard(crate::renderer::content::KeyboardContent::new(acronym, name).unwrap())
    }

    #[test]
    fn renders_keyboard_and_both_levels_without_error() {
        let cfg = Config::default();
        let mut renderer = Renderer::new(cfg);
        let kb = renderer
            .build_frame(&keyboard_content(), 300, 90, 1)
            .expect("keyboard frame");
        assert!(kb.width() > 0 && kb.height() > 0);

        for kind in [LevelKind::Volume, LevelKind::Brightness] {
            for percent in [0u8, 10, 50, 100] {
                let content = Content::level(kind, percent);
                let frame = renderer
                    .build_frame(&content, 220, 220, 1)
                    .unwrap_or_else(|_| panic!("{kind:?} {percent} frame"));
                assert_eq!(frame.width(), 220);
                assert_eq!(frame.height(), 220);
            }
        }
    }

    #[test]
    fn level_frames_differ_by_value() {
        // Distinct percents must produce distinct pixels (slider + icon change).
        let cfg = Config::default();
        let mut renderer = Renderer::new(cfg);
        let mut a = renderer
            .build_frame(&Content::level(LevelKind::Volume, 10), 220, 220, 1)
            .unwrap();
        let mut b = renderer
            .build_frame(&Content::level(LevelKind::Volume, 90), 220, 220, 1)
            .unwrap();
        let (sa, sb) = (a.stride() as usize, b.stride() as usize);
        let (ha, hb) = (a.height() as usize, b.height() as usize);
        let da = a.data().unwrap().to_vec();
        let db = b.data().unwrap().to_vec();
        let mut diff = 0;
        for y in 0..ha.min(hb) {
            for x in 0..sa.min(sb) {
                if da[y * sa + x] != db[y * sb + x] {
                    diff += 1;
                }
            }
        }
        assert!(diff > 0, "value change must alter the frame");
    }

    #[test]
    fn level_percent_text_region_is_not_blank() {
        // Render a level frame and confirm the caption band below the slider
        // contains pixels that differ from the panel background, i.e. the
        // percentage text is actually drawn and visible.
        let cfg = Config::default();
        let content = Content::level(LevelKind::Volume, 73);
        let (width, height) = content.surface_size(&cfg);
        let mut renderer = Renderer::new(cfg.clone());
        let mut frame = renderer.build_frame(&content, width, height, 1).unwrap();
        let scale = UiScale::new(1.0);
        let panel = compute_panel_rect(width, height, scale, false);
        let layout = compute_level_layout(&cfg, 73, panel, scale);
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap().to_vec();
        let bg = cfg.colors.background;
        let x0 = layout.text.x.floor() as usize;
        let x1 = (layout.text.x + layout.text.w).ceil() as usize;
        let y0 = layout.text.y.floor() as usize;
        let y1 = (layout.text.y + layout.text.h).ceil() as usize;
        let mut fg_pixels = 0;
        let mut foreground_pixels = 0;
        let fg = cfg.colors.foreground;
        for y in y0..y1.min(frame.height() as usize) {
            for x in x0..x1.min(frame.width() as usize) {
                let o = y * stride + x * 4;
                let (b, g, r, a) = (data[o], data[o + 1], data[o + 2], data[o + 3]);
                if a > 0 && (r != bg.r || g != bg.g || b != bg.b) {
                    fg_pixels += 1;
                }
                if a > 0 && r.abs_diff(fg.r) <= 8 && g.abs_diff(fg.g) <= 8 && b.abs_diff(fg.b) <= 8
                {
                    foreground_pixels += 1;
                }
            }
        }
        assert!(
            fg_pixels > 0,
            "percent caption band must contain visible (non-background) pixels"
        );
        assert!(
            foreground_pixels > 0,
            "percent caption must be drawn in the configured foreground colour"
        );
    }

    /// Samples a panel pixel that is inside the rounded rectangle but outside
    /// every content element, so it reflects the material fill only.
    fn material_sample(material: crate::config::Material, content: &Content) -> [u8; 4] {
        let cfg = Config {
            material,
            ..Config::default()
        };
        let (width, height) = content.surface_size(&cfg);
        let mut renderer = Renderer::new(cfg.clone());
        let mut frame = renderer.build_frame(content, width, height, 1).unwrap();
        frame.flush();

        let panel = compute_panel_rect(
            width,
            height,
            UiScale::new(1.0),
            cfg.colors.shadow.is_some(),
        );
        let x = (panel.right() - 10.0).round() as usize;
        let y = (panel.y + 10.0).round() as usize;
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap();
        let offset = y * stride + x * 4;
        [
            data[offset + 2],
            data[offset + 1],
            data[offset],
            data[offset + 3],
        ]
    }

    #[test]
    fn every_content_uses_the_configured_material() {
        use crate::config::Material;

        let contents = [
            kb("BR", "Brasil"),
            Content::level(LevelKind::Volume, 50),
            Content::level(LevelKind::Brightness, 50),
        ];

        for content in &contents {
            let solid = material_sample(Material::Solid, content);
            let transparent = material_sample(Material::Transparent, content);
            let blur = material_sample(Material::Blur, content);
            let glass = material_sample(Material::Glass, content);
            let name = content.type_name();

            assert!(solid[3] > 200, "{name}: solid panel must be opaque");
            assert_eq!(
                transparent[3], 0,
                "{name}: transparent panel must not paint the interior"
            );
            assert!(
                blur[3] > 0 && blur[3] < 255,
                "{name}: blur panel must be translucent, got {blur:?}"
            );
            assert!(
                glass[3] > 0 && glass[3] < 255,
                "{name}: glass panel must be translucent, got {glass:?}"
            );
        }
    }

    #[test]
    fn glass_text_is_drawn_with_a_legibility_shadow() {
        use crate::config::Material;
        use crate::renderer::text::{TextDraw, TextParams};
        use cairo::{Context, Format, ImageSurface, Operator};
        use pango::Alignment;

        fn dark_pixels(material: Material) -> usize {
            let cfg = Config {
                material,
                ..Config::default()
            };
            let renderer = Renderer::new(cfg.clone());

            let mut surface = ImageSurface::create(Format::ARgb32, 160, 60).unwrap();
            {
                let cr = Context::new(&surface).unwrap();
                cr.set_operator(Operator::Source);
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
                cr.paint().unwrap();
                cr.set_operator(Operator::Over);
                let draw = TextDraw {
                    text: "50%".into(),
                    x: 10.0,
                    y: 10.0,
                    params: TextParams {
                        font: "Sans",
                        size: 24.0,
                        weight: 400,
                        color: cfg.colors.foreground,
                        width: 140.0,
                        alignment: Alignment::Left,
                    },
                };
                renderer.draw_text(&cr, &draw, UiScale::new(1.0));
            }
            surface.flush();

            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let mut dark = 0;
            for y in 0..60 {
                for x in 0..160 {
                    let offset = y * stride + x * 4;
                    let (b, g, r, a) = (
                        data[offset],
                        data[offset + 1],
                        data[offset + 2],
                        data[offset + 3],
                    );
                    if a > 40 && r < 12 && g < 12 && b < 12 {
                        dark += 1;
                    }
                }
            }
            dark
        }

        assert_eq!(
            dark_pixels(Material::Solid),
            0,
            "solid material must not add a text shadow"
        );
        assert!(
            dark_pixels(Material::Glass) > 0,
            "glass material must add a legibility shadow"
        );
    }

    #[test]
    fn renders_visible_panel_with_transparent_corners() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb("BR", "Português (Brasil)");
        let mut frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        assert_eq!(frame.width(), 300);
        assert_eq!(frame.height(), 90);
        frame.flush();
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap();
        assert_eq!(data[3], 0, "top-left corner must be transparent");
        let center = (45 * stride) + 150 * 4;
        assert!(data[center + 3] > 200, "panel must be opaque");
    }

    #[test]
    fn renders_at_hidpi_scale() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb("US", "English (US)");
        let frame = renderer.build_frame(&content, 300, 90, 2).unwrap();
        assert_eq!(frame.width(), 600);
        assert_eq!(frame.height(), 180);
    }

    #[test]
    fn missing_custom_icon_falls_back_to_builtin() {
        let mut config = Config::default();
        config.icon.path = Some("/definitely/missing/icon.svg".into());
        let mut renderer = Renderer::new(config);
        assert!(!renderer.has_custom_icon());
        let content = kb("BR", "Brasil");
        let mut frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        frame.flush();
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap();
        // Icon container centre is (43, 45); the built-in keyboard is opaque there.
        let px = 45 * stride + 43 * 4;
        assert!(data[px + 3] > 0);
    }

    #[test]
    fn renders_custom_svg_icon() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("osd-renderer-icon-{}-{n}.svg", std::process::id()));
        std::fs::write(
            &path,
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><rect width="20" height="20" fill="#00ff00"/></svg>"##,
        )
        .unwrap();

        let mut config = Config::default();
        config.icon.path = Some(path.clone());
        let mut renderer = Renderer::new(config);
        assert!(renderer.has_custom_icon());
        let content = kb("BR", "Brasil");
        let mut frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        frame.flush();
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap();
        let center = 45 * stride + 43 * 4;
        let (b, g, r) = (data[center], data[center + 1], data[center + 2]);
        assert!(g > 200 && r < 40 && b < 40, "pixel was r={r} g={g} b={b}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_excessive_surface_size() {
        let mut config = Config::default();
        config.geometry.width = 4096;
        config.geometry.height = 2048;
        let mut renderer = Renderer::new(config);
        let content = kb("BR", "Brasil");
        assert!(matches!(
            renderer.build_frame(&content, 4096, 2048, 8),
            Err(RenderError::TooLarge { .. })
        ));
    }

    #[test]
    fn composite_applies_alpha() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb("BR", "Brasil");
        let frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        let mut buffer = vec![0u8; 300 * 90 * 4];
        composite(&frame, &mut buffer, 300 * 4, 0.5).unwrap();
        let center = (45 * 300 + 150) * 4;
        let alpha = buffer[center + 3];
        assert!((120..=135).contains(&alpha), "alpha was {alpha}");
        let b = buffer[center];
        assert!(b > 0, "premultiplied colour should be preserved");
    }

    #[test]
    fn composite_alpha_zero_is_fully_transparent() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb("BR", "Brasil");
        let frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        let mut buffer = vec![0u8; 300 * 90 * 4];
        composite(&frame, &mut buffer, 300 * 4, 0.0).unwrap();
        assert!(buffer.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn composite_rejects_short_buffer() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb("BR", "Brasil");
        let frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        let mut buffer = vec![0u8; 16];
        assert!(composite(&frame, &mut buffer, 300 * 4, 1.0).is_err());
    }

    #[test]
    fn renders_long_names_without_panicking() {
        let mut renderer = Renderer::new(Config::default());
        let content = kb(
            "US-INTL",
            "English (United States, International, with extra long description)",
        );
        assert!(renderer.build_frame(&content, 300, 90, 1).is_ok());
    }
}
