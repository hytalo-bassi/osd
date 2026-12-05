//! Strict DIP manifest loading and validation.
//!
//! DIP §4 requires a UTF-8 JSON manifest with duplicate object keys rejected.
//! `serde_json` accepts duplicate keys with last-value-wins semantics, so this
//! module parses through a strict value layer before deserializing the typed
//! manifest.
//!
//! This module owns collection-level rules (protocol version, icon IDs, asset
//! paths, standard interfaces). SVG parsing and binding validation live in
//! [`super::prepare`].

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::Path;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{Map, Number, Value};

use super::protocol::{
    IconDefinition, IconType, Manifest, ParameterDefinition, PROTOCOL_NAME, PROTOCOL_VERSION,
};
use super::validate::{validate_icon_definition, validate_icon_id, validate_manifest_asset_path};

/// The only file name DIP permits at the collection root.
pub const MANIFEST_FILE_NAME: &str = "manifest.json";

/// Consumer safety cap for the manifest file. DIP does not define a size
/// limit; this bounds untrusted input without restricting real collections.
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Consumer safety cap for the number of declared icons.
pub const MAX_MANIFEST_ICONS: usize = 4096;

/// Error returned when a manifest cannot be read, parsed, or validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    message: String,
}

impl ManifestError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the human-readable error message.
    #[allow(dead_code)]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ManifestError {}

/// Load and validate `<collection_dir>/manifest.json`.
///
/// The manifest MUST be a regular file inside the collection directory. A
/// symlink is accepted only when its resolved target stays inside the
/// collection. The size cap is applied before reading so oversized untrusted
/// input never enters memory.
pub fn load_manifest(collection_dir: &Path) -> Result<Manifest, ManifestError> {
    if !collection_dir.is_dir() {
        return Err(ManifestError::new(format!(
            "DIP collection path '{}' is not a directory",
            collection_dir.display()
        )));
    }

    let manifest_path = collection_dir.join(MANIFEST_FILE_NAME);

    let collection_root = match collection_dir.canonicalize() {
        Ok(root) => root,
        Err(error) => {
            return Err(ManifestError::new(format!(
                "failed to resolve collection directory '{}': {error}",
                collection_dir.display()
            )));
        }
    };
    let resolved = match manifest_path.canonicalize() {
        Ok(path) => path,
        Err(error) => {
            return Err(ManifestError::new(format!(
                "failed to read '{MANIFEST_FILE_NAME}' in '{}': {error}",
                collection_dir.display()
            )));
        }
    };

    if !resolved.starts_with(&collection_root) {
        return Err(ManifestError::new(format!(
            "DIP manifest '{}' resolves outside its collection directory '{}'",
            manifest_path.display(),
            collection_dir.display()
        )));
    }

    let metadata = match std::fs::metadata(&resolved) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(ManifestError::new(format!(
                "failed to read '{MANIFEST_FILE_NAME}': {error}"
            )));
        }
    };
    if !metadata.is_file() {
        return Err(ManifestError::new(format!(
            "'{MANIFEST_FILE_NAME}' in '{}' is not a regular file",
            collection_dir.display()
        )));
    }
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::new(format!(
            "manifest.json is larger than the {MAX_MANIFEST_BYTES} byte limit"
        )));
    }

    let bytes = match std::fs::read(&resolved) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Err(ManifestError::new(format!(
                "failed to read '{MANIFEST_FILE_NAME}': {error}"
            )));
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            return Err(ManifestError::new(format!(
                "manifest.json is not valid UTF-8: {error}"
            )));
        }
    };

    parse_manifest(&text)
}

/// Parse and validate a manifest from UTF-8 JSON text.
///
/// Duplicate object keys are rejected at every nesting level before the typed
/// manifest is built, so a duplicate can never silently shadow an earlier
/// value.
pub fn parse_manifest(json: &str) -> Result<Manifest, ManifestError> {
    let strict: StrictValue = serde_json::from_str(json)
        .map_err(|error| ManifestError::new(format!("invalid manifest JSON: {error}")))?;

    if !strict.0.is_object() {
        return Err(ManifestError::new(
            "invalid manifest structure: the top-level JSON value MUST be an object",
        ));
    }

    let manifest: Manifest = serde_json::from_value(strict.0)
        .map_err(|error| ManifestError::new(format!("invalid manifest structure: {error}")))?;

    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// A JSON value that rejects duplicate object keys while being deserialized.
///
/// `serde_json::Value` uses last-value-wins for duplicate keys, which DIP §4
/// forbids. This wrapper builds the same value through a visitor that tracks
/// keys per object.
struct StrictValue(Value);

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = StrictValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(StrictValue(Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(StrictValue(Value::Number(value.into())))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(StrictValue(Value::Number(value.into())))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        match Number::from_f64(value) {
            Some(number) => Ok(StrictValue(Value::Number(number))),
            None => Err(E::custom("JSON numbers MUST be finite")),
        }
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(StrictValue(Value::String(value.to_owned())))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(StrictValue(Value::Null))
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element::<StrictValue>()? {
            values.push(value.0);
        }
        Ok(StrictValue(Value::Array(values)))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<StrictValue>()?;
            if values.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate object key '{key}'")));
            }
            values.insert(key, value.0);
        }
        Ok(StrictValue(Value::Object(values)))
    }
}

/// Validate collection-level fields and every icon definition.
fn validate_manifest(manifest: &Manifest) -> Result<(), ManifestError> {
    if manifest.protocol != PROTOCOL_NAME {
        return Err(ManifestError::new(format!(
            "invalid DIP manifest: protocol MUST be '{PROTOCOL_NAME}', got '{}'",
            manifest.protocol
        )));
    }

    if manifest.protocol_version != PROTOCOL_VERSION {
        return Err(ManifestError::new(format!(
            "unsupported DIP protocol version '{}': this consumer implements {PROTOCOL_VERSION}",
            manifest.protocol_version
        )));
    }

    if manifest.name.trim().is_empty() {
        return Err(ManifestError::new(
            "invalid DIP manifest: name MUST NOT be blank",
        ));
    }

    if manifest.description.trim().is_empty() {
        return Err(ManifestError::new(
            "invalid DIP manifest: description MUST NOT be blank",
        ));
    }

    if manifest.author.name.trim().is_empty() {
        return Err(ManifestError::new(
            "invalid DIP manifest: author.name MUST NOT be blank",
        ));
    }

    if manifest.icons.len() > MAX_MANIFEST_ICONS {
        return Err(ManifestError::new(format!(
            "invalid DIP manifest: icon count {} exceeds the limit of {MAX_MANIFEST_ICONS}",
            manifest.icons.len()
        )));
    }

    for (icon_id, definition) in &manifest.icons {
        validate_icon_entry(icon_id, definition)?;
    }

    Ok(())
}

/// Validate one icon entry, including its standard interface when applicable.
fn validate_icon_entry(icon_id: &str, definition: &IconDefinition) -> Result<(), ManifestError> {
    validate_icon_id(icon_id).map_err(ManifestError::new)?;
    validate_manifest_asset_path(&definition.file).map_err(ManifestError::new)?;

    if let Some(context) = &definition.context {
        if !is_valid_context(context) {
            return Err(ManifestError::new(format!(
                "invalid context '{context}' for icon '{icon_id}': contexts MUST be lowercase identifiers"
            )));
        }
    }

    if let Some(names) = &definition.freedesktop_names {
        if names.is_empty() {
            return Err(ManifestError::new(format!(
                "invalid freedesktop_names for icon '{icon_id}': the list MUST NOT be empty"
            )));
        }

        let mut seen = HashSet::new();
        for name in names {
            if !is_valid_freedesktop_name(name) {
                return Err(ManifestError::new(format!(
                    "invalid freedesktop name '{name}' for icon '{icon_id}': names MUST be lowercase ASCII identifiers"
                )));
            }
            if !seen.insert(name.as_str()) {
                return Err(ManifestError::new(format!(
                    "duplicate freedesktop name '{name}' for icon '{icon_id}'"
                )));
            }
        }
    }

    validate_icon_definition(icon_id, definition)
        .map_err(|reason| ManifestError::new(format!("invalid icon '{icon_id}': {reason}")))?;

    validate_standard_interface(icon_id, definition)
        .map_err(|reason| ManifestError::new(format!("invalid icon '{icon_id}': {reason}")))?;

    Ok(())
}

/// Validate the normative parameter set for a standard icon ID (DIP §8).
///
/// Collection-specific parameters are allowed and are not inspected here.
fn validate_standard_interface(icon_id: &str, definition: &IconDefinition) -> Result<(), String> {
    let parameters = &definition.parameters;

    match icon_id {
        "battery" => {
            require_dynamic(icon_id, definition)?;
            expect_number(icon_id, parameters, "level", 0.0, 100.0, 0.0)?;
            expect_boolean(icon_id, parameters, "charging", false)?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "volume" => {
            require_dynamic(icon_id, definition)?;
            expect_number(icon_id, parameters, "level", 0.0, 100.0, 0.0)?;
            expect_boolean(icon_id, parameters, "muted", false)?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "wifi" => {
            require_dynamic(icon_id, definition)?;
            expect_enum(
                icon_id,
                parameters,
                "state",
                &["disabled", "disconnected", "connecting", "connected"],
                "disabled",
            )?;
            expect_enum(
                icon_id,
                parameters,
                "internet_state",
                &["unknown", "available", "unavailable", "captive-portal"],
                "unknown",
            )?;
            expect_number(icon_id, parameters, "signal", 0.0, 100.0, 0.0)?;
            expect_string(icon_id, parameters, "ssid", None, 32, None, None, "")?;
            expect_enum(
                icon_id,
                parameters,
                "vpn_state",
                &["inactive", "connecting", "connected", "error"],
                "inactive",
            )?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "clock" => {
            require_dynamic(icon_id, definition)?;
            expect_number(icon_id, parameters, "hour_angle", 0.0, 360.0, 0.0)?;
            expect_number(icon_id, parameters, "minute_angle", 0.0, 360.0, 0.0)?;
            expect_number(icon_id, parameters, "second_angle", 0.0, 360.0, 0.0)?;
            expect_string(
                icon_id,
                parameters,
                "time",
                None,
                8,
                None,
                Some("^(?:[01][0-9]|2[0-3]):[0-5][0-9](?::[0-5][0-9])?$"),
                "00:00",
            )?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "brightness" => {
            require_dynamic(icon_id, definition)?;
            expect_number(icon_id, parameters, "level", 0.0, 100.0, 0.0)?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "keyboard-layout" => {
            require_dynamic(icon_id, definition)?;
            expect_string(
                icon_id,
                parameters,
                "layout",
                Some(1),
                8,
                Some(32),
                None,
                "EN",
            )?;
            expect_optional_color(icon_id, parameters, "color")?;
        }
        "airplane-mode" => {
            require_static(icon_id, definition)?;
        }
        _ => {}
    }

    Ok(())
}

fn require_dynamic(icon_id: &str, definition: &IconDefinition) -> Result<(), String> {
    if definition.icon_type != IconType::Dynamic {
        return Err(format!("standard icon '{icon_id}' MUST be dynamic"));
    }
    Ok(())
}

fn require_static(icon_id: &str, definition: &IconDefinition) -> Result<(), String> {
    if definition.icon_type != IconType::Static {
        return Err(format!("standard icon '{icon_id}' MUST be static"));
    }
    Ok(())
}

fn expect_number(
    icon_id: &str,
    parameters: &BTreeMap<String, ParameterDefinition>,
    name: &str,
    min: f64,
    max: f64,
    default: f64,
) -> Result<(), String> {
    match parameters.get(name) {
        Some(ParameterDefinition::Number {
            min: actual_min,
            max: actual_max,
            default: actual_default,
            ..
        }) if *actual_min == min && *actual_max == max && *actual_default == default => Ok(()),
        Some(_) => Err(format!(
            "standard icon '{icon_id}' parameter '{name}' MUST be a number in {min}..={max} with default {default}"
        )),
        None => Err(format!(
            "standard icon '{icon_id}' MUST declare parameter '{name}'"
        )),
    }
}

fn expect_boolean(
    icon_id: &str,
    parameters: &BTreeMap<String, ParameterDefinition>,
    name: &str,
    default: bool,
) -> Result<(), String> {
    match parameters.get(name) {
        Some(ParameterDefinition::Boolean {
            default: actual_default,
            ..
        }) if *actual_default == default => Ok(()),
        Some(_) => Err(format!(
            "standard icon '{icon_id}' parameter '{name}' MUST be a boolean with default {default}"
        )),
        None => Err(format!(
            "standard icon '{icon_id}' MUST declare parameter '{name}'"
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn expect_string(
    icon_id: &str,
    parameters: &BTreeMap<String, ParameterDefinition>,
    name: &str,
    min_length: Option<usize>,
    max_length: usize,
    max_bytes: Option<usize>,
    pattern: Option<&str>,
    default: &str,
) -> Result<(), String> {
    match parameters.get(name) {
        Some(ParameterDefinition::String {
            max_length: actual_max,
            default: actual_default,
            min_length: actual_min,
            max_bytes: actual_bytes,
            pattern: actual_pattern,
            ..
        }) if *actual_max == max_length
            && actual_default == default
            && *actual_min == min_length
            && *actual_bytes == max_bytes
            && actual_pattern.as_deref() == pattern =>
        {
            Ok(())
        }
        Some(_) => Err(format!(
            "standard icon '{icon_id}' parameter '{name}' MUST be a string with the normative limits and default {default:?}"
        )),
        None => Err(format!(
            "standard icon '{icon_id}' MUST declare parameter '{name}'"
        )),
    }
}

fn expect_enum(
    icon_id: &str,
    parameters: &BTreeMap<String, ParameterDefinition>,
    name: &str,
    values: &[&str],
    default: &str,
) -> Result<(), String> {
    match parameters.get(name) {
        Some(ParameterDefinition::Enum {
            values: actual_values,
            default: actual_default,
            ..
        }) if actual_values.len() == values.len()
            && actual_values
                .iter()
                .zip(values)
                .all(|(actual, expected)| actual == expected)
            && actual_default == default =>
        {
            Ok(())
        }
        Some(_) => Err(format!(
            "standard icon '{icon_id}' parameter '{name}' MUST be an enum with the normative values and default {default:?}"
        )),
        None => Err(format!(
            "standard icon '{icon_id}' MUST declare parameter '{name}'"
        )),
    }
}

fn expect_optional_color(
    icon_id: &str,
    parameters: &BTreeMap<String, ParameterDefinition>,
    name: &str,
) -> Result<(), String> {
    match parameters.get(name) {
        None => Ok(()),
        Some(ParameterDefinition::Color { default, .. }) if default == "#E9E8DF" => Ok(()),
        Some(_) => Err(format!(
            "standard icon '{icon_id}' parameter '{name}' MUST be a color with default '#E9E8DF'"
        )),
    }
}

/// Freedesktop-style context identifiers are lowercase ASCII.
fn is_valid_context(context: &str) -> bool {
    let mut characters = context.chars();
    matches!(characters.next(), Some('a'..='z'))
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '.')
        })
}

/// Freedesktop icon names are lowercase ASCII identifiers.
fn is_valid_freedesktop_name(name: &str) -> bool {
    let mut characters = name.chars();
    matches!(characters.next(), Some('a'..='z' | '0'..='9'))
        && characters.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '.')
        })
}

#[cfg(test)]
mod tests {
    use super::super::test_util::TempDir;
    use super::*;
    use serde_json::{json, Map, Value};

    fn manifest_with(id: &str, icon: Value) -> String {
        let mut icons = Map::new();
        icons.insert(id.to_owned(), icon);
        json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "Test Collection",
            "author": {"name": "Test Author"},
            "description": "Test description",
            "icons": Value::Object(icons),
        })
        .to_string()
    }

    fn parse_icon(id: &str, icon: Value) -> Result<Manifest, ManifestError> {
        parse_manifest(&manifest_with(id, icon))
    }

    fn assert_ok(result: Result<Manifest, ManifestError>) -> Manifest {
        match result {
            Ok(manifest) => manifest,
            Err(error) => panic!("expected success, got {error}"),
        }
    }

    fn assert_error(result: Result<Manifest, ManifestError>, needle: &str) {
        match result {
            Ok(_) => panic!("expected an error containing {needle:?}"),
            Err(error) => assert!(
                error.message().contains(needle),
                "expected {needle:?} in error message {:?}",
                error.message()
            ),
        }
    }

    fn static_icon(file: &str) -> Value {
        json!({"file": file, "type": "static", "parameters": {}})
    }

    fn dynamic_icon(file: &str, parameters: Value) -> Value {
        json!({"file": file, "type": "dynamic", "parameters": parameters})
    }

    fn number(min: f64, max: f64, default: f64) -> Value {
        json!({"type": "number", "min": min, "max": max, "default": default})
    }

    fn boolean(default: bool) -> Value {
        json!({"type": "boolean", "default": default})
    }

    fn string(max_length: usize, default: &str) -> Value {
        json!({"type": "string", "max_length": max_length, "default": default})
    }

    fn color(default: &str) -> Value {
        json!({"type": "color", "default": default})
    }

    fn enumeration(values: &[&str], default: &str) -> Value {
        json!({"type": "enum", "values": values, "default": default})
    }

    fn battery_icon() -> Value {
        dynamic_icon(
            "devices/battery.svg",
            json!({
                "level": number(0.0, 100.0, 0.0),
                "charging": boolean(false),
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn volume_icon() -> Value {
        dynamic_icon(
            "status/audio-volume.svg",
            json!({
                "level": number(0.0, 100.0, 0.0),
                "muted": boolean(false),
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn wifi_icon() -> Value {
        dynamic_icon(
            "devices/network-wireless.svg",
            json!({
                "state": enumeration(
                    &["disabled", "disconnected", "connecting", "connected"],
                    "disabled"
                ),
                "internet_state": enumeration(
                    &["unknown", "available", "unavailable", "captive-portal"],
                    "unknown"
                ),
                "signal": number(0.0, 100.0, 0.0),
                "ssid": string(32, ""),
                "vpn_state": enumeration(
                    &["inactive", "connecting", "connected", "error"],
                    "inactive"
                ),
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn clock_icon() -> Value {
        dynamic_icon(
            "status/clock.svg",
            json!({
                "hour_angle": number(0.0, 360.0, 0.0),
                "minute_angle": number(0.0, 360.0, 0.0),
                "second_angle": number(0.0, 360.0, 0.0),
                "time": {
                    "type": "string",
                    "max_length": 8,
                    "pattern": "^(?:[01][0-9]|2[0-3]):[0-5][0-9](?::[0-5][0-9])?$",
                    "default": "00:00"
                },
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn brightness_icon() -> Value {
        dynamic_icon(
            "status/display-brightness.svg",
            json!({
                "level": number(0.0, 100.0, 0.0),
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn keyboard_layout_icon() -> Value {
        dynamic_icon(
            "status/keyboard-layout.svg",
            json!({
                "layout": {
                    "type": "string",
                    "min_length": 1,
                    "max_length": 8,
                    "max_bytes": 32,
                    "default": "EN"
                },
                "color": color("#E9E8DF"),
            }),
        )
    }

    fn airplane_mode_icon() -> Value {
        static_icon("status/airplane-mode.svg")
    }

    fn standard_fixture() -> String {
        let mut icons = Map::new();
        icons.insert("battery".into(), battery_icon());
        icons.insert("volume".into(), volume_icon());
        icons.insert("wifi".into(), wifi_icon());
        icons.insert("clock".into(), clock_icon());
        icons.insert("brightness".into(), brightness_icon());
        icons.insert("keyboard-layout".into(), keyboard_layout_icon());
        icons.insert("airplane-mode".into(), airplane_mode_icon());
        json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "Standard Test Collection",
            "author": {"name": "Test Author"},
            "description": "All standard icons",
            "icons": Value::Object(icons),
        })
        .to_string()
    }

    #[test]
    fn valid_minimal_manifest_parses() {
        let manifest = assert_ok(parse_manifest(&manifest_with(
            "airplane-mode",
            static_icon("status/airplane-mode.svg"),
        )));
        assert_eq!(manifest.protocol, "DIP");
        assert_eq!(manifest.protocol_version, "1.0");
        assert_eq!(manifest.icons.len(), 1);
    }

    #[test]
    fn full_standard_fixture_parses() {
        let manifest = assert_ok(parse_manifest(&standard_fixture()));
        assert_eq!(manifest.icons.len(), 7);
        for id in [
            "battery",
            "volume",
            "wifi",
            "clock",
            "brightness",
            "keyboard-layout",
            "airplane-mode",
        ] {
            assert!(manifest.icons.contains_key(id), "missing {id}");
        }
    }

    #[test]
    fn load_manifest_reads_the_collection_root() {
        let dir = TempDir::new("manifest-load");
        dir.write("manifest.json", standard_fixture());
        let manifest = load_manifest(dir.path()).expect("manifest should load");
        assert_eq!(manifest.icons.len(), 7);
    }

    #[test]
    fn missing_manifest_file_is_rejected() {
        let dir = TempDir::new("manifest-missing");
        let error = load_manifest(dir.path()).expect_err("missing manifest must fail");
        assert!(error.message().contains("manifest.json"));
    }

    #[test]
    fn manifest_path_that_is_a_directory_is_rejected() {
        let dir = TempDir::new("manifest-directory");
        std::fs::create_dir(dir.path().join("manifest.json")).unwrap();
        let error = load_manifest(dir.path()).expect_err("directory must fail");
        assert!(error.message().contains("manifest.json"));
    }

    #[test]
    fn collection_path_that_is_a_file_is_rejected() {
        let dir = TempDir::new("manifest-collection-file");
        let file = dir.write("collection", b"not a directory");
        assert!(load_manifest(&file).is_err());
    }

    #[test]
    fn manifest_size_cap_is_inclusive() {
        let template = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "__DESC__",
            "icons": {},
        })
        .to_string();
        let base = template.len() - "__DESC__".len();

        let at_cap = template.replace("__DESC__", &"a".repeat(MAX_MANIFEST_BYTES as usize - base));
        assert_eq!(at_cap.len(), MAX_MANIFEST_BYTES as usize);
        let dir = TempDir::new("manifest-at-cap");
        dir.write("manifest.json", &at_cap);
        load_manifest(dir.path()).expect("manifest exactly at the cap must load");

        let over_cap = template.replace(
            "__DESC__",
            &"a".repeat(MAX_MANIFEST_BYTES as usize - base + 1),
        );
        assert_eq!(over_cap.len(), MAX_MANIFEST_BYTES as usize + 1);
        let dir = TempDir::new("manifest-over-cap");
        dir.write("manifest.json", &over_cap);
        let error = load_manifest(dir.path()).expect_err("oversized manifest must fail");
        assert!(error.message().contains("larger than"));
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        let dir = TempDir::new("manifest-utf8");
        dir.write("manifest.json", [0xFF, 0xFE, 0x00]);
        let error = load_manifest(dir.path()).expect_err("invalid UTF-8 must fail");
        assert!(error.message().contains("UTF-8"));
    }

    #[test]
    fn utf8_bom_is_rejected() {
        let dir = TempDir::new("manifest-bom");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(manifest_with("a", static_icon("a.svg")).as_bytes());
        dir.write("manifest.json", bytes);
        assert!(load_manifest(dir.path()).is_err());
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert_error(parse_manifest("{"), "JSON");
    }

    #[test]
    fn non_object_top_level_is_rejected() {
        assert_error(parse_manifest("[]"), "structure");
    }

    #[test]
    fn duplicate_object_keys_are_rejected_at_every_level() {
        let cases = [
            r#"{"protocol":"DIP","protocol":"DIP"}"#,
            r#"{"protocol":"DIP","protocol_version":"1.0","name":"N","author":{"name":"A","name":"B"},"description":"D","icons":{}}"#,
            r#"{"protocol":"DIP","protocol_version":"1.0","name":"N","author":{"name":"A"},"description":"D","icons":{"a":{"file":"a.svg","type":"static","parameters":{}},"a":{"file":"b.svg","type":"static","parameters":{}}}}"#,
            r#"{"protocol":"DIP","protocol_version":"1.0","name":"N","author":{"name":"A"},"description":"D","icons":{"a":{"file":"a.svg","type":"dynamic","parameters":{"level":{"type":"number","min":0,"max":1,"default":0},"level":{"type":"number","min":0,"max":1,"default":1}}}}}"#,
            r#"{"protocol":"DIP","protocol_version":"1.0","name":"N","author":{"name":"A"},"description":"D","x-extra":{"a":1,"a":2},"icons":{}}"#,
        ];
        for case in cases {
            assert_error(parse_manifest(case), "duplicate");
        }
    }

    #[test]
    fn yaml_syntax_is_not_accepted_as_json() {
        let yaml = "protocol: DIP\nprotocol_version: \"1.0\"\n";
        assert_error(parse_manifest(yaml), "JSON");
    }

    #[test]
    fn protocol_field_is_required_and_must_be_dip() {
        let base = json!({
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "icons": {},
        });
        assert_error(parse_manifest(&base.to_string()), "protocol");

        for protocol in ["dip", "NOTDIP", "DIP ", ""] {
            let mut value = base.clone();
            value["protocol"] = json!(protocol);
            assert_error(parse_manifest(&value.to_string()), "protocol");
        }
    }

    #[test]
    fn protocol_version_is_validated_conservatively() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "icons": {},
        });

        assert_ok(parse_manifest(&base.to_string()));

        for version in ["1.1", "2.0", "0.9", "1", "1.0.0", "one.zero", ""] {
            let mut value = base.clone();
            value["protocol_version"] = json!(version);
            assert_error(parse_manifest(&value.to_string()), "version");
        }
    }

    #[test]
    fn required_text_fields_must_be_present_and_non_blank() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "icons": {},
        });

        for field in ["name", "description"] {
            let mut value = base.clone();
            value[field] = json!("");
            assert_error(parse_manifest(&value.to_string()), field);

            let mut value = base.clone();
            value[field] = json!("   ");
            assert_error(parse_manifest(&value.to_string()), field);
        }

        let mut value = base.clone();
        value["author"] = json!({"name": ""});
        assert_error(parse_manifest(&value.to_string()), "author");

        let mut value = base.clone();
        value["author"] = json!({});
        // The author object exists but its required `name` field does not.
        assert_error(parse_manifest(&value.to_string()), "name");

        let mut value = base.clone();
        value.as_object_mut().unwrap().remove("author");
        assert_error(parse_manifest(&value.to_string()), "author");
    }

    #[test]
    fn icons_object_is_required_but_may_be_empty() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
        });
        assert_error(parse_manifest(&base.to_string()), "icons");

        let mut value = base.clone();
        value["icons"] = json!({});
        let manifest = assert_ok(parse_manifest(&value.to_string()));
        assert!(manifest.icons.is_empty());
    }

    #[test]
    fn icon_count_cap_is_enforced() {
        fn manifest_with_count(count: usize) -> String {
            let mut icons = Map::new();
            for index in 0..count {
                icons.insert(format!("icon{index:04}"), static_icon("a.svg"));
            }
            json!({
                "protocol": "DIP",
                "protocol_version": "1.0",
                "name": "N",
                "author": {"name": "A"},
                "description": "D",
                "icons": Value::Object(icons),
            })
            .to_string()
        }

        assert_ok(parse_manifest(&manifest_with_count(MAX_MANIFEST_ICONS)));
        assert_error(
            parse_manifest(&manifest_with_count(MAX_MANIFEST_ICONS + 1)),
            "icon count",
        );
    }

    #[test]
    fn extension_and_unknown_fields_are_ignored() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "icons": {},
            "x-vendor": {"anything": [1, 2, 3]},
            "unknown": 1,
        });
        assert_ok(parse_manifest(&base.to_string()));
    }

    #[test]
    fn optional_metadata_fields_are_accepted() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "version": "1.0.0",
            "author": {"name": "A", "email": "a@example.org", "url": "https://example.org"},
            "description": "D",
            "license": "MIT",
            "homepage": "https://example.org",
            "repository": "https://example.org/repo",
            "icons": {},
        });
        assert_ok(parse_manifest(&base.to_string()));
    }

    #[test]
    fn author_field_types_are_enforced() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "icons": {},
        });
        let mut value = base.clone();
        value["author"]["email"] = json!(123);
        assert_error(parse_manifest(&value.to_string()), "structure");
    }

    #[cfg(unix)]
    #[test]
    fn manifest_symlink_escaping_the_collection_is_rejected() {
        use std::os::unix::fs::symlink;

        let outside = TempDir::new("manifest-outside");
        let outside_file = outside.write("outside.json", standard_fixture());

        let collection = TempDir::new("manifest-escape");
        symlink(&outside_file, collection.path().join("manifest.json")).unwrap();

        let error = load_manifest(collection.path()).expect_err("escaping symlink must fail");
        assert!(error.message().contains("outside"));
    }

    #[cfg(unix)]
    #[test]
    fn manifest_symlink_inside_the_collection_is_accepted() {
        use std::os::unix::fs::symlink;

        let collection = TempDir::new("manifest-inside");
        collection.write("real.json", standard_fixture());
        symlink("real.json", collection.path().join("manifest.json")).unwrap();

        let manifest = load_manifest(collection.path()).expect("inside symlink must load");
        assert_eq!(manifest.icons.len(), 7);
    }

    #[test]
    fn icon_definition_static_and_dynamic_rules_are_enforced() {
        assert_ok(parse_icon(
            "airplane-mode",
            static_icon("status/airplane-mode.svg"),
        ));

        assert_error(
            parse_icon(
                "bad-static",
                json!({
                    "file": "a.svg",
                    "type": "static",
                    "parameters": {"level": number(0.0, 100.0, 0.0)}
                }),
            ),
            "static",
        );

        assert_error(
            parse_icon(
                "bad-dynamic",
                json!({"file": "a.svg", "type": "dynamic", "parameters": {}}),
            ),
            "dynamic",
        );

        assert_ok(parse_icon(
            "custom",
            dynamic_icon("a.svg", json!({"level": number(0.0, 100.0, 0.0)})),
        ));
    }

    #[test]
    fn icon_ids_are_validated() {
        // Standard IDs are validated by the standard-interface tests; these
        // IDs exercise the identifier rule itself.
        for id in ["a", "my-icon", "a1", "a.b_c-d", "0", "keyboard"] {
            assert_ok(parse_icon(id, static_icon("a.svg")));
        }
        for id in [
            "", "Battery", "bad/id", "bad\\id", "bad:id", "bad id", "-bad", ".bad", "bad!", "é",
        ] {
            assert_error(parse_icon(id, static_icon("a.svg")), "icon ID");
        }
    }

    #[test]
    fn asset_paths_are_validated() {
        for file in ["a.svg", "devices/battery.svg", "a/b/c.svg"] {
            assert_ok(parse_icon("a", static_icon(file)));
        }
        for file in [
            "",
            "/a.svg",
            "../a.svg",
            "a/../a.svg",
            "a/./a.svg",
            "a//a.svg",
            "a\\a.svg",
            "C:a.svg",
            "a.svgx",
            "a.SVG",
            "a.png",
            "a.svg?x",
            "a.svg#x",
        ] {
            assert_error(parse_icon("a", static_icon(file)), "asset path");
        }
    }

    #[test]
    fn unknown_icon_type_is_rejected() {
        assert_error(
            parse_icon(
                "a",
                json!({"file": "a.svg", "type": "animated", "parameters": {}}),
            ),
            "structure",
        );
    }

    #[test]
    fn context_is_lowercase_when_present() {
        let mut icon = static_icon("a.svg");
        icon["context"] = json!("devices");
        assert_ok(parse_icon("a", icon));

        for context in ["", "Devices", "de vices"] {
            let mut icon = static_icon("a.svg");
            icon["context"] = json!(context);
            assert_error(parse_icon("a", icon), "context");
        }
    }

    #[test]
    fn freedesktop_names_are_non_empty_unique_lowercase() {
        let mut icon = static_icon("a.svg");
        icon["freedesktop_names"] = json!(["battery", "audio-volume-high"]);
        assert_ok(parse_icon("a", icon));

        for names in [json!([]), json!(["a", "a"]), json!(["Battery"])] {
            let mut icon = static_icon("a.svg");
            icon["freedesktop_names"] = names;
            assert_error(parse_icon("a", icon), "freedesktop");
        }
    }

    #[test]
    fn parameter_definition_rules_are_enforced() {
        let cases = [
            (
                "level",
                json!({"type": "number", "min": 5, "max": 5, "default": 5}),
            ),
            (
                "level",
                json!({"type": "number", "min": 10, "max": 0, "default": 5}),
            ),
            (
                "level",
                json!({"type": "number", "min": 0, "max": 100, "default": 101}),
            ),
            (
                "name",
                json!({"type": "string", "min_length": 9, "max_length": 8, "default": "A"}),
            ),
            (
                "name",
                json!({"type": "string", "max_length": 2, "default": "ABC"}),
            ),
            (
                "name",
                json!({"type": "string", "max_length": 8, "pattern": "[A-Z]+", "default": "EN"}),
            ),
            (
                "name",
                json!({"type": "string", "max_length": 8, "pattern": "^[A-Z$", "default": "EN"}),
            ),
            (
                "name",
                json!({"type": "string", "max_length": 8, "pattern": "^[0-9]+$", "default": "EN"}),
            ),
            ("color", json!({"type": "color", "default": "red"})),
            (
                "state",
                json!({"type": "enum", "values": [], "default": "a"}),
            ),
            (
                "state",
                json!({"type": "enum", "values": ["a", "a"], "default": "a"}),
            ),
            (
                "state",
                json!({"type": "enum", "values": ["a", "b"], "default": "c"}),
            ),
        ];

        for (name, parameter) in cases {
            let mut parameters = Map::new();
            parameters.insert(name.to_owned(), parameter);
            let icon = dynamic_icon("a.svg", Value::Object(parameters));
            assert!(
                parse_icon("custom", icon).is_err(),
                "{name} should be rejected"
            );
        }
    }

    #[test]
    fn unknown_parameter_type_and_missing_fields_are_rejected() {
        let cases = [
            json!({"type": "integer", "default": 0}),
            json!({"default": 0}),
            json!({"type": "number", "max": 100, "default": 0}),
            json!({"type": "string", "default": ""}),
            json!({"type": "enum", "default": "a"}),
        ];

        for parameter in cases {
            let mut parameters = Map::new();
            parameters.insert("p".into(), parameter);
            let icon = dynamic_icon("a.svg", Value::Object(parameters));
            assert_error(parse_icon("custom", icon), "structure");
        }
    }

    #[test]
    fn negative_unsigned_fields_are_rejected() {
        for parameter in [
            json!({"type": "string", "max_length": -1, "default": ""}),
            json!({"type": "string", "max_length": 8, "min_length": -1, "default": "A"}),
            json!({"type": "string", "max_length": 8, "max_bytes": -1, "default": "A"}),
        ] {
            let mut parameters = Map::new();
            parameters.insert("p".into(), parameter);
            let icon = dynamic_icon("a.svg", Value::Object(parameters));
            assert_error(parse_icon("custom", icon), "structure");
        }
    }

    #[test]
    fn battery_standard_interface_is_validated() {
        assert_ok(parse_icon("battery", battery_icon()));

        let mut icon = battery_icon();
        icon["parameters"].as_object_mut().unwrap().remove("level");
        assert_error(parse_icon("battery", icon), "level");

        let mut icon = battery_icon();
        icon["parameters"]
            .as_object_mut()
            .unwrap()
            .remove("charging");
        assert_error(parse_icon("battery", icon), "charging");

        let mut icon = battery_icon();
        icon["parameters"]["level"] = json!({"type": "boolean", "default": false});
        assert_error(parse_icon("battery", icon), "level");

        let mut icon = battery_icon();
        icon["parameters"]["level"]["max"] = json!(50);
        assert_error(parse_icon("battery", icon), "level");

        let mut icon = battery_icon();
        icon["parameters"]["level"]["default"] = json!(50);
        assert_error(parse_icon("battery", icon), "level");

        let mut icon = battery_icon();
        icon["parameters"]["charging"]["default"] = json!(true);
        assert_error(parse_icon("battery", icon), "charging");

        let mut icon = battery_icon();
        icon["parameters"]["color"]["default"] = json!("#000000");
        assert_error(parse_icon("battery", icon), "color");

        let mut icon = battery_icon();
        icon["parameters"]["color"] = json!({"type": "number", "min": 0, "max": 1, "default": 0});
        assert_error(parse_icon("battery", icon), "color");

        let mut icon = battery_icon();
        icon["parameters"]["vendor_foo"] = number(0.0, 1.0, 0.0);
        assert_ok(parse_icon("battery", icon));
    }

    #[test]
    fn volume_standard_interface_is_validated() {
        assert_ok(parse_icon("volume", volume_icon()));

        let mut icon = volume_icon();
        icon["parameters"].as_object_mut().unwrap().remove("muted");
        assert_error(parse_icon("volume", icon), "muted");

        let mut icon = volume_icon();
        icon["parameters"]["muted"]["default"] = json!(true);
        assert_error(parse_icon("volume", icon), "muted");
    }

    #[test]
    fn wifi_standard_interface_is_validated() {
        assert_ok(parse_icon("wifi", wifi_icon()));

        let mut icon = wifi_icon();
        icon["parameters"].as_object_mut().unwrap().remove("state");
        assert_error(parse_icon("wifi", icon), "state");

        let mut icon = wifi_icon();
        icon["parameters"]["state"]["values"] = json!(["disabled", "disconnected", "connecting"]);
        assert_error(parse_icon("wifi", icon), "state");

        let mut icon = wifi_icon();
        icon["parameters"]["state"]["default"] = json!("connected");
        assert_error(parse_icon("wifi", icon), "state");

        let mut icon = wifi_icon();
        icon["parameters"]["internet_state"]["values"] =
            json!(["unknown", "available", "unavailable"]);
        assert_error(parse_icon("wifi", icon), "internet_state");

        let mut icon = wifi_icon();
        icon["parameters"]["signal"]["max"] = json!(50);
        assert_error(parse_icon("wifi", icon), "signal");

        let mut icon = wifi_icon();
        icon["parameters"]["ssid"]["max_length"] = json!(16);
        assert_error(parse_icon("wifi", icon), "ssid");

        let mut icon = wifi_icon();
        icon["parameters"]["ssid"]["default"] = json!("x");
        assert_error(parse_icon("wifi", icon), "ssid");

        let mut icon = wifi_icon();
        icon["parameters"]["vpn_state"]["values"] = json!(["inactive", "connecting", "connected"]);
        assert_error(parse_icon("wifi", icon), "vpn_state");
    }

    #[test]
    fn clock_standard_interface_is_validated() {
        assert_ok(parse_icon("clock", clock_icon()));

        let mut icon = clock_icon();
        icon["parameters"].as_object_mut().unwrap().remove("time");
        assert_error(parse_icon("clock", icon), "time");

        let mut icon = clock_icon();
        icon["parameters"]["time"]["max_length"] = json!(4);
        assert_error(parse_icon("clock", icon), "time");

        let mut icon = clock_icon();
        icon["parameters"]["time"]["default"] = json!("12:00");
        assert_error(parse_icon("clock", icon), "time");

        let mut icon = clock_icon();
        icon["parameters"]["time"]["pattern"] = json!("^$");
        assert_error(parse_icon("clock", icon), "time");

        let mut icon = clock_icon();
        icon["parameters"]["hour_angle"]["max"] = json!(180);
        assert_error(parse_icon("clock", icon), "hour_angle");
    }

    #[test]
    fn brightness_standard_interface_is_validated() {
        assert_ok(parse_icon("brightness", brightness_icon()));

        let mut icon = brightness_icon();
        icon["parameters"].as_object_mut().unwrap().remove("level");
        assert_error(parse_icon("brightness", icon), "level");
    }

    #[test]
    fn keyboard_layout_standard_interface_is_validated() {
        assert_ok(parse_icon("keyboard-layout", keyboard_layout_icon()));

        let mut icon = keyboard_layout_icon();
        icon["parameters"].as_object_mut().unwrap().remove("layout");
        assert_error(parse_icon("keyboard-layout", icon), "layout");

        let mut icon = keyboard_layout_icon();
        icon["parameters"]["layout"]["min_length"] = json!(0);
        assert_error(parse_icon("keyboard-layout", icon), "layout");

        let mut icon = keyboard_layout_icon();
        icon["parameters"]["layout"]["max_length"] = json!(9);
        assert_error(parse_icon("keyboard-layout", icon), "layout");

        let mut icon = keyboard_layout_icon();
        icon["parameters"]["layout"]["max_bytes"] = json!(31);
        assert_error(parse_icon("keyboard-layout", icon), "layout");

        let mut icon = keyboard_layout_icon();
        icon["parameters"]["layout"]["default"] = json!("FR");
        assert_error(parse_icon("keyboard-layout", icon), "layout");

        let mut icon = keyboard_layout_icon();
        icon["parameters"]["color"]["default"] = json!("#FFFFFF");
        assert_error(parse_icon("keyboard-layout", icon), "color");
    }

    #[test]
    fn keyboard_layout_default_rejects_control_characters() {
        let mut icon = keyboard_layout_icon();
        icon["parameters"]["layout"]["default"] = json!("A\u{7}");
        assert_error(parse_icon("keyboard-layout", icon), "control");
    }

    #[test]
    fn airplane_mode_standard_interface_is_validated() {
        assert_ok(parse_icon("airplane-mode", airplane_mode_icon()));

        assert_error(
            parse_icon(
                "airplane-mode",
                json!({"file": "a.svg", "type": "dynamic", "parameters": {}}),
            ),
            "dynamic",
        );

        assert_error(
            parse_icon(
                "airplane-mode",
                json!({
                    "file": "a.svg",
                    "type": "static",
                    "parameters": {"level": number(0.0, 100.0, 0.0)}
                }),
            ),
            "static",
        );
    }

    #[test]
    fn standard_icon_wrong_type_is_rejected() {
        assert_error(
            parse_icon(
                "battery",
                json!({"file": "a.svg", "type": "static", "parameters": {}}),
            ),
            "battery",
        );
    }

    #[test]
    fn non_standard_icons_are_not_subject_to_standard_checks() {
        assert_ok(parse_icon(
            "my-icon",
            dynamic_icon("a.svg", json!({"level": number(0.0, 100.0, 0.0)})),
        ));
    }

    #[test]
    fn manifest_error_display_matches_its_message() {
        let error = ManifestError::new("example failure");
        assert_eq!(error.to_string(), "example failure");
        assert_eq!(error.message(), "example failure");
    }

    #[test]
    fn strict_visitor_describes_the_expected_input() {
        let expected: &dyn de::Expected = &StrictVisitor;
        assert!(expected.to_string().contains("JSON value"));
    }

    #[test]
    fn strict_visitor_rejects_non_finite_numbers() {
        let result = StrictVisitor.visit_f64::<serde_json::Error>(f64::NAN);
        assert!(result.is_err());
    }

    #[test]
    fn json_null_extension_values_are_ignored() {
        let base = json!({
            "protocol": "DIP",
            "protocol_version": "1.0",
            "name": "N",
            "author": {"name": "A"},
            "description": "D",
            "x-null": null,
            "icons": {},
        });
        assert_ok(parse_manifest(&base.to_string()));
    }

    #[test]
    fn standard_color_is_optional() {
        let mut icon = battery_icon();
        icon["parameters"].as_object_mut().unwrap().remove("color");
        assert_ok(parse_icon("battery", icon));
    }

    #[test]
    fn standard_dynamic_icons_reject_extra_parameter_sets_only_when_wrong_type() {
        // airplane-mode is static, so a dynamic definition with a parameter
        // must be rejected even though the generic dynamic rules are satisfied.
        assert_error(
            parse_icon(
                "airplane-mode",
                dynamic_icon(
                    "status/airplane-mode.svg",
                    json!({"level": number(0.0, 100.0, 0.0)}),
                ),
            ),
            "static",
        );
    }

    #[test]
    fn parameter_names_are_validated() {
        assert_error(
            parse_icon(
                "custom",
                dynamic_icon("a.svg", json!({"Level": number(0.0, 100.0, 0.0)})),
            ),
            "parameter name",
        );
    }
}
