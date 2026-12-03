//! Cairo + Pango rendering of the notification panel.
//!
//! The panel is rendered once into an offscreen ARGB32 image for each content
//! or scale change. Animation frames only composite that image with a
//! different alpha, which keeps fade animations cheap and avoids re-shaping
//! text at 60 fps.

use std::borrow::Cow;
use std::f64::consts::PI;

use cairo::{Context, Format, ImageSurface};
use pango::{Alignment, EllipsizeMode, FontDescription, Layout as PangoLayout, Weight};
use thiserror::Error;

use crate::config::{Color, Config, LevelConfig};
use crate::content::{Content, KeyboardContent, RenderableContent};
use crate::icon::{self, IconSource};
use crate::level::{LevelContent, LevelKind};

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

struct TextParams<'a> {
    font: &'a str,
    size: f64,
    weight: i32,
    color: Color,
    width: f64,
    alignment: pango::Alignment,
}

struct TextDraw<'a> {
    text: Cow<'a, str>,
    x: f64,
    y: f64,
    params: TextParams<'a>,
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

/// Obsolete. Compute a layout in device pixels from logical configuration values.
#[cfg(test)]
pub fn compute_layout(
    config: &Config,
    width: i32,
    height: i32,
    scale: f64,
    has_shadow: bool,
) -> Layout {
    let scale = scale.max(1.0);
    let panel = compute_panel_rect(width, height, scale, has_shadow);
    compute_layout_in_panel(config, panel, scale)
}

/// Shared panel geometry used by both keyboard and level OSDs.
fn compute_panel_rect(width: i32, height: i32, scale: f64, has_shadow: bool) -> Rect {
    let scale = scale.max(1.0);
    let surface_w = f64::from(width) * scale;
    let surface_h = f64::from(height) * scale;
    let inset = if has_shadow { SHADOW_INSET * scale } else { 0.0 };

    Rect {
        x: inset,
        y: inset,
        w: (surface_w - inset * 2.0).max(1.0),
        h: (surface_h - inset * 2.0).max(1.0),
    }
}

/// Compute keyboard-specific geometry inside an already-computed panel.
fn compute_layout_in_panel(config: &Config, panel: Rect, scale: f64) -> Layout {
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
/// Vertical, centered layout for volume/brightness OSDs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelLayout {
    pub panel: Rect,
    pub container: Rect,
    pub icon: Rect,
    pub slider: Rect,
    pub text_center_x: f64,
    pub text_top: f64,
    pub text_size: f64,
}

/// Obsolete. Compute a level layout in device pixels from the `level` configuration.
#[cfg(test)]
pub fn compute_level_layout(
    config: &LevelConfig,
    width: i32,
    height: i32,
    scale: f64,
    has_shadow: bool,
) -> LevelLayout {
    let scale = scale.max(1.0);
    let panel = compute_panel_rect(width, height, scale, has_shadow);
    compute_level_layout_in_panel(config, panel, scale)
}

/// Compute level-specific geometry inside an already-computed panel.
fn compute_level_layout_in_panel(
    config: &LevelConfig,
    panel: Rect,
    scale: f64,
) -> LevelLayout {
    let padding = f64::from(config.padding) * scale;
    let content_w = (panel.w - padding * 2.0).max(1.0);
    let content_h = (panel.h - padding * 2.0).max(1.0);

    let text_size = config.text.size * scale;
    let slider_h = (f64::from(config.slider.height) * scale).min(content_h);
    let slider_w = (f64::from(config.slider.width) * scale).min(content_w);
    let slider_gap = f64::from(config.slider.gap) * scale;
    let text_gap = f64::from(config.text.gap) * scale;

    let mut container_size = f64::from(config.icon_container_size) * scale;
    container_size = container_size
        .min(content_h - slider_h - slider_gap - text_gap - text_size)
        .min(content_w);
    container_size = container_size.max(4.0);

    let total = container_size + slider_gap + slider_h + text_gap + text_size;
    let mut top = panel.y + (panel.h - total) / 2.0;
    if top < panel.y + scale {
        top = panel.y + scale;
    }

    let container = Rect {
        x: panel.x + (panel.w - container_size) / 2.0,
        y: top,
        w: container_size,
        h: container_size,
    };

    let slider = Rect {
        x: panel.x + (panel.w - slider_w) / 2.0,
        y: container.y + container_size + slider_gap,
        w: slider_w,
        h: slider_h,
    };

    let icon_size = (f64::from(config.icon_size) * scale).min(container_size);
    let icon = Rect {
        x: container.x + (container.w - icon_size) / 2.0,
        y: container.y + (container.h - icon_size) / 2.0,
        w: icon_size,
        h: icon_size,
    };

    LevelLayout {
        panel,
        container,
        icon,
        slider,
        text_center_x: panel.x + panel.w / 2.0,
        text_top: slider.y + slider_h + text_gap,
        text_size,
    }
}

fn keyboard_layout<'a>(
    cr: &Context,
    config: &'a Config,
    layout: Layout,
    content: &'a crate::content::KeyboardContent,
    scale: f64,
) -> Vec<TextDraw<'a>> {
    let acronym_params = TextParams {
        font: &config.typography.family,
        size: config.typography.acronym_size * scale,
        weight: config.typography.acronym_weight,
        color: config.colors.foreground,
        width: layout.text_width,
        alignment: Alignment::Left,
    };

    let name_params = TextParams {
        font: &config.typography.family,
        size: config.typography.full_name_size * scale,
        weight: config.typography.full_name_weight,
        color: config.colors.secondary,
        width: layout.text_width,
        alignment: Alignment::Left,
    };

    let acronym_height = measure_text_height(cr, &content.acronym, &acronym_params);
    let name_height = measure_text_height(cr, &content.full_name, &name_params);
    let gap = (acronym_params.size * 0.06).clamp(scale, 6.0 * scale);
    let total = acronym_height + gap + name_height;
    let top = (layout.panel.y + (layout.panel.h - total) / 2.0)
        .max(layout.panel.y + scale);

    vec![
        TextDraw {
            text: Cow::Borrowed(&content.acronym),
            x: layout.text_x,
            y: top,
            params: acronym_params,
        },
        TextDraw {
            text: Cow::Borrowed(&content.full_name),
            x: layout.text_x,
            y: top + acronym_height + gap,
            params: name_params,
        },
    ]
}

/// Build the text draw instructions for a volume/brightness OSD.
fn level_text_layout<'a>(
    config: &'a Config,
    layout: LevelLayout,
    level: LevelContent,
) -> Vec<TextDraw<'a>> {
    vec![TextDraw {
        text: Cow::Owned(format!("{}%", level.percent)),
        // The Pango layout spans the panel and centers the text inside it.
        x: layout.panel.x,
        y: layout.text_top,
        params: TextParams {
            font: &config.typography.family,
            size: layout.text_size,
            weight: config.level.text.weight,
            color: config.colors.foreground,
            width: layout.panel.w,
            alignment: Alignment::Center,
        },
    }]
}

fn create_text_layout(
    cr: &Context,
    text: &str,
    params: &TextParams<'_>,
) -> PangoLayout {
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

fn measure_text_height(
    cr: &Context,
    text: &str,
    params: &TextParams<'_>,
) -> f64 {
    let layout = create_text_layout(cr, text, params);
    f64::from(layout.pixel_extents().1.height())
}

/// Draw one text element using the same configurable Pango pipeline everywhere.
fn draw_text(
    cr: &Context,
    text: &str,
    x: f64,
    y: f64,
    params: &TextParams<'_>,
) {
    let layout = create_text_layout(cr, text, params);
    cr.set_source_rgba_color(params.color);
    cr.move_to(x, y);
    pangocairo::functions::update_layout(cr, &layout);
    pangocairo::functions::show_layout(cr, &layout);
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
        scale: f64,
    ) -> Result<(), RenderError> {
        let layout = compute_layout_in_panel(&renderer.config, panel, scale);
        renderer.draw_panel(cr, layout.panel, scale)?;
        renderer.draw_icon(cr, layout, scale)?;

        for text in keyboard_layout(cr, &renderer.config, layout, self, scale) {
            draw_text(cr, text.text.as_ref(), text.x, text.y, &text.params);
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
        other
            .as_any()
            .downcast_ref::<Self>()
            .map_or(false, |other| self == other)
    }

    fn type_name(&self) -> &'static str {
        "Keyboard"
    }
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
        scale: f64,
    ) -> Result<(), RenderError> {
        let layout = compute_level_layout_in_panel(&renderer.config.level, panel, scale);
        renderer.draw_level_panel(cr, layout.panel, scale)?;
        renderer.draw_level_icon(cr, layout, *self, scale)?;
        renderer.draw_slider(cr, layout, *self, scale)?;

        for text in level_text_layout(&renderer.config, layout, *self) {
            draw_text(cr, text.text.as_ref(), text.x, text.y, &text.params);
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
        other
            .as_any()
            .downcast_ref::<Self>()
            .map_or(false, |other| self == other)
    }

    fn type_name(&self) -> &'static str {
        "Level"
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

        // Shared preparation. Content-specific rendering is delegated to the
        // concrete content type, so adding a layout does not change build_frame.
        let has_shadow = self.config.colors.shadow.is_some();
        let panel = compute_panel_rect(width, height, scale, has_shadow);
        if let Some(shadow) = self.config.colors.shadow {
            draw_shadow(&cr, panel, shadow, scale);
        }

        content.render(self, &cr, panel, scale)?;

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

    fn draw_level_panel(&self, cr: &Context, panel: Rect, scale: f64) -> Result<(), RenderError> {
        let radius = f64::from(self.config.level.radius) * scale;
        rounded_rect(cr, panel, radius)?;
        cr.set_source_rgba_color(self.config.colors.background);
        cr.fill_preserve()?;
        if self.config.colors.border.a > 0 {
            cr.set_source_rgba_color(self.config.colors.border);
            cr.set_line_width(scale);
            cr.stroke()?;
        } else {
            cr.new_path();
        }
        Ok(())
    }

    fn draw_level_icon(
        &mut self,
        cr: &Context,
        layout: LevelLayout,
        level: LevelContent,
        scale: f64,
    ) -> Result<(), RenderError> {
        // Same circular clip + container disc/ring as the keyboard OSD so the
        // level icon sits in an identical visual frame.
        cr.save()?;
        cr.arc(
            layout.container.x + layout.container.w / 2.0,
            layout.container.y + layout.container.h / 2.0,
            layout.container.w / 2.0,
            0.0,
            2.0 * PI,
        );
        cr.clip();
        cr.set_source_rgba_color(self.config.colors.primary);
        cr.paint()?;
        cr.restore()?;

        cr.save()?;
        cr.arc(
            layout.container.x + layout.container.w / 2.0,
            layout.container.y + layout.container.h / 2.0,
            layout.container.w / 2.0,
            0.0,
            2.0 * PI,
        );
        cr.set_source_rgba_color(self.config.colors.primary);
        cr.set_line_width(1.5 * scale);
        cr.stroke()?;
        cr.restore()?;

        match level.kind {
            LevelKind::Brightness => {
                let warm = self.config.level.brightness.warm;
                draw_sun(cr, layout.icon, level.percent, self.config.colors.foreground, warm, scale);
            }
            LevelKind::Volume => {
                draw_speaker(
                    cr,
                    layout.icon,
                    level.percent,
                    self.config.colors.foreground,
                    self.config.level.volume_show_mute_mark,
                    scale,
                );
            }
        }
        Ok(())
    }

    fn draw_slider(
        &self,
        cr: &Context,
        layout: LevelLayout,
        level: LevelContent,
        scale: f64,
    ) -> Result<(), RenderError> {
        let slider = &self.config.level.slider;
        let radius = (f64::from(slider.height) * scale / 2.0).min(f64::from(slider.radius) * scale);
        // Track (empty portion).
        rounded_rect(cr, layout.slider, radius)?;
        cr.set_source_rgba_color(slider.track);
        cr.fill()?;
        // Filled portion proportional to percent.
        let frac = (f64::from(level.percent) / 100.0).clamp(0.0, 1.0);
        if frac > 0.0 {
            let fill = Rect {
                x: layout.slider.x,
                y: layout.slider.y,
                w: layout.slider.w * frac,
                h: layout.slider.h,
            };
            let fill_radius = radius.min(fill.w / 2.0);
            rounded_rect(cr, fill, fill_radius)?;
            cr.set_source_rgba_color(slider.fill);
            cr.fill()?;
        }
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

/// Linear interpolation between two channel values.
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Mix two colours by `t` (0 = a, 1 = b).
fn mix_color(a: Color, b: Color, t: f64) -> Color {
    let ch = |x: u8, y: u8| -> u8 {
        (lerp(f64::from(x), f64::from(y), t)).round().clamp(0.0, 255.0) as u8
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
fn draw_sun(
    cr: &Context,
    icon: Rect,
    percent: u8,
    base: Color,
    warm: Color,
    scale: f64,
) {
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
    rounded_rect(cr, body, (body_w * 0.15).max(0.5 * scale)).unwrap_or(());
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

    fn default_level_layout(scale: f64) -> LevelLayout {
        compute_level_layout(&Config::default().level, 220, 220, scale, false)
    }

    fn keyboard_content() -> Content {
        Content::Keyboard(crate::content::KeyboardContent::new("BR", "Brasil").unwrap())
    }
    fn kb(acronym: &str, name: &str) -> Content {
        Content::Keyboard(crate::content::KeyboardContent::new(acronym, name).unwrap())
    }

    #[test]
    fn level_layout_is_centered_and_ordered() {
        let l = default_level_layout(1.0);
        // Icon above slider above text.
        assert!(l.icon.y < l.slider.y);
        assert!(l.slider.y + l.slider.h <= l.text_top + 0.001);
        // Centered horizontally.
        let icon_cx = l.container.x + l.container.w / 2.0;
        let slider_cx = l.slider.x + l.slider.w / 2.0;
        assert!((icon_cx - 110.0).abs() < 0.001);
        assert!((slider_cx - 110.0).abs() < 0.001);
        assert!((l.text_center_x - 110.0).abs() < 0.001);
    }

    #[test]
    fn level_layout_scales_and_fits() {
        let one = default_level_layout(1.0);
        let two = default_level_layout(2.0);
        assert!((two.icon.w - one.icon.w * 2.0).abs() < 0.01);
        // Content stays within the panel vertically.
        assert!(one.text_top + one.text_size <= one.panel.h + 0.001);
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
        // Render a level frame and confirm the bottom (text) band contains
        // pixels that differ from the panel background, i.e. the percent text
        // is actually drawn and visible.
        let cfg = Config::default();
        let mut renderer = Renderer::new(cfg);
        let mut frame = renderer
            .build_frame(&Content::level(LevelKind::Volume, 73), 220, 220, 1)
            .unwrap();
        let layout = compute_level_layout(&Config::default().level, 220, 220, 1.0, false);
        let stride = frame.stride() as usize;
        let data = frame.data().unwrap().to_vec();
        let bg = Config::default().colors.background;
        let y0 = layout.text_top.floor() as usize;
        let y1 = (layout.text_top + layout.text_size + 2.0).ceil() as usize;
        let mut fg_pixels = 0;
        for y in y0..y1.min(frame.height() as usize) {
            for x in 0..frame.width() as usize {
                let o = y * stride + x * 4;
                let (b, g, r, a) = (data[o], data[o + 1], data[o + 2], data[o + 3]);
                if a > 0 && (r != bg.r || g != bg.g || b != bg.b) {
                    fg_pixels += 1;
                }
            }
        }
        assert!(
            fg_pixels > 0,
            "percent text band must contain visible (non-background) pixels"
        );
    }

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
        let content = kb("US-INTL", "English (United States, International, with extra long description)");
        assert!(renderer.build_frame(&content, 300, 90, 1).is_ok());
    }
}

