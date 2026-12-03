//! Reading icon files from disk and validating them before decoding.
//!
//! Everything here deals with untrusted bytes: size limits, format sniffing
//! and header checks happen before any decoder sees the data.

use std::fs;
use std::io::{Cursor, Read};
use std::ops::Range;
use std::path::Path;

use cairo::ImageSurface;

use super::{dimensions_ok, reject, IconSource};

const MAX_ICON_MIB: u64 = 8;
const MAX_ICON_BYTES: u64 = MAX_ICON_MIB * 1024 * 1024;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

// PNG layout: signature(8) | chunk len(4) | "IHDR"(4) | width(4) | height(4)
const IHDR_TYPE: Range<usize> = 12..16;
const IHDR_WIDTH: Range<usize> = 16..20;
const IHDR_HEIGHT: Range<usize> = 20..24;
const PNG_HEADER_LEN: usize = 24;

/// Load an icon from `path`. Returns `None` (with a concise warning) on any
/// problem so the caller can fall back to the built-in icon.
pub fn load(path: &Path) -> Option<IconSource> {
    let data = read_icon_data(path)?;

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
        "unsupported icon format for {} (expected PNG or SVG)",
        path.display()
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

/// Read icon bytes from `path`, enforcing filesystem and size constraints.
///
/// Returns `None` (with a concise warning) on any problem.
pub(super) fn read_icon_data(path: &Path) -> Option<Vec<u8>> {
    let shown = path.display();

    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            return reject(format_args!("cannot stat icon {shown}: {err}"));
        }
    };

    if !meta.is_file() {
        return reject(format_args!("icon {shown} is not a regular file"));
    }

    if meta.len() > MAX_ICON_BYTES {
        return reject(format_args!(
            "icon {shown} is larger than {MAX_ICON_MIB} MiB"
        ));
    }

    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) => {
            return reject(format_args!("cannot read icon {shown}: {err}"));
        }
    };

    // Limit the actual read as well, protecting against a file growing
    // between the metadata check and the read.
    let mut limited = file.take(MAX_ICON_BYTES + 1);
    let mut data = Vec::new();

    if let Err(err) = limited.read_to_end(&mut data) {
        return reject(format_args!("cannot read icon {shown}: {err}"));
    }

    if data.len() as u64 > MAX_ICON_BYTES {
        return reject(format_args!(
            "icon {shown} is larger than {MAX_ICON_MIB} MiB"
        ));
    }

    Some(data)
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
    use super::super::test_util::TempFile;
    use super::super::MAX_ICON_DIMENSION;
    use super::*;

    /// IHDR chunk body: width(4) height(4) depth/color/compression/filter/interlace(5).
    const IHDR_BODY_LEN: usize = 13;
    const CHUNK_HEADER_LEN: usize = 8; // length(4) + type(4)
    const CRC_LEN: usize = 4;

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

    #[test]
    fn png_dimensions_rejects_short_or_wrong_header() {
        assert!(png_dimensions(&[]).is_none());
        assert!(png_dimensions(&PNG_SIGNATURE).is_none());
        let mut data = vec![0u8; PNG_HEADER_LEN];
        data[IHDR_TYPE].copy_from_slice(b"XXXX");
        assert!(png_dimensions(&data).is_none());
    }
}
