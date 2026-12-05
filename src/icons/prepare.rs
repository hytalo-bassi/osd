//! DIP SVG preparation and parameter-state handling.
//!
//! This module implements the preparation and parameter-update portions of
//! `theOS/docs/dynamic-icons-protocol.md` (DIP 1.0, §§5–7).
//!
//! Preparation is performed once per icon:
//! - resolve the manifest's relative asset path;
//! - read the asset through the shared icon loader;
//! - parse and validate the XML document;
//! - discover and validate DIP bindings;
//! - build the base `usvg::Tree` from the already-parsed XML document;
//! - initialize the complete parameter state from manifest defaults.
//!
//! Subsequent calls to [`PreparedDipIcon::set_values`] apply partial parameter
//! patches to the in-memory state. They do not read files, parse XML, or
//! rediscover bindings. The returned [`ParameterUpdate`] identifies exactly
//! which bindings the renderer needs to reevaluate.
//!
//! Important backend limitation:
//! `usvg::Tree` is immutable. `base_tree()` is the parsed, static baseline, not
//! a mutable SVG DOM. The renderer must use the prepared binding table and
//! current parameter values to update its own retained render representation.
//! Re-serializing the SVG and reparsing it through `usvg` on every update would
//! violate DIP §7.4.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use resvg::usvg;
use resvg::usvg::roxmltree::{self, Node};

use super::protocol::{
    Binding, BindingTarget, IconDefinition, IconId, IconType, Origin, ParameterDefinition,
    ParameterName, ParameterValue, ParameterValues, DIP_NAMESPACE,
};
use super::validate::{
    is_valid_parameter_name, validate_icon_definition, validate_manifest_asset_path,
    validate_parameter_value,
};

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

const ALLOWED_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "text",
    "tspan",
    "title",
    "desc",
];

const ALLOWED_DIP_ATTRIBUTES: &[&str] = &[
    "bind",
    "target",
    "output-min",
    "output-max",
    "origin",
    "equals",
];

/// Error returned when a DIP icon cannot be prepared or a parameter patch is
/// invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareError {
    message: String,
}

impl PrepareError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the human-readable error message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for PrepareError {}

/// Identifies an SVG element by its position in the source XML tree.
///
/// Each index is the element's zero-based position among its parent's element
/// children (text nodes and comments are ignored). The empty path identifies
/// the root `<svg>` element. This does not require SVG authors to add `id`
/// attributes, which DIP 1.0 does not require.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ElementPath {
    indices: Vec<usize>,
}

impl ElementPath {
    /// Returns the element-child indices from the SVG root to this element.
    pub fn indices(&self) -> &[usize] {
        &self.indices
    }
}

/// One DIP binding resolved during preparation.
///
/// The `element` identifies the XML element carrying `dip:bind`; `binding`
/// contains the parsed DIP attributes. The renderer retains this table and
/// reevaluates entries whose parameter changed.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedBinding {
    pub element: ElementPath,
    pub binding: Binding,
}

/// Result of a successful partial parameter update.
///
/// `affected_bindings` contains indices into [`PreparedDipIcon::bindings`].
/// The renderer can use these indices to reevaluate only the affected SVG
/// bindings. Both vectors are empty when the patch does not change any value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParameterUpdate {
    pub changed_parameters: Vec<ParameterName>,
    pub affected_bindings: Vec<usize>,
}

/// An icon that has completed DIP preparation.
///
/// This object owns the parsed base SVG tree, a resolved binding table, the
/// manifest parameter definitions, and the current complete parameter state.
/// Keep it alive for the lifetime of the icon; do not call preparation again
/// for ordinary state changes.
pub struct PreparedDipIcon {
    icon_id: IconId,
    asset_path: PathBuf,
    source_svg: Box<str>,
    base_tree: Box<usvg::Tree>,
    definitions: BTreeMap<ParameterName, ParameterDefinition>,
    values: ParameterValues,
    bindings: Vec<PreparedBinding>,
    string_patterns: BTreeMap<ParameterName, Regex>,
}

impl fmt::Debug for PreparedDipIcon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedDipIcon")
            .field("icon_id", &self.icon_id)
            .field("asset_path", &self.asset_path)
            .field("definitions", &self.definitions)
            .field("values", &self.values)
            .field("bindings", &self.bindings)
            .finish_non_exhaustive()
    }
}

impl PreparedDipIcon {
    /// Stable manifest icon ID.
    pub fn icon_id(&self) -> &str {
        &self.icon_id
    }

    /// Canonical path of the asset loaded during preparation.
    pub fn asset_path(&self) -> &Path {
        &self.asset_path
    }

    /// Original SVG source retained in memory.
    ///
    /// This is useful to initialize a renderer-owned mutable scene once. It
    /// must not be reparsed on every parameter update.
    pub fn source_svg(&self) -> &str {
        &self.source_svg
    }

    /// Parsed, immutable `usvg` baseline.
    ///
    /// This is suitable for ordinary/static rendering. DIP mutations must be
    /// applied by the renderer using [`Self::bindings`] and [`Self::values`];
    /// `usvg::Tree` itself is immutable.
    pub fn base_tree(&self) -> &usvg::Tree {
        &self.base_tree
    }

    /// Manifest parameter definitions.
    pub fn definitions(&self) -> &BTreeMap<ParameterName, ParameterDefinition> {
        &self.definitions
    }

    /// Current complete parameter state, including defaults and prior patches.
    pub fn values(&self) -> &ParameterValues {
        &self.values
    }

    /// Binding table discovered during preparation.
    pub fn bindings(&self) -> &[PreparedBinding] {
        &self.bindings
    }

    /// Apply a DIP partial parameter patch.
    ///
    /// Unspecified parameters retain their current values. The candidate state
    /// is fully validated before it is committed. If any field is unknown or
    /// invalid, the old state remains unchanged.
    ///
    /// The returned binding indices tell the renderer which bindings need to
    /// be reevaluated. This method updates protocol state; it does not mutate
    /// the immutable `usvg::Tree` or rasterize pixels.
    pub fn set_values(&mut self, patch: &ParameterValues) -> Result<ParameterUpdate, PrepareError> {
        let (candidate, update) = self.evaluate_patch(&self.values, patch)?;
        if !update.changed_parameters.is_empty() {
            self.values = candidate;
        }
        Ok(update)
    }

    /// Validate `patch` against `base` without mutating the prepared icon.
    ///
    /// Returns the merged candidate state and the update description. The
    /// caller commits the candidate atomically. This lets a service keep
    /// parameter state outside the shared, immutable prepared icon while
    /// reusing exactly the same validation rules as [`Self::set_values`].
    pub fn evaluate_patch(
        &self,
        base: &ParameterValues,
        patch: &ParameterValues,
    ) -> Result<(ParameterValues, ParameterUpdate), PrepareError> {
        let mut candidate = base.clone();

        for (name, value) in patch {
            let definition = self.definitions.get(name).ok_or_else(|| {
                PrepareError::new(format!(
                    "icon '{}' received unknown parameter '{}'",
                    self.icon_id, name
                ))
            })?;

            validate_parameter_value(
                &self.icon_id,
                name,
                definition,
                value,
                self.string_patterns.get(name),
            )
            .map_err(PrepareError::new)?;

            candidate.insert(name.clone(), value.clone());
        }

        // DIP §7.2: validate the merged complete state, not the patch alone.
        // `candidate` starts as a clone of the complete state and patches may
        // only replace declared keys, so every declared parameter is present.
        for (name, definition) in &self.definitions {
            let value = candidate
                .get(name)
                .expect("complete parameter state contains every declared parameter");

            validate_parameter_value(
                &self.icon_id,
                name,
                definition,
                value,
                self.string_patterns.get(name),
            )
            .map_err(PrepareError::new)?;
        }

        let changed_parameters: Vec<_> = self
            .definitions
            .keys()
            .filter(|name| base.get(*name) != candidate.get(*name))
            .cloned()
            .collect();

        if changed_parameters.is_empty() {
            return Ok((candidate, ParameterUpdate::default()));
        }

        let changed: BTreeSet<_> = changed_parameters.iter().cloned().collect();

        // Validate binding-specific runtime constraints before committing.
        // DIP §6.4 requires the effective scale value to be greater than zero.
        for prepared in &self.bindings {
            if changed.contains(&prepared.binding.parameter) {
                let definition = self
                    .definitions
                    .get(&prepared.binding.parameter)
                    .expect("prepared bindings always reference declared parameters");
                let value = candidate
                    .get(&prepared.binding.parameter)
                    .expect("candidate contains every declared parameter");
                validate_binding_value(&prepared.binding, definition, value)?;
            }
        }

        let affected_bindings = self
            .bindings
            .iter()
            .enumerate()
            .filter_map(|(index, prepared)| {
                changed
                    .contains(&prepared.binding.parameter)
                    .then_some(index)
            })
            .collect();

        Ok((
            candidate,
            ParameterUpdate {
                changed_parameters,
                affected_bindings,
            },
        ))
    }
}

#[cfg(test)]
impl PreparedDipIcon {
    /// Replace the retained source to exercise defensive template parsing.
    pub(super) fn test_set_source(&mut self, source: &str) {
        self.source_svg = source.into();
    }

    /// Add an inconsistent binding to exercise defensive template checks.
    pub(super) fn test_push_binding(&mut self, indices: Vec<usize>, binding: Binding) {
        self.bindings.push(PreparedBinding {
            element: ElementPath { indices },
            binding,
        });
    }
}

/// Load an icon asset from a DIP collection and prepare it once.
///
/// `collection_dir` is the directory containing `manifest.json`. The asset
/// path comes from `definition.file`; it is never derived from `icon_id`.
/// Path traversal and symlinks escaping the collection are rejected before
/// [`super::load::read_icon_data`] is called.
pub fn prepare_dip_icon(
    collection_dir: &Path,
    icon_id: &str,
    definition: &IconDefinition,
) -> Result<PreparedDipIcon, PrepareError> {
    let asset_path = resolve_collection_asset(collection_dir, &definition.file)?;

    let data = super::load::read_icon_data(&asset_path).ok_or_else(|| {
        PrepareError::new(format!(
            "could not read DIP asset '{}' for icon '{}'",
            asset_path.display(),
            icon_id
        ))
    })?;

    prepare_dip_svg(&data, &asset_path, icon_id, definition)
}

/// Parse, validate and prepare the SVG bytes for one DIP icon.
///
/// This function does not read from disk. Use [`prepare_dip_icon`] when the
/// asset is part of a collection and its manifest-relative path must be
/// resolved safely.
///
/// XML is parsed once with `roxmltree`; the same parsed document is passed to
/// `usvg::Tree::from_xmltree`. DIP attributes are extracted before `usvg`
/// conversion because custom `dip:*` attributes are not part of the `usvg`
/// rendering tree.
pub fn prepare_dip_svg(
    data: &[u8],
    path: &Path,
    icon_id: &str,
    definition: &IconDefinition,
) -> Result<PreparedDipIcon, PrepareError> {
    let source = std::str::from_utf8(data).map_err(|error| {
        PrepareError::new(format!(
            "DIP SVG '{}' is not valid UTF-8: {error}",
            path.display()
        ))
    })?;

    // roxmltree::Document::parse uses ParsingOptions::default(), which does
    // not enable DTD processing. DIP assets do not need DTDs or entities.
    let document = roxmltree::Document::parse(source).map_err(|error| {
        PrepareError::new(format!(
            "cannot parse DIP SVG '{}': {error}",
            path.display()
        ))
    })?;

    let string_patterns = validate_icon_definition(icon_id, definition)
        .map_err(|reason| invalid_svg(path, reason))?;
    let (_view_box, bindings) = validate_and_collect_bindings(path, &document, definition)?;

    let values = definition.default_parameters();

    // `validate_icon_definition` already validated every default against its
    // definition. Here we only need to validate binding-specific constraints
    // such as effective target ranges.
    for prepared in &bindings {
        let parameter_definition = definition
            .parameters
            .get(&prepared.binding.parameter)
            .expect("binding validation guarantees a declared parameter");
        let value = values
            .get(&prepared.binding.parameter)
            .expect("default state contains every declared parameter");
        validate_binding_value(&prepared.binding, parameter_definition, value).map_err(
            |error| {
                invalid_svg(
                    path,
                    format!(
                        "invalid default for binding '{}' -> '{}': {}",
                        prepared.binding.parameter,
                        target_name(prepared.binding.target),
                        error.message()
                    ),
                )
            },
        )?;
    }

    // Use no filesystem resource directory. All external references have
    // already been rejected; this also prevents usvg from resolving relative
    // local-file resources next to the asset.
    let options = usvg::Options {
        resources_dir: None,
        ..Default::default()
    };

    let base_tree = match usvg::Tree::from_xmltree(&document, &options) {
        Ok(tree) => tree,
        Err(error) => {
            return Err(PrepareError::new(format!(
                "cannot build usvg tree for DIP icon '{}' from '{}': {error}",
                icon_id,
                path.display()
            )));
        }
    };

    // The explicit viewBox validation above is the DIP contract. `usvg` also
    // validates its own resolved dimensions while building the tree.

    Ok(PreparedDipIcon {
        icon_id: icon_id.to_owned(),
        asset_path: path.to_path_buf(),
        source_svg: source.into(),
        base_tree: Box::new(base_tree),
        definitions: definition.parameters.clone(),
        values,
        bindings,
        string_patterns,
    })
}

fn resolve_collection_asset(
    collection_dir: &Path,
    manifest_file: &str,
) -> Result<PathBuf, PrepareError> {
    validate_manifest_asset_path(manifest_file).map_err(PrepareError::new)?;

    let collection_root = fs::canonicalize(collection_dir).map_err(|error| {
        PrepareError::new(format!(
            "cannot resolve DIP collection directory '{}': {error}",
            collection_dir.display()
        ))
    })?;

    let candidate = collection_root.join(manifest_file);
    let canonical_asset = fs::canonicalize(&candidate).map_err(|error| {
        PrepareError::new(format!(
            "cannot resolve DIP asset '{}': {error}",
            candidate.display()
        ))
    })?;

    if !canonical_asset.starts_with(&collection_root) {
        return Err(PrepareError::new(format!(
            "DIP asset '{}' resolves outside collection '{}'",
            manifest_file,
            collection_root.display()
        )));
    }

    // `validate_manifest_asset_path` already guarantees a lowercase `.svg`
    // suffix, so no second extension check is needed here.
    Ok(canonical_asset)
}

fn validate_and_collect_bindings(
    path: &Path,
    document: &roxmltree::Document<'_>,
    definition: &IconDefinition,
) -> Result<((f64, f64, f64, f64), Vec<PreparedBinding>), PrepareError> {
    let root = document.root_element();
    let root_tag = root.tag_name();

    if root_tag.name() != "svg" || root_tag.namespace() != Some(SVG_NAMESPACE) {
        return Err(invalid_svg(
            path,
            "root element MUST be <svg> in the SVG namespace",
        ));
    }

    let view_box = parse_view_box(path, root.attribute("viewBox"))?;

    // The DIP namespace must be declared in the root element's namespace
    // scope for dynamic assets. Prefix spelling is not semantically relevant;
    // XML namespace identity is the URI.
    let dip_namespace_declared = root.lookup_prefix(DIP_NAMESPACE).is_some();

    let mut has_any_dip_attributes = false;

    for node in root.descendants().filter(|node| node.is_element()) {
        let tag = node.tag_name();
        let local_name = tag.name();

        if tag.namespace() != Some(SVG_NAMESPACE) {
            return Err(invalid_svg(
                path,
                format!("foreign-namespace element <{local_name}> is not supported"),
            ));
        }

        if !ALLOWED_ELEMENTS.contains(&local_name) {
            return Err(invalid_svg(
                path,
                format!("SVG element <{local_name}> is outside the supported DIP 1.0 subset"),
            ));
        }

        if local_name == "svg" && node != root {
            return Err(invalid_svg(
                path,
                "nested <svg> elements are outside the required DIP 1.0 subset",
            ));
        }

        validate_element_security(path, node)?;

        for attribute in node.attributes() {
            if attribute.namespace() == Some(DIP_NAMESPACE) {
                has_any_dip_attributes = true;
                let name = attribute.name();
                if !ALLOWED_DIP_ATTRIBUTES.contains(&name) {
                    return Err(invalid_svg(
                        path,
                        format!("unknown DIP SVG attribute 'dip:{name}'"),
                    ));
                }
            }
        }
    }

    if definition.icon_type == IconType::Static {
        if has_any_dip_attributes {
            return Err(invalid_svg(
                path,
                "static icons MUST NOT contain DIP binding attributes",
            ));
        }
        return Ok((view_box, Vec::new()));
    }

    if !dip_namespace_declared {
        return Err(invalid_svg(
            path,
            "dynamic SVG MUST declare the DIP namespace urn:dip:1 on its root element",
        ));
    }

    let mut bindings = Vec::new();
    let mut element_path = Vec::new();
    collect_bindings(
        path,
        root,
        &mut element_path,
        &definition.parameters,
        &mut bindings,
    )?;

    if bindings.is_empty() {
        return Err(invalid_svg(
            path,
            "dynamic icons MUST contain at least one valid DIP binding",
        ));
    }

    Ok((view_box, bindings))
}

fn parse_view_box(path: &Path, value: Option<&str>) -> Result<(f64, f64, f64, f64), PrepareError> {
    let value = value.ok_or_else(|| invalid_svg(path, "SVG root MUST declare a viewBox"))?;
    let numbers: Vec<_> = value
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<f64>()
                .map_err(|_| invalid_svg(path, format!("viewBox contains invalid number '{part}'")))
        })
        .collect::<Result<_, _>>()?;

    if numbers.len() != 4 || numbers.iter().any(|number| !number.is_finite()) {
        return Err(invalid_svg(
            path,
            "viewBox MUST contain exactly four finite numbers",
        ));
    }

    if numbers[2] <= 0.0 || numbers[3] <= 0.0 {
        return Err(invalid_svg(
            path,
            "viewBox width and height MUST be positive",
        ));
    }

    Ok((numbers[0], numbers[1], numbers[2], numbers[3]))
}

fn validate_element_security(path: &Path, node: Node<'_, '_>) -> Result<(), PrepareError> {
    // Active content and SVG-native animation are excluded by the required
    // element allowlist before this function runs.
    for attribute in node.attributes() {
        let attribute_name = attribute.name();
        let normalized_name = attribute_name.to_ascii_lowercase();
        let value = attribute.value();

        if normalized_name.starts_with("on") {
            return Err(invalid_svg(
                path,
                format!("event-handler attribute '{attribute_name}' is forbidden"),
            ));
        }

        if attribute.namespace() == Some(XML_NAMESPACE) && attribute_name == "base" {
            return Err(invalid_svg(path, "xml:base is forbidden in DIP SVG assets"));
        }

        // A href is allowed only for an in-document fragment reference.
        // This covers both ordinary href and xlink:href.
        if attribute_name == "href" {
            let reference = value.trim();
            if !reference.starts_with('#') || reference.len() <= 1 {
                return Err(invalid_svg(
                    path,
                    format!("external href reference '{reference}' is forbidden"),
                ));
            }
        }

        if attribute_name == "src" {
            return Err(invalid_svg(
                path,
                "src references are not permitted in DIP SVG assets",
            ));
        }

        validate_css_references(path, value)?;
    }

    Ok(())
}

fn validate_css_references(path: &Path, value: &str) -> Result<(), PrepareError> {
    let lower = value.to_ascii_lowercase();

    if lower.contains("@import") || lower.contains("javascript:") || lower.contains("expression(") {
        return Err(invalid_svg(
            path,
            "active or external CSS content is forbidden in DIP SVG assets",
        ));
    }

    let mut search_from = 0;
    while let Some(relative_start) = lower[search_from..].find("url(") {
        let open = search_from + relative_start + 4;
        let Some(relative_end) = lower[open..].find(')') else {
            return Err(invalid_svg(path, "unterminated CSS url() reference"));
        };
        let close = open + relative_end;
        let reference = value[open..close]
            .trim()
            .trim_matches(|character| character == '\'' || character == '"')
            .trim();

        if !reference.starts_with('#') || reference.len() <= 1 {
            return Err(invalid_svg(
                path,
                format!("external CSS url() reference '{reference}' is forbidden"),
            ));
        }

        search_from = close + 1;
    }

    Ok(())
}

fn collect_bindings(
    path: &Path,
    node: Node<'_, '_>,
    element_path: &mut Vec<usize>,
    definitions: &BTreeMap<ParameterName, ParameterDefinition>,
    output: &mut Vec<PreparedBinding>,
) -> Result<(), PrepareError> {
    let dip_attribute_count = node
        .attributes()
        .filter(|attribute| attribute.namespace() == Some(DIP_NAMESPACE))
        .count();

    if dip_attribute_count > 0 {
        let bind = node.attribute((DIP_NAMESPACE, "bind"));
        let target = node.attribute((DIP_NAMESPACE, "target"));

        let parameter = bind.ok_or_else(|| {
            invalid_svg(
                path,
                format!(
                    "element at {:?} has DIP attributes but is missing dip:bind",
                    element_path
                ),
            )
        })?;

        let target = target.ok_or_else(|| {
            invalid_svg(
                path,
                format!(
                    "element at {:?} is bound to '{parameter}' but is missing dip:target",
                    element_path
                ),
            )
        })?;

        if !is_valid_parameter_name(parameter) {
            return Err(invalid_svg(
                path,
                format!("invalid DIP parameter name '{parameter}'"),
            ));
        }

        let definition = definitions.get(parameter).ok_or_else(|| {
            invalid_svg(
                path,
                format!("dip:bind references undeclared parameter '{parameter}'"),
            )
        })?;

        let target = parse_binding_target(target).ok_or_else(|| {
            invalid_svg(path, format!("unsupported DIP binding target '{target}'"))
        })?;

        if !target.accepts_parameter_type(definition.parameter_type()) {
            return Err(invalid_svg(
                path,
                format!(
                    "binding '{parameter}' has type {:?}, incompatible with target '{}'",
                    definition.parameter_type(),
                    target_name(target)
                ),
            ));
        }

        let output_min = parse_optional_finite_f64(
            path,
            element_path,
            "output-min",
            node.attribute((DIP_NAMESPACE, "output-min")),
        )?;
        let output_max = parse_optional_finite_f64(
            path,
            element_path,
            "output-max",
            node.attribute((DIP_NAMESPACE, "output-max")),
        )?;

        let mapping = match (output_min, output_max) {
            (Some(min), Some(max)) => {
                if !target.supports_numeric_mapping() {
                    return Err(invalid_svg(
                        path,
                        format!(
                            "target '{}' does not support numeric output mapping",
                            target_name(target)
                        ),
                    ));
                }
                if min > max {
                    return Err(invalid_svg(
                        path,
                        "dip:output-min MUST be less than or equal to dip:output-max",
                    ));
                }
                Some((min, max))
            }
            (None, None) => None,
            _ => {
                return Err(invalid_svg(
                    path,
                    "dip:output-min and dip:output-max MUST be supplied together",
                ));
            }
        };

        let origin = match node.attribute((DIP_NAMESPACE, "origin")) {
            Some(value) if target.supports_origin() => Some(parse_origin(path, value)?),
            Some(_) => {
                return Err(invalid_svg(
                    path,
                    format!(
                        "dip:origin is valid only for rotate and scale, not '{}'",
                        target_name(target)
                    ),
                ));
            }
            None => None,
        };

        let equals = node.attribute((DIP_NAMESPACE, "equals"));
        if target.is_visibility() {
            let equals = equals.ok_or_else(|| {
                invalid_svg(path, "dip:equals is REQUIRED for the visibility target")
            })?;
            validate_visibility_equals(path, parameter, definition, equals)?;
        } else if equals.is_some() {
            return Err(invalid_svg(
                path,
                "dip:equals is permitted only with the visibility target",
            ));
        }

        if target == BindingTarget::Text && node.children().any(|child| child.is_element()) {
            return Err(invalid_svg(
                path,
                "an element bound to the text target MUST NOT contain child elements",
            ));
        }

        let binding = Binding {
            parameter: parameter.to_owned(),
            target,
            output_min: mapping.map(|mapping| mapping.0),
            output_max: mapping.map(|mapping| mapping.1),
            origin,
            equals: equals.map(str::to_owned),
        };

        output.push(PreparedBinding {
            element: ElementPath {
                indices: element_path.clone(),
            },
            binding,
        });
    }

    let mut element_child_index = 0;
    for child in node.children().filter(|child| child.is_element()) {
        element_path.push(element_child_index);
        collect_bindings(path, child, element_path, definitions, output)?;
        element_path.pop();
        element_child_index += 1;
    }

    Ok(())
}

fn parse_optional_finite_f64(
    path: &Path,
    element_path: &[usize],
    attribute_name: &str,
    value: Option<&str>,
) -> Result<Option<f64>, PrepareError> {
    value
        .map(|value| {
            let parsed = value.parse::<f64>().map_err(|_| {
                invalid_svg(
                    path,
                    format!(
                        "invalid dip:{attribute_name} value '{value}' at element {element_path:?}"
                    ),
                )
            })?;
            if !parsed.is_finite() {
                return Err(invalid_svg(
                    path,
                    format!("dip:{attribute_name} MUST be finite"),
                ));
            }
            Ok(parsed)
        })
        .transpose()
}

fn parse_origin(path: &Path, value: &str) -> Result<Origin, PrepareError> {
    let parts: Vec<_> = value.split_whitespace().collect();
    if parts.len() != 2 {
        return Err(invalid_svg(
            path,
            format!("dip:origin MUST contain exactly two numbers, got '{value}'"),
        ));
    }

    let x = parts[0].parse::<f64>().map_err(|_| {
        invalid_svg(
            path,
            format!("invalid x coordinate in dip:origin '{value}'"),
        )
    })?;
    let y = parts[1].parse::<f64>().map_err(|_| {
        invalid_svg(
            path,
            format!("invalid y coordinate in dip:origin '{value}'"),
        )
    })?;

    if !x.is_finite() || !y.is_finite() {
        return Err(invalid_svg(path, "dip:origin coordinates MUST be finite"));
    }

    Ok(Origin { x, y })
}

fn validate_visibility_equals(
    path: &Path,
    parameter: &str,
    definition: &ParameterDefinition,
    equals: &str,
) -> Result<(), PrepareError> {
    let valid = match definition {
        ParameterDefinition::Boolean { .. } => matches!(equals, "true" | "false"),
        ParameterDefinition::Enum { values, .. } => values.iter().any(|value| value == equals),
        _ => false,
    };

    if !valid {
        return Err(invalid_svg(
            path,
            format!("dip:equals='{equals}' is invalid for visibility parameter '{parameter}'"),
        ));
    }

    Ok(())
}

fn parse_binding_target(value: &str) -> Option<BindingTarget> {
    Some(match value {
        "fill" => BindingTarget::Fill,
        "stroke" => BindingTarget::Stroke,
        "text" => BindingTarget::Text,
        "visibility" => BindingTarget::Visibility,
        "opacity" => BindingTarget::Opacity,
        "fill-opacity" => BindingTarget::FillOpacity,
        "stroke-opacity" => BindingTarget::StrokeOpacity,
        "stroke-width" => BindingTarget::StrokeWidth,
        "stroke-dashoffset" => BindingTarget::StrokeDashoffset,
        "x" => BindingTarget::X,
        "y" => BindingTarget::Y,
        "cx" => BindingTarget::Cx,
        "cy" => BindingTarget::Cy,
        "r" => BindingTarget::R,
        "rx" => BindingTarget::Rx,
        "ry" => BindingTarget::Ry,
        "width" => BindingTarget::Width,
        "height" => BindingTarget::Height,
        "font-size" => BindingTarget::FontSize,
        "rotate" => BindingTarget::Rotate,
        "scale" => BindingTarget::Scale,
        "translate-x" => BindingTarget::TranslateX,
        "translate-y" => BindingTarget::TranslateY,
        _ => return None,
    })
}

fn target_name(target: BindingTarget) -> &'static str {
    match target {
        BindingTarget::Fill => "fill",
        BindingTarget::Stroke => "stroke",
        BindingTarget::Text => "text",
        BindingTarget::Visibility => "visibility",
        BindingTarget::Opacity => "opacity",
        BindingTarget::FillOpacity => "fill-opacity",
        BindingTarget::StrokeOpacity => "stroke-opacity",
        BindingTarget::StrokeWidth => "stroke-width",
        BindingTarget::StrokeDashoffset => "stroke-dashoffset",
        BindingTarget::X => "x",
        BindingTarget::Y => "y",
        BindingTarget::Cx => "cx",
        BindingTarget::Cy => "cy",
        BindingTarget::R => "r",
        BindingTarget::Rx => "rx",
        BindingTarget::Ry => "ry",
        BindingTarget::Width => "width",
        BindingTarget::Height => "height",
        BindingTarget::FontSize => "font-size",
        BindingTarget::Rotate => "rotate",
        BindingTarget::Scale => "scale",
        BindingTarget::TranslateX => "translate-x",
        BindingTarget::TranslateY => "translate-y",
    }
}

fn validate_binding_value(
    binding: &Binding,
    definition: &ParameterDefinition,
    value: &ParameterValue,
) -> Result<(), PrepareError> {
    if !binding.target.supports_numeric_mapping() {
        return Ok(());
    }

    let (min, max) = match definition {
        ParameterDefinition::Number { min, max, .. } => (*min, *max),
        _ => {
            return Err(PrepareError::new(format!(
                "binding target '{}' unexpectedly references a non-numeric parameter",
                target_name(binding.target)
            )));
        }
    };

    let input = match value {
        ParameterValue::Number(value) => *value,
        _ => {
            return Err(PrepareError::new(format!(
                "binding target '{}' requires a numeric value",
                target_name(binding.target)
            )));
        }
    };

    let effective = match (binding.output_min, binding.output_max) {
        (Some(output_min), Some(output_max)) => {
            let normalized = (input - min) / (max - min);
            output_min + normalized * (output_max - output_min)
        }
        (None, None) => input,
        _ => {
            return Err(PrepareError::new(
                "prepared numeric mapping has only one output bound",
            ));
        }
    };

    if !effective.is_finite() {
        return Err(PrepareError::new(format!(
            "effective value for target '{}' MUST be finite",
            target_name(binding.target)
        )));
    }

    let valid = match binding.target {
        BindingTarget::Opacity | BindingTarget::FillOpacity | BindingTarget::StrokeOpacity => {
            (0.0..=1.0).contains(&effective)
        }
        BindingTarget::R
        | BindingTarget::Rx
        | BindingTarget::Ry
        | BindingTarget::Width
        | BindingTarget::Height
        | BindingTarget::FontSize
        | BindingTarget::StrokeWidth => effective >= 0.0,
        BindingTarget::Scale => effective > 0.0,
        _ => true,
    };

    if !valid {
        return Err(PrepareError::new(format!(
            "effective value {effective} for target '{}' is outside its permitted range",
            target_name(binding.target)
        )));
    }

    Ok(())
}

fn invalid_svg(path: &Path, reason: impl fmt::Display) -> PrepareError {
    PrepareError::new(format!("invalid DIP SVG '{}': {reason}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::super::validate::is_valid_color;
    use super::*;

    #[test]
    fn parses_every_dip_binding_target() {
        let targets = [
            "fill",
            "stroke",
            "text",
            "visibility",
            "opacity",
            "fill-opacity",
            "stroke-opacity",
            "stroke-width",
            "stroke-dashoffset",
            "x",
            "y",
            "cx",
            "cy",
            "r",
            "rx",
            "ry",
            "width",
            "height",
            "font-size",
            "rotate",
            "scale",
            "translate-x",
            "translate-y",
        ];

        for target in targets {
            assert!(parse_binding_target(target).is_some(), "target: {target}");
        }
        assert!(parse_binding_target("unknown").is_none());
    }

    #[test]
    fn validates_dip_color_format() {
        assert!(is_valid_color("#AABBCC"));
        assert!(is_valid_color("#AABBCCDD"));
        assert!(!is_valid_color("#AABB"));
        assert!(!is_valid_color("red"));
        assert!(!is_valid_color("#GGGGGG"));
    }

    #[test]
    fn validates_manifest_relative_asset_paths() {
        assert!(validate_manifest_asset_path("devices/battery.svg").is_ok());
        assert!(validate_manifest_asset_path("../battery.svg").is_err());
        assert!(validate_manifest_asset_path("/tmp/battery.svg").is_err());
        assert!(validate_manifest_asset_path("devices\\battery.svg").is_err());
        assert!(validate_manifest_asset_path("devices//battery.svg").is_err());
        assert!(validate_manifest_asset_path("devices/BATTERY.SVG").is_err());
    }

    use super::super::test_util::*;

    fn dynamic_document(body: &str) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10">{body}</svg>"##
        )
    }

    fn plain_document(body: &str) -> String {
        format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{body}</svg>"##)
    }

    fn prepare_document(
        document: &str,
        definition: &IconDefinition,
    ) -> Result<PreparedDipIcon, PrepareError> {
        prepare_dip_svg(
            document.as_bytes(),
            Path::new("icon.svg"),
            "icon",
            definition,
        )
    }

    fn prepare_dynamic(
        parameters: Vec<(&str, ParameterDefinition)>,
        body: &str,
    ) -> Result<PreparedDipIcon, PrepareError> {
        prepare_document(
            &dynamic_document(body),
            &dynamic_definition("icon.svg", parameters),
        )
    }

    fn expect_error(result: Result<PreparedDipIcon, PrepareError>, needle: &str) {
        match result {
            Ok(_) => panic!("expected an error containing {needle:?}"),
            Err(error) => assert!(
                error.message().contains(needle),
                "expected {needle:?} in error message {:?}",
                error.message()
            ),
        }
    }

    #[test]
    fn prepares_a_dynamic_icon_with_a_fill_binding() {
        let icon = prepare_dynamic(
            vec![("color", color("#E9E8DF"))],
            r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
        )
        .expect("valid fill binding");

        assert_eq!(icon.bindings().len(), 1);
        assert_eq!(icon.bindings()[0].binding.parameter, "color");
        assert_eq!(icon.bindings()[0].binding.target, BindingTarget::Fill);
        assert_eq!(
            icon.values().get("color"),
            Some(&ParameterValue::String("#E9E8DF".to_owned()))
        );
    }

    #[test]
    fn prepares_a_static_icon_without_bindings() {
        let icon = prepare_document(
            &plain_document(r##"<rect width="10" height="10"/>"##),
            &static_definition("icon.svg"),
        )
        .expect("valid static icon");
        assert!(icon.bindings().is_empty());
        assert!(icon.values().is_empty());
    }

    #[test]
    fn prepares_realistic_battery_bindings() {
        let icon = prepare_dynamic(
            vec![
                ("level", number(0.0, 100.0, 0.0)),
                ("charging", boolean(false)),
                ("color", color("#E9E8DF")),
            ],
            r##"
                <rect width="10" height="10" dip:bind="level" dip:target="width"/>
                <g dip:bind="charging" dip:target="visibility" dip:equals="true">
                    <rect width="2" height="2"/>
                </g>
            "##,
        )
        .expect("realistic battery bindings");
        assert_eq!(icon.bindings().len(), 2);
        assert_eq!(icon.bindings()[1].binding.target, BindingTarget::Visibility);
        assert_eq!(icon.bindings()[1].binding.equals.as_deref(), Some("true"));
    }

    #[test]
    fn prepares_rotate_bindings_with_origin() {
        let icon = prepare_dynamic(
            vec![("hour_angle", number(0.0, 360.0, 0.0))],
            r##"<g dip:bind="hour_angle" dip:target="rotate" dip:origin="5 5"><rect width="2" height="2"/></g>"##,
        )
        .expect("valid rotate binding");
        assert_eq!(
            icon.bindings()[0].binding.origin,
            Some(Origin { x: 5.0, y: 5.0 })
        );
    }

    #[test]
    fn element_paths_use_element_child_indices() {
        let icon = prepare_dynamic(
            vec![("color", color("#E9E8DF"))],
            r##"
                <rect width="1" height="1"/>
                <g>
                    <rect width="2" height="2" dip:bind="color" dip:target="fill"/>
                </g>
            "##,
        )
        .expect("nested binding");
        assert_eq!(icon.bindings()[0].element.indices(), &[1, 0]);
    }

    #[test]
    fn static_icons_reject_dip_attributes() {
        expect_error(
            prepare_document(
                &dynamic_document(
                    r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
                ),
                &static_definition("icon.svg"),
            ),
            "static",
        );
    }

    #[test]
    fn dynamic_icons_require_at_least_one_binding() {
        expect_error(
            prepare_dynamic(
                vec![("color", color("#E9E8DF"))],
                r##"<rect width="10" height="10"/>"##,
            ),
            "at least one",
        );
    }

    #[test]
    fn dynamic_icons_require_the_dip_namespace() {
        let document = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"##;
        expect_error(
            prepare_document(
                document,
                &dynamic_definition("icon.svg", vec![("color", color("#E9E8DF"))]),
            ),
            "DIP namespace",
        );
    }

    #[test]
    fn root_element_must_be_svg_in_the_svg_namespace() {
        expect_error(
            prepare_document(
                r##"<g xmlns="http://www.w3.org/2000/svg"/>"##,
                &static_definition("icon.svg"),
            ),
            "root element",
        );
        expect_error(
            prepare_document(
                r##"<svg xmlns="urn:other" viewBox="0 0 10 10"/>"##,
                &static_definition("icon.svg"),
            ),
            "root element",
        );
    }

    #[test]
    fn view_box_is_required_and_well_formed() {
        let definition = static_definition("icon.svg");
        for document in [
            r##"<svg xmlns="http://www.w3.org/2000/svg"/>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10"/>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 abc 10"/>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 NaN 10"/>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 0 10"/>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 -1"/>"##,
        ] {
            expect_error(prepare_document(document, &definition), "viewBox");
        }
    }

    #[test]
    fn foreign_and_unsupported_elements_are_rejected() {
        let definition = static_definition("icon.svg");
        for body in [
            r##"<foo/>"##,
            r##"<x:foo xmlns:x="urn:x"/>"##,
            r##"<svg/>"##,
            r##"<image/>"##,
            r##"<script/>"##,
            r##"<foreignObject/>"##,
            r##"<animate/>"##,
            r##"<set/>"##,
        ] {
            let document = plain_document(body);
            assert!(
                prepare_document(&document, &definition).is_err(),
                "body should be rejected: {body}"
            );
        }
    }

    #[test]
    fn active_content_and_external_references_are_rejected() {
        let definition = static_definition("icon.svg");
        for body in [
            r##"<rect onload="x"/>"##,
            r##"<rect xml:base="x"/>"##,
            r##"<use href="http://example.org/x"/>"##,
            r##"<use href="#"/>"##,
            r##"<rect src="x"/>"##,
            r##"<rect style="@import url(x)"/>"##,
            r##"<rect fill="javascript:alert(1)"/>"##,
            r##"<rect style="width: expression(1)"/>"##,
            r##"<rect fill="url(http://example.org/x)"/>"##,
            r##"<rect fill="url(#x"/>"##,
        ] {
            let document = plain_document(body);
            assert!(
                prepare_document(&document, &definition).is_err(),
                "body should be rejected: {body}"
            );
        }
    }

    #[test]
    fn in_document_fragment_references_are_accepted() {
        let icon = prepare_document(
            &plain_document(
                r##"
                    <defs>
                        <path id="p" d="M0 0 L10 10"/>
                        <linearGradient id="g">
                            <stop offset="0" stop-color="#ffffff"/>
                        </linearGradient>
                    </defs>
                    <use href="#p"/>
                    <rect width="10" height="10" fill="url(#g)"/>
                "##,
            ),
            &static_definition("icon.svg"),
        )
        .expect("fragment references are allowed");
        assert!(icon.bindings().is_empty());
    }

    #[test]
    fn unknown_dip_attributes_and_incomplete_bindings_are_rejected() {
        let definition = dynamic_definition("icon.svg", vec![("color", color("#E9E8DF"))]);
        for body in [
            r##"<rect dip:foo="1"/>"##,
            r##"<rect dip:target="fill"/>"##,
            r##"<rect dip:bind="color"/>"##,
            r##"<rect dip:bind="Color" dip:target="fill"/>"##,
            r##"<rect dip:bind="missing" dip:target="fill"/>"##,
            r##"<rect dip:bind="color" dip:target="blur"/>"##,
        ] {
            let document = dynamic_document(body);
            assert!(
                prepare_document(&document, &definition).is_err(),
                "body should be rejected: {body}"
            );
        }
    }

    #[test]
    fn binding_parameter_types_must_match_targets() {
        let cases = [
            (
                vec![("value", color("#E9E8DF"))],
                r##"<rect dip:bind="value" dip:target="opacity"/>"##,
            ),
            (
                vec![("value", number(0.0, 1.0, 0.0))],
                r##"<rect dip:bind="value" dip:target="fill"/>"##,
            ),
            (
                vec![("value", string(8, "EN"))],
                r##"<rect dip:bind="value" dip:target="opacity"/>"##,
            ),
            (
                vec![("value", boolean(false))],
                r##"<rect dip:bind="value" dip:target="rotate"/>"##,
            ),
        ];

        for (parameters, body) in cases {
            expect_error(prepare_dynamic(parameters, body), "incompatible");
        }
    }

    #[test]
    fn output_mapping_bounds_are_validated() {
        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="opacity" dip:output-min="0"/>"##,
            ),
            "supplied together",
        );

        expect_error(
            prepare_dynamic(
                vec![("color", color("#E9E8DF"))],
                r##"<rect dip:bind="color" dip:target="fill" dip:output-min="0" dip:output-max="1"/>"##,
            ),
            "does not support",
        );

        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="opacity" dip:output-min="1" dip:output-max="0"/>"##,
            ),
            "output-min",
        );

        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="opacity" dip:output-min="abc" dip:output-max="1"/>"##,
            ),
            "output-min",
        );

        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="opacity" dip:output-min="inf" dip:output-max="1"/>"##,
            ),
            "finite",
        );
    }

    #[test]
    fn origin_is_restricted_and_parsed_strictly() {
        expect_error(
            prepare_dynamic(
                vec![("color", color("#E9E8DF"))],
                r##"<rect dip:bind="color" dip:target="fill" dip:origin="1 2"/>"##,
            ),
            "origin",
        );

        for origin in ["1", "a b", "1 a", "inf 0"] {
            let body = format!(
                r##"<g dip:bind="value" dip:target="rotate" dip:origin="{origin}"><rect width="2" height="2"/></g>"##
            );
            expect_error(
                prepare_dynamic(vec![("value", number(0.0, 360.0, 0.0))], &body),
                "origin",
            );
        }
    }

    #[test]
    fn visibility_equals_is_required_and_must_match_the_parameter() {
        expect_error(
            prepare_dynamic(
                vec![("muted", boolean(false))],
                r##"<g dip:bind="muted" dip:target="visibility"><rect width="2" height="2"/></g>"##,
            ),
            "equals",
        );

        expect_error(
            prepare_dynamic(
                vec![("muted", boolean(false))],
                r##"<g dip:bind="muted" dip:target="visibility" dip:equals="yes"><rect width="2" height="2"/></g>"##,
            ),
            "equals",
        );

        expect_error(
            prepare_dynamic(
                vec![("state", enumeration(&["a", "b"], "a"))],
                r##"<g dip:bind="state" dip:target="visibility" dip:equals="unknown"><rect width="2" height="2"/></g>"##,
            ),
            "equals",
        );

        expect_error(
            prepare_dynamic(
                vec![("color", color("#E9E8DF"))],
                r##"<rect dip:bind="color" dip:target="fill" dip:equals="x"/>"##,
            ),
            "equals",
        );
    }

    #[test]
    fn text_target_must_not_contain_child_elements() {
        expect_error(
            prepare_dynamic(
                vec![("name", string(8, "EN"))],
                r##"<text dip:bind="name" dip:target="text"><tspan>x</tspan></text>"##,
            ),
            "child elements",
        );
    }

    #[test]
    fn scale_bindings_require_a_positive_effective_value() {
        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="scale"/>"##,
            ),
            "scale",
        );

        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 0.0))],
                r##"<rect dip:bind="level" dip:target="scale" dip:output-min="0" dip:output-max="1"/>"##,
            ),
            "scale",
        );

        prepare_dynamic(
            vec![("level", number(0.0, 100.0, 0.0))],
            r##"<rect dip:bind="level" dip:target="scale" dip:output-min="0.5" dip:output-max="1.5"/>"##,
        )
        .expect("positive scale mapping");
    }

    #[test]
    fn numeric_targets_enforce_their_effective_ranges() {
        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 50.0))],
                r##"<rect dip:bind="level" dip:target="opacity"/>"##,
            ),
            "opacity",
        );

        expect_error(
            prepare_dynamic(
                vec![("radius", number(-10.0, 10.0, -10.0))],
                r##"<circle cx="5" cy="5" dip:bind="radius" dip:target="r"/>"##,
            ),
            "r",
        );

        expect_error(
            prepare_dynamic(
                vec![("width", number(-1.0, 1.0, -1.0))],
                r##"<rect dip:bind="width" dip:target="stroke-width"/>"##,
            ),
            "stroke-width",
        );

        prepare_dynamic(
            vec![("angle", number(0.0, 360.0, 0.0))],
            r##"<g dip:bind="angle" dip:target="rotate"><rect width="2" height="2"/></g>"##,
        )
        .expect("finite rotate value");

        expect_error(
            prepare_dynamic(
                vec![("level", number(0.0, 100.0, 50.0))],
                r##"<rect dip:bind="level" dip:target="opacity" dip:output-min="-1e308" dip:output-max="1e308"/>"##,
            ),
            "finite",
        );
    }

    #[test]
    fn partial_updates_are_validated_and_atomic() {
        let mut icon = prepare_dynamic(
            vec![
                ("level", number(0.0, 100.0, 0.0)),
                ("muted", boolean(false)),
            ],
            r##"
                <rect width="10" height="10" dip:bind="level" dip:target="width"/>
                <g dip:bind="muted" dip:target="visibility" dip:equals="true">
                    <rect width="2" height="2"/>
                </g>
            "##,
        )
        .expect("valid partial-update icon");

        let update = icon
            .set_values(&values(&[("level", ParameterValue::Number(50.0))]))
            .expect("valid update");
        assert_eq!(update.changed_parameters, vec!["level".to_owned()]);
        assert_eq!(update.affected_bindings, vec![0]);
        assert_eq!(
            icon.values().get("level"),
            Some(&ParameterValue::Number(50.0))
        );

        let update = icon
            .set_values(&values(&[("muted", ParameterValue::Boolean(true))]))
            .expect("valid visibility update");
        assert_eq!(update.changed_parameters, vec!["muted".to_owned()]);
        assert_eq!(update.affected_bindings, vec![1]);

        let unchanged = icon
            .set_values(&values(&[("muted", ParameterValue::Boolean(true))]))
            .expect("same value");
        assert_eq!(unchanged, ParameterUpdate::default());

        for patch in [
            values(&[("level", ParameterValue::Number(101.0))]),
            values(&[("muted", ParameterValue::String("yes".to_owned()))]),
            values(&[("missing", ParameterValue::Boolean(true))]),
        ] {
            assert!(icon.set_values(&patch).is_err(), "patch must be rejected");
            assert_eq!(
                icon.values().get("level"),
                Some(&ParameterValue::Number(50.0))
            );
            assert_eq!(
                icon.values().get("muted"),
                Some(&ParameterValue::Boolean(true))
            );
        }
    }

    #[test]
    fn opacity_updates_must_stay_within_zero_and_one() {
        let mut icon = prepare_dynamic(
            vec![("level", number(0.0, 100.0, 0.0))],
            r##"<rect dip:bind="level" dip:target="opacity"/>"##,
        )
        .expect("default opacity is valid");

        assert!(icon
            .set_values(&values(&[("level", ParameterValue::Number(100.0))]))
            .is_err());
        assert_eq!(
            icon.values().get("level"),
            Some(&ParameterValue::Number(0.0))
        );
    }

    #[test]
    fn preparation_is_deterministic() {
        let parameters = vec![("color", color("#E9E8DF"))];
        let body = r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##;
        let first = prepare_dynamic(parameters.clone(), body).expect("first preparation");
        let second = prepare_dynamic(parameters, body).expect("second preparation");

        assert_eq!(first.bindings(), second.bindings());
        assert_eq!(first.values(), second.values());
        assert_eq!(first.source_svg(), second.source_svg());
    }

    #[test]
    fn collection_assets_cannot_escape_through_paths_or_symlinks() {
        let collection = TempDir::new("prepare-collection");
        let definition = dynamic_definition("../outside.svg", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(collection.path(), "icon", &definition),
            "asset path",
        );

        let definition = dynamic_definition("missing.svg", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(collection.path(), "icon", &definition),
            "resolve",
        );

        let definition = dynamic_definition("icon.png", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(collection.path(), "icon", &definition),
            "asset path",
        );
    }

    #[cfg(unix)]
    #[test]
    fn collection_asset_symlinks_must_stay_inside_the_collection() {
        use std::os::unix::fs::symlink;

        let outside = TempDir::new("prepare-outside");
        let outside_asset = outside.write(
            "outside.svg",
            dynamic_document(
                r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
            ),
        );

        let collection = TempDir::new("prepare-symlink-escape");
        symlink(&outside_asset, collection.path().join("link.svg")).unwrap();
        let definition = dynamic_definition("link.svg", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(collection.path(), "icon", &definition),
            "outside",
        );

        let inside = TempDir::new("prepare-symlink-inside");
        inside.write(
            "real.svg",
            dynamic_document(
                r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
            ),
        );
        symlink("real.svg", inside.path().join("link.svg")).unwrap();
        let definition = dynamic_definition("link.svg", vec![("color", color("#E9E8DF"))]);
        prepare_dip_icon(inside.path(), "icon", &definition).expect("inside symlink is allowed");
    }

    #[test]
    fn prepare_dip_icon_loads_a_manifest_asset() {
        let collection = TempDir::new("prepare-asset");
        collection.write(
            "icons/status/example.svg",
            dynamic_document(
                r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
            ),
        );
        let definition = dynamic_definition(
            "icons/status/example.svg",
            vec![("color", color("#E9E8DF"))],
        );
        let icon = prepare_dip_icon(collection.path(), "example", &definition)
            .expect("asset should prepare");
        assert_eq!(icon.icon_id(), "example");
        assert!(icon.asset_path().ends_with("icons/status/example.svg"));
    }

    #[test]
    fn doctypes_entities_and_invalid_utf8_are_rejected() {
        let definition = static_definition("icon.svg");
        let doctype = r##"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">&x;</svg>"##;
        assert!(prepare_document(doctype, &definition).is_err());

        assert!(
            prepare_dip_svg(&[0xFF, 0xFE], Path::new("icon.svg"), "icon", &definition,).is_err()
        );
    }

    #[test]
    fn static_assets_may_declare_the_dip_namespace_without_bindings() {
        let document = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"##;
        prepare_document(document, &static_definition("icon.svg"))
            .expect("unused DIP namespace is harmless");
    }

    #[test]
    fn prepares_the_real_default_collection_when_present() {
        let collection = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repository root")
            .join("icons/theos-default");
        if !collection.join("manifest.json").is_file() {
            return;
        }

        let manifest = super::super::manifest::load_manifest(&collection)
            .expect("default collection manifest should load");
        assert!(!manifest.icons.is_empty());
        for (icon_id, definition) in &manifest.icons {
            prepare_dip_icon(&collection, icon_id, definition)
                .unwrap_or_else(|error| panic!("icon '{icon_id}' failed: {error}"));
        }
    }

    #[test]
    fn prepared_icon_accessors_and_formatting_are_available() {
        let icon = prepare_dynamic(
            vec![("color", color("#E9E8DF"))],
            r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
        )
        .expect("valid icon");

        assert_eq!(icon.icon_id(), "icon");
        assert!(icon.asset_path().ends_with("icon.svg"));
        assert!(icon.source_svg().contains("dip:bind"));
        assert!(icon.base_tree().size().width() > 0.0);
        assert!(icon.definitions().contains_key("color"));
        assert!(icon.values().contains_key("color"));
        assert_eq!(icon.bindings().len(), 1);
        assert!(format!("{icon:?}").contains("PreparedDipIcon"));

        let error = PrepareError::new("example failure");
        assert_eq!(format!("{error}"), "example failure");
        assert_eq!(error.message(), "example failure");
    }

    #[test]
    fn missing_collection_directory_is_reported() {
        let missing = Path::new("/nonexistent/osd-dip-collection");
        let definition = dynamic_definition("icon.svg", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(missing, "icon", &definition),
            "cannot resolve",
        );
    }

    #[test]
    fn unreadable_asset_is_reported() {
        let collection = TempDir::new("prepare-unreadable");
        // A directory with a `.svg` name passes path and extension checks but
        // cannot be read as icon bytes.
        std::fs::create_dir(collection.path().join("asset.svg")).unwrap();
        let definition = dynamic_definition("asset.svg", vec![("color", color("#E9E8DF"))]);
        expect_error(
            prepare_dip_icon(collection.path(), "icon", &definition),
            "could not read",
        );
    }

    #[test]
    fn invalid_definitions_are_rejected_before_svg_processing() {
        expect_error(
            prepare_document(
                &dynamic_document(
                    r##"<rect width="10" height="10" dip:bind="color" dip:target="fill"/>"##,
                ),
                &dynamic_definition("icon.svg", Vec::new()),
            ),
            "dynamic",
        );
    }

    #[test]
    fn binding_target_names_round_trip() {
        let targets = [
            "fill",
            "stroke",
            "text",
            "visibility",
            "opacity",
            "fill-opacity",
            "stroke-opacity",
            "stroke-width",
            "stroke-dashoffset",
            "x",
            "y",
            "cx",
            "cy",
            "r",
            "rx",
            "ry",
            "width",
            "height",
            "font-size",
            "rotate",
            "scale",
            "translate-x",
            "translate-y",
        ];
        for name in targets {
            let target = parse_binding_target(name).expect("known target");
            assert_eq!(target_name(target), name);
        }
    }
}
