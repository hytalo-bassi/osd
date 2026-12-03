//! Optional custom icon loading and rasterization.
//!
//! PNG is decoded by Cairo itself (no extra decoder); SVG is parsed and
//! rasterized by `resvg`, which is pure Rust and needs no runtime libraries.
//! Icons are loaded once at startup. Any failure degrades to the built-in
//! keyboard glyph drawn by the renderer.

use std::fmt;
use std::fs;
use std::io::Cursor;
use std::ops::Range;
use std::path::Path;

use cairo::{Context, Filter, Format, ImageSurface};
use log::warn;
use resvg::tiny_skia::{Pixmap, Transform};

const MAX_ICON_MIB: u64 = 8;
const MAX_ICON_BYTES: u64 = MAX_ICON_MIB * 1024 * 1024;

/// Caps decoded size: 8192 * 8192 * 4 bytes = 256 MiB worst case.
/// Because of this cap, `width`/`height` always fit in `i32` once validated
/// with [`dimensions_ok`], so the `i32` conversions below cannot fail in practice.
const MAX_ICON_DIMENSION: u32 = 8192;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Cairo ARGB32 and tiny-skia RGBA8 both use 4 bytes per pixel.
const BYTES_PER_PIXEL: usize = 4;

// PNG layout: signature(8) | chunk len(4) | "IHDR"(4) | width(4) | height(4)
const IHDR_TYPE: Range<usize> = 12..16;
const IHDR_WIDTH: Range<usize> = 16..20;
const IHDR_HEIGHT: Range<usize> = 20..24;
const PNG_HEADER_LEN: usize = 24;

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
            IconSource::Svg(tree) => rasterize_svg(tree, width, height),
            IconSource::Raster(surface) => rasterize_bitmap(surface, width, height),
        }
    }
}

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

fn dimensions_ok(w: u32, h: u32) -> bool {
    (1..=MAX_ICON_DIMENSION).contains(&w) && (1..=MAX_ICON_DIMENSION).contains(&h)
}

/// Single place for the "fall back to the built-in icon" policy.
fn reject<T>(reason: fmt::Arguments<'_>) -> Option<T> {
    warn!("{reason}; using built-in icon");
    None
}

/// Load an icon from `path`. Returns `None` (with a concise warning) on any
/// problem so the caller can fall back to the built-in icon.
pub fn load(path: &Path) -> Option<IconSource> {
    let shown = path.display();

    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => return reject(format_args!("cannot stat icon {shown}: {err}")),
    };
    if !meta.is_file() {
        return reject(format_args!("icon {shown} is not a regular file"));
    }
    if meta.len() > MAX_ICON_BYTES {
        return reject(format_args!(
            "icon {shown} is larger than {MAX_ICON_MIB} MiB"
        ));
    }
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) => return reject(format_args!("cannot read icon {shown}: {err}")),
    };

    if data.starts_with(&PNG_SIGNATURE) {
        return load_png(&data, path);
    }

    let looks_svg = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
        || data
            .iter()
            .copied()
            .find(|byte| !u8::is_ascii_whitespace(byte))
            == Some(b'<');
    if looks_svg {
        return load_svg(&data, path);
    }

    reject(format_args!(
        "unsupported icon format for {shown} (expected PNG or SVG)"
    ))
}

fn load_png(data: &[u8], path: &Path) -> Option<IconSource> {
    let shown = path.display();

    let Some((width, height)) = png_dimensions(data) else {
        return reject(format_args!("icon {shown} has an invalid PNG header"));
    };
    if !dimensions_ok(width, height) {
        return reject(format_args!("icon {shown} has unsupported dimensions"));
    }

    let mut cursor = Cursor::new(data);
    match ImageSurface::create_from_png(&mut cursor) {
        Ok(surface) => Some(IconSource::Raster(surface)),
        Err(err) => reject(format_args!("cannot decode PNG icon {shown}: {err}")),
    }
}

fn load_svg(data: &[u8], path: &Path) -> Option<IconSource> {
    let options = resvg::usvg::Options {
        resources_dir: path.parent().map(Path::to_path_buf),
        ..Default::default()
    };
    match resvg::usvg::Tree::from_data(data, &options) {
        Ok(tree) => Some(IconSource::Svg(Box::new(tree))),
        Err(err) => reject(format_args!(
            "cannot parse SVG icon {}: {err}",
            path.display()
        )),
    }
}

fn rasterize_svg(tree: &resvg::usvg::Tree, width: u32, height: u32) -> Option<ImageSurface> {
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

fn rasterize_bitmap(source: &ImageSurface, width: u32, height: u32) -> Option<ImageSurface> {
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

fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < PNG_HEADER_LEN || &data[IHDR_TYPE] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(<[u8; 4]>::try_from(&data[IHDR_WIDTH]).ok()?);
    let height = u32::from_be_bytes(<[u8; 4]>::try_from(&data[IHDR_HEIGHT]).ok()?);
    Some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Test surface size; the center pixel is derived from it.
    const SIZE: u32 = 32;
    const CENTER: usize = (SIZE / 2) as usize;

    /// Alpha is byte 3 of a Cairo ARGB32 pixel (BGRA order on little-endian).
    const ALPHA_OFFSET: usize = 3;

    /// IHDR chunk body: width(4) height(4) depth/color/compression/filter/interlace(5).
    const IHDR_BODY_LEN: usize = 13;
    const CHUNK_HEADER_LEN: usize = 8; // length(4) + type(4)
    const CRC_LEN: usize = 4;

    /// Temp file that is removed on drop, even if an assertion fails first.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(extension: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!(
                "osd-icon-test-{}-{n}.{extension}",
                std::process::id()
            )))
        }

        fn with_contents(extension: &str, contents: &[u8]) -> Self {
            let file = Self::new(extension);
            fs::write(file.path(), contents).unwrap();
            file
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn alpha_at(surface: &mut ImageSurface, x: usize, y: usize) -> u8 {
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        data[y * stride + x * BYTES_PER_PIXEL + ALPHA_OFFSET]
    }

    #[test]
    fn missing_icon_returns_none() {
        assert!(load(Path::new("/definitely/not/here/icon.png")).is_none());
    }

    #[test]
    fn unsupported_format_returns_none() {
        let file = TempFile::with_contents("txt", b"hello");
        assert!(load(file.path()).is_none());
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
        assert_eq!(alpha_at(&mut raster, 0, CENTER), 0, "left edge should be transparent");
        assert!(alpha_at(&mut raster, CENTER, CENTER) > 0, "center should be opaque");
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
        assert_eq!(alpha_at(&mut raster, CENTER, 0), 0, "top edge should be transparent for 2:1 svg");
        assert!(alpha_at(&mut raster, CENTER, CENTER) > 0, "center should be visible");
    }

    #[test]
    fn invalid_svg_returns_none() {
        let file = TempFile::with_contents("svg", b"<svg> this is broken");
        assert!(load(file.path()).is_none());
    }

    #[test]
    fn rejects_png_bomb_dimensions_without_decoding() {
        let oversized = (MAX_ICON_DIMENSION + 1).to_be_bytes();
        let mut data = vec![0u8; PNG_SIGNATURE.len() + CHUNK_HEADER_LEN + IHDR_BODY_LEN + CRC_LEN];
        data[..PNG_SIGNATURE.len()].copy_from_slice(&PNG_SIGNATURE);
        data[8..12].copy_from_slice(&(IHDR_BODY_LEN as u32).to_be_bytes());
        data[IHDR_TYPE].copy_from_slice(b"IHDR");
        data[IHDR_WIDTH].copy_from_slice(&oversized);
        data[IHDR_HEIGHT].copy_from_slice(&oversized);
        let file = TempFile::with_contents("png", &data);
        assert!(load(file.path()).is_none());
    }

    #[test]
    fn svg_is_detected_without_extension() {
        let file = TempFile::with_contents(
            "dat",
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="5"/></svg>"#,
        );
        assert!(load(file.path()).is_some());
    }
}
