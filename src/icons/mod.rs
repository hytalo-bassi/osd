//! Optional custom icon loading and rasterization.
//!
//! PNG is decoded by Cairo itself (no extra decoder); SVG is parsed and
//! rasterized by `resvg`, which is pure Rust and needs no runtime libraries.
//! DIP icons are resolved, prepared, and rasterized on demand with prepared and
//! raster caches. Any failure degrades to the caller's built-in glyph.
//!
//! Layout:
//! - [`load`]: filesystem access, format sniffing and validation of untrusted bytes.
//! - `raster`: fitting an [`IconSource`] into a target size and drawing it.
//! - this file: the shared [`IconSource`] type and limits used by both.

#![allow(dead_code)]

use std::fmt;

use cairo::ImageSurface;
use log::warn;

mod cache;
mod fonts;
mod load;
mod manifest;
mod prepare;
mod prepared_cache;
mod protocol;
mod raster;
mod raster_cache;
mod resolve;
mod service;
mod system;
mod template;
mod theme;
mod validate;

#[cfg(test)]
pub(crate) use service::IconService;
pub(crate) use system::SystemIconProvider;

#[cfg(test)]
mod system_tests;
#[cfg(test)]
mod test_util;

pub use load::load;

/// Caps decoded size: 8192 * 8192 * 4 bytes = 256 MiB worst case.
/// Because of this cap, `width`/`height` always fit in `i32` once validated
/// with [`dimensions_ok`], so the `i32` conversions in `raster` cannot fail in practice.
const MAX_ICON_DIMENSION: u32 = 8192;

pub enum IconSource {
    Svg(Box<resvg::usvg::Tree>),
    Raster(ImageSurface),
}

impl IconSource {
    /// Rasterize the icon into exactly `width` x `height` device pixels,
    /// preserving aspect ratio and centering it on a transparent background.
    pub fn rasterize(&self, width: u32, height: u32) -> Option<ImageSurface> {
        if !dimensions_ok(width, height) {
            return None;
        }
        match self {
            IconSource::Svg(tree) => raster::rasterize_svg(tree, width, height),
            IconSource::Raster(surface) => raster::rasterize_bitmap(surface, width, height),
        }
    }
}

fn dimensions_ok(w: u32, h: u32) -> bool {
    (1..=MAX_ICON_DIMENSION).contains(&w) && (1..=MAX_ICON_DIMENSION).contains(&h)
}

/// Single place for the "fall back to the built-in icon" policy.
fn reject<T>(reason: fmt::Arguments<'_>) -> Option<T> {
    warn!("{reason}; using built-in icon");
    None
}

#[cfg(test)]
mod tests {
    use super::raster::BYTES_PER_PIXEL;
    use super::test_util::TempFile;
    use super::*;
    use cairo::{Context, Format};
    use std::fs;

    /// Test surface size; the center pixel is derived from it.
    const SIZE: u32 = 32;
    const CENTER: usize = (SIZE / 2) as usize;

    /// Alpha is byte 3 of a Cairo ARGB32 pixel (BGRA order on little-endian).
    const ALPHA_OFFSET: usize = 3;

    fn alpha_at(surface: &mut ImageSurface, x: usize, y: usize) -> u8 {
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        data[y * stride + x * BYTES_PER_PIXEL + ALPHA_OFFSET]
    }

    #[test]
    fn loads_and_scales_png() {
        let file = TempFile::new("png");
        {
            let surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
            let cr = Context::new(&surface).unwrap();
            cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
            cr.paint().unwrap();
            let mut out = fs::File::create(file.path()).unwrap();
            surface.write_to_png(&mut out).unwrap();
        }
        let icon = load(file.path()).expect("png should load");
        let mut raster = icon.rasterize(SIZE, SIZE).expect("should rasterize");
        assert_eq!(raster.width(), SIZE as i32);
        assert_eq!(raster.height(), SIZE as i32);
        // Aspect ratio is 1:2, so the icon is half as wide as tall, centered:
        // the left edge is transparent.
        assert_eq!(
            alpha_at(&mut raster, 0, CENTER),
            0,
            "left edge should be transparent"
        );
        assert!(
            alpha_at(&mut raster, CENTER, CENTER) > 0,
            "center should be opaque"
        );
    }

    #[test]
    fn loads_and_rasterizes_svg() {
        let file = TempFile::with_contents(
            "svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"><rect width="40" height="20" fill="#00ff00"/></svg>"##,
        );
        let icon = load(file.path()).expect("svg should load");
        let mut raster = icon.rasterize(SIZE, SIZE).expect("should rasterize");
        assert_eq!(raster.width(), SIZE as i32);
        assert_eq!(raster.height(), SIZE as i32);
        // 2:1 aspect ratio, centered vertically: the top edge is transparent.
        assert_eq!(
            alpha_at(&mut raster, CENTER, 0),
            0,
            "top edge should be transparent for 2:1 svg"
        );
        assert!(
            alpha_at(&mut raster, CENTER, CENTER) > 0,
            "center should be visible"
        );
    }

    #[test]
    fn rasterize_rejects_out_of_range_sizes() {
        let file = TempFile::with_contents(
            "svg",
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="5"/></svg>"#,
        );
        let icon = load(file.path()).expect("svg should load");
        assert!(icon.rasterize(0, SIZE).is_none());
        assert!(icon.rasterize(SIZE, 0).is_none());
        assert!(icon.rasterize(MAX_ICON_DIMENSION + 1, SIZE).is_none());
    }
}
