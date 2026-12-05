//! Open a DIP collection and resolve one icon to a confined asset.
//!
//! Resolution uses the already-validated manifest model from
//! [`super::manifest`] and the shared path/ID validators from
//! [`super::validate`]. It does not parse SVGs; that is preparation's job.
//!
//! The resolved [`AssetIdentity`] is the identity/revision component of the
//! prepared and raster cache keys. It deliberately contains metadata rather
//! than file contents so resolving an icon never reads the asset.

use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::manifest::load_manifest;
use super::protocol::{IconDefinition, Manifest};
use super::validate::{validate_icon_id, validate_manifest_asset_path};

/// A validated DIP collection rooted at a canonical directory.
#[derive(Debug, Clone)]
pub struct Collection {
    root: PathBuf,
    manifest: Manifest,
}

impl Collection {
    /// Open `<root>/manifest.json` and validate the complete manifest.
    pub fn open(root: &Path) -> Result<Self, ResolveError> {
        let canonical = root.canonicalize().map_err(|error| {
            ResolveError::CollectionUnavailable(format!(
                "cannot resolve DIP collection '{}': {error}",
                root.display()
            ))
        })?;

        if !canonical.is_dir() {
            return Err(ResolveError::CollectionUnavailable(format!(
                "DIP collection '{}' is not a directory",
                canonical.display()
            )));
        }

        let manifest =
            load_manifest(&canonical).map_err(|error| ResolveError::Manifest(error.to_string()))?;

        Ok(Self {
            root: canonical,
            manifest,
        })
    }

    /// Canonical collection directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Validated collection manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

/// Stable identity and revision of one asset file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AssetIdentity {
    /// Canonical asset path.
    pub path: PathBuf,
    /// File length in bytes.
    pub len: u64,
    /// Modification time since the Unix epoch, in nanoseconds when available.
    pub modified: Option<u128>,
}

/// One manifest icon resolved to a confined asset.
#[derive(Debug, Clone)]
pub struct ResolvedIcon {
    pub icon_id: String,
    pub definition: IconDefinition,
    pub asset: AssetIdentity,
}

/// Failure to open a collection or resolve an icon/asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    CollectionUnavailable(String),
    Manifest(String),
    InvalidIconId(String),
    UnknownIcon(String),
    InvalidAssetPath(String),
    MissingAsset(PathBuf),
    AssetNotFile(PathBuf),
    OutsideCollection(PathBuf),
    Io(String),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CollectionUnavailable(message) => f.write_str(message),
            Self::Manifest(message) => write!(f, "invalid DIP collection: {message}"),
            Self::InvalidIconId(message) => f.write_str(message),
            Self::UnknownIcon(id) => write!(f, "DIP collection does not define icon '{id}'"),
            Self::InvalidAssetPath(message) => f.write_str(message),
            Self::MissingAsset(path) => {
                write!(f, "DIP asset '{}' does not exist", path.display())
            }
            Self::AssetNotFile(path) => {
                write!(f, "DIP asset '{}' is not a regular file", path.display())
            }
            Self::OutsideCollection(path) => write!(
                f,
                "DIP asset '{}' resolves outside its collection",
                path.display()
            ),
            Self::Io(message) => write!(f, "DIP resolution failed: {message}"),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Resolve `icon_id` in `collection` to a definition and confined asset.
pub fn resolve_icon(collection: &Collection, icon_id: &str) -> Result<ResolvedIcon, ResolveError> {
    validate_icon_id(icon_id).map_err(ResolveError::InvalidIconId)?;

    let definition = collection
        .manifest
        .icons
        .get(icon_id)
        .cloned()
        .ok_or_else(|| ResolveError::UnknownIcon(icon_id.to_owned()))?;

    validate_manifest_asset_path(&definition.file).map_err(ResolveError::InvalidAssetPath)?;

    let candidate = collection.root.join(&definition.file);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(ResolveError::MissingAsset(candidate));
        }
        Err(error) => {
            return Err(ResolveError::Io(format!(
                "cannot inspect '{}': {error}",
                candidate.display()
            )));
        }
    }

    let canonical = match candidate.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(ResolveError::MissingAsset(candidate));
        }
        Err(error) => {
            return Err(ResolveError::Io(format!(
                "cannot resolve '{}': {error}",
                candidate.display()
            )));
        }
    };

    if !canonical.starts_with(&collection.root) {
        return Err(ResolveError::OutsideCollection(canonical));
    }

    let metadata = match fs::metadata(&canonical) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(ResolveError::Io(format!(
                "cannot inspect '{}': {error}",
                canonical.display()
            )));
        }
    };
    if !metadata.is_file() {
        return Err(ResolveError::AssetNotFile(canonical));
    }

    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());

    Ok(ResolvedIcon {
        icon_id: icon_id.to_owned(),
        definition,
        asset: AssetIdentity {
            path: canonical,
            len: metadata.len(),
            modified,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_util::TempDir;
    use super::*;
    use std::collections::BTreeMap;

    const MANIFEST: &str = r##"{
        "protocol": "DIP",
        "protocol_version": "1.0",
        "name": "Test Collection",
        "author": { "name": "Test" },
        "description": "Fixture collection",
        "icons": {
            "example": {
                "file": "status/example.svg",
                "type": "dynamic",
                "parameters": {
                    "color": { "type": "color", "default": "#E9E8DF" }
                }
            },
            "static-example": {
                "file": "status/static.svg",
                "type": "static",
                "parameters": {}
            }
        }
    }"##;

    fn collection(label: &str) -> (TempDir, Collection) {
        let dir = TempDir::new(label);
        dir.write("manifest.json", MANIFEST);
        dir.write(
            "status/example.svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10"><rect width="10" height="10" fill="#000000" dip:bind="color" dip:target="fill"/></svg>"##,
        );
        dir.write(
            "status/static.svg",
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"##,
        );
        let collection = Collection::open(dir.path()).expect("valid collection");
        (dir, collection)
    }

    fn manual_collection(dir: &TempDir, file: &str) -> Collection {
        let mut manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
        manifest.icons.get_mut("example").unwrap().file = file.to_owned();
        Collection {
            root: dir.path().canonicalize().unwrap(),
            manifest,
        }
    }

    #[test]
    fn opens_a_valid_collection() {
        let (dir, collection) = collection("resolve-open");
        assert_eq!(collection.root(), dir.path().canonicalize().unwrap());
        assert_eq!(collection.manifest().name, "Test Collection");
        assert_eq!(collection.manifest().icons.len(), 2);
    }

    #[test]
    fn missing_collection_is_reported() {
        let missing = Path::new("/nonexistent/osd-dip-collection");
        assert!(matches!(
            Collection::open(missing),
            Err(ResolveError::CollectionUnavailable(_))
        ));
    }

    #[test]
    fn collection_path_must_be_a_directory() {
        let dir = TempDir::new("resolve-file");
        let file = dir.write("collection", b"x");
        assert!(matches!(
            Collection::open(&file),
            Err(ResolveError::CollectionUnavailable(_))
        ));
    }

    #[test]
    fn invalid_manifest_is_reported() {
        let dir = TempDir::new("resolve-invalid-manifest");
        dir.write("manifest.json", b"{not json");
        assert!(matches!(
            Collection::open(dir.path()),
            Err(ResolveError::Manifest(_))
        ));
    }

    #[test]
    fn resolves_dynamic_and_static_icons() {
        let (_dir, collection) = collection("resolve-icons");
        let dynamic = resolve_icon(&collection, "example").expect("dynamic icon");
        assert_eq!(dynamic.icon_id, "example");
        assert_eq!(dynamic.definition.file, "status/example.svg");
        assert!(dynamic.asset.path.ends_with("status/example.svg"));
        assert!(dynamic.asset.len > 0);

        let statik = resolve_icon(&collection, "static-example").expect("static icon");
        assert_eq!(statik.definition.file, "status/static.svg");
    }

    #[test]
    fn unknown_icon_is_reported() {
        let (_dir, collection) = collection("resolve-unknown");
        assert!(matches!(
            resolve_icon(&collection, "missing"),
            Err(ResolveError::UnknownIcon(_))
        ));
    }

    #[test]
    fn invalid_icon_ids_are_rejected() {
        let (_dir, collection) = collection("resolve-invalid-id");
        for id in ["", "Bad", "bad/id", "bad\\id", "bad:id", "../bad"] {
            assert!(
                matches!(
                    resolve_icon(&collection, id),
                    Err(ResolveError::InvalidIconId(_))
                ),
                "{id:?}"
            );
        }
    }

    #[test]
    fn missing_assets_are_reported() {
        let dir = TempDir::new("resolve-missing-asset");
        dir.write("manifest.json", MANIFEST);
        let collection = Collection::open(dir.path()).unwrap();
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::MissingAsset(_))
        ));
    }

    #[test]
    fn filesystem_errors_during_resolution_are_reported() {
        let dir = TempDir::new("resolve-not-a-directory");
        dir.write("manifest.json", MANIFEST);
        dir.write("status", b"not a directory");
        let collection = Collection::open(dir.path()).unwrap();
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loops_are_reported_as_io_errors() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("resolve-symlink-loop");
        dir.write("manifest.json", MANIFEST);
        fs::create_dir_all(dir.path().join("status")).unwrap();
        let asset = dir.path().join("status/example.svg");
        symlink(&asset, &asset).unwrap();
        let collection = Collection::open(dir.path()).unwrap();
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::Io(_))
        ));
    }

    #[test]
    fn unsafe_asset_paths_are_rejected() {
        let dir = TempDir::new("resolve-unsafe");
        for file in [
            "../escape.svg",
            "/absolute.svg",
            "status/BAD.SVG",
            "a//b.svg",
        ] {
            let collection = manual_collection(&dir, file);
            assert!(
                matches!(
                    resolve_icon(&collection, "example"),
                    Err(ResolveError::InvalidAssetPath(_))
                ),
                "{file:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn assets_cannot_escape_through_symlinks() {
        use std::os::unix::fs::symlink;

        let outside = TempDir::new("resolve-outside");
        let outside_asset = outside.write("outside.svg", b"<svg/>");
        let dir = TempDir::new("resolve-symlink-escape");
        dir.write("manifest.json", MANIFEST);
        fs::create_dir_all(dir.path().join("status")).unwrap();
        symlink(&outside_asset, dir.path().join("status/example.svg")).unwrap();
        let collection = Collection::open(dir.path()).unwrap();
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::OutsideCollection(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_inside_the_collection_are_allowed() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("resolve-symlink-inside");
        dir.write("manifest.json", MANIFEST);
        dir.write("status/real.svg", b"<svg/>");
        symlink("real.svg", dir.path().join("status/example.svg")).unwrap();
        let collection = Collection::open(dir.path()).unwrap();
        let icon = resolve_icon(&collection, "example").expect("inside symlink");
        assert!(icon.asset.path.ends_with("status/real.svg"));
    }

    #[test]
    fn non_file_assets_are_rejected() {
        let dir = TempDir::new("resolve-dir-asset");
        dir.write("manifest.json", MANIFEST);
        fs::create_dir_all(dir.path().join("status/example.svg")).unwrap();
        let collection = Collection::open(dir.path()).unwrap();
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::AssetNotFile(_))
        ));
    }

    #[test]
    fn resolution_is_deterministic() {
        let (_dir, collection) = collection("resolve-deterministic");
        let first = resolve_icon(&collection, "example").unwrap();
        let second = resolve_icon(&collection, "example").unwrap();
        assert_eq!(first.asset, second.asset);
        assert_eq!(first.definition, second.definition);
    }

    #[test]
    fn the_same_id_in_different_collections_resolves_differently() {
        let (_a, first) = collection("resolve-theme-a");
        let (_b, second) = collection("resolve-theme-b");
        let a = resolve_icon(&first, "example").unwrap();
        let b = resolve_icon(&second, "example").unwrap();
        assert_ne!(a.asset.path, b.asset.path);
    }

    #[test]
    fn empty_icon_map_reports_unknown_icons() {
        let dir = TempDir::new("resolve-empty");
        let mut manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
        manifest.icons = BTreeMap::new();
        let collection = Collection {
            root: dir.path().canonicalize().unwrap(),
            manifest,
        };
        assert!(matches!(
            resolve_icon(&collection, "example"),
            Err(ResolveError::UnknownIcon(_))
        ));
    }

    #[test]
    fn resolves_the_real_default_collection_when_present() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repository root")
            .join("icons/theos-default");
        if !root.join("manifest.json").is_file() {
            return;
        }
        let collection = Collection::open(&root).expect("default collection");
        for icon_id in [
            "battery",
            "volume",
            "wifi",
            "clock",
            "brightness",
            "keyboard-layout",
            "airplane-mode",
        ] {
            resolve_icon(&collection, icon_id).unwrap_or_else(|error| panic!("{icon_id}: {error}"));
        }
    }

    #[test]
    fn errors_have_actionable_messages() {
        let path = PathBuf::from("/tmp/example.svg");
        let errors = [
            ResolveError::CollectionUnavailable("missing".into()),
            ResolveError::Manifest("bad".into()),
            ResolveError::InvalidIconId("bad".into()),
            ResolveError::UnknownIcon("bad".into()),
            ResolveError::InvalidAssetPath("bad".into()),
            ResolveError::MissingAsset(path.clone()),
            ResolveError::AssetNotFile(path.clone()),
            ResolveError::OutsideCollection(path),
            ResolveError::Io("denied".into()),
        ];
        for error in errors {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn asset_identity_records_revision_metadata() {
        let (_dir, collection) = collection("resolve-revision");
        let icon = resolve_icon(&collection, "example").unwrap();
        assert!(icon.asset.len > 0);
        assert!(icon.asset.modified.is_some());
        let metadata = fs::metadata(&icon.asset.path).unwrap();
        assert_eq!(icon.asset.len, metadata.len());
        assert_eq!(
            icon.asset.modified,
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
        );
    }

    #[test]
    fn dangling_symlinks_are_missing_assets() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = TempDir::new("resolve-dangling");
            dir.write("manifest.json", MANIFEST);
            fs::create_dir_all(dir.path().join("status")).unwrap();
            symlink("absent.svg", dir.path().join("status/example.svg")).unwrap();
            let collection = Collection::open(dir.path()).unwrap();
            assert!(matches!(
                resolve_icon(&collection, "example"),
                Err(ResolveError::MissingAsset(_))
            ));
        }
    }

    #[test]
    fn error_kind_io_is_used_for_inspection_failures() {
        // A path component that is a file makes symlink_metadata fail with
        // NotADirectory on Unix, which is not NotFound.
        #[cfg(unix)]
        {
            let dir = TempDir::new("resolve-not-a-directory");
            dir.write("manifest.json", MANIFEST);
            dir.write("status", b"x");
            let collection = Collection::open(dir.path()).unwrap();
            match resolve_icon(&collection, "example") {
                Err(ResolveError::Io(_)) => {}
                other => panic!("expected Io, got {other:?}"),
            }
        }
    }
}
