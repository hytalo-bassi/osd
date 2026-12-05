//! Template state backend: rewrite a prepared DIP SVG for one parameter state.
//!
//! The backend applies the resolved binding table to a *copy* of the prepared
//! source using surgical text edits, so unbound artwork, comments, namespace
//! declarations, and formatting are preserved. It never mutates the prepared
//! icon.
//!
//! ## DIP §7.4 trade-off
//!
//! `usvg::Tree` is immutable and exposes no supported DOM mutation API. The
//! generated SVG therefore has to be parsed by `usvg` again for each distinct
//! parameter state that is not already covered by the raster cache. This does
//! not strictly satisfy DIP §7.4's "normal value updates MUST NOT re-parse
//! SVG XML" requirement. Preparation still happens once, bindings are
//! discovered once, and repeated states are served from the bounded raster
//! cache, but a cache miss for a new state reparses the generated document.
//! This is an explicit Phase 1 backend limitation, not an accidental omission.

use std::fmt;

use resvg::usvg::roxmltree::{self, Node};

use super::prepare::PreparedDipIcon;
use super::protocol::{
    Binding, BindingTarget, ParameterDefinition, ParameterValue, ParameterValues, DIP_NAMESPACE,
};
use super::validate::is_valid_color;

/// Failure to generate SVG for a parameter state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    message: String,
}

impl TemplateError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Human-readable reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TemplateError {}

/// Generate SVG source for `values` from an immutable prepared icon.
///
/// `values` must be the complete parameter state (defaults plus any patch).
/// The prepared icon is never modified.
pub fn generate_svg(
    prepared: &PreparedDipIcon,
    values: &ParameterValues,
) -> Result<String, TemplateError> {
    for name in prepared.definitions().keys() {
        if !values.contains_key(name) {
            return Err(TemplateError::new(format!(
                "parameter state is missing '{name}'"
            )));
        }
    }
    for name in values.keys() {
        if !prepared.definitions().contains_key(name) {
            return Err(TemplateError::new(format!(
                "parameter state contains unknown parameter '{name}'"
            )));
        }
    }

    let source = prepared.source_svg();
    let document = roxmltree::Document::parse(source)
        .map_err(|error| TemplateError::new(format!("cannot parse prepared DIP SVG: {error}")))?;

    let mut edits = Vec::new();
    for prepared_binding in prepared.bindings() {
        let node = element_at(&document, prepared_binding.element.indices()).ok_or_else(|| {
            TemplateError::new(format!(
                "prepared binding element {:?} is missing from the SVG",
                prepared_binding.element.indices()
            ))
        })?;
        let binding = &prepared_binding.binding;
        let definition = prepared
            .definitions()
            .get(&binding.parameter)
            .ok_or_else(|| {
                TemplateError::new(format!(
                    "binding references undeclared parameter '{}'",
                    binding.parameter
                ))
            })?;
        // The completeness check above guarantees every declared parameter has
        // a value, and prepared bindings are validated to reference declarations.
        let value = values
            .get(&binding.parameter)
            .expect("complete parameter state contains every declared parameter");

        edits.push(binding_edit(source, node, binding, definition, value)?);

        // DIP attributes are instructions, not SVG presentation properties.
        // Remove them from the generated document.
        for attribute in node.attributes() {
            if attribute.namespace() == Some(DIP_NAMESPACE) {
                let range = attribute.range();
                edits.push(Edit {
                    start: range.start,
                    end: range.end,
                    replacement: String::new(),
                });
            }
        }
    }

    apply_edits(source, edits)
}

fn element_at<'a, 'input>(
    document: &'a roxmltree::Document<'input>,
    indices: &[usize],
) -> Option<Node<'a, 'input>> {
    let mut node = document.root_element();
    for &index in indices {
        node = node
            .children()
            .filter(|child| child.is_element())
            .nth(index)?;
    }
    Some(node)
}

fn binding_edit(
    source: &str,
    node: Node<'_, '_>,
    binding: &Binding,
    definition: &ParameterDefinition,
    value: &ParameterValue,
) -> Result<Edit, TemplateError> {
    match binding.target {
        BindingTarget::Fill => attribute_edit(source, node, "fill", color_value(value)?),
        BindingTarget::Stroke => attribute_edit(source, node, "stroke", color_value(value)?),
        BindingTarget::Text => text_edit(source, node, text_value(value)?),
        BindingTarget::Visibility => visibility_edit(source, node, binding, value),
        BindingTarget::Rotate
        | BindingTarget::Scale
        | BindingTarget::TranslateX
        | BindingTarget::TranslateY => transform_edit(source, node, binding, definition, value),
        target => {
            // Every remaining target is a numeric attribute; the match above
            // handles all non-numeric variants.
            let attribute = numeric_attribute(target)
                .expect("all remaining binding targets are numeric attributes");
            let number = effective_number(binding, definition, value)?;
            attribute_edit(source, node, attribute, format_number(number)?)
        }
    }
}

fn numeric_attribute(target: BindingTarget) -> Option<&'static str> {
    match target {
        BindingTarget::Opacity => Some("opacity"),
        BindingTarget::FillOpacity => Some("fill-opacity"),
        BindingTarget::StrokeOpacity => Some("stroke-opacity"),
        BindingTarget::StrokeWidth => Some("stroke-width"),
        BindingTarget::StrokeDashoffset => Some("stroke-dashoffset"),
        BindingTarget::X => Some("x"),
        BindingTarget::Y => Some("y"),
        BindingTarget::Cx => Some("cx"),
        BindingTarget::Cy => Some("cy"),
        BindingTarget::R => Some("r"),
        BindingTarget::Rx => Some("rx"),
        BindingTarget::Ry => Some("ry"),
        BindingTarget::Width => Some("width"),
        BindingTarget::Height => Some("height"),
        BindingTarget::FontSize => Some("font-size"),
        _ => None,
    }
}

fn color_value(value: &ParameterValue) -> Result<String, TemplateError> {
    match value {
        ParameterValue::String(value) if is_valid_color(value) => Ok(value.clone()),
        ParameterValue::String(_) => Err(TemplateError::new("invalid DIP color value")),
        _ => Err(TemplateError::new("color binding requires a string value")),
    }
}

fn text_value(value: &ParameterValue) -> Result<String, TemplateError> {
    match value {
        ParameterValue::String(value) => Ok(value.clone()),
        _ => Err(TemplateError::new("text binding requires a string value")),
    }
}

fn visibility_edit(
    source: &str,
    node: Node<'_, '_>,
    binding: &Binding,
    value: &ParameterValue,
) -> Result<Edit, TemplateError> {
    let equals = binding
        .equals
        .as_deref()
        .ok_or_else(|| TemplateError::new("visibility binding is missing dip:equals"))?;
    let visible = match value {
        ParameterValue::Boolean(value) => {
            if *value {
                equals == "true"
            } else {
                equals == "false"
            }
        }
        ParameterValue::String(value) => value == equals,
        ParameterValue::Number(_) => {
            return Err(TemplateError::new(
                "visibility binding requires a boolean or enum value",
            ));
        }
    };
    let display = if visible { "inline" } else { "none" };
    attribute_edit(source, node, "display", display.to_owned())
}

fn transform_edit(
    source: &str,
    node: Node<'_, '_>,
    binding: &Binding,
    definition: &ParameterDefinition,
    value: &ParameterValue,
) -> Result<Edit, TemplateError> {
    let number = effective_number(binding, definition, value)?;
    let transform = match binding.target {
        BindingTarget::Rotate => rotate_transform(number, binding.origin),
        BindingTarget::Scale => {
            if number <= 0.0 {
                return Err(TemplateError::new(
                    "effective scale value MUST be greater than zero",
                ));
            }
            scale_transform(number, binding.origin)
        }
        BindingTarget::TranslateX => format!("translate({} 0)", format_number(number)?),
        BindingTarget::TranslateY => format!("translate(0 {})", format_number(number)?),
        _ => {
            return Err(TemplateError::new(
                "transform helper called for a non-transform target",
            ));
        }
    };

    let composed = match node.attribute("transform") {
        Some(original) if !original.trim().is_empty() => format!("{original} {transform}"),
        _ => transform,
    };
    attribute_edit(source, node, "transform", composed)
}

fn rotate_transform(angle: f64, origin: Option<super::protocol::Origin>) -> String {
    let angle = format_finite(angle);
    match origin {
        Some(origin) if origin.x != 0.0 || origin.y != 0.0 => {
            let x = format_finite(origin.x);
            let y = format_finite(origin.y);
            let nx = format_finite(-origin.x);
            let ny = format_finite(-origin.y);
            format!("translate({x} {y}) rotate({angle}) translate({nx} {ny})")
        }
        _ => format!("rotate({angle})"),
    }
}

fn scale_transform(factor: f64, origin: Option<super::protocol::Origin>) -> String {
    let factor = format_finite(factor);
    match origin {
        Some(origin) if origin.x != 0.0 || origin.y != 0.0 => {
            let x = format_finite(origin.x);
            let y = format_finite(origin.y);
            let nx = format_finite(-origin.x);
            let ny = format_finite(-origin.y);
            format!("translate({x} {y}) scale({factor}) translate({nx} {ny})")
        }
        _ => format!("scale({factor})"),
    }
}

/// Format a value already validated as finite by protocol/preparation checks.
fn format_finite(value: f64) -> String {
    debug_assert!(
        value.is_finite(),
        "transform values are validated before formatting"
    );
    if value == 0.0 {
        "0".to_owned()
    } else {
        format!("{value}")
    }
}

fn effective_number(
    binding: &Binding,
    definition: &ParameterDefinition,
    value: &ParameterValue,
) -> Result<f64, TemplateError> {
    let (min, max) = match definition {
        ParameterDefinition::Number { min, max, .. } => (*min, *max),
        _ => {
            return Err(TemplateError::new(
                "numeric binding references a non-numeric parameter",
            ));
        }
    };
    let input = match value {
        ParameterValue::Number(value) => *value,
        _ => return Err(TemplateError::new("numeric binding requires a number")),
    };

    let effective = match (binding.output_min, binding.output_max) {
        (Some(output_min), Some(output_max)) => {
            if max <= min {
                return Err(TemplateError::new(
                    "numeric parameter range has no positive width",
                ));
            }
            let normalized = (input - min) / (max - min);
            output_min + normalized * (output_max - output_min)
        }
        (None, None) => input,
        _ => {
            return Err(TemplateError::new(
                "numeric binding has only one output bound",
            ));
        }
    };

    if !effective.is_finite() {
        return Err(TemplateError::new("effective numeric value is not finite"));
    }
    Ok(effective)
}

fn format_number(value: f64) -> Result<String, TemplateError> {
    if !value.is_finite() {
        return Err(TemplateError::new("numeric value is not finite"));
    }
    if value == 0.0 {
        Ok("0".to_owned())
    } else {
        Ok(format!("{value}"))
    }
}

fn attribute_edit(
    source: &str,
    node: Node<'_, '_>,
    name: &str,
    value: String,
) -> Result<Edit, TemplateError> {
    let escaped = escape_attribute(&value);
    if let Some(attribute) = node
        .attributes()
        .find(|attribute| attribute.namespace().is_none() && attribute.name() == name)
    {
        let range = attribute.range_value();
        return Ok(Edit {
            start: range.start,
            end: range.end,
            replacement: escaped,
        });
    }

    let tag_end = start_tag_end(source, node.range().start)
        .ok_or_else(|| TemplateError::new("cannot locate SVG start tag"))?;
    let insert_at = if source.as_bytes().get(tag_end.wrapping_sub(1)) == Some(&b'/') {
        tag_end - 1
    } else {
        tag_end
    };
    Ok(Edit {
        start: insert_at,
        end: insert_at,
        replacement: format!(" {name}=\"{escaped}\""),
    })
}

fn text_edit(source: &str, node: Node<'_, '_>, value: String) -> Result<Edit, TemplateError> {
    let escaped = escape_text(&value);
    let tag_end = match start_tag_end(source, node.range().start) {
        Some(tag_end) => tag_end,
        None => return Err(TemplateError::new("cannot locate SVG start tag")),
    };

    if source.as_bytes().get(tag_end.wrapping_sub(1)) == Some(&b'/') {
        let name = match raw_qname(source, node.range().start) {
            Some(name) => name,
            None => return Err(TemplateError::new("cannot locate SVG element name")),
        };
        return Ok(Edit {
            start: tag_end - 1,
            end: tag_end + 1,
            replacement: format!(">{escaped}</{name}>"),
        });
    }

    let close = match end_tag_start(source, node) {
        Some(close) => close,
        None => return Err(TemplateError::new("cannot locate SVG end tag")),
    };
    Ok(Edit {
        start: tag_end + 1,
        end: close,
        replacement: escaped,
    })
}

fn start_tag_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut index = start;
    let mut quote = None;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(expected) => {
                if byte == expected {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(index),
                _ => {}
            },
        }
        index += 1;
    }
    None
}

fn raw_qname(source: &str, start: usize) -> Option<&str> {
    let rest = source.get(start + 1..)?;
    let end = rest.find(|character: char| {
        matches!(
            character,
            '/' | '>' | ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'
        )
    })?;
    Some(&rest[..end])
}

fn end_tag_start(source: &str, node: Node<'_, '_>) -> Option<usize> {
    // `node` is a non-self-closing element in a well-formed document, so its
    // range ends with its own closing tag.
    source[..node.range().end].rfind("</")
}

fn escape_text(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn escape_attribute(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn apply_edits(source: &str, mut edits: Vec<Edit>) -> Result<String, TemplateError> {
    edits.sort_by_key(|edit| (edit.start, edit.end));

    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    for edit in edits {
        if edit.start < cursor || edit.end < edit.start || edit.end > source.len() {
            return Err(TemplateError::new(
                "template edits overlap or reference invalid offsets",
            ));
        }
        output.push_str(&source[cursor..edit.start]);
        output.push_str(&edit.replacement);
        cursor = edit.end;
    }
    output.push_str(&source[cursor..]);
    Ok(output)
}

struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

#[cfg(test)]
mod tests {
    use super::super::prepare::prepare_dip_svg;
    use super::super::protocol::ParameterDefinition;
    use super::super::test_util::{
        boolean, color, dynamic_definition, enumeration, number, static_definition,
    };
    use super::*;
    use std::path::Path;

    fn prepare_with(body: &str, parameters: Vec<(&str, ParameterDefinition)>) -> PreparedDipIcon {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 64 64">{body}</svg>"##
        );
        let definition = dynamic_definition("icon.svg", parameters);
        prepare_dip_svg(svg.as_bytes(), Path::new("icon.svg"), "icon", &definition)
            .expect("fixture should prepare")
    }

    fn state(icon: &PreparedDipIcon, pairs: &[(&str, ParameterValue)]) -> ParameterValues {
        let mut values = icon.values().clone();
        for (name, value) in pairs {
            values.insert((*name).to_owned(), value.clone());
        }
        values
    }

    fn generate(icon: &PreparedDipIcon, pairs: &[(&str, ParameterValue)]) -> String {
        generate_svg(icon, &state(icon, pairs)).expect("generation should succeed")
    }

    fn parse(source: &str) -> roxmltree::Document<'_> {
        roxmltree::Document::parse(source).expect("generated SVG must parse")
    }

    fn by_id<'a>(document: &'a roxmltree::Document<'a>, id: &str) -> Node<'a, 'a> {
        document
            .descendants()
            .find(|node| node.is_element() && node.attribute("id") == Some(id))
            .unwrap_or_else(|| panic!("missing element id {id:?}"))
    }

    fn attr(source: &str, id: &str, name: &str) -> String {
        let document = parse(source);
        by_id(&document, id)
            .attribute(name)
            .unwrap_or_else(|| panic!("missing attribute {name:?} on {id:?}"))
            .to_owned()
    }

    fn text(source: &str, id: &str) -> Option<String> {
        let document = parse(source);
        by_id(&document, id).text().map(str::to_owned)
    }

    #[test]
    fn static_templates_generate_the_original_artwork() {
        let definition = static_definition("icon.svg");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect id="r" width="10" height="10" fill="#112233"/></svg>"##;
        let icon = prepare_dip_svg(svg.as_bytes(), Path::new("icon.svg"), "icon", &definition)
            .expect("static fixture");
        let generated = generate_svg(&icon, &icon.values()).expect("generate");
        assert_eq!(attr(&generated, "r", "fill"), "#112233");
        assert!(!generated.contains("dip:bind"));
    }

    #[test]
    fn fill_and_stroke_colors_are_substituted() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" fill="#000000" dip:bind="color" dip:target="fill"/>
               <rect id="stroke" width="1" height="1" stroke="#000000" dip:bind="color" dip:target="stroke"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let generated = generate(
            &icon,
            &[("color", ParameterValue::String("#112233".into()))],
        );
        assert_eq!(attr(&generated, "fill", "fill"), "#112233");
        assert_eq!(attr(&generated, "stroke", "stroke"), "#112233");
        assert!(!generated.contains("dip:bind"));
        assert!(!generated.contains("dip:target"));
    }

    #[test]
    fn missing_target_attributes_are_inserted() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let generated = generate(&icon, &[]);
        assert_eq!(attr(&generated, "fill", "fill"), "#E9E8DF");
    }

    #[test]
    fn text_is_replaced_and_xml_escaped() {
        let icon = prepare_with(
            r##"<text id="t" dip:bind="label" dip:target="text">default</text>"##,
            vec![(
                "label",
                ParameterDefinition::String {
                    max_length: 64,
                    default: "default".into(),
                    min_length: None,
                    max_bytes: None,
                    pattern: None,
                    description: None,
                },
            )],
        );
        let value = r#"A & <B> "C" 'D'"#;
        let generated = generate(&icon, &[("label", ParameterValue::String(value.into()))]);
        assert_eq!(text(&generated, "t").as_deref(), Some(value));
        assert!(!generated.contains("<B>"));
        assert!(generated.contains("&amp;"));
        assert!(generated.contains("&lt;B&gt;"));
    }

    #[test]
    fn text_preserves_unicode_and_empty_strings() {
        let icon = prepare_with(
            r##"<text id="t" dip:bind="label" dip:target="text">default</text>"##,
            vec![(
                "label",
                ParameterDefinition::String {
                    max_length: 64,
                    default: "default".into(),
                    min_length: None,
                    max_bytes: None,
                    pattern: None,
                    description: None,
                },
            )],
        );
        let unicode = generate(
            &icon,
            &[("label", ParameterValue::String("あ かな 한".into()))],
        );
        assert_eq!(text(&unicode, "t").as_deref(), Some("あ かな 한"));

        let empty = generate(&icon, &[("label", ParameterValue::String(String::new()))]);
        assert_eq!(text(&empty, "t").as_deref().unwrap_or(""), "");
    }

    #[test]
    fn text_targets_convert_self_closing_elements() {
        let icon = prepare_with(
            r##"<text id="t" dip:bind="label" dip:target="text"/>"##,
            vec![(
                "label",
                ParameterDefinition::String {
                    max_length: 64,
                    default: "default".into(),
                    min_length: None,
                    max_bytes: None,
                    pattern: None,
                    description: None,
                },
            )],
        );
        let generated = generate(&icon, &[("label", ParameterValue::String("hi".into()))]);
        assert_eq!(text(&generated, "t").as_deref(), Some("hi"));
    }

    #[test]
    fn text_cannot_inject_markup_or_external_urls() {
        let icon = prepare_with(
            r##"<text id="t" dip:bind="label" dip:target="text">default</text>"##,
            vec![(
                "label",
                ParameterDefinition::String {
                    max_length: 128,
                    default: "default".into(),
                    min_length: None,
                    max_bytes: None,
                    pattern: None,
                    description: None,
                },
            )],
        );
        let generated = generate(
            &icon,
            &[(
                "label",
                ParameterValue::String("<script>url(http://evil)</script>".into()),
            )],
        );
        let document = parse(&generated);
        assert!(document
            .descendants()
            .all(|node| node.tag_name().name() != "script"));
        assert_eq!(
            text(&generated, "t").as_deref(),
            Some("<script>url(http://evil)</script>")
        );
    }

    #[test]
    fn visibility_uses_display_for_booleans_and_enums() {
        let icon = prepare_with(
            r##"<g id="yes" dip:bind="flag" dip:target="visibility" dip:equals="true"><rect width="1" height="1"/></g>
               <g id="no" dip:bind="flag" dip:target="visibility" dip:equals="false"><rect width="1" height="1"/></g>
               <g id="connected" dip:bind="state" dip:target="visibility" dip:equals="connected"><rect width="1" height="1"/></g>"##,
            vec![
                ("flag", boolean(true)),
                (
                    "state",
                    enumeration(&["connected", "disconnected"], "disconnected"),
                ),
            ],
        );

        let generated = generate(&icon, &[("flag", ParameterValue::Boolean(false))]);
        assert_eq!(attr(&generated, "yes", "display"), "none");
        assert_eq!(attr(&generated, "no", "display"), "inline");
        assert_eq!(attr(&generated, "connected", "display"), "none");

        let generated = generate(
            &icon,
            &[
                ("flag", ParameterValue::Boolean(true)),
                ("state", ParameterValue::String("connected".into())),
            ],
        );
        assert_eq!(attr(&generated, "yes", "display"), "inline");
        assert_eq!(attr(&generated, "no", "display"), "none");
        assert_eq!(attr(&generated, "connected", "display"), "inline");
    }

    #[test]
    fn numeric_mapping_is_linear_and_validated() {
        let icon = prepare_with(
            r##"<rect id="o" width="1" height="1" dip:bind="level" dip:target="opacity" dip:output-min="0" dip:output-max="1"/>"##,
            vec![("level", number(0.0, 100.0, 0.0))],
        );
        for (input, expected) in [(0.0, "0"), (50.0, "0.5"), (100.0, "1")] {
            let generated = generate(&icon, &[("level", ParameterValue::Number(input))]);
            assert_eq!(attr(&generated, "o", "opacity"), expected, "{input}");
        }
    }

    #[test]
    fn every_numeric_attribute_target_is_applied() {
        let targets = [
            ("opacity", "opacity"),
            ("fill-opacity", "fill-opacity"),
            ("stroke-opacity", "stroke-opacity"),
            ("stroke-width", "stroke-width"),
            ("stroke-dashoffset", "stroke-dashoffset"),
            ("x", "x"),
            ("y", "y"),
            ("cx", "cx"),
            ("cy", "cy"),
            ("r", "r"),
            ("rx", "rx"),
            ("ry", "ry"),
            ("width", "width"),
            ("height", "height"),
            ("font-size", "font-size"),
        ];
        let body = targets
            .iter()
            .map(|(id, target)| {
                format!(
                    r##"<rect id="{id}" width="1" height="1" dip:bind="n" dip:target="{target}"/>"##
                )
            })
            .collect::<String>();
        let icon = prepare_with(&body, vec![("n", number(0.0, 1.0, 0.5))]);
        let generated = generate(&icon, &[("n", ParameterValue::Number(0.5))]);
        for (id, target) in targets {
            assert_eq!(attr(&generated, id, target), "0.5", "{target}");
        }
    }

    #[test]
    fn transforms_compose_with_original_transforms() {
        let icon = prepare_with(
            r##"<g id="rotate" dip:bind="angle" dip:target="rotate" dip:origin="5 5"><rect width="1" height="1"/></g>
               <g id="plain" dip:bind="angle" dip:target="rotate"><rect width="1" height="1"/></g>
               <g id="scale" dip:bind="factor" dip:target="scale" dip:origin="2 3"><rect width="1" height="1"/></g>
               <g id="plain-scale" dip:bind="factor" dip:target="scale"><rect width="1" height="1"/></g>
               <g id="zero-rotate" dip:bind="angle" dip:target="rotate" dip:origin="0 0"><rect width="1" height="1"/></g>
               <g id="zero-scale" dip:bind="factor" dip:target="scale" dip:origin="0 0"><rect width="1" height="1"/></g>
               <g id="y-rotate" dip:bind="angle" dip:target="rotate" dip:origin="0 5"><rect width="1" height="1"/></g>
               <g id="y-scale" dip:bind="factor" dip:target="scale" dip:origin="0 5"><rect width="1" height="1"/></g>
               <g id="empty-transform" transform="" dip:bind="angle" dip:target="rotate"><rect width="1" height="1"/></g>
               <g id="tx" dip:bind="tx" dip:target="translate-x"><rect width="1" height="1"/></g>
               <g id="ty" dip:bind="ty" dip:target="translate-y"><rect width="1" height="1"/></g>
               <g id="existing" transform="rotate(10)" dip:bind="angle" dip:target="rotate"><rect width="1" height="1"/></g>"##,
            vec![
                ("angle", number(-360.0, 360.0, 0.0)),
                ("factor", number(0.1, 4.0, 1.0)),
                ("tx", number(-100.0, 100.0, 0.0)),
                ("ty", number(-100.0, 100.0, 0.0)),
            ],
        );
        let generated = generate(
            &icon,
            &[
                ("angle", ParameterValue::Number(90.0)),
                ("factor", ParameterValue::Number(1.5)),
                ("tx", ParameterValue::Number(3.0)),
                ("ty", ParameterValue::Number(4.0)),
            ],
        );
        assert_eq!(
            attr(&generated, "rotate", "transform"),
            "translate(5 5) rotate(90) translate(-5 -5)"
        );
        assert_eq!(attr(&generated, "plain", "transform"), "rotate(90)");
        assert_eq!(
            attr(&generated, "scale", "transform"),
            "translate(2 3) scale(1.5) translate(-2 -3)"
        );
        assert_eq!(attr(&generated, "plain-scale", "transform"), "scale(1.5)");
        assert_eq!(attr(&generated, "zero-rotate", "transform"), "rotate(90)");
        assert_eq!(attr(&generated, "zero-scale", "transform"), "scale(1.5)");
        assert_eq!(
            attr(&generated, "y-rotate", "transform"),
            "translate(0 5) rotate(90) translate(0 -5)"
        );
        assert_eq!(
            attr(&generated, "y-scale", "transform"),
            "translate(0 5) scale(1.5) translate(0 -5)"
        );
        assert_eq!(
            attr(&generated, "empty-transform", "transform"),
            "rotate(90)"
        );
        assert_eq!(attr(&generated, "tx", "transform"), "translate(3 0)");
        assert_eq!(attr(&generated, "ty", "transform"), "translate(0 4)");
        assert_eq!(
            attr(&generated, "existing", "transform"),
            "rotate(10) rotate(90)"
        );
    }

    #[test]
    fn multiple_bindings_and_defaults_are_applied() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>
               <g id="vis" dip:bind="flag" dip:target="visibility" dip:equals="true"><rect width="1" height="1"/></g>"##,
            vec![("color", color("#E9E8DF")), ("flag", boolean(true))],
        );
        let generated = generate(&icon, &[]);
        assert_eq!(attr(&generated, "fill", "fill"), "#E9E8DF");
        assert_eq!(attr(&generated, "vis", "display"), "inline");
    }

    #[test]
    fn unbound_artwork_comments_and_namespaces_are_preserved() {
        let icon = prepare_with(
            r##"<defs><rect id="shape" width="1" height="1"/></defs>
               <!-- keep this comment -->
               <use id="use" xlink:href="#shape" xmlns:xlink="http://www.w3.org/1999/xlink"/>
               <text id="plain" xml:space="preserve">hello</text>
               <rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let generated = generate(&icon, &[]);
        assert!(generated.contains("keep this comment"));
        assert_eq!(text(&generated, "plain").as_deref(), Some("hello"));
        let document = parse(&generated);
        assert_eq!(
            by_id(&document, "use").attribute(("http://www.w3.org/1999/xlink", "href")),
            Some("#shape")
        );
        assert_eq!(
            by_id(&document, "plain").attribute(("http://www.w3.org/XML/1998/namespace", "space")),
            Some("preserve")
        );
    }

    #[test]
    fn generation_is_deterministic_and_leaves_the_template_untouched() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let before = icon.values().clone();
        let first = generate(
            &icon,
            &[("color", ParameterValue::String("#112233".into()))],
        );
        let second = generate(
            &icon,
            &[("color", ParameterValue::String("#112233".into()))],
        );
        assert_eq!(first, second);
        assert_eq!(icon.values(), &before);
    }

    #[test]
    fn numeric_formatting_is_stable() {
        let icon = prepare_with(
            r##"<rect id="n" width="1" height="1" dip:bind="n" dip:target="x"/>"##,
            vec![("n", number(-1000.0, 1000.0, 0.0))],
        );
        assert_eq!(
            attr(
                &generate(&icon, &[("n", ParameterValue::Number(0.5))]),
                "n",
                "x"
            ),
            "0.5"
        );
        assert_eq!(
            attr(
                &generate(&icon, &[("n", ParameterValue::Number(-0.0))]),
                "n",
                "x"
            ),
            "0"
        );
        assert_eq!(
            attr(
                &generate(&icon, &[("n", ParameterValue::Number(1e-7))]),
                "n",
                "x"
            ),
            "0.0000001"
        );
        assert_eq!(
            attr(
                &generate(&icon, &[("n", ParameterValue::Number(1000.0))]),
                "n",
                "x"
            ),
            "1000"
        );
    }

    #[test]
    fn generated_svg_is_valid_for_usvg() {
        let icon = prepare_with(
            r##"<rect id="fill" width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let generated = generate(&icon, &[]);
        let options = resvg::usvg::Options {
            resources_dir: None,
            ..Default::default()
        };
        resvg::usvg::Tree::from_str(&generated, &options).expect("usvg must accept generated SVG");
    }

    #[test]
    fn incomplete_extra_or_wrong_typed_states_are_rejected() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );

        let mut missing = icon.values().clone();
        missing.remove("color");
        assert!(generate_svg(&icon, &missing).is_err());

        let mut extra = icon.values().clone();
        extra.insert("extra".into(), ParameterValue::Number(1.0));
        assert!(generate_svg(&icon, &extra).is_err());

        let mut wrong = icon.values().clone();
        wrong.insert("color".into(), ParameterValue::Boolean(true));
        assert!(generate_svg(&icon, &wrong).is_err());
    }

    #[test]
    fn errors_have_actionable_messages() {
        let error = TemplateError::new("example failure");
        assert_eq!(error.to_string(), "example failure");
        assert_eq!(error.message(), "example failure");
    }

    #[test]
    fn values_must_match_declared_parameter_types() {
        let icon = prepare_with(
            r##"<rect id="o" width="1" height="1" dip:bind="n" dip:target="opacity"/>"##,
            vec![("n", number(0.0, 1.0, 0.5))],
        );
        let mut values = icon.values().clone();
        values.insert("n".into(), ParameterValue::String("0.5".into()));
        assert!(generate_svg(&icon, &values).is_err());
    }

    #[test]
    fn binding_parameter_names_are_used_for_lookup() {
        // Guard against accidentally indexing definitions by target or index.
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        let generated = generate(
            &icon,
            &[("color", ParameterValue::String("#AABBCC".into()))],
        );
        assert_eq!(attr(&generated, "fill", "fill"), "#AABBCC");
        assert_eq!(icon.bindings().len(), 1);
        assert_eq!(icon.bindings()[0].binding.parameter, "color");
        assert_eq!(icon.bindings()[0].binding.target, BindingTarget::Fill);
        let _: &Binding = &icon.bindings()[0].binding;
        let _: &ParameterDefinition = icon.definitions().get("color").unwrap();
        let _ = DIP_NAMESPACE;
    }

    fn binding(parameter: &str, target: BindingTarget) -> Binding {
        Binding {
            parameter: parameter.to_owned(),
            target,
            output_min: None,
            output_max: None,
            origin: None,
            equals: None,
        }
    }

    #[test]
    fn defensive_generation_errors_are_reported() {
        let icon = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );

        let mut broken_source = icon;
        broken_source.test_set_source("<svg");
        assert!(generate_svg(&broken_source, broken_source.values()).is_err());

        let mut missing_element = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        missing_element.test_push_binding(vec![99], binding("color", BindingTarget::Fill));
        assert!(generate_svg(&missing_element, missing_element.values()).is_err());

        let mut undeclared = prepare_with(
            r##"<rect id="fill" width="1" height="1" dip:bind="color" dip:target="fill"/>"##,
            vec![("color", color("#E9E8DF"))],
        );
        undeclared.test_push_binding(vec![0], binding("ghost", BindingTarget::Fill));
        assert!(generate_svg(&undeclared, undeclared.values()).is_err());
    }

    #[test]
    fn value_conversion_rejects_wrong_types_and_colors() {
        assert!(color_value(&ParameterValue::String("not-a-color".into())).is_err());
        assert!(color_value(&ParameterValue::Boolean(true)).is_err());
        assert!(text_value(&ParameterValue::Boolean(true)).is_err());
        assert!(format_number(f64::NAN).is_err());
        assert_eq!(format_number(-0.0).unwrap(), "0");
        assert_eq!(format_finite(-0.0), "0");
    }

    #[test]
    fn visibility_and_transform_helpers_reject_invalid_inputs() {
        let source = r##"<g id="x"/>"##;
        let document = parse(source);
        let node = by_id(&document, "x");

        let missing_equals = binding("flag", BindingTarget::Visibility);
        assert!(visibility_edit(
            source,
            node,
            &missing_equals,
            &ParameterValue::Boolean(true)
        )
        .is_err());
        let mut equals = missing_equals.clone();
        equals.equals = Some("true".into());
        assert!(visibility_edit(source, node, &equals, &ParameterValue::Number(1.0)).is_err());

        let definition = number(0.0, 10.0, 1.0);
        let mut scale = binding("n", BindingTarget::Scale);
        scale.origin = Some(super::super::protocol::Origin { x: 1.0, y: 2.0 });
        assert!(transform_edit(
            source,
            node,
            &scale,
            &definition,
            &ParameterValue::Number(0.0)
        )
        .is_err());
        assert!(transform_edit(
            source,
            node,
            &binding("n", BindingTarget::Fill),
            &definition,
            &ParameterValue::Number(1.0)
        )
        .is_err());
    }

    #[test]
    fn numeric_mapping_rejects_invalid_ranges_and_types() {
        let boolean = boolean(true);
        let value = ParameterValue::Number(1.0);
        assert!(effective_number(&binding("n", BindingTarget::Opacity), &boolean, &value).is_err());

        let flat = number(5.0, 5.0, 5.0);
        let mut mapping = binding("n", BindingTarget::Opacity);
        mapping.output_min = Some(0.0);
        mapping.output_max = Some(1.0);
        assert!(effective_number(&mapping, &flat, &value).is_err());

        let definition = number(0.0, 10.0, 1.0);
        let mut one_bound = binding("n", BindingTarget::Opacity);
        one_bound.output_min = Some(0.0);
        assert!(effective_number(&one_bound, &definition, &value).is_err());

        assert!(effective_number(
            &binding("n", BindingTarget::Opacity),
            &definition,
            &ParameterValue::Number(f64::NAN)
        )
        .is_err());
    }

    #[test]
    fn low_level_edit_helpers_reject_malformed_input() {
        assert!(numeric_attribute(BindingTarget::Fill).is_none());
        assert!(start_tag_end("abc", 0).is_none());
        assert!(raw_qname("<", 0).is_none());
        assert_eq!(escape_attribute("a&<\""), "a&amp;&lt;&quot;");
        assert!(start_tag_end("<g", 0).is_none());
        assert_eq!(start_tag_end("<g>", 0), Some(2));

        let source = "<svg><g/></svg>";
        let document = parse(source);
        let root = document.root_element();
        assert!(element_at(&document, &[99]).is_none());
        assert!(element_at(&document, &[]).is_some());
        assert!(attribute_edit("", root, "fill", "red".into()).is_err());
        assert!(text_edit("", root, "hi".into()).is_err());

        let edits = vec![
            Edit {
                start: 0,
                end: 2,
                replacement: "x".into(),
            },
            Edit {
                start: 1,
                end: 3,
                replacement: "y".into(),
            },
        ];
        assert!(apply_edits("abcd", edits).is_err());

        let reversed = vec![Edit {
            start: 2,
            end: 1,
            replacement: "x".into(),
        }];
        assert!(apply_edits("abcd", reversed).is_err());

        let out_of_bounds = vec![Edit {
            start: 0,
            end: 99,
            replacement: "x".into(),
        }];
        assert!(apply_edits("abcd", out_of_bounds).is_err());
    }
}
