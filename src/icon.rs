//! Optional custom icon loading and rasterization.
//!
//! PNG is decoded by Cairo itself (no extra decoder); SVG is parsed and
//! rasterized by `resvg`, which is pure Rust and needs no runtime libraries.
//! Icons are loaded once at startup. Any failure degrades to the built-in
//! keyboard glyph drawn by the renderer.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use cairo::{Context, Filter, Format, ImageSurface};
use resvg::tiny_skia::{Pixmap, Transform};

const MAX_ICON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ICON_DIMENSION: u32 = 8192;

pub enum IconSource {
    Svg(Box<resvg::usvg::Tree>),
    Raster(ImageSurface),
}

impl IconSource {
    /// Rasterize the icon into exactly `width` x `height` device pixels,
    /// preserving aspect ratio and centering it on a transparent background.
    pub fn rasterize(&self, width: u32, height: u32) -> Option<ImageSurface> {
        if width == 0 || height == 0 || width > MAX_ICON_DIMENSION || height > MAX_ICON_DIMENSION {
            return None;
        }
        match self {
            IconSource::Svg(tree) => rasterize_svg(tree, width, height),
            IconSource::Raster(surface) => rasterize_bitmap(surface, width, height),
        }
    }
}

/// Load an icon from `path`. Returns `None` (with a concise warning) on any
/// problem so the caller can fall back to the built-in icon.
pub fn load(path: &Path) -> Option<IconSource> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            warn(&format!(
                "cannot read icon {}: {err}; using built-in icon",
                path.display()
            ));
            return None;
        }
    };
    if !meta.is_file() {
        warn(&format!(
            "icon {} is not a regular file; using built-in icon",
            path.display()
        ));
        return None;
    }
    if meta.len() > MAX_ICON_BYTES {
        warn(&format!(
            "icon {} is larger than {} MiB; using built-in icon",
            path.display(),
            MAX_ICON_BYTES / (1024 * 1024)
        ));
        return None;
    }
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) => {
            warn(&format!(
                "cannot read icon {}: {err}; using built-in icon",
                path.display()
            ));
            return None;
        }
    };

    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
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

    warn(&format!(
        "unsupported icon format for {} (expected PNG or SVG); using built-in icon",
        path.display()
    ));
    None
}

fn load_png(data: &[u8], path: &Path) -> Option<IconSource> {
    match png_dimensions(data) {
        Some((width, height))
            if width > 0
                && height > 0
                && width <= MAX_ICON_DIMENSION
                && height <= MAX_ICON_DIMENSION => {}
        Some(_) => {
            warn(&format!(
                "icon {} has unsupported dimensions; using built-in icon",
                path.display()
            ));
            return None;
        }
        None => {
            warn(&format!(
                "icon {} has an invalid PNG header; using built-in icon",
                path.display()
            ));
            return None;
        }
    }
    let mut cursor = Cursor::new(data);
    match ImageSurface::create_from_png(&mut cursor) {
        Ok(surface) => Some(IconSource::Raster(surface)),
        Err(err) => {
            warn(&format!(
                "cannot decode PNG icon {}: {err}; using built-in icon",
                path.display()
            ));
            None
        }
    }
}

fn load_svg(data: &[u8], path: &Path) -> Option<IconSource> {
    let options = resvg::usvg::Options {
        resources_dir: path.parent().map(Path::to_path_buf),
        ..Default::default()
    };
    match resvg::usvg::Tree::from_data(data, &options) {
        Ok(tree) => Some(IconSource::Svg(Box::new(tree))),
        Err(err) => {
            warn(&format!(
                "cannot parse SVG icon {}: {err}; using built-in icon",
                path.display()
            ));
            None
        }
    }
}

fn rasterize_svg(tree: &resvg::usvg::Tree, width: u32, height: u32) -> Option<ImageSurface> {
    let size = tree.size();
    let source_width = size.width();
    let source_height = size.height();
    if !source_width.is_finite()
        || !source_height.is_finite()
        || source_width <= 0.0
        || source_height <= 0.0
    {
        warn("SVG icon has an invalid size; using built-in icon");
        return None;
    }

    let scale = (width as f32 / source_width).min(height as f32 / source_height);
    let drawn_width = source_width * scale;
    let drawn_height = source_height * scale;
    let offset_x = (width as f32 - drawn_width) / 2.0;
    let offset_y = (height as f32 - drawn_height) / 2.0;

    let mut pixmap = Pixmap::new(width, height)?;
    let transform = Transform::from_scale(scale, scale).post_translate(offset_x, offset_y);
    resvg::render(tree, transform, &mut pixmap.as_mut());
    pixmap_to_cairo(pixmap)
}

fn rasterize_bitmap(source: &ImageSurface, width: u32, height: u32) -> Option<ImageSurface> {
    let source_width = source.width();
    let source_height = source.height();
    if source_width <= 0 || source_height <= 0 {
        return None;
    }
    let scale =
        (width as f64 / f64::from(source_width)).min(height as f64 / f64::from(source_height));
    let drawn_width = f64::from(source_width) * scale;
    let drawn_height = f64::from(source_height) * scale;
    let offset_x = (f64::from(width) - drawn_width) / 2.0;
    let offset_y = (f64::from(height) - drawn_height) / 2.0;

    let target = ImageSurface::create(Format::ARgb32, width as i32, height as i32).ok()?;
    let cr = Context::new(&target).ok()?;
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok()?;

    cr.save().ok()?;
    cr.translate(offset_x, offset_y);
    cr.scale(scale, scale);
    let pattern = cairo::SurfacePattern::create(source);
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
    let stride = usize::try_from(width).ok()?.checked_mul(4)?;
    let data = pixmap.data();
    // tiny-skia stores premultiplied RGBA; Cairo ARGB32 is premultiplied BGRA
    // on little-endian hosts. Swap R and B in place.
    let mut converted = vec![0u8; data.len()];
    let (src, _) = data.as_chunks::<4>();
    let (dst, _) = converted.as_chunks_mut::<4>();
    for (src, dst) in src.iter().zip(dst) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    ImageSurface::create_for_data(
        converted,
        Format::ARgb32,
        width as i32,
        height as i32,
        stride as i32,
    )
    .ok()
}

fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    // PNG signature (8) + IHDR length/type (8) + width/height (8).
    if data.len() < 24 || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    Some((width, height))
}

fn warn(message: &str) {
    eprintln!("osd: warning: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Context, Format, ImageSurface};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_path(extension: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "osd-icon-test-{}-{n}.{extension}",
            std::process::id()
        ))
    }

    #[test]
    fn missing_icon_returns_none() {
        assert!(load(Path::new("/definitely/not/here/icon.png")).is_none());
    }

    #[test]
    fn unsupported_format_returns_none() {
        let path = temp_path("txt");
        fs::write(&path, b"hello").unwrap();
        assert!(load(&path).is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_and_scales_png() {
        let path = temp_path("png");
        {
            let surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
            let cr = Context::new(&surface).unwrap();
            cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
            cr.paint().unwrap();
            let mut file = std::fs::File::create(&path).unwrap();
            surface.write_to_png(&mut file).unwrap();
        }
        let icon = load(&path).expect("png should load");
        let mut raster = icon.rasterize(32, 32).expect("should rasterize");
        assert_eq!(raster.width(), 32);
        assert_eq!(raster.height(), 32);
        // Aspect ratio is 1:2, so the icon is 16x32 centered: sides transparent.
        raster.flush();
        let stride = raster.stride() as usize;
        let data = raster.data().unwrap();
        assert_eq!(data[3], 0, "left edge should be transparent");
        let center = (16 * stride) + (16 * 4);
        assert!(data[center + 3] > 0, "center should be opaque");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn loads_and_rasterizes_svg() {
        let path = temp_path("svg");
        fs::write(
            &path,
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"><rect width="40" height="20" fill="#00ff00"/></svg>"##,
        )
        .unwrap();
        let icon = load(&path).expect("svg should load");
        let mut raster = icon.rasterize(32, 32).expect("should rasterize");
        assert_eq!(raster.width(), 32);
        assert_eq!(raster.height(), 32);
        raster.flush();
        let stride = raster.stride() as usize;
        let data = raster.data().unwrap();
        assert_eq!(data[3], 0, "top edge should be transparent for 2:1 svg");
        let center = (16 * stride) + (16 * 4);
        assert!(data[center + 3] > 0, "center should be visible");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_svg_returns_none() {
        let path = temp_path("svg");
        fs::write(&path, b"<svg> this is broken").unwrap();
        assert!(load(&path).is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_png_bomb_dimensions_without_decoding() {
        let path = temp_path("png");
        let mut data = vec![0u8; 33];
        data[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        data[8..12].copy_from_slice(&13u32.to_be_bytes());
        data[12..16].copy_from_slice(b"IHDR");
        data[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        data[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        fs::write(&path, data).unwrap();
        assert!(load(&path).is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn svg_is_detected_without_extension() {
        let path = temp_path("dat");
        fs::write(
            &path,
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="5"/></svg>"#,
        )
        .unwrap();
        assert!(load(&path).is_some());
        fs::remove_file(path).unwrap();
    }
}
