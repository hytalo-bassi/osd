//! Panel backgrounds, borders, and shadows.

use cairo::{Context, LinearGradient, RadialGradient};

use crate::config::{Color, Material};

use super::draw::{rounded_rect, ColorExt};
use super::geometry::{Rect, UiScale};

const BORDER_WIDTH: f64 = 1.0;
const BORDER_INSET: f64 = BORDER_WIDTH / 2.0;

const SHADOW_LAYERS: u32 = 5;
const SHADOW_LAYER_SPREAD: f64 = 1.1; // logical px per layer
const SHADOW_LAYER_ALPHA: f64 = 0.10; // fraction of the base alpha
const SHADOW_Y_OFFSET: f64 = 1.0; // logical px
const SHADOW_RADIUS: f64 = 16.0; // logical px

/// Colors used by a panel background and border.
#[derive(Clone, Copy)]
pub(crate) struct PanelColors {
    pub(crate) background: Color,
    pub(crate) border: Color,
}

/// Device-space border metrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PanelStyle {
    pub(crate) border_width: f64,
    pub(crate) border_inset: f64,
}

impl PanelStyle {
    /// Standard border inset by half its stroke width.
    pub(crate) fn inset(scale: UiScale) -> Self {
        Self {
            border_width: scale.apply(BORDER_WIDTH),
            border_inset: scale.apply(BORDER_INSET),
        }
    }

    /// Border stroked directly on the panel edge.
    pub(crate) fn flush(scale: UiScale) -> Self {
        Self {
            border_width: scale.apply(BORDER_WIDTH),
            border_inset: 0.0,
        }
    }
}

/// Draws a panel background and its border.
///
/// Geometry and radius are expressed in device pixels.
pub(crate) fn draw_panel(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
    style: PanelStyle,
) -> Result<(), cairo::Error> {
    if !colors.background.is_transparent() {
        rounded_rect(cr, panel, radius);
        cr.set_source_rgba_color(colors.background);
        cr.fill()?;
    }

    if !colors.border.is_transparent() {
        let border_rect = panel.inset(style.border_inset);
        rounded_rect(cr, border_rect, (radius - style.border_inset).max(0.0));
        cr.set_source_rgba_color(colors.border);
        cr.set_line_width(style.border_width);
        cr.stroke()?;
    }

    Ok(())
}

/// Draws a panel shadow using progressively expanded rounded rectangles.
///
/// Panel geometry is expressed in device pixels. Shadow dimensions and
/// offsets are defined in logical pixels and converted through `UiScale`.
pub(crate) fn draw_shadow(
    cr: &Context,
    panel: Rect,
    color: Color,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    if color.is_transparent() {
        return Ok(());
    }

    let (r, g, b, a) = color.rgba_f64();

    for layer in (0..SHADOW_LAYERS).rev() {
        let expand = scale.apply(f64::from(layer) * SHADOW_LAYER_SPREAD);

        let rect = Rect {
            x: panel.x - expand,
            y: panel.y - expand + scale.apply(SHADOW_Y_OFFSET),
            w: panel.w + expand * 2.0,
            h: panel.h + expand * 2.0,
        };

        rounded_rect(cr, rect, scale.apply(SHADOW_RADIUS));
        cr.set_source_rgba(r, g, b, a * SHADOW_LAYER_ALPHA);
        cr.fill()?;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Material paint passes
// ---------------------------------------------------------------------------

/// Fraction of the configured background alpha kept by the simulated frosted
/// `blur` material. Real backdrop blur is requested from the compositor; this
/// tint keeps content legible when the protocol is unavailable.
///
/// This value is chosen so the panel is translucent enough for backdrop blur
/// to be visible, but opaque enough that text remains readable without a shadow.
const FROSTED_ALPHA: f64 = 0.45;

/// Extra white sheen layered over the frosted tint, from top to bottom.
/// Kept subtle so the panel remains mostly transparent for compositor blur.
const FROSTED_SHEEN_TOP_ALPHA: f64 = 0.04;
const FROSTED_SHEEN_BOTTOM_ALPHA: f64 = 0.01;

/// Glass base tint: the configured background is preserved at low alpha so
/// the material still follows the user's palette.
const GLASS_BASE_ALPHA: f64 = 0.35;

/// Liquid-glass white gradient, as specified by the design brief.
const GLASS_TOP_ALPHA: f64 = 0.14;
const GLASS_BOTTOM_ALPHA: f64 = 0.05;

/// Specular Fresnel rim width in logical pixels.
const GLASS_RIM_WIDTH: f64 = 1.25;

/// Directional rim alpha: bright top/left, dim bottom/right.
const GLASS_RIM_STRONG_ALPHA: f64 = 0.55;
const GLASS_RIM_MID_ALPHA: f64 = 0.30;
const GLASS_RIM_SOFT_ALPHA: f64 = 0.12;

/// Inner glow painted behind content, clipped to the glass pill.
const GLASS_GLOW_ALPHA: f64 = 0.10;
const GLASS_GLOW_RADIUS_RATIO: f64 = 0.75;
const GLASS_GLOW_Y_RATIO: f64 = 0.15;

/// Paints the panel according to the configured material.
///
/// Every content type calls this through `Renderer::draw_panel`, so new
/// content automatically inherits the material pipeline.
pub(crate) fn draw_material_panel(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
    style: PanelStyle,
    material: Material,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    match material {
        Material::Solid => draw_panel(cr, panel, radius, colors, style),
        Material::Transparent => draw_border(cr, panel, radius, colors, style),
        Material::Blur => {
            draw_frosted(cr, panel, radius, colors)?;
            draw_border(cr, panel, radius, colors, style)
        }
        Material::Glass => draw_glass(cr, panel, radius, colors, scale),
    }
}

/// Frosted fallback: translucent palette tint plus a faint vertical sheen.
fn draw_frosted(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
) -> Result<(), cairo::Error> {
    let (r, g, b, a) = colors.background.rgba_f64();
    if a > 0.0 {
        rounded_rect(cr, panel, radius);
        cr.set_source_rgba(r, g, b, a * FROSTED_ALPHA);
        cr.fill()?;
    }

    rounded_rect(cr, panel, radius);
    let sheen = LinearGradient::new(panel.x, panel.y, panel.x, panel.bottom());
    sheen.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, FROSTED_SHEEN_TOP_ALPHA);
    sheen.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, FROSTED_SHEEN_BOTTOM_ALPHA);
    cr.set_source(&sheen)?;
    cr.fill()?;
    Ok(())
}

/// Liquid-glass simulation: layered tint, specular rim, clipped inner glow.
fn draw_glass(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
    scale: UiScale,
) -> Result<(), cairo::Error> {
    let (r, g, b, a) = colors.background.rgba_f64();
    if a > 0.0 {
        rounded_rect(cr, panel, radius);
        cr.set_source_rgba(r, g, b, a * GLASS_BASE_ALPHA);
        cr.fill()?;
    }

    rounded_rect(cr, panel, radius);
    let tint = LinearGradient::new(panel.x, panel.y, panel.x, panel.bottom());
    tint.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, GLASS_TOP_ALPHA);
    tint.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, GLASS_BOTTOM_ALPHA);
    cr.set_source(&tint)?;
    cr.fill()?;

    cr.save()?;
    rounded_rect(cr, panel, radius);
    cr.clip();
    let cx = panel.x + panel.w / 2.0;
    let cy = panel.y + panel.h * GLASS_GLOW_Y_RATIO;
    let glow_radius = panel.w.max(panel.h) * GLASS_GLOW_RADIUS_RATIO;
    let glow = RadialGradient::new(cx, cy, 0.0, cx, cy, glow_radius);
    glow.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, GLASS_GLOW_ALPHA);
    glow.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    cr.set_source(&glow)?;
    cr.paint()?;
    cr.restore()?;

    let rim_inset = scale.apply(GLASS_RIM_WIDTH / 2.0);
    let rim_rect = panel.inset(rim_inset);
    rounded_rect(cr, rim_rect, (radius - rim_inset).max(0.0));
    let rim = LinearGradient::new(panel.x, panel.y, panel.right(), panel.bottom());
    rim.add_color_stop_rgba(0.0, 0.78, 0.95, 1.0, GLASS_RIM_STRONG_ALPHA);
    rim.add_color_stop_rgba(0.5, 1.0, 1.0, 1.0, GLASS_RIM_MID_ALPHA);
    rim.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, GLASS_RIM_SOFT_ALPHA);
    cr.set_source(&rim)?;
    cr.set_line_width(scale.apply(GLASS_RIM_WIDTH));
    cr.stroke()?;
    Ok(())
}

/// Draws only the configured border, leaving the interior unpainted.
fn draw_border(
    cr: &Context,
    panel: Rect,
    radius: f64,
    colors: PanelColors,
    style: PanelStyle,
) -> Result<(), cairo::Error> {
    if colors.border.is_transparent() {
        return Ok(());
    }
    let border_rect = panel.inset(style.border_inset);
    rounded_rect(cr, border_rect, (radius - style.border_inset).max(0.0));
    cr.set_source_rgba_color(colors.border);
    cr.set_line_width(style.border_width);
    cr.stroke()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface, Operator};

    fn panel_colors() -> PanelColors {
        PanelColors {
            background: Color {
                r: 0x20,
                g: 0x23,
                b: 0x2B,
                a: 0xFF,
            },
            border: Color::parse("#313543").unwrap(),
        }
    }

    fn render(material: Material) -> ImageSurface {
        let surface = ImageSurface::create(Format::ARgb32, 100, 60).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            cr.set_operator(Operator::Source);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            cr.paint().unwrap();
            cr.set_operator(Operator::Over);
            draw_material_panel(
                &cr,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 100.0,
                    h: 60.0,
                },
                12.0,
                panel_colors(),
                PanelStyle::flush(UiScale::new(1.0)),
                material,
                UiScale::new(1.0),
            )
            .unwrap();
        }
        surface.flush();
        surface
    }

    fn pixel(surface: &mut ImageSurface, x: i32, y: i32) -> [u8; 4] {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let offset = y as usize * stride + x as usize * 4;
        [
            data[offset + 2],
            data[offset + 1],
            data[offset],
            data[offset + 3],
        ]
    }

    fn luminance(pixel: [u8; 4]) -> f64 {
        0.2126 * f64::from(pixel[0]) + 0.7152 * f64::from(pixel[1]) + 0.0722 * f64::from(pixel[2])
    }

    #[test]
    fn solid_material_uses_the_configured_background() {
        let mut surface = render(Material::Solid);
        let pixel = pixel(&mut surface, 50, 30);
        assert_eq!(&pixel[..3], &[0x20, 0x23, 0x2B]);
        assert!(pixel[3] > 250);
    }

    #[test]
    fn transparent_material_leaves_the_interior_unpainted() {
        let mut surface = render(Material::Transparent);
        assert_eq!(pixel(&mut surface, 50, 30)[3], 0);
    }

    #[test]
    fn blur_material_is_translucent_and_not_solid() {
        let mut surface = render(Material::Blur);
        let pixel = pixel(&mut surface, 50, 30);
        assert!(pixel[3] > 0 && pixel[3] < 255, "{pixel:?}");
    }

    #[test]
    fn glass_material_has_a_gradient_and_a_specular_rim() {
        let mut surface = render(Material::Glass);
        let top = pixel(&mut surface, 50, 5);
        let bottom = pixel(&mut surface, 50, 55);
        let rim_top = pixel(&mut surface, 50, 0);
        let rim_bottom = pixel(&mut surface, 50, 59);

        assert!(top[3] > 0 && bottom[3] > 0);
        assert!(
            luminance(top) > luminance(bottom),
            "glass tint should be lighter at the top: {top:?} vs {bottom:?}"
        );
        assert!(
            luminance(rim_top) > luminance(rim_bottom),
            "specular rim should be directional: {rim_top:?} vs {rim_bottom:?}"
        );
        assert!(rim_top[3] > 0 && rim_bottom[3] > 0);
    }

    #[test]
    fn every_material_renders_a_distinct_panel() {
        let materials = [
            Material::Solid,
            Material::Transparent,
            Material::Blur,
            Material::Glass,
        ];
        let mut rendered = Vec::new();
        for material in materials {
            let mut surface = render(material);
            rendered.push(surface.data().unwrap().to_vec());
        }

        for i in 0..materials.len() {
            for j in (i + 1)..materials.len() {
                assert_ne!(
                    rendered[i], rendered[j],
                    "{:?} and {:?} must not render identically",
                    materials[i], materials[j]
                );
            }
        }
    }
}
