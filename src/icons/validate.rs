//! Shared DIP validation rules.
//!
//! Manifest validation and SVG preparation both need to enforce the same
//! parameter, identifier, path, and value rules. Keeping those rules here
//! prevents the two call sites from drifting apart.
//!
//! Every function returns a human-readable reason on failure; callers add the
//! context that is meaningful to them (manifest path, icon ID, or SVG path).

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path};

use regex::Regex;

use super::protocol::{
    IconDefinition, IconType, ParameterDefinition, ParameterName, ParameterValue,
};

/// DIP standard `keyboard-layout` icon ID, needed for its control-character
/// rule (DIP §8.6).
const KEYBOARD_LAYOUT_ID: &str = "keyboard-layout";

/// Name of the keyboard-layout string parameter (DIP §8.6).
const KEYBOARD_LAYOUT_PARAMETER: &str = "layout";

/// Compile and validate every parameter definition, returning the compiled
/// string patterns needed for later value validation.
///
/// DIP §4.4 requires names, ranges, defaults, enum sets, and patterns to be
/// valid before any runtime value is accepted.
pub(super) fn compile_parameter_patterns(
    icon_id: &str,
    definitions: &BTreeMap<ParameterName, ParameterDefinition>,
) -> Result<BTreeMap<ParameterName, Regex>, String> {
    let mut compiled = BTreeMap::new();

    for (name, definition) in definitions {
        if !is_valid_parameter_name(name) {
            return Err(format!("invalid DIP parameter name '{name}'"));
        }

        validate_parameter_definition(name, definition)?;

        let pattern = match definition {
            ParameterDefinition::String {
                pattern: Some(source),
                ..
            } => {
                // DIP §4.4: patterns MUST be anchored so they match the whole
                // value rather than a substring.
                if !source.starts_with('^') || !source.ends_with('$') {
                    return Err(format!(
                        "pattern for string parameter '{name}' MUST be anchored with ^ and $"
                    ));
                }

                Some(Regex::new(source).map_err(|error| {
                    format!("invalid pattern for string parameter '{name}': {error}")
                })?)
            }
            _ => None,
        };

        validate_parameter_value(
            icon_id,
            name,
            definition,
            &definition.default_value(),
            pattern.as_ref(),
        )?;

        if let Some(regex) = pattern {
            compiled.insert(name.clone(), regex);
        }
    }

    Ok(compiled)
}

/// Validate an icon definition and return its compiled string patterns.
///
/// Static icons MUST have an empty parameter map; dynamic icons MUST declare
/// at least one parameter (DIP §4.3).
pub(super) fn validate_icon_definition(
    icon_id: &str,
    definition: &IconDefinition,
) -> Result<BTreeMap<ParameterName, Regex>, String> {
    match definition.icon_type {
        IconType::Static if !definition.parameters.is_empty() => {
            return Err(format!(
                "static icon '{icon_id}' MUST declare an empty parameters object"
            ));
        }
        IconType::Dynamic if definition.parameters.is_empty() => {
            return Err(format!(
                "dynamic icon '{icon_id}' MUST declare at least one parameter"
            ));
        }
        _ => {}
    }

    compile_parameter_patterns(icon_id, &definition.parameters)
}

/// Validate one parameter value against its definition.
///
/// The caller supplies the compiled pattern, if the definition declares one.
/// `icon_id` is needed for the `keyboard-layout.layout` control-character
/// rule (DIP §8.6).
pub(super) fn validate_parameter_value(
    icon_id: &str,
    name: &str,
    definition: &ParameterDefinition,
    value: &ParameterValue,
    pattern: Option<&Regex>,
) -> Result<(), String> {
    let invalid = |reason: &str| format!("invalid value for parameter '{name}': {reason}");

    match (definition, value) {
        (ParameterDefinition::Number { min, max, .. }, ParameterValue::Number(value)) => {
            if !value.is_finite() {
                return Err(invalid("number MUST be finite"));
            }
            if value < min || value > max {
                return Err(invalid(&format!("number MUST be within {min}..={max}")));
            }
        }
        (ParameterDefinition::Boolean { .. }, ParameterValue::Boolean(_)) => {}
        (
            ParameterDefinition::String {
                max_length,
                min_length,
                max_bytes,
                ..
            },
            ParameterValue::String(value),
        ) => {
            let scalar_count = value.chars().count();
            let min_length = min_length.unwrap_or(0);

            if scalar_count < min_length || scalar_count > *max_length {
                return Err(invalid(&format!(
                    "string MUST contain {min_length}..={max_length} Unicode scalar values"
                )));
            }

            if let Some(max_bytes) = max_bytes {
                if value.len() > *max_bytes {
                    return Err(invalid(&format!(
                        "UTF-8 representation MUST NOT exceed {max_bytes} bytes"
                    )));
                }
            }

            if icon_id == KEYBOARD_LAYOUT_ID
                && name == KEYBOARD_LAYOUT_PARAMETER
                && value.chars().any(char::is_control)
            {
                return Err(invalid(
                    "keyboard-layout MUST NOT contain Unicode control characters",
                ));
            }

            if let Some(pattern) = pattern {
                if !pattern.is_match(value) {
                    return Err(invalid("string does not match its declared pattern"));
                }
            }
        }
        (ParameterDefinition::Color { .. }, ParameterValue::String(value)) => {
            if !is_valid_color(value) {
                return Err(invalid("color MUST use #RRGGBB or #RRGGBBAA"));
            }
        }
        (ParameterDefinition::Enum { values, .. }, ParameterValue::String(value)) => {
            if !values.iter().any(|allowed| allowed == value) {
                return Err(invalid("string is not one of the declared enum values"));
            }
        }
        _ => {
            return Err(invalid(
                "value type does not match the parameter definition",
            ));
        }
    }

    Ok(())
}

/// Validate a manifest-relative asset path (DIP §3.1).
///
/// The path MUST be relative, use `/`, end in a lowercase `.svg`, and contain
/// no empty, `.` or `..` components. Absolute paths, URLs, backslashes, and
/// NUL bytes are rejected.
pub(super) fn validate_manifest_asset_path(file: &str) -> Result<(), String> {
    if file.is_empty()
        || file.starts_with('/')
        || file.contains('\\')
        || file.contains(':')
        || file.contains('\0')
    {
        return Err(format!(
            "invalid DIP asset path '{file}': expected a relative collection path"
        ));
    }

    for component in file.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(format!(
                "invalid DIP asset path '{file}': empty, '.' and '..' components are forbidden"
            ));
        }
    }

    let path = Path::new(file);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        || path.extension().and_then(|extension| extension.to_str()) != Some("svg")
    {
        return Err(format!(
            "invalid DIP asset path '{file}': expected a safe relative path ending in .svg"
        ));
    }

    Ok(())
}

/// Whether `name` is a valid DIP parameter name (DIP §4.4).
///
/// Parameter names MUST match `[a-z][a-z0-9_]*`.
pub(super) fn is_valid_parameter_name(name: &str) -> bool {
    let mut characters = name.chars();
    matches!(characters.next(), Some('a'..='z'))
        && characters.all(|character| matches!(character, 'a'..='z' | '0'..='9' | '_'))
}

/// Whether `value` is a valid DIP color (`#RRGGBB` or `#RRGGBBAA`).
pub(super) fn is_valid_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 7 || bytes.len() == 9)
        && bytes.first() == Some(&b'#')
        && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

/// Validate a DIP icon ID (DIP §4.2).
///
/// IDs MUST be lowercase ASCII and MUST NOT contain spaces, slashes,
/// backslashes, or colons. The Freedesktop-style pattern is enforced as the
/// concrete form of those rules.
pub(super) fn validate_icon_id(id: &str) -> Result<(), String> {
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return Err("invalid DIP icon ID: IDs MUST NOT be empty".to_owned());
    };

    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "invalid DIP icon ID '{id}': IDs MUST start with a lowercase letter or digit"
        ));
    }

    if !characters.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '-' | '_' | '.')
    }) {
        return Err(format!(
            "invalid DIP icon ID '{id}': IDs MUST use only lowercase ASCII letters, digits, '-', '_' and '.'"
        ));
    }

    Ok(())
}

/// Validate the type-specific constraints of one parameter definition.
fn validate_parameter_definition(
    name: &str,
    definition: &ParameterDefinition,
) -> Result<(), String> {
    match definition {
        ParameterDefinition::Number {
            min, max, default, ..
        } => {
            if !min.is_finite() || !max.is_finite() || !default.is_finite() {
                return Err(format!(
                    "number parameter '{name}' MUST use finite min, max, and default values"
                ));
            }
            if min >= max {
                return Err(format!("number parameter '{name}' MUST have min < max"));
            }
            if default < min || default > max {
                return Err(format!(
                    "number parameter '{name}' default MUST be within min..=max"
                ));
            }
        }
        ParameterDefinition::Boolean { .. } => {}
        ParameterDefinition::String {
            max_length,
            min_length,
            ..
        } => {
            if min_length.unwrap_or(0) > *max_length {
                return Err(format!(
                    "string parameter '{name}' min_length MUST NOT exceed max_length"
                ));
            }
        }
        ParameterDefinition::Color { .. } => {}
        ParameterDefinition::Enum {
            values, default, ..
        } => {
            if values.is_empty() {
                return Err(format!(
                    "enum parameter '{name}' MUST declare at least one value"
                ));
            }

            let unique: HashSet<_> = values.iter().collect();
            if unique.len() != values.len() {
                return Err(format!("enum parameter '{name}' contains duplicate values"));
            }

            if !values.iter().any(|value| value == default) {
                return Err(format!(
                    "enum parameter '{name}' default is not one of its values"
                ));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::test_util::*;
    use super::*;
    use crate::icons::protocol::{IconType, ParameterValue};

    fn assert_ok(result: Result<(), String>) {
        assert_eq!(result, Ok(()));
    }

    fn assert_error(result: Result<(), String>, needle: &str) {
        match result {
            Ok(()) => panic!("expected an error containing {needle:?}"),
            Err(message) => assert!(
                message.contains(needle),
                "expected {needle:?} in error message {message:?}"
            ),
        }
    }

    fn assert_compile_error(result: Result<BTreeMap<ParameterName, Regex>, String>, needle: &str) {
        match result {
            Ok(_) => panic!("expected an error containing {needle:?}"),
            Err(message) => assert!(
                message.contains(needle),
                "expected {needle:?} in error message {message:?}"
            ),
        }
    }

    #[test]
    fn parameter_names_follow_the_dip_identifier_rule() {
        for name in ["a", "level", "x_1", "layout", "vendor_foo"] {
            assert!(is_valid_parameter_name(name), "{name} should be valid");
        }
        for name in [
            "",
            "Level",
            "1level",
            "level-x",
            "level.x",
            "_level",
            "level name",
            "é",
        ] {
            assert!(!is_valid_parameter_name(name), "{name} should be invalid");
        }
    }

    #[test]
    fn colors_use_six_or_eight_hex_digits() {
        for color in ["#AABBCC", "#aabbcc", "#AABBCCDD", "#000000", "#FFFFFFFF"] {
            assert!(is_valid_color(color), "{color} should be valid");
        }
        for color in [
            "red",
            "#ABC",
            "#GGGGGG",
            "#1234567",
            "#123456789",
            "",
            "#",
            "#AABBCCD",
            "AABBCCD",
        ] {
            assert!(!is_valid_color(color), "{color} should be invalid");
        }
    }

    #[test]
    fn asset_paths_are_relative_svg_paths() {
        for path in ["a.svg", "devices/battery.svg", "a/b/c.svg"] {
            assert_ok(validate_manifest_asset_path(path));
        }
        for path in [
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
            "a\0.svg",
            "./a.svg",
            "a/",
        ] {
            assert_error(validate_manifest_asset_path(path), "asset path");
        }
    }

    #[test]
    fn icon_ids_are_lowercase_ascii_identifiers() {
        for id in ["a", "battery", "keyboard-layout", "a1", "a.b_c-d", "0"] {
            assert_ok(validate_icon_id(id));
        }
        for id in [
            "", "Battery", "bad/id", "bad\\id", "bad:id", "bad id", "-bad", ".bad", "bad!", "é",
            "bad\nid",
        ] {
            assert_error(validate_icon_id(id), "icon ID");
        }
    }

    #[test]
    fn icon_definition_enforces_static_and_dynamic_parameter_rules() {
        let static_ok = validate_icon_definition("icon", &static_definition("a.svg"))
            .expect("static icon with no parameters");
        assert!(static_ok.is_empty());

        let static_bad = definition(
            "a.svg",
            IconType::Static,
            vec![("level", number(0.0, 100.0, 0.0))],
        );
        assert_compile_error(validate_icon_definition("icon", &static_bad), "static");

        let dynamic_empty = dynamic_definition("a.svg", Vec::new());
        assert_compile_error(validate_icon_definition("icon", &dynamic_empty), "dynamic");

        let dynamic_ok = dynamic_definition("a.svg", vec![("level", number(0.0, 100.0, 0.0))]);
        validate_icon_definition("icon", &dynamic_ok).expect("dynamic icon with one parameter");
    }

    #[test]
    fn number_definitions_require_finite_ordered_ranges() {
        let ok = dynamic_definition("a.svg", vec![("level", number(0.0, 100.0, 50.0))]);
        validate_icon_definition("icon", &ok).expect("valid number");

        for (min, max, default) in [
            (5.0, 5.0, 5.0),
            (10.0, 0.0, 5.0),
            (0.0, 100.0, -1.0),
            (0.0, 100.0, 101.0),
            (f64::NAN, 100.0, 0.0),
            (0.0, f64::INFINITY, 0.0),
            (0.0, 100.0, f64::NAN),
        ] {
            let definition =
                dynamic_definition("a.svg", vec![("level", number(min, max, default))]);
            assert_compile_error(validate_icon_definition("icon", &definition), "number");
        }
    }

    #[test]
    fn boolean_definitions_accept_either_default() {
        for default in [true, false] {
            let definition = dynamic_definition("a.svg", vec![("charging", boolean(default))]);
            validate_icon_definition("icon", &definition).expect("valid boolean");
        }
    }

    #[test]
    fn string_definitions_enforce_length_bytes_and_pattern() {
        let ok = dynamic_definition("a.svg", vec![("name", string(8, "EN"))]);
        validate_icon_definition("icon", &ok).expect("valid string");

        let min_gt_max = dynamic_definition(
            "a.svg",
            vec![("name", string_with(Some(9), 8, None, None, "A"))],
        );
        assert_compile_error(validate_icon_definition("icon", &min_gt_max), "min_length");

        let too_short = dynamic_definition(
            "a.svg",
            vec![("name", string_with(Some(2), 8, None, None, "A"))],
        );
        assert_compile_error(validate_icon_definition("icon", &too_short), "scalar");

        let too_long = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 2, None, None, "ABC"))],
        );
        assert_compile_error(validate_icon_definition("icon", &too_long), "scalar");

        let bytes_ok = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 16, Some(4), None, "abcd"))],
        );
        validate_icon_definition("icon", &bytes_ok).expect("string at byte limit");

        let bytes_bad = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 16, Some(4), None, "abcde"))],
        );
        assert_compile_error(validate_icon_definition("icon", &bytes_bad), "UTF-8");

        let anchored = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 8, None, Some("^[A-Z]+$"), "EN"))],
        );
        validate_icon_definition("icon", &anchored).expect("anchored matching pattern");

        for unanchored_pattern in ["[A-Z]+", "^[A-Z]+", "[A-Z]+$"] {
            let unanchored = dynamic_definition(
                "a.svg",
                vec![(
                    "name",
                    string_with(None, 8, None, Some(unanchored_pattern), "EN"),
                )],
            );
            assert_compile_error(validate_icon_definition("icon", &unanchored), "anchored");
        }

        let invalid_regex = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 8, None, Some("^[A-Z$"), "EN"))],
        );
        assert_compile_error(validate_icon_definition("icon", &invalid_regex), "pattern");

        let mismatched = dynamic_definition(
            "a.svg",
            vec![("name", string_with(None, 8, None, Some("^[0-9]+$"), "EN"))],
        );
        assert_compile_error(validate_icon_definition("icon", &mismatched), "pattern");
    }

    #[test]
    fn color_definitions_validate_the_default() {
        let ok = dynamic_definition("a.svg", vec![("color", color("#E9E8DF"))]);
        validate_icon_definition("icon", &ok).expect("valid color default");

        let bad = dynamic_definition("a.svg", vec![("color", color("red"))]);
        assert_compile_error(validate_icon_definition("icon", &bad), "color");
    }

    #[test]
    fn enum_definitions_require_unique_values_and_a_member_default() {
        let ok = dynamic_definition("a.svg", vec![("state", enumeration(&["a", "b"], "a"))]);
        validate_icon_definition("icon", &ok).expect("valid enum");

        let empty = dynamic_definition("a.svg", vec![("state", enumeration(&[], "a"))]);
        assert_compile_error(validate_icon_definition("icon", &empty), "enum");

        let duplicate = dynamic_definition("a.svg", vec![("state", enumeration(&["a", "a"], "a"))]);
        assert_compile_error(validate_icon_definition("icon", &duplicate), "duplicate");

        let missing_default =
            dynamic_definition("a.svg", vec![("state", enumeration(&["a", "b"], "c"))]);
        assert_compile_error(validate_icon_definition("icon", &missing_default), "enum");
    }

    #[test]
    fn parameter_values_are_checked_against_their_definitions() {
        let number_definition = number(0.0, 100.0, 0.0);
        for value in [0.0, 50.0, 100.0] {
            assert_ok(validate_parameter_value(
                "icon",
                "level",
                &number_definition,
                &ParameterValue::Number(value),
                None,
            ));
        }
        for value in [-1.0, 101.0, f64::NAN, f64::INFINITY] {
            assert_error(
                validate_parameter_value(
                    "icon",
                    "level",
                    &number_definition,
                    &ParameterValue::Number(value),
                    None,
                ),
                "number",
            );
        }
        assert_error(
            validate_parameter_value(
                "icon",
                "level",
                &number_definition,
                &ParameterValue::String("50".into()),
                None,
            ),
            "type",
        );

        let boolean_definition = boolean(false);
        assert_ok(validate_parameter_value(
            "icon",
            "charging",
            &boolean_definition,
            &ParameterValue::Boolean(true),
            None,
        ));
        assert_error(
            validate_parameter_value(
                "icon",
                "charging",
                &boolean_definition,
                &ParameterValue::Number(1.0),
                None,
            ),
            "type",
        );

        let string_definition = string_with(Some(1), 8, Some(32), None, "EN");
        assert_ok(validate_parameter_value(
            "icon",
            "name",
            &string_definition,
            &ParameterValue::String("EN".into()),
            None,
        ));
        assert_error(
            validate_parameter_value(
                "icon",
                "name",
                &string_definition,
                &ParameterValue::String("".into()),
                None,
            ),
            "scalar",
        );
        assert_error(
            validate_parameter_value(
                "icon",
                "name",
                &string_definition,
                &ParameterValue::String("ABCDEFGHI".into()),
                None,
            ),
            "scalar",
        );

        let pattern = Regex::new("^[A-Z]+$").unwrap();
        assert_ok(validate_parameter_value(
            "icon",
            "name",
            &string_definition,
            &ParameterValue::String("EN".into()),
            Some(&pattern),
        ));
        assert_error(
            validate_parameter_value(
                "icon",
                "name",
                &string_definition,
                &ParameterValue::String("en".into()),
                Some(&pattern),
            ),
            "pattern",
        );

        let color_definition = color("#E9E8DF");
        assert_ok(validate_parameter_value(
            "icon",
            "color",
            &color_definition,
            &ParameterValue::String("#AABBCC".into()),
            None,
        ));
        assert_error(
            validate_parameter_value(
                "icon",
                "color",
                &color_definition,
                &ParameterValue::String("red".into()),
                None,
            ),
            "color",
        );

        let enum_definition = enumeration(&["a", "b"], "a");
        assert_ok(validate_parameter_value(
            "icon",
            "state",
            &enum_definition,
            &ParameterValue::String("b".into()),
            None,
        ));
        assert_error(
            validate_parameter_value(
                "icon",
                "state",
                &enum_definition,
                &ParameterValue::String("c".into()),
                None,
            ),
            "enum",
        );
        assert_error(
            validate_parameter_value(
                "icon",
                "state",
                &enum_definition,
                &ParameterValue::Boolean(true),
                None,
            ),
            "type",
        );
    }

    #[test]
    fn keyboard_layout_rejects_unicode_control_characters() {
        let layout = string_with(Some(1), 8, Some(32), None, "EN");

        for value in ["A\u{0}B", "A\u{7}B", "A\u{1b}B", "A\u{7f}B", "A\u{85}B"] {
            assert_error(
                validate_parameter_value(
                    "keyboard-layout",
                    "layout",
                    &layout,
                    &ParameterValue::String(value.into()),
                    None,
                ),
                "control",
            );
        }

        // Format characters and combining marks are not Unicode control
        // characters (category Cc), so they are allowed.
        for value in ["A\u{200b}B", "\u{301}"] {
            assert_ok(validate_parameter_value(
                "keyboard-layout",
                "layout",
                &layout,
                &ParameterValue::String(value.into()),
                None,
            ));
        }

        // The same characters are not restricted for non-layout parameters.
        assert_ok(validate_parameter_value(
            "other-icon",
            "name",
            &layout,
            &ParameterValue::String("A\u{7}B".into()),
            None,
        ));
        assert_ok(validate_parameter_value(
            "keyboard-layout",
            "name",
            &layout,
            &ParameterValue::String("A\u{7}B".into()),
            None,
        ));
    }

    #[test]
    fn keyboard_layout_enforces_scalar_and_byte_limits() {
        let layout = string_with(Some(1), 8, Some(32), None, "EN");

        for value in ["A", "ABCDEFGH", "あ", "かな", "한", "ああああああああ"] {
            assert_ok(validate_parameter_value(
                "keyboard-layout",
                "layout",
                &layout,
                &ParameterValue::String(value.into()),
                None,
            ));
        }

        for value in ["", "ABCDEFGHI", "あああああああああ"] {
            assert_error(
                validate_parameter_value(
                    "keyboard-layout",
                    "layout",
                    &layout,
                    &ParameterValue::String(value.into()),
                    None,
                ),
                "scalar",
            );
        }
    }

    #[test]
    fn compile_parameter_patterns_returns_only_string_patterns() {
        let definitions = dynamic_definition(
            "a.svg",
            vec![
                ("name", string_with(None, 8, None, Some("^[A-Z]+$"), "EN")),
                ("level", number(0.0, 100.0, 0.0)),
            ],
        );
        let patterns = validate_icon_definition("icon", &definitions).expect("valid definitions");
        assert!(patterns.contains_key("name"));
        assert!(!patterns.contains_key("level"));
    }
}
