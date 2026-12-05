//! Dynamic Icon Protocol (DIP) 1.0 data model.
//!
//! This implementation follows directly from
//! `theOS/docs/dynamic-icons-protocol.md`.
//!
//! The `DIP §x.y` references on public types point to the normative
//! definitions in that document. Keep this module limited to protocol
//! vocabulary and serialized data structures. SVG preparation, validation,
//! parameter patching, binding evaluation, and rasterization belong to the
//! consumer/renderer implementation.
//!
//! DIP 1.0 does not define a Rust trait API. It defines a portable manifest,
//! parameter model, SVG binding language, and observable rendering contract.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Protocol identifier required by the collection manifest.
///
/// DIP §4.1 — Top-level structure.
pub const PROTOCOL_NAME: &str = "DIP";

/// Current protocol version implemented by this module.
///
/// DIP §4.1 — Top-level structure; §10 — Compatibility and extension rules.
pub const PROTOCOL_VERSION: &str = "1.0";

/// XML namespace used by DIP binding attributes in dynamic SVG assets.
///
/// DIP §5.1 — Document structure.
pub const DIP_NAMESPACE: &str = "urn:dip:1";

/// Stable identifier of an icon within a collection.
///
/// Icon IDs are strings rather than an enum because collections may define
/// arbitrary icon IDs in addition to the standard IDs.
///
/// DIP §3 — Collection layout; §4.2 — Icon definition.
pub type IconId = String;

/// Name of a parameter declared by an icon.
///
/// DIP §4.4 — Parameter definitions; §6.1 — Binding attributes.
pub type ParameterName = String;

/// Complete or partial set of parameter values, keyed by parameter name.
///
/// The renderer applies partial updates to a copy of the current complete
/// state and commits the candidate atomically after validation.
///
/// DIP §7.2 — Setting values.
pub type ParameterValues = BTreeMap<ParameterName, ParameterValue>;

/// A collection-level DIP manifest.
///
/// `icons` is keyed by the icon ID. Optional metadata is represented as
/// `Option` and omitted when serializing if it is absent.
///
/// DIP §4.1 — Top-level structure; §4.5 — Complete example manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// MUST be `DIP`.
    pub protocol: String,

    /// DIP specification version, currently `1.0`.
    pub protocol_version: String,

    /// Human-readable collection name.
    pub name: String,

    /// Optional collection release version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,

    /// Collection author metadata; the author's name is required.
    pub author: AuthorMetadata,

    /// Short collection description.
    pub description: String,

    /// Icon definitions, indexed by their stable icon IDs.
    pub icons: BTreeMap<IconId, IconDefinition>,

    /// Optional SPDX/license or human-readable license metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,

    /// Optional collection homepage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,

    /// Optional source repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// Author metadata attached to a collection manifest.
///
/// DIP §4.1 — Top-level structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthorMetadata {
    /// Required human-readable author name.
    pub name: String,

    /// Optional contact email address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,

    /// Optional author or organization URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Whether an icon is static or parameterized.
///
/// Static icons have an empty `parameters` object. Dynamic icons declare at
/// least one parameter and contain at least one valid DIP SVG binding.
///
/// DIP §4.2 — Icon definition; §4.3 — Static and dynamic icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IconType {
    Static,
    Dynamic,
}

/// One icon entry in a collection manifest.
///
/// The `file` field is authoritative; consumers MUST NOT derive a filename
/// from the icon ID. `parameters` is required for both static and dynamic
/// icons (and MUST be empty for a static icon).
///
/// DIP §3.1 — Asset paths; §4.2 — Icon definition; §4.3 — Static and dynamic icons.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IconDefinition {
    /// Relative path to this icon's SVG asset.
    pub file: String,

    /// Static or dynamic icon classification (`type` in JSON).
    #[serde(rename = "type")]
    pub icon_type: IconType,

    /// Optional Freedesktop-style context, such as `devices` or `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,

    /// Optional exact Freedesktop names with genuine semantic equivalence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freedesktop_names: Option<Vec<String>>,

    /// Parameter definitions. MUST be empty for static icons and non-empty
    /// for dynamic icons.
    pub parameters: BTreeMap<ParameterName, ParameterDefinition>,
}

impl IconDefinition {
    /// Builds the initial complete parameter state from manifest defaults.
    ///
    /// A static icon naturally produces an empty map because its parameter
    /// object is required to be empty.
    ///
    /// DIP §4.3 — Static and dynamic icons; §7.1 — Preparation.
    pub fn default_parameters(&self) -> ParameterValues {
        self.parameters
            .iter()
            .map(|(name, definition)| (name.clone(), definition.default_value()))
            .collect()
    }
}

/// The declared type of a parameter.
///
/// This enum is a convenient Rust representation of the five parameter types
/// defined by DIP. It is not an additional manifest field; the actual type is
/// encoded by the `type` discriminator in each parameter definition.
///
/// DIP §4.4 — Parameter definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterType {
    Number,
    Boolean,
    String,
    Color,
    Enum,
}

/// A parameter declaration from an icon's `parameters` object.
///
/// This is an internally tagged enum: its JSON `type` property selects the
/// corresponding variant. Each variant carries exactly the fields applicable
/// to that DIP parameter type.
///
/// DIP §4.4 — Parameter definitions; §8 — Standard system icon interfaces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParameterDefinition {
    /// Finite numeric value with an inclusive declared range.
    Number {
        min: f64,
        max: f64,
        default: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },

    /// JSON boolean parameter.
    Boolean {
        default: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },

    /// Unicode string parameter. `max_length` is required by DIP 1.0.
    String {
        max_length: usize,
        default: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_bytes: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },

    /// Color encoded as `#RRGGBB` or `#RRGGBBAA`.
    Color {
        default: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },

    /// String selected from a declared, non-empty set of unique values.
    Enum {
        values: Vec<String>,
        default: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl ParameterDefinition {
    /// Returns the protocol type represented by this definition.
    ///
    /// DIP §4.4 — Parameter definitions.
    pub fn parameter_type(&self) -> ParameterType {
        match self {
            Self::Number { .. } => ParameterType::Number,
            Self::Boolean { .. } => ParameterType::Boolean,
            Self::String { .. } => ParameterType::String,
            Self::Color { .. } => ParameterType::Color,
            Self::Enum { .. } => ParameterType::Enum,
        }
    }

    /// Returns this parameter's declared default as a runtime value.
    ///
    /// DIP §4.3 — Dynamic icons; §4.4 — Parameter definitions; §7.1 — Preparation.
    pub fn default_value(&self) -> ParameterValue {
        match self {
            Self::Number { default, .. } => ParameterValue::Number(*default),
            Self::Boolean { default, .. } => ParameterValue::Boolean(*default),
            Self::String { default, .. }
            | Self::Color { default, .. }
            | Self::Enum { default, .. } => ParameterValue::String(default.clone()),
        }
    }
}

/// A JSON-like runtime parameter value.
///
/// DIP values are primitive JSON values. Strings are interpreted according to
/// the corresponding `ParameterDefinition` (ordinary string, color, or enum);
/// this enum intentionally does not attempt to distinguish those three cases
/// without the definition.
///
/// DIP §7.2 — Setting values; §4.4 — Parameter definitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
    Boolean(bool),
    Number(f64),
    String(String),
}

/// Supported targets of the `dip:target` SVG binding attribute.
///
/// This enum intentionally contains only DIP 1.0 targets. A target's accepted
/// parameter type is checked during icon preparation, as required by DIP.
///
/// DIP §6.1 — Binding attributes; §6.2 — Supported targets and parameter types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BindingTarget {
    Fill,
    Stroke,
    Text,
    Visibility,
    Opacity,
    FillOpacity,
    StrokeOpacity,
    StrokeWidth,
    StrokeDashoffset,
    X,
    Y,
    #[serde(rename = "cx")]
    Cx,
    #[serde(rename = "cy")]
    Cy,
    R,
    Rx,
    Ry,
    Width,
    Height,
    FontSize,
    Rotate,
    Scale,
    TranslateX,
    TranslateY,
}

impl BindingTarget {
    /// Whether this target accepts a parameter of the supplied DIP type.
    ///
    /// This is the type-compatibility table from DIP §6.2. The renderer still
    /// performs the complete binding validation during preparation.
    pub fn accepts_parameter_type(self, parameter_type: ParameterType) -> bool {
        match self {
            Self::Fill | Self::Stroke => parameter_type == ParameterType::Color,
            Self::Text => parameter_type == ParameterType::String,
            Self::Visibility => {
                matches!(parameter_type, ParameterType::Boolean | ParameterType::Enum)
            }
            Self::Opacity
            | Self::FillOpacity
            | Self::StrokeOpacity
            | Self::StrokeWidth
            | Self::StrokeDashoffset
            | Self::X
            | Self::Y
            | Self::Cx
            | Self::Cy
            | Self::R
            | Self::Rx
            | Self::Ry
            | Self::Width
            | Self::Height
            | Self::FontSize
            | Self::Rotate
            | Self::Scale
            | Self::TranslateX
            | Self::TranslateY => parameter_type == ParameterType::Number,
        }
    }

    /// Whether this target accepts `dip:output-min` and `dip:output-max`.
    ///
    /// DIP §6.1 — Binding attributes; §6.3 — Numeric mapping.
    pub fn supports_numeric_mapping(self) -> bool {
        !matches!(
            self,
            Self::Fill | Self::Stroke | Self::Text | Self::Visibility
        )
    }

    /// Whether this target accepts `dip:origin`.
    ///
    /// DIP §6.1 — Binding attributes; §6.4 — Transform behavior.
    pub fn supports_origin(self) -> bool {
        matches!(self, Self::Rotate | Self::Scale)
    }

    /// Whether this target accepts `dip:equals` and requires it to be present.
    ///
    /// DIP §6.1 — Binding attributes; §6.2 — Supported targets and parameter types.
    pub fn is_visibility(self) -> bool {
        matches!(self, Self::Visibility)
    }
}

/// Local-space origin parsed from the `dip:origin` attribute.
///
/// When omitted for `rotate` or `scale`, the effective origin is `(0, 0)`.
/// This type is meaningful only for those two binding targets.
///
/// DIP §6.1 — Binding attributes; §6.4 — Transform behavior.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Origin {
    pub x: f64,
    pub y: f64,
}

impl Default for Origin {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0 }
    }
}

/// A prepared representation of one DIP binding discovered in an SVG.
///
/// `parameter` is the value of `dip:bind`. `target` is the parsed
/// `dip:target`. `output_min` and `output_max` represent the corresponding
/// optional XML attributes and MUST either both be present or both be absent.
/// `origin` represents `dip:origin`; `equals` represents `dip:equals`.
///
/// This is a normalized Rust representation, not a JSON manifest structure.
/// The SVG parser is responsible for reading the namespaced XML attributes.
///
/// DIP §6.1 — Binding attributes; §6.2 — Supported targets and parameter types.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// Value of `dip:bind`: the name of a declared icon parameter.
    pub parameter: ParameterName,

    /// Value of `dip:target`: a supported DIP binding target.
    pub target: BindingTarget,

    /// Optional value of `dip:output-min` for numeric targets.
    pub output_min: Option<f64>,

    /// Optional value of `dip:output-max` for numeric targets.
    pub output_max: Option<f64>,

    /// Optional value of `dip:origin`, valid only for `rotate` and `scale`.
    pub origin: Option<Origin>,

    /// Optional value of `dip:equals`, required only for `visibility`.
    pub equals: Option<String>,
}

/// Standard DIP 1.0 icon identifiers.
///
/// This module exposes constants rather than a closed enum because the
/// protocol permits collections to define additional icon IDs.
///
/// DIP §8 — Standard system icon interfaces.
pub mod standard_icon_ids {
    #[allow(dead_code)]
    pub const BATTERY: &str = "battery";
    #[allow(dead_code)]
    pub const VOLUME: &str = "volume";
    #[allow(dead_code)]
    pub const WIFI: &str = "wifi";
    #[allow(dead_code)]
    pub const CLOCK: &str = "clock";
    #[allow(dead_code)]
    pub const BRIGHTNESS: &str = "brightness";
    #[allow(dead_code)]
    pub const KEYBOARD_LAYOUT: &str = "keyboard-layout";
    #[allow(dead_code)]
    pub const AIRPLANE_MODE: &str = "airplane-mode";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_defaults_to_the_local_origin() {
        assert_eq!(Origin::default(), Origin { x: 0.0, y: 0.0 });
    }

    #[test]
    fn parameter_definitions_report_their_type_and_default() {
        assert_eq!(
            ParameterDefinition::Number {
                min: 0.0,
                max: 1.0,
                default: 0.5,
                unit: None,
                description: None,
            }
            .parameter_type(),
            ParameterType::Number
        );
        assert_eq!(
            ParameterDefinition::Boolean {
                default: true,
                description: None,
            }
            .default_value(),
            ParameterValue::Boolean(true)
        );
        assert_eq!(
            ParameterDefinition::String {
                max_length: 8,
                default: "EN".to_owned(),
                min_length: None,
                max_bytes: None,
                pattern: None,
                description: None,
            }
            .default_value(),
            ParameterValue::String("EN".to_owned())
        );
        assert_eq!(
            ParameterDefinition::Color {
                default: "#E9E8DF".to_owned(),
                description: None,
            }
            .parameter_type(),
            ParameterType::Color
        );
        assert_eq!(
            ParameterDefinition::Enum {
                values: vec!["a".to_owned()],
                default: "a".to_owned(),
                description: None,
            }
            .parameter_type(),
            ParameterType::Enum
        );
    }

    #[test]
    fn binding_target_tables_match_the_protocol() {
        for target in [
            BindingTarget::Fill,
            BindingTarget::Stroke,
            BindingTarget::Text,
            BindingTarget::Visibility,
            BindingTarget::Opacity,
            BindingTarget::FillOpacity,
            BindingTarget::StrokeOpacity,
            BindingTarget::StrokeWidth,
            BindingTarget::StrokeDashoffset,
            BindingTarget::X,
            BindingTarget::Y,
            BindingTarget::Cx,
            BindingTarget::Cy,
            BindingTarget::R,
            BindingTarget::Rx,
            BindingTarget::Ry,
            BindingTarget::Width,
            BindingTarget::Height,
            BindingTarget::FontSize,
            BindingTarget::Rotate,
            BindingTarget::Scale,
            BindingTarget::TranslateX,
            BindingTarget::TranslateY,
        ] {
            match target {
                BindingTarget::Fill | BindingTarget::Stroke => {
                    assert!(target.accepts_parameter_type(ParameterType::Color));
                    assert!(!target.accepts_parameter_type(ParameterType::Number));
                }
                BindingTarget::Text => {
                    assert!(target.accepts_parameter_type(ParameterType::String));
                    assert!(!target.accepts_parameter_type(ParameterType::Number));
                }
                BindingTarget::Visibility => {
                    assert!(target.accepts_parameter_type(ParameterType::Boolean));
                    assert!(target.accepts_parameter_type(ParameterType::Enum));
                    assert!(!target.accepts_parameter_type(ParameterType::String));
                }
                _ => {
                    assert!(target.accepts_parameter_type(ParameterType::Number));
                    assert!(!target.accepts_parameter_type(ParameterType::Color));
                }
            }
        }

        assert!(BindingTarget::Rotate.supports_origin());
        assert!(BindingTarget::Scale.supports_origin());
        assert!(!BindingTarget::TranslateX.supports_origin());
        assert!(BindingTarget::Visibility.is_visibility());
        assert!(!BindingTarget::Opacity.is_visibility());
        assert!(!BindingTarget::Fill.supports_numeric_mapping());
        assert!(BindingTarget::Opacity.supports_numeric_mapping());
    }

    #[test]
    fn icon_definitions_build_default_parameter_state() {
        let mut parameters = BTreeMap::new();
        parameters.insert(
            "level".to_owned(),
            ParameterDefinition::Number {
                min: 0.0,
                max: 100.0,
                default: 42.0,
                unit: None,
                description: None,
            },
        );
        let definition = IconDefinition {
            file: "a.svg".to_owned(),
            icon_type: IconType::Dynamic,
            context: None,
            freedesktop_names: None,
            parameters,
        };
        assert_eq!(
            definition.default_parameters().get("level"),
            Some(&ParameterValue::Number(42.0))
        );
    }
}
