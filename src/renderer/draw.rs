// General Cairo drawing primitives and color utilities.

use std::f64::consts::PI;

use cairo::Context;

use crate::config::Color;

use super::geometry::Rect;

/// Sets the Cairo source using a [`Color`].
pub(crate) trait ColorExt {
    fn set_source_rgba_color(&self, color: Color);
}

impl ColorExt for Context {
    fn set_source_rgba_color(&self, color: Color) {
        let (r, g, b, a) = color.rgba_f64();
        self.set_source_rgba(r, g, b, a);
    }
}

/// Appends a rounded rectangle path.
///
/// `radius` is expressed in device pixels. Scaling belongs at the call site.
pub(crate) fn rounded_rect(cr: &Context, rect: Rect, radius: f64) {
    let radius = radius
        .max(0.0)
        .min(rect.w.max(0.0) / 2.0)
        .min(rect.h.max(0.0) / 2.0);

    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());

    cr.new_sub_path();

    cr.arc(right - radius, top + radius, radius, -PI / 2.0, 0.0);
    cr.arc(right - radius, bottom - radius, radius, 0.0, PI / 2.0);
    cr.arc(left + radius, bottom - radius, radius, PI / 2.0, PI);
    cr.arc(left + radius, top + radius, radius, PI, 3.0 * PI / 2.0);

    cr.close_path();
}

/// Appends a circle path.
///
/// `radius` is expressed in device pixels.
pub(crate) fn circle(cr: &Context, cx: f64, cy: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(cx, cy, radius.max(0.0), 0.0, 2.0 * PI);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface};

    fn context() -> Context {
        let surface = ImageSurface::create(Format::ARgb32, 100, 100).unwrap();
        Context::new(&surface).unwrap()
    }

    #[test]
    fn rounded_rect_clamps_oversized_radius() {
        let cr = context();

        rounded_rect(
            &cr,
            Rect {
                x: 10.0,
                y: 10.0,
                w: 40.0,
                h: 20.0,
            },
            100.0,
        );

        let (x1, y1, x2, y2) = cr.path_extents().unwrap();

        assert!(x2 > x1);
        assert!(y2 > y1);
    }

    #[test]
    fn circle_accepts_negative_radius() {
        let cr = context();

        circle(&cr, 50.0, 50.0, -10.0);

        // A negative radius is clamped to zero; the operation must not
        // leave Cairo in an error state.
        assert!(cr.status().is_ok());
    }
}
