//! Fitting and drawing icons into a fixed-size Cairo surface.
//!
//! Inputs are assumed to have passed `load` validation; callers must check
//! the target size with `dimensions_ok` first.

use cairo::{Context, Filter, Format, ImageSurface};
use resvg::tiny_skia::{Pixmap, Transform};

use super::reject;

/// Cairo ARGB32 and tiny-skia RGBA8 both use 4 bytes per pixel.
pub(super) const BYTES_PER_PIXEL: usize = 4;

/// Uniform scale and offsets that fit a `source` rect inside a `target` rect,
/// preserving aspect ratio and centering.
#[derive(Debug, Clone, Copy)]
struct Fit {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
}

fn fit_centered(target_w: f64, target_h: f64, source_w: f64, source_h: f64) -> Option<Fit> {
    if !(source_w.is_finite() && source_h.is_finite() && source_w > 0.0 && source_h > 0.0) {
        return None;
    }
    let scale = (target_w / source_w).min(target_h / source_h);
    Some(Fit {
        scale,
        offset_x: (target_w - source_w * scale) / 2.0,
        offset_y: (target_h - source_h * scale) / 2.0,
    })
}

pub(super) fn rasterize_svg(
    tree: &resvg::usvg::Tree,
    width: u32,
    height: u32,
) -> Option<ImageSurface> {
    let size = tree.size();
    let Some(fit) = fit_centered(
        width.into(),
        height.into(),
        size.width().into(),
        size.height().into(),
    ) else {
        return reject(format_args!("SVG icon has an invalid size"));
    };

    // tiny-skia works in f32; narrowing is fine for icon-sized values.
    let scale = fit.scale as f32;
    let transform =
        Transform::from_scale(scale, scale).post_translate(fit.offset_x as f32, fit.offset_y as f32);

    let mut pixmap = Pixmap::new(width, height)?;
    resvg::render(tree, transform, &mut pixmap.as_mut());
    pixmap_to_cairo(pixmap)
}

pub(super) fn rasterize_bitmap(
    source: &ImageSurface,
    width: u32,
    height: u32,
) -> Option<ImageSurface> {
    let fit = fit_centered(
        width.into(),
        height.into(),
        source.width().into(),
        source.height().into(),
    )?;

    let target = ImageSurface::create(
        Format::ARgb32,
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
    )
    .ok()?;
    let cr = Context::new(&target).ok()?;
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok()?;

    cr.save().ok()?;
    cr.translate(fit.offset_x, fit.offset_y);
    cr.scale(fit.scale, fit.scale);
    let pattern = cairo::SurfacePattern::create(source);
    // `Good` is Cairo's default quality/speed balance: noticeably better than
    // `Fast` when downscaling, without the cost of `Best`. Icons are
    // rasterized once at startup, so this is not performance-critical.
    pattern.set_filter(Filter::Good);
    cr.set_source(&pattern).ok()?;
    cr.paint().ok()?;
    cr.restore().ok()?;
    target.flush();
    Some(target)
}

fn pixmap_to_cairo(pixmap: Pixmap) -> Option<ImageSurface> {
    let width = pixmap.width();
    let height = pixmap.height();
    let stride = usize::try_from(width).ok()?.checked_mul(BYTES_PER_PIXEL)?;
    let data = pixmap.data();
    // tiny-skia stores premultiplied RGBA; Cairo ARGB32 is premultiplied BGRA
    // on little-endian hosts. Swap R and B.
    let mut converted = vec![0u8; data.len()];
    let (src, _) = data.as_chunks::<BYTES_PER_PIXEL>();
    let (dst, _) = converted.as_chunks_mut::<BYTES_PER_PIXEL>();
    for (src, dst) in src.iter().zip(dst) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    ImageSurface::create_for_data(
        converted,
        Format::ARgb32,
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
        i32::try_from(stride).ok()?,
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_into_square_has_no_offset() {
        let fit = fit_centered(32.0, 32.0, 16.0, 16.0).unwrap();
        assert_eq!(fit.scale, 2.0);
        assert_eq!((fit.offset_x, fit.offset_y), (0.0, 0.0));
    }

    #[test]
    fn tall_source_is_centered_horizontally() {
        let fit = fit_centered(32.0, 32.0, 10.0, 20.0).unwrap();
        assert_eq!(fit.scale, 1.6);
        assert_eq!(fit.offset_y, 0.0);
        assert_eq!(fit.offset_x, 8.0);
    }

    #[test]
    fn wide_source_is_centered_vertically() {
        let fit = fit_centered(32.0, 32.0, 40.0, 20.0).unwrap();
        assert_eq!(fit.scale, 0.8);
        assert_eq!(fit.offset_x, 0.0);
        assert_eq!(fit.offset_y, 8.0);
    }

    #[test]
    fn invalid_source_sizes_are_rejected() {
        assert!(fit_centered(32.0, 32.0, 0.0, 10.0).is_none());
        assert!(fit_centered(32.0, 32.0, 10.0, -1.0).is_none());
        assert!(fit_centered(32.0, 32.0, f64::NAN, 10.0).is_none());
        assert!(fit_centered(32.0, 32.0, f64::INFINITY, 10.0).is_none());
    }
}
