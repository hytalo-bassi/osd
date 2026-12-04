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

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use resvg::usvg;
use resvg::usvg::roxmltree::{self, Node};

use super::protocol::{
    Binding, BindingTarget, IconDefinition, IconId, IconType, Origin, ParameterDefinition,
    ParameterName, ParameterValue, ParameterValues, DIP_NAMESPACE,
};

const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

const ALLOWED_ELEMENTS: &[&str] = &[
    "svg", "g", "defs", "symbol", "use", "path", "rect", "circle", "ellipse", "line",
    "polyline", "polygon", "linearGradient", "radialGradient", "stop", "clipPath", "mask",
    "text", "tspan", "title", "desc",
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
    fn root() -> Self {
        Self { indices: Vec::new() }
    }

    fn child(&self, index: usize) -> Self {
        let mut indices = self.indices.clone();
        indices.push(index);
        Self { indices }
    }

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
    pub fn set_values(
        &mut self,
        patch: &ParameterValues,
    ) -> Result<ParameterUpdate, PrepareError> {
        let mut candidate = self.values.clone();

        for (name, value) in patch {
            let definition = self.definitions.get(name).ok_or_else(|| {
                PrepareError::new(format!(
                    "icon '{}' received unknown parameter '{}'",
                    self.icon_id, name
                ))
            })?;

            validate_parameter_value(
                name,
                definition,
                value,
                self.string_patterns.get(name),
            )?;

            candidate.insert(name.clone(), value.clone());
        }

        // DIP §7.2: validate the merged complete state, not the patch alone.
        for (name, definition) in &self.definitions {
            let value = candidate.get(name).ok_or_else(|| {
                PrepareError::new(format!(
                    "icon '{}' has no current value for declared parameter '{}'",
                    self.icon_id, name
                ))
            })?;

            validate_parameter_value(
                name,
                definition,
                value,
                self.string_patterns.get(name),
            )?;
        }

        let changed_parameters: Vec<_> = self
            .definitions
            .keys()
            .filter(|name| self.values.get(*name) != candidate.get(*name))
            .cloned()
            .collect();

        if changed_parameters.is_empty() {
            return Ok(ParameterUpdate::default());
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

        // Commit only after every supplied value and affected binding passed.
        self.values = candidate;

        Ok(ParameterUpdate {
            changed_parameters,
            affected_bindings,
        })
    }
}

/// Load an icon asset from a DIP collection and prepare it once.
///
/// `collection_dir` is the directory containing `manifest.json`. The asset
/// path comes from `definition.file`; it is never derived from `icon_id`.
/// Path traversal and symlinks escaping the collection are rejected before
/// [`super::super::load::read_icon_data`] is called.
pub fn prepare_dip_icon(
    collection_dir: &Path,
    icon_id: &str,
    definition: &IconDefinition,
) -> Result<PreparedDipIcon, PrepareError> {
    let asset_path = resolve_collection_asset(collection_dir, &definition.file)?;

    let data = super::super::load::read_icon_data(&asset_path).ok_or_else(|| {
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

    validate_icon_definition(path, definition)?;
    let string_patterns = compile_parameter_patterns(path, &definition.parameters)?;
    let (_view_box, bindings) = validate_and_collect_bindings(
        path,
        &document,
        definition,
    )?;

    let values = definition.default_parameters();

    // Validate defaults exactly as runtime values. Also validates scale
    // bindings against their effective mapped default values.
    for (name, parameter_definition) in &definition.parameters {
        let value = values.get(name).ok_or_else(|| {
            invalid_svg(path, format!("missing default for parameter '{name}'"))
        })?;
        validate_parameter_value(
            name,
            parameter_definition,
            value,
            string_patterns.get(name),
        )?;
    }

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

    let base_tree = usvg::Tree::from_xmltree(&document, &options).map_err(|error| {
        PrepareError::new(format!(
            "cannot build usvg tree for DIP icon '{}' from '{}': {error}",
            icon_id,
            path.display()
        ))
    })?;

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
    validate_manifest_asset_path(manifest_file)?;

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

    if canonical_asset.extension().and_then(|extension| extension.to_str()) != Some("svg") {
        return Err(PrepareError::new(format!(
            "DIP asset '{}' must have a lowercase .svg extension",
            manifest_file
        )));
    }

    Ok(canonical_asset)
}

fn validate_manifest_asset_path(file: &str) -> Result<(), PrepareError> {
    if file.is_empty()
        || file.starts_with('/')
        || file.contains('\\')
        || file.contains(':')
        || file.contains('\0')
    {
        return Err(PrepareError::new(format!(
            "invalid DIP asset path '{file}': expected a relative collection path"
        )));
    }

    for component in file.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(PrepareError::new(format!(
                "invalid DIP asset path '{file}': empty, '.' and '..' components are forbidden"
            )));
        }
    }

    let path = Path::new(file);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        || path.extension().and_then(|extension| extension.to_str()) != Some("svg")
    {
        return Err(PrepareError::new(format!(
            "invalid DIP asset path '{file}': expected a safe relative path ending in .svg"
        )));
    }

    Ok(())
}

fn validate_icon_definition(
    path: &Path,
    definition: &IconDefinition,
) -> Result<(), PrepareError> {
    match definition.icon_type {
        IconType::Static if !definition.parameters.is_empty() => {
            return Err(invalid_svg(
                path,
                "static icons MUST declare an empty parameters object",
            ));
        }
        IconType::Dynamic if definition.parameters.is_empty() => {
            return Err(invalid_svg(
                path,
                "dynamic icons MUST declare at least one parameter",
            ));
        }
        _ => {}
    }

    Ok(())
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
                let name = attribute.name().name();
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

fn parse_view_box(
    path: &Path,
    value: Option<&str>,
) -> Result<(f64, f64, f64, f64), PrepareError> {
    let value = value.ok_or_else(|| invalid_svg(path, "SVG root MUST declare a viewBox"))?;
    let numbers: Vec<_> = value
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<f64>().map_err(|_| {
                invalid_svg(path, format!("viewBox contains invalid number '{part}'"))
            })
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
    let element_name = node.tag_name().name();

    // DIP 1.0 forbids active content and SVG-native animation. These are also
    // excluded by the required element allowlist, but keep explicit checks so
    // the security reason is clear in diagnostics.
    if matches!(
        element_name,
        "script" | "foreignObject" | "animate" | "animateTransform" | "set"
    ) {
        return Err(invalid_svg(
            path,
            format!("forbidden SVG element <{element_name}>"),
        ));
    }

    for attribute in node.attributes() {
        let attribute_name = attribute.name().name();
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
        invalid_svg(path, format!("invalid x coordinate in dip:origin '{value}'"))
    })?;
    let y = parts[1].parse::<f64>().map_err(|_| {
        invalid_svg(path, format!("invalid y coordinate in dip:origin '{value}'"))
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
            format!(
                "dip:equals='{equals}' is invalid for visibility parameter '{parameter}'"
            ),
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

fn compile_parameter_patterns(
    path: &Path,
    definitions: &BTreeMap<ParameterName, ParameterDefinition>,
) -> Result<BTreeMap<ParameterName, Regex>, PrepareError> {
    let mut compiled = BTreeMap::new();

    for (name, definition) in definitions {
        if !is_valid_parameter_name(name) {
            return Err(invalid_svg(
                path,
                format!("invalid parameter name '{name}'"),
            ));
        }

        match definition {
            ParameterDefinition::Number {
                min, max, default, ..
            } => {
                if !min.is_finite() || !max.is_finite() || !default.is_finite() || min >= max {
                    return Err(invalid_svg(
                        path,
                        format!("numeric parameter '{name}' has invalid finite range/default"),
                    ));
                }
            }
            ParameterDefinition::String {
                max_length,
                min_length,
                pattern,
                ..
            } => {
                let min_length = (*min_length).unwrap_or(0);
                if min_length > *max_length {
                    return Err(invalid_svg(
                        path,
                        format!("string parameter '{name}' has min_length greater than max_length"),
                    ));
                }

                if let Some(pattern) = pattern {
                    if !pattern.starts_with('^') || !pattern.ends_with('$') {
                        return Err(invalid_svg(
                            path,
                            format!("pattern for string parameter '{name}' MUST be anchored"),
                        ));
                    }

                    let regex = Regex::new(pattern).map_err(|error| {
                        invalid_svg(
                            path,
                            format!("invalid pattern for string parameter '{name}': {error}"),
                        )
                    })?;
                    compiled.insert(name.clone(), regex);
                }
            }
            ParameterDefinition::Enum { values, default, .. } => {
                if values.is_empty() {
                    return Err(invalid_svg(
                        path,
                        format!("enum parameter '{name}' MUST declare at least one value"),
                    ));
                }

                let unique: HashSet<_> = values.iter().collect();
                if unique.len() != values.len() {
                    return Err(invalid_svg(
                        path,
                        format!("enum parameter '{name}' contains duplicate values"),
                    ));
                }

                if !values.iter().any(|value| value == default) {
                    return Err(invalid_svg(
                        path,
                        format!("default for enum parameter '{name}' is not in values"),
                    ));
                }
            }
            ParameterDefinition::Boolean { .. } | ParameterDefinition::Color { .. } => {}
        }

        let default = definition.default_value();
        validate_parameter_value(name, definition, &default, compiled.get(name)).map_err(
            |error| invalid_svg(path, error.message()),
        )?;
    }

    Ok(compiled)
}

fn validate_parameter_value(
    name: &str,
    definition: &ParameterDefinition,
    value: &ParameterValue,
    pattern: Option<&Regex>,
) -> Result<(), PrepareError> {
    let invalid = |reason: &str| {
        PrepareError::new(format!("invalid value for parameter '{name}': {reason}"))
    };

    match (definition, value) {
        (
            ParameterDefinition::Number { min, max, .. },
            ParameterValue::Number(value),
        ) => {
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
            let min_length = (*min_length).unwrap_or(0);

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
            return Err(invalid("value type does not match the parameter definition"));
        }
    }

    Ok(())
}

fn validate_binding_value(
    binding: &Binding,
    definition: &ParameterDefinition,
    value: &ParameterValue,
) -> Result<(), PrepareError> {
    if binding.target != BindingTarget::Scale {
        return Ok(());
    }

    let (min, max) = match definition {
        ParameterDefinition::Number { min, max, .. } => (*min, *max),
        _ => {
            return Err(PrepareError::new(
                "scale binding unexpectedly references a non-numeric parameter",
            ));
        }
    };

    let input = match value {
        ParameterValue::Number(value) => *value,
        _ => return Err(PrepareError::new("scale binding requires a numeric value")),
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

    if !effective.is_finite() || effective <= 0.0 {
        return Err(PrepareError::new(
            "effective scale value MUST be finite and greater than zero",
        ));
    }

    Ok(())
}

fn is_valid_parameter_name(name: &str) -> bool {
    let mut characters = name.chars();
    matches!(characters.next(), Some('a'..='z'))
        && characters.all(|character| matches!(character, 'a'..='z' | '0'..='9' | '_'))
}

fn is_valid_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 7 || bytes.len() == 9)
        && bytes.first() == Some(&b'#')
        && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn invalid_svg(path: &Path, reason: impl fmt::Display) -> PrepareError {
    PrepareError::new(format!("invalid DIP SVG '{}': {reason}", path.display()))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_dip_binding_target() {
        let targets = [
            "fill", "stroke", "text", "visibility", "opacity", "fill-opacity",
            "stroke-opacity", "stroke-width", "stroke-dashoffset", "x", "y", "cx", "cy",
            "r", "rx", "ry", "width", "height", "font-size", "rotate", "scale",
            "translate-x", "translate-y",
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
}

