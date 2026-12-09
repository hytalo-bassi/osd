//! Architectural guards for the renderer/icon boundary.
//!
//! These tests read the production sources from disk rather than using
//! `include_str!` so this file's own forbidden-word list is not scanned.

use std::fs;
use std::path::Path;

const RENDERER_SOURCES: &[&str] = &[
    "src/renderer/mod.rs",
    "src/renderer/surface.rs",
    "src/renderer/icon.rs",
    "src/renderer/draw.rs",
    "src/renderer/geometry.rs",
    "src/renderer/panel.rs",
    "src/renderer/text.rs",
    "src/renderer/content/mod.rs",
    "src/renderer/content/keyboard_layout.rs",
    "src/renderer/content/level_layout.rs",
];

/// Anything that would couple the renderer to DIP, SVG tooling, or theme
/// discovery. The renderer may use the neutral `icon_provider` vocabulary.
const FORBIDDEN: &[&str] = &[
    "IconService",
    "ParameterValues",
    "ParameterValue",
    "prepare_dip_svg",
    "generate_svg",
    "resolve_icon",
    "theme_path",
    "manifest.json",
    "discover_theme",
    "ThemeRequest",
    "Collection",
    "usvg",
    "resvg",
    "roxmltree",
    "dip:",
    "\"layout\"",
    "\"level\"",
    "\"muted\"",
    "\"color\"",
];

fn read(file: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"))
}

#[test]
fn f01_renderer_has_no_dip_or_theme_knowledge() {
    for file in RENDERER_SOURCES {
        let source = read(file);
        for needle in FORBIDDEN {
            assert!(
                !source.contains(needle),
                "{file} must not reference `{needle}`"
            );
        }
    }
}

#[test]
fn f02_renderer_does_not_parse_svg_or_discover_themes() {
    // The positive half of the contract: content requests icons through the
    // neutral boundary and never resolves a source itself.
    let keyboard = read("src/renderer/content/keyboard_layout.rs");
    assert!(keyboard.contains("IconRequest::KeyboardLayout"));
    assert!(keyboard.contains("context.icons.provide"));
    assert!(!keyboard.contains("IconSource"));
    assert!(!keyboard.contains("usvg"));
}

#[test]
fn f03_surface_boundary_is_generic() {
    // Compile-time assertion: the drawing helper only needs a context, a
    // finished surface, and a device-space rectangle.
    let _: fn(
        &cairo::Context,
        &cairo::ImageSurface,
        crate::renderer::Rect,
    ) -> Result<bool, cairo::Error> = crate::renderer::draw_surface_fitted;
}

#[test]
fn f04_content_uses_neutral_requests() {
    for file in [
        "src/renderer/content/mod.rs",
        "src/renderer/content/keyboard_layout.rs",
        "src/renderer/content/level_layout.rs",
    ] {
        let source = read(file);
        assert!(!source.contains("dip:"));
        assert!(!source.contains("\"layout\""));
        assert!(!source.contains("IconService"));
    }
}

#[test]
fn f05_level_content_requests_neutral_icons() {
    let level = read("src/renderer/content/level_layout.rs");
    assert!(level.contains("IconRequest::Volume"));
    assert!(level.contains("IconRequest::Brightness"));
    assert!(!level.contains("IconService"));
    assert!(!level.contains("dip:"));
    assert!(!level.contains("\"level\""));
    assert!(!level.contains("\"muted\""));
    assert!(!level.contains("\"color\""));
}

/// Every concrete content type must paint its panel through the renderer's
/// material pipeline. Reading the directory means a future `*_layout.rs`
/// cannot silently bypass it.
#[test]
fn f07_every_renderable_content_uses_the_material_panel() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/renderer/content");
    let mut checked = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        if !source.contains("impl RenderableContent for") {
            continue;
        }
        checked += 1;
        assert!(
            source.contains("renderer.draw_panel("),
            "{} implements RenderableContent and must paint via Renderer::draw_panel",
            path.display()
        );
    }
    assert!(
        checked >= 2,
        "expected keyboard and level content, found {checked}"
    );
}

#[test]
fn f06_provider_owns_the_dip_mapping() {
    let provider = read("src/icons/system.rs");
    assert!(provider.contains("VOLUME_ICON_ID"));
    assert!(provider.contains("LEVEL_PARAMETER"));
    assert!(provider.contains("MUTED_PARAMETER"));
    assert!(provider.contains("COLOR_PARAMETER"));
}
