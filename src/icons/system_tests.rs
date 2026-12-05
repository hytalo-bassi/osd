//! Phase 3 tests for the unified keyboard/volume/brightness icon provider.
//!
//! These tests are written against the public provider behaviour and the DIP
//! state exposed by `IconService::state`; they never inspect SVG internals.

use cairo::ImageSurface;

use crate::config::{Color, Config};
use crate::icon_provider::{IconFailureKind, IconProvider, IconRequest};
use crate::icons::protocol::{ParameterValue, ParameterValues};
use crate::icons::service::{IconErrorKind, IconService};
use crate::icons::system::SystemIconProvider;
use crate::icons::test_util::TempDir;

const MANIFEST: &str = r##"{
    "protocol": "DIP",
    "protocol_version": "1.0",
    "name": "Level Provider Fixture",
    "author": { "name": "Test" },
    "description": "Volume, brightness and keyboard icons",
    "icons": {
        "keyboard-layout": {
            "file": "keyboard-layout.svg",
            "type": "dynamic",
            "parameters": {
                "layout": {
                    "type": "string",
                    "min_length": 1,
                    "max_length": 8,
                    "max_bytes": 32,
                    "default": "EN"
                },
                "pressed": {
                    "type": "boolean",
                    "default": true
                }
            }
        },
        "volume": {
            "file": "volume.svg",
            "type": "dynamic",
            "parameters": {
                "level": {
                    "type": "number",
                    "min": 0,
                    "max": 100,
                    "default": 0
                },
                "muted": {
                    "type": "boolean",
                    "default": false
                },
                "color": {
                    "type": "color",
                    "default": "#E9E8DF"
                }
            }
        },
        "brightness": {
            "file": "brightness.svg",
            "type": "dynamic",
            "parameters": {
                "level": {
                    "type": "number",
                    "min": 0,
                    "max": 100,
                    "default": 0
                },
                "color": {
                    "type": "color",
                    "default": "#E9E8DF"
                }
            }
        }
    }
}"##;

const KEYBOARD_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">
    <rect width="10" height="10" fill="#00FF00"
          dip:bind="pressed" dip:target="visibility" dip:equals="true"/>
</svg>"##;

/// Mute paints red over green; level fades a blue overlay; color paints a
/// small white square. Every semantic parameter therefore changes pixels.
const VOLUME_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">
    <rect width="10" height="10" fill="#00FF00"/>
    <rect width="10" height="10" fill="#0000FF"
          dip:bind="level" dip:target="opacity"
          dip:output-min="0" dip:output-max="1"/>
    <rect width="10" height="10" fill="#FF0000"
          dip:bind="muted" dip:target="visibility" dip:equals="true"/>
    <rect width="4" height="4" fill="#FFFFFF" dip:bind="color" dip:target="fill"/>
</svg>"##;

const BRIGHTNESS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">
    <rect width="10" height="10" fill="#0000FF"
          dip:bind="level" dip:target="opacity"
          dip:output-min="0" dip:output-max="1"/>
    <rect width="4" height="4" fill="#FFFFFF" dip:bind="color" dip:target="fill"/>
</svg>"##;

fn fixture() -> (TempDir, SystemIconProvider) {
    let dir = TempDir::new("system-provider");
    dir.write("manifest.json", MANIFEST);
    dir.write("keyboard-layout.svg", KEYBOARD_SVG);
    dir.write("volume.svg", VOLUME_SVG);
    dir.write("brightness.svg", BRIGHTNESS_SVG);
    let service = IconService::with_theme_path(dir.path()).expect("fixture service");
    (dir, SystemIconProvider::from_service(service))
}

fn provider_from(manifest: &str, files: &[(&str, &str)]) -> (TempDir, SystemIconProvider) {
    let dir = TempDir::new("system-custom");
    dir.write("manifest.json", manifest);
    for (name, contents) in files {
        dir.write(name, contents);
    }
    let service = IconService::with_theme_path(dir.path()).expect("fixture service");
    (dir, SystemIconProvider::from_service(service))
}

fn volume(provider: &mut SystemIconProvider, level: u8, muted: bool) -> Option<ImageSurface> {
    provider.provide(IconRequest::Volume { level, muted }, 32, 32)
}

fn brightness(provider: &mut SystemIconProvider, level: u8) -> Option<ImageSurface> {
    provider.provide(IconRequest::Brightness { level }, 32, 32)
}

fn state<'a>(provider: &'a SystemIconProvider, id: &str) -> Option<&'a ParameterValues> {
    provider.service().state(id)
}

fn state_number(provider: &SystemIconProvider, id: &str, name: &str) -> Option<f64> {
    match state(provider, id).and_then(|values| values.get(name)) {
        Some(ParameterValue::Number(value)) => Some(*value),
        _ => None,
    }
}

fn state_bool(provider: &SystemIconProvider, id: &str, name: &str) -> Option<bool> {
    match state(provider, id).and_then(|values| values.get(name)) {
        Some(ParameterValue::Boolean(value)) => Some(*value),
        _ => None,
    }
}

fn state_string(provider: &SystemIconProvider, id: &str, name: &str) -> Option<String> {
    match state(provider, id).and_then(|values| values.get(name)) {
        Some(ParameterValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn pixels(surface: &ImageSurface) -> Vec<u8> {
    let mut copy = Vec::new();
    surface
        .with_data(|data| copy.extend_from_slice(data))
        .unwrap();
    copy
}

fn foreground_hex() -> String {
    Config::default().colors.foreground.to_hex()
}

fn warm_hex() -> String {
    Config::default().level.brightness.warm.to_hex()
}

#[test]
fn d01_volume_maps_level_mute_and_color() {
    let (_dir, mut provider) = fixture();
    assert!(
        volume(&mut provider, 40, false).is_some(),
        "failure: {:?}",
        provider.last_failure()
    );
    assert_eq!(state_number(&provider, "volume", "level"), Some(40.0));
    assert_eq!(state_bool(&provider, "volume", "muted"), Some(false));
    assert_eq!(
        state_string(&provider, "volume", "color").as_deref(),
        Some(foreground_hex().as_str())
    );
}

#[test]
fn d02_zero_volume_unmuted_is_explicit() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 0, false).is_some());
    assert_eq!(state_number(&provider, "volume", "level"), Some(0.0));
    assert_eq!(state_bool(&provider, "volume", "muted"), Some(false));
}

#[test]
fn d03_zero_volume_muted_is_explicit() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 0, true).is_some());
    assert_eq!(state_number(&provider, "volume", "level"), Some(0.0));
    assert_eq!(state_bool(&provider, "volume", "muted"), Some(true));
}

#[test]
fn d04_nonzero_volume_keeps_the_level_while_muted() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 73, true).is_some());
    assert_eq!(state_number(&provider, "volume", "level"), Some(73.0));
    assert_eq!(state_bool(&provider, "volume", "muted"), Some(true));
}

#[test]
fn d05_maximum_volume_can_be_muted() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 100, true).is_some());
    assert_eq!(state_number(&provider, "volume", "level"), Some(100.0));
    assert_eq!(state_bool(&provider, "volume", "muted"), Some(true));
}

#[test]
fn d06_out_of_range_volume_is_rejected_not_clamped() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 255, false).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Preparation)
    );
    assert!(state(&provider, "volume").is_none());
}

#[test]
fn d07_mute_only_change_misses_the_raster_cache_and_changes_pixels() {
    let (_dir, mut provider) = fixture();
    let unmuted = volume(&mut provider, 40, false).expect("unmuted");
    let unmuted_pixels = pixels(&unmuted);
    let muted = volume(&mut provider, 40, true).expect("muted");
    assert!(!provider.last_raster_cache_hit());
    assert_ne!(pixels(&muted), unmuted_pixels);
}

#[test]
fn d08_volume_state_reuses_its_raster_after_a_mute_round_trip() {
    let (_dir, mut provider) = fixture();
    let first = volume(&mut provider, 20, false).expect("first");
    let first_pixels = pixels(&first);
    volume(&mut provider, 60, true).expect("second");
    let third = volume(&mut provider, 20, false).expect("third");
    assert!(provider.last_raster_cache_hit());
    assert_eq!(pixels(&third), first_pixels);
}

#[test]
fn d09_repeated_identical_volume_reuses_the_raster() {
    let (_dir, mut provider) = fixture();
    volume(&mut provider, 40, true).expect("first");
    volume(&mut provider, 40, true).expect("second");
    assert!(provider.last_raster_cache_hit());
}

#[test]
fn d10_brightness_maps_level_and_warm_color() {
    let (_dir, mut provider) = fixture();
    for level in [0, 40, 100] {
        assert!(
            brightness(&mut provider, level).is_some(),
            "level {level}: {:?}",
            provider.last_failure()
        );
        assert_eq!(
            state_number(&provider, "brightness", "level"),
            Some(f64::from(level))
        );
    }
    // Low levels use the foreground; the maximum uses the warm colour.
    assert!(brightness(&mut provider, 20).is_some());
    assert_eq!(
        state_string(&provider, "brightness", "color").as_deref(),
        Some(foreground_hex().as_str())
    );
    assert!(brightness(&mut provider, 100).is_some());
    assert_eq!(
        state_string(&provider, "brightness", "color").as_deref(),
        Some(warm_hex().as_str())
    );
}

#[test]
fn d11_mid_brightness_uses_a_mixed_color() {
    let (_dir, mut provider) = fixture();
    assert!(brightness(&mut provider, 70).is_some());
    let mid = state_string(&provider, "brightness", "color").expect("color");
    assert_ne!(mid, foreground_hex());
    assert_ne!(mid, warm_hex());
    Color::parse(&mid).expect("valid DIP colour");
}

#[test]
fn d12_out_of_range_brightness_is_rejected_not_clamped() {
    let (_dir, mut provider) = fixture();
    assert!(brightness(&mut provider, 255).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Preparation)
    );
}

#[test]
fn d13_brightness_level_change_misses_the_raster_cache() {
    let (_dir, mut provider) = fixture();
    let low = brightness(&mut provider, 40).expect("low");
    let low_pixels = pixels(&low);
    let high = brightness(&mut provider, 70).expect("high");
    assert!(!provider.last_raster_cache_hit());
    assert_ne!(pixels(&high), low_pixels);
}

#[test]
fn d14_brightness_state_reuses_its_raster() {
    let (_dir, mut provider) = fixture();
    let first = brightness(&mut provider, 20).expect("first");
    let first_pixels = pixels(&first);
    brightness(&mut provider, 80).expect("second");
    let third = brightness(&mut provider, 20).expect("third");
    assert!(provider.last_raster_cache_hit());
    assert_eq!(pixels(&third), first_pixels);
}

#[test]
fn d15_disabled_provider_falls_back_without_a_failure() {
    let mut provider = SystemIconProvider::disabled();
    assert!(volume(&mut provider, 50, false).is_none());
    assert!(brightness(&mut provider, 50).is_none());
    assert!(provider.last_failure().is_none());
}

const NO_VOLUME_MANIFEST: &str = r##"{
    "protocol": "DIP",
    "protocol_version": "1.0",
    "name": "No Volume",
    "author": { "name": "Test" },
    "description": "Brightness only",
    "icons": {
        "brightness": {
            "file": "brightness.svg",
            "type": "dynamic",
            "parameters": {
                "level": { "type": "number", "min": 0, "max": 100, "default": 0 }
            }
        }
    }
}"##;

const NO_BRIGHTNESS_MANIFEST: &str = r##"{
    "protocol": "DIP",
    "protocol_version": "1.0",
    "name": "No Brightness",
    "author": { "name": "Test" },
    "description": "Volume only",
    "icons": {
        "volume": {
            "file": "volume.svg",
            "type": "dynamic",
            "parameters": {
                "level": { "type": "number", "min": 0, "max": 100, "default": 0 },
                "muted": { "type": "boolean", "default": false }
            }
        }
    }
}"##;

#[test]
fn d16_missing_volume_icon_falls_back() {
    let (_dir, mut provider) =
        provider_from(NO_VOLUME_MANIFEST, &[("brightness.svg", BRIGHTNESS_SVG)]);
    assert!(volume(&mut provider, 50, false).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Resolution)
    );
}

#[test]
fn d17_missing_brightness_icon_falls_back() {
    let (_dir, mut provider) = provider_from(NO_BRIGHTNESS_MANIFEST, &[("volume.svg", VOLUME_SVG)]);
    assert!(brightness(&mut provider, 50).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Resolution)
    );
}

#[test]
fn d18_missing_asset_falls_back() {
    let (_dir, mut provider) = provider_from(MANIFEST, &[]);
    assert!(volume(&mut provider, 50, false).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Resolution)
    );
}

#[test]
fn d19_invalid_asset_falls_back() {
    let (_dir, mut provider) = provider_from(
        MANIFEST,
        &[
            ("volume.svg", "<svg><not-closed>"),
            ("brightness.svg", BRIGHTNESS_SVG),
            ("keyboard-layout.svg", KEYBOARD_SVG),
        ],
    );
    assert!(volume(&mut provider, 50, false).is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::Preparation)
    );
}

#[test]
fn d20_invalid_dimensions_fall_back() {
    let (_dir, mut provider) = fixture();
    assert!(provider
        .provide(
            IconRequest::Volume {
                level: 50,
                muted: false
            },
            0,
            32
        )
        .is_none());
    assert_eq!(
        provider.last_failure().map(|failure| failure.kind()),
        Some(IconFailureKind::InvalidRequest)
    );
}

#[test]
fn d21_failure_does_not_poison_the_provider() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 255, false).is_none());
    assert!(volume(&mut provider, 50, false).is_some());
    assert!(provider.last_failure().is_none());
}

#[test]
fn d22_repeated_failure_is_logged_once() {
    let (_dir, mut provider) = fixture();
    assert!(volume(&mut provider, 255, false).is_none());
    let first = provider.last_failure().cloned();
    assert!(volume(&mut provider, 255, false).is_none());
    assert_eq!(provider.last_failure().cloned(), first);
    assert_eq!(provider.warning_count(), 1);
}

#[test]
fn d23_keyboard_behaviour_is_preserved() {
    let (_dir, mut provider) = fixture();
    assert!(provider
        .provide(IconRequest::KeyboardLayout { layout: "BR" }, 32, 32)
        .is_some());
    assert_eq!(
        state_string(&provider, "keyboard-layout", "layout").as_deref(),
        Some("BR")
    );
}

fn real_provider() -> Option<SystemIconProvider> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../icons/theos-default");
    if !path.join("manifest.json").is_file() {
        return None;
    }
    IconService::with_theme_path(&path)
        .ok()
        .map(SystemIconProvider::from_service)
}

#[test]
fn d24_real_volume_renders_distinct_mute_states() {
    let Some(mut provider) = real_provider() else {
        eprintln!("skipping: default collection not present");
        return;
    };
    let Some(unmuted) = volume(&mut provider, 0, false) else {
        eprintln!(
            "skipping: real volume icon unavailable: {:?}",
            provider.last_failure()
        );
        return;
    };
    let unmuted_pixels = pixels(&unmuted);
    let Some(muted) = volume(&mut provider, 0, true) else {
        panic!("muted volume failed: {:?}", provider.last_failure());
    };
    assert_ne!(pixels(&muted), unmuted_pixels);
}

#[test]
fn d25_real_brightness_renders_distinct_levels() {
    let Some(mut provider) = real_provider() else {
        eprintln!("skipping: default collection not present");
        return;
    };
    let Some(low) = brightness(&mut provider, 20) else {
        eprintln!(
            "skipping: real brightness icon unavailable: {:?}",
            provider.last_failure()
        );
        return;
    };
    let low_pixels = pixels(&low);
    let high = brightness(&mut provider, 100).expect("high brightness");
    assert_ne!(pixels(&high), low_pixels);
}

#[test]
fn d26_missing_theme_is_reported_for_levels_too() {
    let mut config = Config::default();
    config.icon.theme_path = Some(std::path::PathBuf::from("/nonexistent/osd-theme"));
    let error = match SystemIconProvider::from_config(&config) {
        Ok(_) => panic!("missing theme must fail"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), IconErrorKind::Theme);
}
