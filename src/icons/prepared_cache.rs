//! Bounded LRU cache of prepared DIP icons.
//!
//! Preparation owns the parsed `usvg` baseline, the binding table, and the
//! retained SVG source, so entries are shared through [`Arc`] instead of being
//! cloned. The key includes the canonical collection root, the icon ID, and
//! the asset identity/revision.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::cache::CacheStats;
use super::prepare::PreparedDipIcon;
use super::resolve::AssetIdentity;

/// Default number of prepared icons retained.
pub const DEFAULT_PREPARED_CAPACITY: usize = 64;

/// Identity of one prepared icon.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PreparedKey {
    /// Canonical collection root.
    pub theme_root: PathBuf,
    /// Manifest icon ID.
    pub icon_id: String,
    /// Canonical asset path and revision metadata.
    pub asset: AssetIdentity,
}

struct Entry {
    icon: Arc<PreparedDipIcon>,
    last_used: u64,
}

/// Bounded LRU cache of prepared icons.
pub struct PreparedCache {
    capacity: usize,
    entries: HashMap<PreparedKey, Entry>,
    tick: u64,
    stats: CacheStats,
}

impl PreparedCache {
    /// Create a cache with the supplied maximum entry count.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            tick: 0,
            stats: CacheStats::default(),
        }
    }

    /// Create a cache with [`DEFAULT_PREPARED_CAPACITY`].
    pub fn with_default_capacity() -> Self {
        Self::new(DEFAULT_PREPARED_CAPACITY)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up an entry, updating its LRU recency.
    pub fn get(&mut self, key: &PreparedKey) -> Option<Arc<PreparedDipIcon>> {
        let tick = self.tick + 1;
        match self.entries.get_mut(key) {
            Some(entry) => {
                self.tick = tick;
                entry.last_used = tick;
                self.stats.hits += 1;
                Some(entry.icon.clone())
            }
            None => {
                self.stats.misses += 1;
                None
            }
        }
    }

    /// Insert or replace an entry. Returns whether the entry is cached.
    pub fn insert(&mut self, key: PreparedKey, icon: Arc<PreparedDipIcon>) -> bool {
        if self.capacity == 0 {
            return false;
        }

        let tick = self.next_tick();
        if self.entries.contains_key(&key) {
            self.entries.insert(
                key,
                Entry {
                    icon,
                    last_used: tick,
                },
            );
            return true;
        }

        while self.entries.len() >= self.capacity {
            // `capacity > 0` and the loop condition guarantee a non-empty map.
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
                .expect("non-empty cache has a least-recently-used entry");
            self.entries.remove(&victim);
            self.stats.evictions += 1;
        }

        self.entries.insert(
            key,
            Entry {
                icon,
                last_used: tick,
            },
        );
        true
    }

    /// Remove every entry and reset counters.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.tick = 0;
        self.stats = CacheStats::default();
    }

    /// Current counters.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            ..self.stats
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }
}

#[cfg(test)]
mod tests {
    use super::super::prepare::prepare_dip_svg;
    use super::super::protocol::ParameterValue;
    use super::super::test_util::{color, dynamic_definition};
    use super::*;
    use std::path::Path;

    fn prepared(label: &str) -> Arc<PreparedDipIcon> {
        let definition = dynamic_definition("icon.svg", vec![("color", color("#E9E8DF"))]);
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:dip="urn:dip:1" viewBox="0 0 10 10"><rect width="10" height="10" data-label="{label}" dip:bind="color" dip:target="fill"/></svg>"##
        );
        Arc::new(
            prepare_dip_svg(svg.as_bytes(), Path::new("icon.svg"), label, &definition)
                .expect("fixture prepares"),
        )
    }

    fn key(theme: &str, icon: &str) -> PreparedKey {
        PreparedKey {
            theme_root: PathBuf::from(theme),
            icon_id: icon.to_owned(),
            asset: AssetIdentity {
                path: PathBuf::from(format!("/assets/{icon}.svg")),
                len: 10,
                modified: Some(1),
            },
        }
    }

    #[test]
    fn empty_cache_reports_a_miss() {
        let mut cache = PreparedCache::new(2);
        assert!(cache.get(&key("/a", "icon")).is_none());
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn inserted_entries_hit() {
        let mut cache = PreparedCache::new(2);
        let icon = prepared("one");
        assert!(cache.insert(key("/a", "icon"), icon.clone()));
        let hit = cache.get(&key("/a", "icon")).expect("hit");
        assert!(Arc::ptr_eq(&hit, &icon));
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 0);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn icon_ids_and_themes_are_distinct() {
        let mut cache = PreparedCache::new(4);
        let a = prepared("a");
        let b = prepared("b");
        let c = prepared("c");
        cache.insert(key("/theme-a", "icon"), a);
        cache.insert(key("/theme-a", "other"), b);
        cache.insert(key("/theme-b", "icon"), c);

        assert_eq!(cache.len(), 3);
        assert!(cache.get(&key("/theme-a", "icon")).is_some());
        assert!(cache.get(&key("/theme-a", "other")).is_some());
        assert!(cache.get(&key("/theme-b", "icon")).is_some());
    }

    #[test]
    fn asset_revision_is_part_of_the_key() {
        let mut cache = PreparedCache::new(4);
        let mut first = key("/a", "icon");
        let mut second = first.clone();
        second.asset.len = 11;
        cache.insert(first.clone(), prepared("first"));

        assert!(cache.get(&first).is_some());
        assert!(cache.get(&second).is_none());

        first.asset.modified = Some(2);
        assert!(cache.get(&first).is_none());
    }

    #[test]
    fn capacity_evicts_the_least_recently_used_entry() {
        let mut cache = PreparedCache::new(1);
        cache.insert(key("/a", "one"), prepared("one"));
        cache.insert(key("/a", "two"), prepared("two"));
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key("/a", "one")).is_none());
        assert!(cache.get(&key("/a", "two")).is_some());
        assert_eq!(cache.stats().evictions, 1);
    }

    #[test]
    fn hits_refresh_recency() {
        let mut cache = PreparedCache::new(2);
        cache.insert(key("/a", "one"), prepared("one"));
        cache.insert(key("/a", "two"), prepared("two"));

        assert!(cache.get(&key("/a", "one")).is_some());
        cache.insert(key("/a", "three"), prepared("three"));

        assert!(cache.get(&key("/a", "one")).is_some());
        assert!(cache.get(&key("/a", "two")).is_none());
        assert!(cache.get(&key("/a", "three")).is_some());
    }

    #[test]
    fn replacement_keeps_one_entry_and_updates_the_value() {
        let mut cache = PreparedCache::new(2);
        let first = prepared("first");
        let second = prepared("second");
        cache.insert(key("/a", "icon"), first);
        cache.insert(key("/a", "icon"), second.clone());

        assert_eq!(cache.len(), 1);
        let hit = cache.get(&key("/a", "icon")).unwrap();
        assert!(Arc::ptr_eq(&hit, &second));
        assert_eq!(cache.stats().evictions, 0);
    }

    #[test]
    fn zero_capacity_never_caches() {
        let mut cache = PreparedCache::new(0);
        assert!(!cache.insert(key("/a", "icon"), prepared("icon")));
        assert!(cache.get(&key("/a", "icon")).is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn clear_resets_entries_and_stats() {
        let mut cache = PreparedCache::new(2);
        cache.insert(key("/a", "one"), prepared("one"));
        let _ = cache.get(&key("/a", "one"));
        let _ = cache.get(&key("/a", "missing"));
        cache.clear();

        assert!(cache.is_empty());
        assert_eq!(cache.stats(), CacheStats::default());
    }

    #[test]
    fn stats_count_hits_misses_and_evictions_exactly() {
        let mut cache = PreparedCache::new(1);
        assert!(cache.get(&key("/a", "one")).is_none());
        cache.insert(key("/a", "one"), prepared("one"));
        assert!(cache.get(&key("/a", "one")).is_some());
        assert!(cache.get(&key("/a", "one")).is_some());
        cache.insert(key("/a", "two"), prepared("two"));
        assert!(cache.get(&key("/a", "one")).is_none());
        assert!(cache.get(&key("/a", "two")).is_some());

        let stats = cache.stats();
        assert_eq!(stats.hits, 3);
        assert_eq!(stats.misses, 2);
        assert_eq!(stats.evictions, 1);
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 0);
    }

    #[test]
    fn default_capacity_is_named_and_stable() {
        let cache = PreparedCache::with_default_capacity();
        assert_eq!(cache.capacity(), DEFAULT_PREPARED_CAPACITY);
        assert_eq!(DEFAULT_PREPARED_CAPACITY, 64);
    }

    #[test]
    fn keys_compare_and_hash_by_value() {
        use std::collections::HashSet;

        let first = key("/a", "icon");
        let second = key("/a", "icon");
        assert_eq!(first, second);
        let mut set = HashSet::new();
        set.insert(first);
        assert!(set.contains(&second));
    }

    #[test]
    fn preparation_failures_are_not_inserted_by_callers() {
        // The cache has no fallible insert path: callers only insert after a
        // successful preparation. This test documents that an empty cache
        // remains empty when preparation fails.
        let mut cache = PreparedCache::new(2);
        let definition = dynamic_definition("icon.svg", vec![("color", color("#E9E8DF"))]);
        let result = prepare_dip_svg(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"></svg>",
            Path::new("icon.svg"),
            "icon",
            &definition,
        );
        assert!(result.is_err());
        assert!(cache.get(&key("/a", "icon")).is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn numeric_values_are_not_needed_for_key_identity() {
        // Guard against accidentally including mutable parameter state in the
        // prepared key: the same icon/theme/asset key hits regardless of the
        // values a caller later renders.
        let mut cache = PreparedCache::new(2);
        cache.insert(key("/a", "icon"), prepared("icon"));
        let values = [("color", ParameterValue::String("#000000".into()))];
        let _ = values;
        assert!(cache.get(&key("/a", "icon")).is_some());
    }
}
