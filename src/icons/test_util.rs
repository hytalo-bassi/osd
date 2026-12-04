//! Helpers shared by the tests of the `icon` module.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::protocol::{
    IconDefinition, IconType, ParameterDefinition, ParameterName, ParameterValue, ParameterValues,
};

/// Temporary directory that is removed on drop, even if an assertion fails.
pub(super) struct TempDir(PathBuf);

impl TempDir {
    /// Create a unique temporary directory labelled for the calling test.
    pub(super) fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("osd-dip-test-{label}-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    /// Write `contents` to `relative` inside this directory, creating parents.
    pub(super) fn write(&self, relative: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Build a number parameter definition with no optional metadata.
pub(super) fn number(min: f64, max: f64, default: f64) -> ParameterDefinition {
    ParameterDefinition::Number {
        min,
        max,
        default,
        unit: None,
        description: None,
    }
}

/// Build a boolean parameter definition with no description.
pub(super) fn boolean(default: bool) -> ParameterDefinition {
    ParameterDefinition::Boolean {
        default,
        description: None,
    }
}

/// Build a string parameter definition with only `max_length`.
pub(super) fn string(max_length: usize, default: &str) -> ParameterDefinition {
    ParameterDefinition::String {
        max_length,
        default: default.to_owned(),
        min_length: None,
        max_bytes: None,
        pattern: None,
        description: None,
    }
}

/// Build a fully specified string parameter definition.
pub(super) fn string_with(
    min_length: Option<usize>,
    max_length: usize,
    max_bytes: Option<usize>,
    pattern: Option<&str>,
    default: &str,
) -> ParameterDefinition {
    ParameterDefinition::String {
        max_length,
        default: default.to_owned(),
        min_length,
        max_bytes,
        pattern: pattern.map(str::to_owned),
        description: None,
    }
}

/// Build a color parameter definition with no description.
pub(super) fn color(default: &str) -> ParameterDefinition {
    ParameterDefinition::Color {
        default: default.to_owned(),
        description: None,
    }
}

/// Build an enum parameter definition with no description.
pub(super) fn enumeration(values: &[&str], default: &str) -> ParameterDefinition {
    ParameterDefinition::Enum {
        values: values.iter().map(|value| (*value).to_owned()).collect(),
        default: default.to_owned(),
        description: None,
    }
}

/// Build an icon definition from a parameter list.
pub(super) fn definition(
    file: &str,
    icon_type: IconType,
    parameters: Vec<(&str, ParameterDefinition)>,
) -> IconDefinition {
    IconDefinition {
        file: file.to_owned(),
        icon_type,
        context: None,
        freedesktop_names: None,
        parameters: parameters
            .into_iter()
            .map(|(name, parameter)| (name.to_owned(), parameter))
            .collect(),
    }
}

/// Build a static icon definition with an empty parameter map.
pub(super) fn static_definition(file: &str) -> IconDefinition {
    definition(file, IconType::Static, Vec::new())
}

/// Build a dynamic icon definition from a parameter list.
pub(super) fn dynamic_definition(
    file: &str,
    parameters: Vec<(&str, ParameterDefinition)>,
) -> IconDefinition {
    definition(file, IconType::Dynamic, parameters)
}

/// Build a runtime parameter map from name/value pairs.
pub(super) fn values(pairs: &[(&str, ParameterValue)]) -> ParameterValues {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect::<BTreeMap<ParameterName, ParameterValue>>()
}

/// Temp file that is removed on drop, even if an assertion fails first.
pub(super) struct TempFile(PathBuf);

impl TempFile {
    /// Reserve a unique path; the file is not created.
    pub(super) fn new(extension: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "osd-icon-test-{}-{n}.{extension}",
            std::process::id()
        )))
    }

    pub(super) fn with_contents(extension: &str, contents: &[u8]) -> Self {
        let file = Self::new(extension);
        fs::write(file.path(), contents).unwrap();
        file
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
