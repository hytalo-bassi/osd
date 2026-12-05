//! Generic raster-surface drawing boundary.
//!
//! The renderer knows how to place and composite a finished Cairo surface; it
//! deliberately knows nothing about where that surface came from. Dynamic SVG
//! icons, PNG icons, and future raster producers all use the same entry point.
//!
//! Fitting preserves the source aspect ratio, centers the result inside the
//! destination rectangle, and clips drawing to those bounds.

use cairo::{Context, Filter, ImageSurface, SurfacePattern};

use super::geometry::Rect;

fn finite_positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// Computes the fitted, centered destination rectangle for a source surface.
///
/// Returns `None` when either rectangle has non-positive or non-finite
/// dimensions. The returned rectangle always lies inside `dest`.
pub(crate) fn fit_source(dest: Rect, source_w: i32, source_h: i32) -> Option<Rect> {
    if !finite_positive(dest.w)
        || !finite_positive(dest.h)
        || !dest.x.is_finite()
        || !dest.y.is_finite()
    {
        return None;
    }

    let source_w = f64::from(source_w);
    let source_h = f64::from(source_h);
    if !finite_positive(source_w) || !finite_positive(source_h) {
        return None;
    }

    let scale = (dest.w / source_w).min(dest.h / source_h);
    if !finite_positive(scale) {
        return None;
    }

    let w = source_w * scale;
    let h = source_h * scale;
    if !finite_positive(w) || !finite_positive(h) {
        return None;
    }

    Some(Rect {
        x: dest.x + (dest.w - w) / 2.0,
        y: dest.y + (dest.h - h) / 2.0,
        w,
        h,
    })
}

/// Draws an already-rasterized surface into `dest`.
///
/// Returns `false` without touching the context when the destination or source
/// dimensions are invalid, so callers can fall back to another rendering path.
/// Cairo failures are propagated.
pub(crate) fn draw_surface_fitted(
    cr: &Context,
    surface: &ImageSurface,
    dest: Rect,
) -> Result<bool, cairo::Error> {
    let Some(fit) = fit_source(dest, surface.width(), surface.height()) else {
        return Ok(false);
    };
    if surface.status().is_err() {
        return Ok(false);
    }

    let source_w = f64::from(surface.width());
    let source_h = f64::from(surface.height());

    cr.save()?;
    // Content may render after a different operator was set by its caller.
    // The boundary always composites the finished surface.
    cr.set_operator(cairo::Operator::Over);
    cr.rectangle(dest.x, dest.y, dest.w, dest.h);
    cr.clip();
    cr.translate(fit.x, fit.y);
    cr.scale(fit.w / source_w, fit.h / source_h);

    let pattern = SurfacePattern::create(surface);
    // Good quality balances downscaling fidelity and cost for icon-sized
    // surfaces without the expense of `Best`.
    pattern.set_filter(Filter::Good);

    let draw_result = (|| -> Result<(), cairo::Error> {
        cr.set_source(&pattern)?;
        cr.paint()?;
        Ok(())
    })();
    let restore_result = cr.restore();
    draw_result.and(restore_result)?;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::Format;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    fn target(width: i32, height: i32) -> ImageSurface {
        ImageSurface::create(Format::ARgb32, width, height).unwrap()
    }

    fn solid(width: i32, height: i32, r: f64, g: f64, b: f64, a: f64) -> ImageSurface {
        let surface = target(width, height);
        let cr = Context::new(&surface).unwrap();
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(r, g, b, a);
        cr.paint().unwrap();
        surface
    }

    fn pixel(surface: &mut ImageSurface, x: usize, y: usize) -> [u8; 4] {
        surface.flush();
        let stride = surface.stride() as usize;
        let mut out = [0_u8; 4];
        surface
            .with_data(|data| {
                let offset = y * stride + x * 4;
                out.copy_from_slice(&data[offset..offset + 4]);
            })
            .unwrap();
        out
    }

    fn close(actual: u8, expected: f64) -> bool {
        (f64::from(actual) - expected).abs() <= 2.0
    }

    #[test]
    fn a01_wide_source_is_centered_with_aspect_preserved() {
        let fit = fit_source(rect(10.0, 20.0, 100.0, 100.0), 40, 20).unwrap();
        assert_eq!(fit, rect(10.0, 45.0, 100.0, 50.0));
    }

    #[test]
    fn a02_tall_source_is_centered_with_aspect_preserved() {
        let fit = fit_source(rect(0.0, 0.0, 100.0, 100.0), 20, 40).unwrap();
        assert_eq!(fit, rect(25.0, 0.0, 50.0, 100.0));
    }

    #[test]
    fn a03_equal_aspect_fills_the_destination() {
        let fit = fit_source(rect(3.0, 4.0, 80.0, 40.0), 20, 10).unwrap();
        assert_eq!(fit, rect(3.0, 4.0, 80.0, 40.0));
    }

    #[test]
    fn a04_offsets_are_relative_to_the_destination_origin() {
        let fit = fit_source(rect(7.5, 3.25, 30.0, 50.0), 10, 10).unwrap();
        assert_eq!(fit, rect(7.5, 13.25, 30.0, 30.0));
    }

    #[test]
    fn a05_invalid_source_dimensions_are_rejected() {
        assert!(fit_source(rect(0.0, 0.0, 10.0, 10.0), 0, 10).is_none());
        assert!(fit_source(rect(0.0, 0.0, 10.0, 10.0), 10, 0).is_none());
        assert!(fit_source(rect(0.0, 0.0, 10.0, 10.0), -1, 10).is_none());
    }

    #[test]
    fn a06_invalid_destination_dimensions_are_rejected() {
        assert!(fit_source(rect(0.0, 0.0, 0.0, 10.0), 10, 10).is_none());
        assert!(fit_source(rect(0.0, 0.0, 10.0, 0.0), 10, 10).is_none());
        assert!(fit_source(rect(0.0, 0.0, f64::NAN, 10.0), 10, 10).is_none());
        assert!(fit_source(rect(0.0, f64::NAN, 10.0, 10.0), 10, 10).is_none());
        assert!(fit_source(rect(0.0, 0.0, 10.0, f64::INFINITY), 10, 10).is_none());
    }

    #[test]
    fn a07_draws_surface_inside_the_destination_only() {
        let source = solid(20, 10, 1.0, 0.0, 0.0, 1.0);
        let mut destination = target(100, 100);
        let cr = Context::new(&destination).unwrap();

        let drawn = draw_surface_fitted(&cr, &source, rect(10.0, 10.0, 40.0, 20.0)).unwrap();
        assert!(drawn);

        let inside = pixel(&mut destination, 30, 20);
        assert!(inside[3] > 250);
        assert!(inside[2] > 250, "red channel: {inside:?}");
        let outside = pixel(&mut destination, 5, 5);
        assert_eq!(outside[3], 0);
    }

    #[test]
    fn a08_scaling_letterboxes_without_stretching() {
        let source = solid(2, 1, 0.0, 1.0, 0.0, 1.0);
        let mut destination = target(20, 200);
        let cr = Context::new(&destination).unwrap();

        assert!(draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 20.0, 200.0)).unwrap());

        // A 2:1 source fitted into a 1:10 destination is a 20x10 band
        // centered vertically. Filter support can bleed near the band edge,
        // so sample well outside it.
        assert_eq!(pixel(&mut destination, 10, 20)[3], 0);
        assert!(pixel(&mut destination, 10, 100)[3] > 200);
    }

    #[test]
    fn a09_transparent_surface_leaves_destination_unchanged() {
        let source = target(10, 10);
        let mut destination = solid(20, 20, 0.0, 0.0, 1.0, 1.0);
        let before = pixel(&mut destination, 10, 10);
        let cr = Context::new(&destination).unwrap();

        assert!(draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 20.0, 20.0)).unwrap());
        assert_eq!(pixel(&mut destination, 10, 10), before);
    }

    #[test]
    fn a10_alpha_is_composited_over_the_destination() {
        let source = solid(10, 10, 1.0, 0.0, 0.0, 0.5);
        let mut destination = solid(10, 10, 0.0, 0.0, 1.0, 1.0);
        let cr = Context::new(&destination).unwrap();

        assert!(draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 10.0, 10.0)).unwrap());

        let blended = pixel(&mut destination, 5, 5);
        assert!(close(blended[2], 127.5), "red: {blended:?}");
        assert!(close(blended[0], 127.5), "blue: {blended:?}");
        assert_eq!(blended[3], 255);
    }

    #[test]
    fn a11_drawing_is_clipped_to_the_destination_bounds() {
        let source = solid(10, 10, 1.0, 0.0, 0.0, 1.0);
        let mut destination = target(30, 30);
        let cr = Context::new(&destination).unwrap();

        assert!(draw_surface_fitted(&cr, &source, rect(10.0, 10.0, 10.0, 10.0)).unwrap());

        assert!(pixel(&mut destination, 15, 15)[3] > 250);
        assert_eq!(pixel(&mut destination, 5, 5)[3], 0);
        assert_eq!(pixel(&mut destination, 25, 25)[3], 0);
    }

    #[test]
    fn a12_zero_sized_destination_is_a_safe_no_op() {
        let source = solid(10, 10, 1.0, 0.0, 0.0, 1.0);
        let mut destination = target(10, 10);
        let cr = Context::new(&destination).unwrap();

        assert!(!draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 0.0, 10.0)).unwrap());
        assert!(!draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 10.0, 0.0)).unwrap());
        assert_eq!(pixel(&mut destination, 5, 5)[3], 0);
    }

    #[test]
    fn a13_non_finite_destination_is_a_safe_no_op() {
        let source = solid(10, 10, 1.0, 0.0, 0.0, 1.0);
        let mut destination = target(10, 10);
        let cr = Context::new(&destination).unwrap();

        assert!(!draw_surface_fitted(&cr, &source, rect(f64::NAN, 0.0, 10.0, 10.0)).unwrap());
        assert!(!draw_surface_fitted(&cr, &source, rect(0.0, 0.0, f64::INFINITY, 10.0)).unwrap());
        assert_eq!(pixel(&mut destination, 5, 5)[3], 0);
    }

    #[test]
    fn a14_cairo_errors_are_propagated() {
        let source = solid(10, 10, 1.0, 0.0, 0.0, 1.0);
        let destination = target(10, 10);
        let cr = Context::new(&destination).unwrap();
        // Force the context into an error state with an unmatched restore.
        let _ = cr.restore();

        assert!(draw_surface_fitted(&cr, &source, rect(0.0, 0.0, 10.0, 10.0)).is_err());
    }

    #[test]
    fn a16_huge_values_do_not_panic() {
        assert!(fit_source(rect(0.0, 0.0, 100.0, 100.0), i32::MAX, i32::MAX).is_some());
        let fit = fit_source(rect(0.0, 0.0, 100.0, 100.0), 1, 1).unwrap();
        assert!(fit.w.is_finite() && fit.h.is_finite());
    }
}
