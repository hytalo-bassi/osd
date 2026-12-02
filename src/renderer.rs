//! Cairo + Pango rendering of the notification panel.
//!
//! The panel is rendered once into an offscreen ARGB32 image for each content
//! or scale change. Animation frames only composite that image with a
//! different alpha, which keeps fade animations cheap and avoids re-shaping
//! text at 60 fps.

use std::f64::consts::PI;

use cairo::{Context, Format, ImageSurface};
use pango::{EllipsizeMode, FontDescription, Layout as PangoLayout, Weight};
use thiserror::Error;

use crate::config::{Color, Config};
use crate::icon::{self, IconSource};
use crate::keyboard_layout::Content;

const MAX_DEVICE_PIXELS: i64 = 32 * 1024 * 1024;
const SHADOW_INSET: f64 = 6.0;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Cairo error: {0}")]
    Cairo(#[from] cairo::Error),
    #[error("requested OSD surface is too large ({width}x{height})")]
    TooLarge { width: i32, height: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(self) -> f64 {
        self.x + self.w
    }
    #[cfg(test)]
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub panel: Rect,
    pub container: Rect,
    pub icon: Rect,
    pub text_x: f64,
    pub text_width: f64,
}

/// Compute a layout in device pixels from logical configuration values.
pub fn compute_layout(
    config: &Config,
    width: i32,
    height: i32,
    scale: f64,
    has_shadow: bool,
) -> Layout {
    let scale = scale.max(1.0);
    let surface_w = f64::from(width) * scale;
    let surface_h = f64::from(height) * scale;
    let inset = if has_shadow {
        SHADOW_INSET * scale
    } else {
        0.0
    };
    let panel = Rect {
        x: inset,
        y: inset,
        w: (surface_w - inset * 2.0).max(1.0),
        h: (surface_h - inset * 2.0).max(1.0),
    };

    let padding = f64::from(config.geometry.padding) * scale;
    let spacing = f64::from(config.geometry.spacing) * scale;
    let content_w = (panel.w - padding * 2.0).max(1.0);
    let content_h = (panel.h - padding * 2.0).max(1.0);

    let mut container_size = f64::from(config.geometry.icon_container_size) * scale;
    container_size = container_size
        .min(content_h)
        .min((content_w - spacing - 8.0 * scale).max(6.0 * scale));
    container_size = container_size.max(4.0);

    let container = Rect {
        x: panel.x + padding,
        y: panel.y + (panel.h - container_size) / 2.0,
        w: container_size,
        h: container_size,
    };

    let text_x = container.right() + spacing;
    let text_width = (panel.right() - padding - text_x).max(1.0);

    let icon_size = (f64::from(config.geometry.icon_size) * scale).min(container_size);
    let icon_rect = Rect {
        x: container.x + (container.w - icon_size) / 2.0,
        y: container.y + (container.h - icon_size) / 2.0,
        w: icon_size,
        h: icon_size,
    };

    Layout {
        panel,
        container,
        icon: icon_rect,
        text_x,
        text_width,
    }
}

pub struct Renderer {
    config: Config,
    icon: Option<IconSource>,
    icon_failed: bool,
}

impl Renderer {
    pub fn new(config: Config) -> Self {
        let icon = config.icon.path.as_deref().and_then(icon::load);
        Self {
            config,
            icon,
            icon_failed: false,
        }
    }

    #[cfg(test)]
    pub fn has_custom_icon(&self) -> bool {
        self.icon.is_some()
    }

    /// Render the whole panel at `width` x `height` logical pixels and the
    /// given integer buffer scale.
    pub fn build_frame(
        &mut self,
        content: &Content,
        width: i32,
        height: i32,
        scale: u32,
    ) -> Result<ImageSurface, RenderError> {
        let scale = scale.clamp(1, 8) as f64;
        let device_w = (f64::from(width) * scale).round() as i32;
        let device_h = (f64::from(height) * scale).round() as i32;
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

        let layout = compute_layout(
            &self.config,
            width,
            height,
            scale,
            self.config.colors.shadow.is_some(),
        );

        if let Some(shadow) = self.config.colors.shadow {
            draw_shadow(&cr, layout.panel, shadow, scale);
        }

        self.draw_panel(&cr, layout.panel, scale)?;
        self.draw_icon(&cr, layout, scale)?;
        self.draw_text(&cr, layout, content, scale)?;

        surface.flush();
        Ok(surface)
    }

    fn draw_panel(&self, cr: &Context, panel: Rect, scale: f64) -> Result<(), RenderError> {
        let radius = f64::from(self.config.geometry.radius) * scale;
        rounded_rect(cr, panel, radius)?;
        cr.set_source_rgba_color(self.config.colors.background);
        cr.fill()?;

        let border = self.config.colors.border;
        if !border.is_transparent() {
            let inset = 0.5 * scale;
            let border_rect = Rect {
                x: panel.x + inset,
                y: panel.y + inset,
                w: (panel.w - inset * 2.0).max(0.1),
                h: (panel.h - inset * 2.0).max(0.1),
            };
            rounded_rect(cr, border_rect, (radius - inset).max(0.0))?;
            cr.set_source_rgba_color(border);
            cr.set_line_width(scale);
            cr.stroke()?;
        }
        Ok(())
    }

    fn draw_icon(&mut self, cr: &Context, layout: Layout, scale: f64) -> Result<(), RenderError> {
        let container = layout.container;
        let radius = container.w / 2.0;

        // A primary-tinted disc keeps the accent colour without competing
        // with custom multicolour icons.
        let mut tint = self.config.colors.primary;
        tint.a = (f64::from(tint.a) * 0.20).round() as u8;
        circle(cr, container.x + radius, container.y + radius, radius)?;
        cr.set_source_rgba_color(tint);
        cr.fill()?;

        let mut ring = self.config.colors.primary;
        ring.a = (f64::from(ring.a) * 0.40).round() as u8;
        circle(
            cr,
            container.x + radius,
            container.y + radius,
            (radius - scale * 0.5).max(0.0),
        )?;
        cr.set_source_rgba_color(ring);
        cr.set_line_width(scale);
        cr.stroke()?;

        cr.save()?;
        circle(cr, container.x + radius, container.y + radius, radius)?;
        cr.clip();

        let icon_width = layout.icon.w.round().max(1.0) as u32;
        let icon_height = layout.icon.h.round().max(1.0) as u32;
        let raster = self
            .icon
            .as_ref()
            .and_then(|icon| icon.rasterize(icon_width, icon_height));

        match raster {
            Some(image) => {
                cr.set_source_surface(&image, layout.icon.x, layout.icon.y)?;
                cr.paint()?;
            }
            None => {
                if self.icon.is_some() && !self.icon_failed {
                    eprintln!("osd: warning: could not rasterize custom icon; using built-in icon");
                    self.icon_failed = true;
                    self.icon = None;
                }
                draw_builtin_keyboard(
                    cr,
                    layout.icon,
                    self.config.colors.background,
                    self.config.colors.primary,
                    scale,
                )?;
            }
        }
        cr.restore()?;
        Ok(())
    }

    fn draw_text(
        &self,
        cr: &Context,
        layout: Layout,
        content: &Content,
        scale: f64,
    ) -> Result<(), RenderError> {
        let acronym_size = self.config.typography.acronym_size * scale;
        let name_size = self.config.typography.full_name_size * scale;
        let acronym = make_layout(
            cr,
            &self.config.typography.family,
            &content.acronym,
            acronym_size,
            self.config.typography.acronym_weight,
            layout.text_width,
        );
        let full_name = make_layout(
            cr,
            &self.config.typography.family,
            &content.full_name,
            name_size,
            self.config.typography.full_name_weight,
            layout.text_width,
        );

        let acronym_height = f64::from(acronym.pixel_extents().1.height());
        let name_height = f64::from(full_name.pixel_extents().1.height());
        let gap = (acronym_size * 0.06).clamp(scale, 6.0 * scale);
        let total = acronym_height + gap + name_height;
        let mut top = layout.panel.y + (layout.panel.h - total) / 2.0;
        if top < layout.panel.y + scale {
            top = layout.panel.y + scale;
        }

        cr.set_source_rgba_color(self.config.colors.foreground);
        cr.move_to(layout.text_x, top);
        pangocairo::functions::update_layout(cr, &acronym);
        pangocairo::functions::show_layout(cr, &acronym);

        cr.set_source_rgba_color(self.config.colors.secondary);
        cr.move_to(layout.text_x, top + acronym_height + gap);
        pangocairo::functions::update_layout(cr, &full_name);
        pangocairo::functions::show_layout(cr, &full_name);
        Ok(())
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

fn make_layout(
    cr: &Context,
    family: &str,
    text: &str,
    size_px: f64,
    weight: i32,
    width: f64,
) -> PangoLayout {
    let layout: PangoLayout = pangocairo::functions::create_layout(cr);
    let mut description = FontDescription::new();
    description.set_family(family);
    description.set_weight(pango_weight(weight));
    description.set_absolute_size(size_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&description));
    layout.set_text(text);
    layout.set_width((width.round() as i32).max(1) * pango::SCALE);
    layout.set_height(-1);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_single_paragraph_mode(true);
    layout.set_auto_dir(true);
    layout
}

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

fn draw_shadow(cr: &Context, panel: Rect, color: Color, scale: f64) {
    let (r, g, b, a) = color.rgba_f64();
    let layers = 5;
    for layer in (0..layers).rev() {
        let expand = f64::from(layer) * 1.1 * scale;
        let alpha = a * 0.10;
        let rect = Rect {
            x: panel.x - expand,
            y: panel.y - expand + 1.0 * scale,
            w: panel.w + expand * 2.0,
            h: panel.h + expand * 2.0,
        };
        if rounded_rect(cr, rect, 16.0 * scale).is_ok() {
            cr.set_source_rgba(r, g, b, alpha);
            let _ = cr.fill();
        }
    }
}

fn draw_builtin_keyboard(
    cr: &Context,
    rect: Rect,
    body_color: Color,
    key_color: Color,
    scale: f64,
) -> Result<(), RenderError> {
    let body = Rect {
        x: rect.x,
        y: rect.y + rect.h * 0.15,
        w: rect.w,
        h: rect.h * 0.70,
    };
    let radius = (body.h * 0.18).max(scale);
    rounded_rect(cr, body, radius)?;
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
            rounded_rect(cr, key, (key_h * 0.2).max(0.5 * scale))?;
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
    rounded_rect(cr, space, (key_h * 0.2).max(0.5 * scale))?;
    cr.set_source_rgba_color(key_color);
    cr.fill()?;
    Ok(())
}

fn rounded_rect(cr: &Context, rect: Rect, radius: f64) -> Result<(), cairo::Error> {
    let radius = radius.max(0.0).min(rect.w / 2.0).min(rect.h / 2.0);
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;
    cr.new_sub_path();
    cr.arc(x + radius, y + radius, radius, PI, 1.5 * PI);
    cr.arc(x + w - radius, y + radius, radius, 1.5 * PI, 2.0 * PI);
    cr.arc(x + w - radius, y + h - radius, radius, 0.0, 0.5 * PI);
    cr.arc(x + radius, y + h - radius, radius, 0.5 * PI, PI);
    cr.close_path();
    Ok(())
}

fn circle(cr: &Context, cx: f64, cy: f64, radius: f64) -> Result<(), cairo::Error> {
    cr.new_sub_path();
    cr.arc(cx, cy, radius.max(0.0), 0.0, 2.0 * PI);
    cr.close_path();
    Ok(())
}

trait ColorExt {
    fn set_source_rgba_color(&self, color: Color);
}

impl ColorExt for Context {
    fn set_source_rgba_color(&self, color: Color) {
        let (r, g, b, a) = color.rgba_f64();
        self.set_source_rgba(r, g, b, a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn default_layout(scale: f64) -> Layout {
        compute_layout(&Config::default(), 300, 90, scale, false)
    }

    #[test]
    fn default_layout_is_balanced() {
        let layout = default_layout(1.0);
        assert_eq!(
            layout.panel,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 90.0
            }
        );
        assert_eq!(
            layout.container,
            Rect {
                x: 16.0,
                y: 18.0,
                w: 54.0,
                h: 54.0
            }
        );
        assert_eq!(layout.text_x, 84.0);
        assert_eq!(layout.text_width, 200.0);
        assert_eq!(layout.icon.w, 30.0);
        assert_eq!(layout.icon.x, 28.0);
        assert_eq!(layout.icon.y, 30.0);
    }

    #[test]
    fn layout_scales_uniformly() {
        let one = default_layout(1.0);
        let two = default_layout(2.0);
        assert_eq!(two.panel.w, one.panel.w * 2.0);
        assert_eq!(two.container.x, one.container.x * 2.0);
        assert_eq!(two.text_width, one.text_width * 2.0);
        assert_eq!(two.icon.w, one.icon.w * 2.0);
    }

    #[test]
    fn layout_with_shadow_insets_panel() {
        let layout = compute_layout(&Config::default(), 300, 90, 1.0, true);
        assert_eq!(layout.panel.x, SHADOW_INSET);
        assert_eq!(layout.panel.w, 288.0);
        assert_eq!(layout.panel.h, 78.0);
    }

    #[test]
    fn tiny_geometry_still_produces_positive_rects() {
        let mut config = Config::default();
        config.geometry.width = 80;
        config.geometry.height = 40;
        config.geometry.padding = 16;
        config.geometry.icon_container_size = 54;
        let layout = compute_layout(&config, 80, 40, 1.0, false);
        assert!(layout.container.w > 0.0);
        assert!(layout.text_width > 0.0);
        assert!(layout.icon.w > 0.0);
        assert!(layout.container.bottom() <= layout.panel.bottom() + 0.01);
    }

    #[test]
    fn renders_visible_panel_with_transparent_corners() {
        let mut renderer = Renderer::new(Config::default());
        let content = Content::new("BR", "Português (Brasil)").unwrap();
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
        let content = Content::new("US", "English (US)").unwrap();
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
        let content = Content::new("BR", "Brasil").unwrap();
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
        let content = Content::new("BR", "Brasil").unwrap();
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
        let content = Content::new("BR", "Brasil").unwrap();
        assert!(matches!(
            renderer.build_frame(&content, 4096, 2048, 8),
            Err(RenderError::TooLarge { .. })
        ));
    }

    #[test]
    fn composite_applies_alpha() {
        let mut renderer = Renderer::new(Config::default());
        let content = Content::new("BR", "Brasil").unwrap();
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
        let content = Content::new("BR", "Brasil").unwrap();
        let frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        let mut buffer = vec![0u8; 300 * 90 * 4];
        composite(&frame, &mut buffer, 300 * 4, 0.0).unwrap();
        assert!(buffer.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn composite_rejects_short_buffer() {
        let mut renderer = Renderer::new(Config::default());
        let content = Content::new("BR", "Brasil").unwrap();
        let frame = renderer.build_frame(&content, 300, 90, 1).unwrap();
        let mut buffer = vec![0u8; 16];
        assert!(composite(&frame, &mut buffer, 300 * 4, 1.0).is_err());
    }

    #[test]
    fn renders_long_names_without_panicking() {
        let mut renderer = Renderer::new(Config::default());
        let content = Content::new(
            "US-INTL",
            "English (United States, International, with extra long description)",
        )
        .unwrap();
        assert!(renderer.build_frame(&content, 300, 90, 1).is_ok());
    }
}
