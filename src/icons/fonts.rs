//! Targeted font loading for DIP SVG text.
//!
//! `usvg` needs a font database to turn SVG `<text>` into paths. Scanning every
//! system face with [`fontdb::Database::load_system_fonts`] is correct but far
//! too slow for an OSD that must appear immediately: on a typical desktop it
//! parses hundreds of files and takes seconds. It also keeps every face
//! resident, which competes with the project's memory budget.
//!
//! DIP icons only need the families their SVG mentions, so this module
//! resolves those families through the system font matcher (`fc-match`) and
//! loads just the resulting files. Results are cached per family set, and the
//! generic fallbacks are aliased to the first loaded family so CSS tokens such
//! as `sans-serif` (and `usvg`'s final serif fallback) still resolve.
//!
//! When no font can be resolved the database is simply empty. Callers that
//! render text treat that as a preparation failure and take the normal icon
//! fallback path instead of drawing a blank label.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use resvg::usvg::fontdb;

/// Bounds the work a single SVG can request from the system font matcher.
const MAX_FAMILIES: usize = 8;
/// Longest family name forwarded to `fc-match`.
const MAX_FAMILY_LEN: usize = 64;

/// Returns a font database containing the families referenced by `svg`.
///
/// The result is cached per family list, so repeated renders of the same icon
/// do not respawn the matcher. An empty database means no font could be
/// resolved; text rendering is then unavailable.
pub(crate) fn database_for_svg(svg: &str) -> Arc<fontdb::Database> {
    let mut families = referenced_families(svg);
    if families.is_empty() {
        // A `<text>` element without `font-family` uses `usvg`'s default.
        // Load the system default so it still renders.
        families.push("sans-serif".to_string());
    }

    if let Some(cached) = cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&families).cloned())
    {
        return cached;
    }

    let database = Arc::new(build(&families));
    if let Ok(mut cache) = cache().lock() {
        cache.insert(families, database.clone());
    }
    database
}

/// Whether an SVG contains text that requires font support.
pub(crate) fn has_text(svg: &str) -> bool {
    svg.contains("<text")
}

fn cache() -> &'static Mutex<HashMap<Vec<String>, Arc<fontdb::Database>>> {
    static CACHE: OnceLock<Mutex<HashMap<Vec<String>, Arc<fontdb::Database>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build(families: &[String]) -> fontdb::Database {
    let mut database = fontdb::Database::new();
    let mut loaded_family = None;

    for family in families {
        let Some(path) = resolve_file(family) else {
            continue;
        };
        if database.load_font_file(&path).is_err() {
            continue;
        }
        if loaded_family.is_none() {
            loaded_family = database
                .faces()
                .next()
                .and_then(|face| face.families.first())
                .map(|name| name.0.clone());
        }
    }

    if let Some(family) = loaded_family {
        // `usvg` appends a serif fallback and resolves `sans-serif` through
        // these aliases. Point both at a family we actually loaded so the
        // requested-but-missing family degrades to a familiar face instead of
        // disappearing.
        database.set_serif_family(&family);
        database.set_sans_serif_family(&family);
    }

    database
}

fn resolve_file(family: &str) -> Option<PathBuf> {
    // `--` keeps a family name that begins with `-` from being parsed as an
    // option. The character filter below already rejects those, but the
    // argument terminator documents the intent and protects future changes.
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", "--", family])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let path = String::from_utf8(output.stdout).ok()?;
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

/// Extracts ordered, unique `font-family` values from SVG text.
///
/// Handles both presentation attributes (`font-family="A, B"`) and inline
/// declarations (`font-family: A, B;`). Generic CSS keywords are kept because
/// resolving them is exactly how the system default is found.
fn referenced_families(svg: &str) -> Vec<String> {
    const KEY: &str = "font-family";
    let mut families = Vec::new();
    let mut rest = svg;

    while let Some(index) = rest.find(KEY) {
        rest = &rest[index + KEY.len()..];
        let after = rest.trim_start();

        let list = if let Some(after) = after.strip_prefix('=') {
            let value = after.trim_start();
            match value.chars().next() {
                Some(quote @ ('"' | '\'')) => match value[1..].find(quote) {
                    Some(end) => {
                        let list = &value[1..1 + end];
                        rest = &value[end + 2..];
                        list
                    }
                    None => {
                        rest = "";
                        value
                    }
                },
                _ => {
                    rest = "";
                    value
                }
            }
        } else if let Some(after) = after.strip_prefix(':') {
            let value = after.trim_start();
            let end = value.find([';', '}', '>']).unwrap_or(value.len());
            let list = value[..end].trim_end_matches(|ch: char| {
                ch == '"' || ch == '\'' || ch == '/' || ch.is_whitespace()
            });
            rest = &value[end..];
            list
        } else {
            continue;
        };

        for family in split_families(list) {
            if family.len() > MAX_FAMILY_LEN {
                continue;
            }
            // Conservative character set: family names only. This also keeps
            // arbitrary SVG content out of the matcher's argument space.
            if !family
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '+' | '.'))
            {
                continue;
            }
            if families
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&family))
            {
                continue;
            }

            families.push(family);
            if families.len() >= MAX_FAMILIES {
                return families;
            }
        }
    }

    families
}

/// Splits a CSS font-family list on commas that are outside quotes.
fn split_families(list: &str) -> Vec<String> {
    let mut families = Vec::new();
    let mut current = String::new();
    let mut quote = None;

    for ch in list.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == ',' => families.push(std::mem::take(&mut current)),
            None => current.push(ch),
        }
    }
    families.push(current);

    families
        .into_iter()
        .map(|family| family.trim().to_string())
        .filter(|family| !family.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_attribute_and_style_families_in_order() {
        let svg = r#"<svg>
            <text font-family="Inter, 'Helvetica Neue', Arial, sans-serif">x</text>
            <g style="font-family: 'Noto Sans', serif; fill: red"/>
        </svg>"#;
        assert_eq!(
            referenced_families(svg),
            vec![
                "Inter".to_string(),
                "Helvetica Neue".to_string(),
                "Arial".to_string(),
                "sans-serif".to_string(),
                "Noto Sans".to_string(),
                "serif".to_string(),
            ]
        );
    }

    #[test]
    fn ignores_malformed_and_unsafe_values() {
        let svg = r#"<text font-family="A; rm -rf /, <script>, , 1234567890123456789012345678901234567890123456789012345678901234567890">x</text>"#;
        assert!(referenced_families(svg).is_empty());
    }

    #[test]
    fn handles_quoting_duplicates_and_trailing_punctuation() {
        let svg = r#"<text font-family='A, a, "B", C'>x</text>
            <svg style="font-family: Foo/"'  "></svg>"#;
        assert_eq!(
            referenced_families(svg),
            vec![
                "A".to_string(),
                "B".to_string(),
                "C".to_string(),
                "Foo".to_string(),
            ]
        );
    }

    #[test]
    fn ignores_the_token_when_it_is_not_a_binding() {
        let svg = r#"<svg><desc>font-family is not bound here</desc></svg>"#;
        assert!(referenced_families(svg).is_empty());
    }

    #[test]
    fn caps_the_number_of_families() {
        let svg = r#"<text font-family="A, B, C, D, E, F, G, H, I, J">x</text>"#;
        assert_eq!(referenced_families(svg).len(), MAX_FAMILIES);
    }

    #[test]
    fn detects_text_elements() {
        assert!(has_text("<svg><text>EN</text></svg>"));
        assert!(!has_text("<svg><rect/></svg>"));
    }

    #[test]
    fn loads_a_default_font_and_aliases_generics() {
        let database = database_for_svg("<svg><rect/></svg>");
        // On a fontconfig system at least one face is loaded and the generic
        // aliases point at a real family.
        let family = database
            .faces()
            .next()
            .and_then(|face| face.families.first())
            .map(|name| name.0.clone());
        if let Some(family) = family {
            let query = fontdb::Query {
                families: &[fontdb::Family::Serif],
                ..fontdb::Query::default()
            };
            assert!(
                database.query(&query).is_some(),
                "serif alias should resolve"
            );
            assert_eq!(database.family_name(&fontdb::Family::Serif), family);
        }
    }

    #[test]
    fn caches_per_family_set() {
        let first = database_for_svg(r#"<text font-family="Inter">x</text>"#);
        let second = database_for_svg(r#"<text font-family="Inter">x</text>"#);
        assert!(Arc::ptr_eq(&first, &second));
    }
}
