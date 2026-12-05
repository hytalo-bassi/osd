//! Deterministic DIP collection (theme) discovery.
//!
//! Search order is fixed:
//! 1. an explicit configured collection directory;
//! 2. each root in `$THEOS_ICON_PATH`;
//! 3. `$XDG_CONFIG_HOME/theos/icons`;
//! 4. `$XDG_DATA_HOME/theos/icons`;
//! 5. each `$XDG_DATA_DIRS` entry (defaulting to `/usr/local/share:/usr/share`).
//!
//! Discovery only validates the collection directory and the presence of a
//! regular `manifest.json`. It intentionally does not parse the manifest:
//! an invalid manifest is a collection-opening failure, not a discovery
//! failure, so the first existing candidate is always selected.
//!
//! Theme names are single path components. Candidate directories are
//! canonicalized and must stay inside their search root, which prevents a
//! symlinked candidate from escaping an untrusted search root. Explicit
//! configured paths are trusted as-is (apart from the manifest confinement
//! check) because the user selected them directly.
//!
//! Phase 1 does not implement theme inheritance. `index.theme` metadata,
//! including `Inherits=hicolor` in the shipped collection, is ignored; only
//! the selected collection's `manifest.json` is consulted.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Theme name used when configuration does not name one.
pub const DEFAULT_THEME_NAME: &str = "theos-default";

/// Subdirectory below each XDG data/config root that contains collections.
const THEME_SUBDIR: &str = "theos/icons";

/// Only file name DIP permits at a collection root.
const MANIFEST_FILE_NAME: &str = "manifest.json";

/// Default `XDG_DATA_DIRS` value when the variable is unset or empty.
const DEFAULT_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// Where a discovered theme came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeSource {
    /// A collection directory configured explicitly.
    ExplicitPath,
    /// A root listed in `$THEOS_ICON_PATH`.
    Environment,
    /// `$XDG_CONFIG_HOME/theos/icons`.
    XdgConfig,
    /// `$XDG_DATA_HOME/theos/icons`.
    XdgData,
    /// An entry in `$XDG_DATA_DIRS`.
    XdgDataDir,
}

impl ThemeSource {
    /// Stable human-readable description used in diagnostics.
    pub fn description(self) -> &'static str {
        match self {
            Self::ExplicitPath => "explicit path",
            Self::Environment => "THEOS_ICON_PATH",
            Self::XdgConfig => "XDG config",
            Self::XdgData => "XDG data",
            Self::XdgDataDir => "XDG data dir",
        }
    }
}

/// A validated DIP collection directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    name: String,
    root: PathBuf,
    source: ThemeSource,
}

impl Theme {
    /// Validate and canonicalize an explicitly selected collection directory.
    ///
    /// Unlike search-based discovery, an explicit path is not confined to a
    /// search root; it is trusted because the user named it directly.
    pub fn explicit(root: impl Into<PathBuf>, name: impl Into<String>) -> Result<Self, ThemeError> {
        let path = root.into();
        let canonical = path
            .canonicalize()
            .map_err(|_| ThemeError::ExplicitPathMissing(path.clone()))?;
        validate_theme_root(canonical, name.into(), ThemeSource::ExplicitPath)
    }

    /// Collection name used for diagnostics.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Canonical collection directory containing `manifest.json`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// How this theme was found.
    pub fn source(&self) -> ThemeSource {
        self.source
    }
}

/// Process environment snapshot used by discovery.
///
/// Keeping this explicit instead of reading `std::env` inside discovery makes
/// tests deterministic and free of process-wide environment races.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub xdg_data_dirs: Option<OsString>,
    pub theos_icon_path: Option<OsString>,
}

impl Env {
    /// Read the current process environment.
    pub fn from_process() -> Self {
        Self {
            home: non_empty_var_os("HOME").map(PathBuf::from),
            xdg_config_home: non_empty_var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            xdg_data_home: non_empty_var_os("XDG_DATA_HOME").map(PathBuf::from),
            xdg_data_dirs: non_empty_var_os("XDG_DATA_DIRS"),
            theos_icon_path: non_empty_var_os("THEOS_ICON_PATH"),
        }
    }
}

fn non_empty_var_os(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// A theme lookup request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeRequest {
    pub name: String,
    pub explicit_path: Option<PathBuf>,
}

impl ThemeRequest {
    /// Search for `name` using the standard locations.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            explicit_path: None,
        }
    }

    /// Use `path` directly, without falling back to any search location.
    pub fn explicit(path: impl Into<PathBuf>, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            explicit_path: Some(path.into()),
        }
    }
}

/// Failure to locate or validate a DIP collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeError {
    /// The requested theme name is not a safe single path component.
    InvalidName(String),
    /// The explicit collection path does not exist or cannot be resolved.
    ExplicitPathMissing(PathBuf),
    /// The candidate exists but is not a directory.
    NotDirectory(PathBuf),
    /// A candidate or manifest resolved outside its collection/search root.
    OutsideRoot(PathBuf),
    /// The collection has no `manifest.json`.
    MissingManifest(PathBuf),
    /// `manifest.json` exists but is not a regular file.
    ManifestNotRegular(PathBuf),
    /// Filesystem access failed.
    Io(String),
    /// No search root contained the requested theme.
    NotFound {
        name: String,
        searched: Vec<PathBuf>,
    },
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => {
                write!(f, "invalid DIP theme name '{name}'")
            }
            Self::ExplicitPathMissing(path) => write!(
                f,
                "configured DIP theme path '{}' does not exist or cannot be resolved",
                path.display()
            ),
            Self::NotDirectory(path) => write!(
                f,
                "DIP theme candidate '{}' is not a directory",
                path.display()
            ),
            Self::OutsideRoot(path) => write!(
                f,
                "DIP theme candidate '{}' resolves outside its search root",
                path.display()
            ),
            Self::MissingManifest(path) => write!(
                f,
                "DIP collection '{}' is missing {MANIFEST_FILE_NAME}",
                path.display()
            ),
            Self::ManifestNotRegular(path) => write!(
                f,
                "DIP collection '{}' has a {MANIFEST_FILE_NAME} that is not a regular file",
                path.display()
            ),
            Self::Io(message) => write!(f, "DIP theme discovery failed: {message}"),
            Self::NotFound { name, searched } => {
                write!(f, "DIP theme '{name}' was not found")?;
                if searched.is_empty() {
                    write!(f, " (no search roots were configured)")
                } else {
                    write!(f, "; searched: ")?;
                    for (index, path) in searched.iter().enumerate() {
                        if index > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", path.display())?;
                    }
                    Ok(())
                }
            }
        }
    }
}

impl std::error::Error for ThemeError {}

/// Discover a DIP collection using the documented precedence.
pub fn discover_theme(request: &ThemeRequest, env: &Env) -> Result<Theme, ThemeError> {
    if let Some(path) = &request.explicit_path {
        return Theme::explicit(path, request.name.clone());
    }

    if !is_valid_theme_name(&request.name) {
        return Err(ThemeError::InvalidName(request.name.clone()));
    }

    let mut searched = Vec::new();
    for (base, source) in search_roots(env) {
        let candidate = base.join(&request.name);
        searched.push(candidate.clone());

        let Ok(base_root) = base.canonicalize() else {
            continue;
        };
        if !base_root.is_dir() {
            continue;
        }

        match fs::symlink_metadata(&candidate) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(ThemeError::Io(format!(
                    "cannot inspect '{}': {error}",
                    candidate.display()
                )));
            }
        }

        let canonical = candidate.canonicalize().map_err(|error| {
            ThemeError::Io(format!("cannot resolve '{}': {error}", candidate.display()))
        })?;

        if !canonical.starts_with(&base_root) {
            return Err(ThemeError::OutsideRoot(canonical));
        }

        return validate_theme_root(canonical, request.name.clone(), source);
    }

    Err(ThemeError::NotFound {
        name: request.name.clone(),
        searched,
    })
}

/// Validate a canonical collection directory and its manifest.
fn validate_theme_root(
    root: PathBuf,
    name: String,
    source: ThemeSource,
) -> Result<Theme, ThemeError> {
    if !root.is_dir() {
        return Err(ThemeError::NotDirectory(root));
    }

    let manifest = root.join(MANIFEST_FILE_NAME);
    match fs::metadata(&manifest) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(ThemeError::ManifestNotRegular(root)),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(ThemeError::MissingManifest(root));
        }
        Err(error) => {
            return Err(ThemeError::Io(format!(
                "cannot inspect '{}': {error}",
                manifest.display()
            )));
        }
    }

    let manifest_root = match manifest.canonicalize() {
        Ok(manifest_root) => manifest_root,
        Err(error) => {
            return Err(ThemeError::Io(format!(
                "cannot resolve '{}': {error}",
                manifest.display()
            )));
        }
    };
    if !manifest_root.starts_with(&root) {
        return Err(ThemeError::OutsideRoot(manifest_root));
    }

    Ok(Theme { name, root, source })
}

/// Return the ordered search roots, with `$THEOS_ICON_PATH` first.
fn search_roots(env: &Env) -> Vec<(PathBuf, ThemeSource)> {
    let mut roots = Vec::new();

    if let Some(paths) = &env.theos_icon_path {
        for directory in std::env::split_paths(paths) {
            if !directory.as_os_str().is_empty() {
                roots.push((directory, ThemeSource::Environment));
            }
        }
    }

    roots.extend(configured_roots(env));
    roots
}

/// Discover the default theme (`theos-default`).
pub fn discover_default(env: &Env) -> Result<Theme, ThemeError> {
    discover_theme(&ThemeRequest::named(DEFAULT_THEME_NAME), env)
}

/// Return the ordered XDG search roots (excluding `$THEOS_ICON_PATH`).
fn configured_roots(env: &Env) -> Vec<(PathBuf, ThemeSource)> {
    let mut roots = Vec::new();

    let config_home = env
        .xdg_config_home
        .clone()
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| env.home.as_ref().map(|home| home.join(".config")));
    if let Some(home) = config_home {
        roots.push((home.join(THEME_SUBDIR), ThemeSource::XdgConfig));
    }

    let data_home = env
        .xdg_data_home
        .clone()
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| env.home.as_ref().map(|home| home.join(".local/share")));
    if let Some(home) = data_home {
        roots.push((home.join(THEME_SUBDIR), ThemeSource::XdgData));
    }

    let data_dirs = env
        .xdg_data_dirs
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from(DEFAULT_DATA_DIRS));
    for directory in std::env::split_paths(&data_dirs) {
        if !directory.as_os_str().is_empty() {
            roots.push((directory.join(THEME_SUBDIR), ThemeSource::XdgDataDir));
        }
    }

    roots
}

/// Whether `name` is a safe single-component theme name.
fn is_valid_theme_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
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
    use std::fs;

    fn collection(label: &str) -> TempDir {
        let dir = TempDir::new(label);
        dir.write("manifest.json", b"{}");
        dir
    }

    fn env() -> Env {
        Env::default()
    }

    fn discover(name: &str, env: &Env) -> Result<Theme, ThemeError> {
        discover_theme(&ThemeRequest::named(name), env)
    }

    #[test]
    fn explicit_path_is_selected_and_canonicalized() {
        let dir = collection("theme-explicit");
        let theme = Theme::explicit(dir.path(), "custom").expect("explicit theme");
        assert_eq!(theme.name(), "custom");
        assert_eq!(theme.source(), ThemeSource::ExplicitPath);
        assert!(theme.root().is_absolute());
        assert_eq!(theme.root(), dir.path().canonicalize().unwrap());
    }

    #[test]
    fn explicit_missing_path_is_reported_without_fallback() {
        let fallback = collection("theme-explicit-fallback");
        let env = Env {
            theos_icon_path: Some(fallback.path().parent().unwrap().as_os_str().to_owned()),
            ..Env::default()
        };
        let missing = fallback.path().join("missing");
        let request = ThemeRequest::explicit(&missing, "theos-default");
        assert!(matches!(
            discover_theme(&request, &env),
            Err(ThemeError::ExplicitPathMissing(_))
        ));
    }

    #[test]
    fn explicit_file_is_not_a_directory() {
        let dir = TempDir::new("theme-explicit-file");
        let file = dir.write("not-a-theme", b"x");
        assert!(matches!(
            Theme::explicit(&file, "custom"),
            Err(ThemeError::NotDirectory(_))
        ));
    }

    #[test]
    fn explicit_directory_requires_a_manifest() {
        let dir = TempDir::new("theme-explicit-empty");
        assert!(matches!(
            Theme::explicit(dir.path(), "custom"),
            Err(ThemeError::MissingManifest(_))
        ));
    }

    #[test]
    fn manifest_directory_is_rejected() {
        let dir = TempDir::new("theme-manifest-dir");
        fs::create_dir(dir.path().join("manifest.json")).unwrap();
        assert!(matches!(
            Theme::explicit(dir.path(), "custom"),
            Err(ThemeError::ManifestNotRegular(_))
        ));
    }

    #[test]
    fn discovery_does_not_parse_the_manifest() {
        let dir = TempDir::new("theme-invalid-manifest");
        dir.write("manifest.json", b"{not json");
        let theme = Theme::explicit(dir.path(), "custom").expect("discovery does not parse");
        assert_eq!(theme.source(), ThemeSource::ExplicitPath);
    }

    #[test]
    fn theme_names_are_safe_single_components() {
        for name in ["theos-default", "a1._-", "0", "a"] {
            assert!(is_valid_theme_name(name), "{name}");
        }
        for name in ["", "Bad", "../x", "/x", "a/b", "a\\b", ".hidden", "a\0b"] {
            assert!(!is_valid_theme_name(name), "{name}");
            assert!(matches!(
                discover(name, &env()),
                Err(ThemeError::InvalidName(_))
            ));
        }
    }

    #[test]
    fn environment_roots_are_searched_in_order() {
        let first = TempDir::new("theme-env-first");
        let second = TempDir::new("theme-env-second");
        let first_root = first.path().join("root");
        let second_root = second.path().join("root");
        fs::create_dir_all(first_root.join("theos-default")).unwrap();
        fs::create_dir_all(second_root.join("theos-default")).unwrap();
        fs::write(first_root.join("theos-default/manifest.json"), b"{}").unwrap();
        fs::write(second_root.join("theos-default/manifest.json"), b"{}").unwrap();

        let path = std::env::join_paths([&first_root, &second_root]).unwrap();
        let env = Env {
            theos_icon_path: Some(path),
            ..Env::default()
        };
        let theme = discover("theos-default", &env).expect("theme");
        assert_eq!(
            theme.root(),
            first_root.join("theos-default").canonicalize().unwrap()
        );
        assert_eq!(theme.source(), ThemeSource::Environment);
    }

    #[test]
    fn empty_environment_path_is_ignored() {
        let env = Env {
            theos_icon_path: Some(OsString::new()),
            ..Env::default()
        };
        assert!(matches!(
            discover("theos-default", &env),
            Err(ThemeError::NotFound { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn search_candidates_cannot_escape_their_root() {
        use std::os::unix::fs::symlink;

        let outside = collection("theme-symlink-outside");
        let root = TempDir::new("theme-symlink-root");
        symlink(outside.path(), root.path().join("theos-default")).unwrap();

        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        assert!(matches!(
            discover("theos-default", &env),
            Err(ThemeError::OutsideRoot(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_candidates_inside_a_root_are_allowed() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new("theme-symlink-inside");
        let real = root.path().join("real");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("manifest.json"), b"{}").unwrap();
        symlink(&real, root.path().join("theos-default")).unwrap();

        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        let theme = discover("theos-default", &env).expect("inside symlink");
        assert_eq!(theme.root(), real.canonicalize().unwrap());
    }

    #[test]
    fn xdg_config_data_and_data_dirs_are_searched() {
        let config = TempDir::new("theme-xdg-config");
        let data = TempDir::new("theme-xdg-data");
        let d1 = TempDir::new("theme-xdg-dir1");
        let d2 = TempDir::new("theme-xdg-dir2");
        for base in [&config, &data, &d1, &d2] {
            fs::create_dir_all(base.path().join("theos/icons/theos-default")).unwrap();
            fs::write(
                base.path().join("theos/icons/theos-default/manifest.json"),
                b"{}",
            )
            .unwrap();
        }
        let env = Env {
            xdg_config_home: Some(config.path().to_path_buf()),
            xdg_data_home: Some(data.path().to_path_buf()),
            xdg_data_dirs: Some(std::env::join_paths([d1.path(), d2.path()]).unwrap()),
            ..Env::default()
        };

        let theme = discover("theos-default", &env).expect("config theme");
        assert_eq!(theme.source(), ThemeSource::XdgConfig);

        fs::remove_dir_all(config.path().join("theos/icons/theos-default")).unwrap();
        let theme = discover("theos-default", &env).expect("data theme");
        assert_eq!(theme.source(), ThemeSource::XdgData);

        fs::remove_dir_all(data.path().join("theos/icons/theos-default")).unwrap();
        let theme = discover("theos-default", &env).expect("data-dir theme");
        assert_eq!(theme.source(), ThemeSource::XdgDataDir);
        assert_eq!(
            theme.root(),
            d1.path()
                .join("theos/icons/theos-default")
                .canonicalize()
                .unwrap()
        );
    }

    #[test]
    fn environment_precedes_xdg_roots() {
        let env_root = TempDir::new("theme-precedence-env");
        let config = TempDir::new("theme-precedence-config");
        for base in [&env_root, &config] {
            fs::create_dir_all(base.path().join("theos-default")).unwrap();
            fs::write(base.path().join("theos-default/manifest.json"), b"{}").unwrap();
        }
        fs::create_dir_all(config.path().join("theos/icons/theos-default")).unwrap();
        fs::write(
            config
                .path()
                .join("theos/icons/theos-default/manifest.json"),
            b"{}",
        )
        .unwrap();

        let env = Env {
            theos_icon_path: Some(env_root.path().as_os_str().to_owned()),
            xdg_config_home: Some(config.path().to_path_buf()),
            ..Env::default()
        };
        let theme = discover("theos-default", &env).expect("theme");
        assert_eq!(theme.source(), ThemeSource::Environment);
    }

    #[test]
    fn configured_roots_use_xdg_defaults() {
        let home = PathBuf::from("/home/test");
        let env = Env {
            home: Some(home.clone()),
            ..Env::default()
        };
        let roots = configured_roots(&env);
        assert_eq!(
            roots[0],
            (home.join(".config/theos/icons"), ThemeSource::XdgConfig)
        );
        assert_eq!(
            roots[1],
            (home.join(".local/share/theos/icons"), ThemeSource::XdgData)
        );
        assert_eq!(
            roots[2],
            (
                PathBuf::from("/usr/local/share/theos/icons"),
                ThemeSource::XdgDataDir
            )
        );
        assert_eq!(
            roots[3],
            (
                PathBuf::from("/usr/share/theos/icons"),
                ThemeSource::XdgDataDir
            )
        );
    }

    #[test]
    fn missing_and_file_search_roots_are_skipped() {
        let root = TempDir::new("theme-skip");
        let file_root = root.write("file-root", b"x");
        let missing = root.path().join("missing-root");
        let env = Env {
            theos_icon_path: Some(std::env::join_paths([&file_root, &missing]).unwrap()),
            ..Env::default()
        };
        assert!(matches!(
            discover("theos-default", &env),
            Err(ThemeError::NotFound { .. })
        ));
    }

    #[test]
    fn invalid_candidates_stop_the_search() {
        let root = TempDir::new("theme-invalid-candidate");
        fs::create_dir_all(root.path().join("theos-default")).unwrap();
        fs::write(root.path().join("theos-default/manifest.json"), b"{}").unwrap();

        // A file named like the theme is an invalid first candidate.
        fs::write(root.path().join("other"), b"x").unwrap();
        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        assert!(matches!(
            discover("other", &env),
            Err(ThemeError::NotDirectory(_))
        ));

        fs::create_dir_all(root.path().join("empty")).unwrap();
        assert!(matches!(
            discover("empty", &env),
            Err(ThemeError::MissingManifest(_))
        ));

        fs::create_dir_all(root.path().join("dir-manifest/manifest.json")).unwrap();
        assert!(matches!(
            discover("dir-manifest", &env),
            Err(ThemeError::ManifestNotRegular(_))
        ));
    }

    #[test]
    fn not_found_reports_every_searched_candidate() {
        let root = TempDir::new("theme-not-found");
        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        match discover("missing", &env) {
            Err(ThemeError::NotFound { name, searched }) => {
                assert_eq!(name, "missing");
                assert!(searched.iter().any(|path| path.ends_with("missing")));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn index_theme_metadata_is_optional_and_not_parsed() {
        let dir = collection("theme-index");
        dir.write("index.theme", b"not a desktop entry");
        let theme = Theme::explicit(dir.path(), "custom").expect("index.theme optional");
        assert_eq!(theme.name(), "custom");
    }

    #[test]
    fn source_descriptions_are_stable() {
        assert_eq!(ThemeSource::ExplicitPath.description(), "explicit path");
        assert_eq!(ThemeSource::Environment.description(), "THEOS_ICON_PATH");
        assert_eq!(ThemeSource::XdgConfig.description(), "XDG config");
        assert_eq!(ThemeSource::XdgData.description(), "XDG data");
        assert_eq!(ThemeSource::XdgDataDir.description(), "XDG data dir");
    }

    #[test]
    fn errors_have_actionable_messages() {
        let dir = TempDir::new("theme-errors");
        let errors = [
            ThemeError::InvalidName("Bad".into()),
            ThemeError::ExplicitPathMissing(dir.path().join("x")),
            ThemeError::NotDirectory(dir.path().join("x")),
            ThemeError::OutsideRoot(dir.path().join("x")),
            ThemeError::MissingManifest(dir.path().to_path_buf()),
            ThemeError::ManifestNotRegular(dir.path().to_path_buf()),
            ThemeError::Io("permission denied".into()),
            ThemeError::NotFound {
                name: "x".into(),
                searched: vec![dir.path().to_path_buf()],
            },
        ];
        for error in errors {
            let text = error.to_string();
            assert!(!text.is_empty());
            assert!(!text.contains("unimplemented"));
        }

        let empty = ThemeError::NotFound {
            name: "x".into(),
            searched: Vec::new(),
        };
        assert!(empty.to_string().contains("no search roots"));

        let multiple = ThemeError::NotFound {
            name: "x".into(),
            searched: vec![dir.path().to_path_buf(), dir.path().join("second")],
        };
        assert!(multiple.to_string().contains(", "));
    }

    #[test]
    fn explicit_missing_paths_are_reported_by_the_constructor() {
        let dir = TempDir::new("theme-explicit-constructor-missing");
        let missing = dir.path().join("absent");
        assert!(matches!(
            Theme::explicit(&missing, "custom"),
            Err(ThemeError::ExplicitPathMissing(_))
        ));
    }

    #[test]
    fn filesystem_errors_during_discovery_are_reported() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new("theme-discovery-io");
        let candidate = root.path().join("theos-default");
        symlink(&candidate, &candidate).unwrap();
        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };
        assert!(matches!(
            discover("theos-default", &env),
            Err(ThemeError::Io(_))
        ));

        let collection = TempDir::new("theme-manifest-io");
        let manifest = collection.path().join("manifest.json");
        symlink(&manifest, &manifest).unwrap();
        assert!(matches!(
            Theme::explicit(collection.path(), "custom"),
            Err(ThemeError::Io(_))
        ));

        let escaping = TempDir::new("theme-manifest-escape");
        let outside = TempDir::new("theme-manifest-outside");
        let outside_manifest = outside.write("manifest.json", b"{}");
        symlink(&outside_manifest, escaping.path().join("manifest.json")).unwrap();
        assert!(matches!(
            Theme::explicit(escaping.path(), "custom"),
            Err(ThemeError::OutsideRoot(_))
        ));
    }

    #[test]
    fn empty_xdg_data_dir_entries_are_skipped() {
        let env = Env {
            xdg_data_dirs: Some(OsString::from(":/nonexistent")),
            ..Env::default()
        };
        assert!(matches!(
            discover("theos-default", &env),
            Err(ThemeError::NotFound { .. })
        ));
    }

    #[test]
    fn discover_default_uses_the_default_theme_name() {
        let root = TempDir::new("theme-default");
        let theme_dir = root.path().join("theos-default");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("manifest.json"), b"{}").unwrap();
        let env = Env {
            theos_icon_path: Some(root.path().as_os_str().to_owned()),
            ..Env::default()
        };

        let theme = discover_default(&env).expect("default theme");
        assert_eq!(theme.name(), DEFAULT_THEME_NAME);
        assert_eq!(theme.source(), ThemeSource::Environment);
    }
}
