//! Bounded LRU cache of rasterized DIP icons.
//!
//! The key includes the complete effective parameter state, the output
//! dimensions, and the prepared identity (collection root, icon ID, and asset
//! revision). Values are Cairo image surfaces; memory is estimated from the
//! surface stride and height.

use std::collections::HashMap;

use cairo::ImageSurface;

use super::cache::CacheStats;
use super::prepared_cache::PreparedKey;
use super::protocol::{ParameterValue, ParameterValues};

/// Default maximum number of raster entries.
pub const DEFAULT_RASTER_ENTRIES: usize = 32;

/// Default estimated-memory budget: 8 MiB.
pub const DEFAULT_RASTER_BYTES: usize = 8 * 1024 * 1024;

/// Deterministic, unambiguous fingerprint of a complete parameter state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StateFingerprint(String);

impl StateFingerprint {
    /// Build a fingerprint from a complete parameter map.
    ///
    /// The encoding uses length prefixes and type tags so distinct states can
    /// never collide through delimiter ambiguity. `BTreeMap` iteration makes
    /// insertion order irrelevant. Negative zero is normalized and non-finite
    /// values are encoded by their bit pattern.
    pub fn new(values: &ParameterValues) -> Self {
        let mut encoded = String::new();
        for (name, value) in values {
            encoded.push_str(&format!("{}:", name.len()));
            encoded.push_str(name);
            match value {
                ParameterValue::Boolean(value) => {
                    encoded.push_str(if *value { "b1" } else { "b0" });
                }
                ParameterValue::Number(value) => {
                    let normalized = if *value == 0.0 { 0.0 } else { *value };
                    encoded.push_str(&format!("n{:016x}", normalized.to_bits()));
                }
                ParameterValue::String(value) => {
                    encoded.push_str(&format!("s{}:{}", value.len(), value));
                }
            }
            encoded.push(';');
        }
        Self(encoded)
    }

    /// The encoded fingerprint.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Cache key for one rendered state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RasterKey {
    pub prepared: PreparedKey,
    pub width: u32,
    pub height: u32,
    pub state: StateFingerprint,
}

struct Entry {
    surface: ImageSurface,
    bytes: usize,
    last_used: u64,
}

/// Bounded LRU raster cache.
pub struct RasterCache {
    max_entries: usize,
    max_bytes: usize,
    entries: HashMap<RasterKey, Entry>,
    bytes: usize,
    tick: u64,
    stats: CacheStats,
}

impl RasterCache {
    /// Create a cache with explicit entry and estimated-memory limits.
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries,
            max_bytes,
            entries: HashMap::new(),
            bytes: 0,
            tick: 0,
            stats: CacheStats::default(),
        }
    }

    /// Create a cache with the named defaults (32 entries, 8 MiB).
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_RASTER_ENTRIES, DEFAULT_RASTER_BYTES)
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Estimated bytes currently retained.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Look up a surface, updating LRU recency.
    pub fn get(&mut self, key: &RasterKey) -> Option<ImageSurface> {
        let tick = self.tick + 1;
        match self.entries.get_mut(key) {
            Some(entry) => {
                self.tick = tick;
                entry.last_used = tick;
                self.stats.hits += 1;
                Some(entry.surface.clone())
            }
            None => {
                self.stats.misses += 1;
                None
            }
        }
    }

    /// Insert a surface if it fits. Returns whether it was cached.
    pub fn insert(&mut self, key: RasterKey, surface: ImageSurface) -> bool {
        if self.max_entries == 0 || self.max_bytes == 0 {
            return false;
        }

        let bytes = surface_bytes(&surface);
        if bytes > self.max_bytes {
            return false;
        }

        let tick = self.next_tick();

        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous.bytes);
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.bytes.saturating_add(bytes) > self.max_bytes)
        {
            // The loop condition guarantees a non-empty map.
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
                .expect("non-empty cache has a least-recently-used entry");
            let removed = self
                .entries
                .remove(&victim)
                .expect("selected cache entry exists");
            self.bytes = self.bytes.saturating_sub(removed.bytes);
            self.stats.evictions += 1;
        }

        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            Entry {
                surface,
                bytes,
                last_used: tick,
            },
        );
        true
    }

    /// Remove every entry and reset counters.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.tick = 0;
        self.stats = CacheStats::default();
    }

    /// Current counters.
    pub fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            bytes: self.bytes,
            ..self.stats
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }
}

fn surface_bytes(surface: &ImageSurface) -> usize {
    let stride = usize::try_from(surface.stride()).unwrap_or(0);
    let height = usize::try_from(surface.height()).unwrap_or(0);
    stride.saturating_mul(height)
}

#[cfg(test)]
mod tests {
    use super::super::resolve::AssetIdentity;
    use super::super::test_util::values;
    use super::*;
    use cairo::{Context, Format};
    use std::path::PathBuf;

    fn prepared(icon: &str) -> PreparedKey {
        PreparedKey {
            theme_root: PathBuf::from("/theme"),
            icon_id: icon.to_owned(),
            asset: AssetIdentity {
                path: PathBuf::from(format!("/theme/{icon}.svg")),
                len: 10,
                modified: Some(1),
            },
        }
    }

    fn state(pairs: &[(&str, ParameterValue)]) -> StateFingerprint {
        StateFingerprint::new(&values(pairs))
    }

    fn key(icon: &str, width: u32, height: u32, state: &StateFingerprint) -> RasterKey {
        RasterKey {
            prepared: prepared(icon),
            width,
            height,
            state: state.clone(),
        }
    }

    fn surface(width: i32, height: i32, red: f64) -> ImageSurface {
        let surface = ImageSurface::create(Format::ARgb32, width, height).unwrap();
        let cr = Context::new(&surface).unwrap();
        cr.set_source_rgba(red, 0.0, 0.0, 1.0);
        cr.paint().unwrap();
        surface
    }

    fn first_pixel(surface: &ImageSurface) -> [u8; 4] {
        let mut pixel = [0_u8; 4];
        surface
            .with_data(|data| pixel.copy_from_slice(&data[..4]))
            .unwrap();
        pixel
    }

    #[test]
    fn empty_cache_reports_a_miss() {
        let mut cache = RasterCache::new(2, 1024);
        assert!(cache.get(&key("icon", 16, 16, &state(&[]))).is_none());
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn inserted_surfaces_hit_and_match_pixels() {
        let mut cache = RasterCache::new(2, 1024);
        let key = key("icon", 4, 4, &state(&[]));
        cache.insert(key.clone(), surface(4, 4, 1.0));

        let hit = cache.get(&key).expect("hit");
        assert_eq!(hit.width(), 4);
        assert_eq!(hit.height(), 4);
        assert_eq!(first_pixel(&hit), [0, 0, 255, 255]);
        assert_eq!(cache.stats().hits, 1);
    }

    #[test]
    fn dimensions_are_part_of_the_key() {
        let mut cache = RasterCache::new(4, 1 << 20);
        let state = state(&[]);
        cache.insert(key("icon", 16, 16, &state), surface(16, 16, 1.0));
        assert!(cache.get(&key("icon", 16, 16, &state)).is_some());
        assert!(cache.get(&key("icon", 32, 32, &state)).is_none());
    }

    #[test]
    fn states_are_part_of_the_key() {
        let mut cache = RasterCache::new(4, 1 << 20);
        let a = state(&[("level", ParameterValue::Number(10.0))]);
        let b = state(&[("level", ParameterValue::Number(20.0))]);
        cache.insert(key("icon", 16, 16, &a), surface(16, 16, 1.0));
        assert!(cache.get(&key("icon", 16, 16, &a)).is_some());
        assert!(cache.get(&key("icon", 16, 16, &b)).is_none());
    }

    #[test]
    fn icons_and_themes_are_part_of_the_key() {
        let mut cache = RasterCache::new(4, 1 << 20);
        let state = state(&[]);
        cache.insert(key("one", 16, 16, &state), surface(16, 16, 1.0));
        assert!(cache.get(&key("two", 16, 16, &state)).is_none());

        let mut other_theme = prepared("one");
        other_theme.theme_root = PathBuf::from("/other");
        assert!(cache
            .get(&RasterKey {
                prepared: other_theme,
                width: 16,
                height: 16,
                state: state.clone(),
            })
            .is_none());
    }

    #[test]
    fn fingerprint_is_independent_of_map_order() {
        let a = values(&[
            ("a", ParameterValue::Number(1.0)),
            ("b", ParameterValue::String("x".into())),
        ]);
        let b = values(&[
            ("b", ParameterValue::String("x".into())),
            ("a", ParameterValue::Number(1.0)),
        ]);
        assert_eq!(StateFingerprint::new(&a), StateFingerprint::new(&b));
    }

    #[test]
    fn fingerprint_normalizes_negative_zero() {
        let zero = state(&[("n", ParameterValue::Number(0.0))]);
        let negative = state(&[("n", ParameterValue::Number(-0.0))]);
        assert_eq!(zero, negative);
    }

    #[test]
    fn fingerprint_distinguishes_non_finite_values() {
        let nan = state(&[("n", ParameterValue::Number(f64::NAN))]);
        let inf = state(&[("n", ParameterValue::Number(f64::INFINITY))]);
        let neg_inf = state(&[("n", ParameterValue::Number(f64::NEG_INFINITY))]);
        let zero = state(&[("n", ParameterValue::Number(0.0))]);
        assert_ne!(nan, inf);
        assert_ne!(nan, neg_inf);
        assert_ne!(inf, neg_inf);
        assert_ne!(nan, zero);
    }

    #[test]
    fn fingerprint_avoids_string_delimiter_ambiguity() {
        let a = state(&[("a", ParameterValue::String("1;b=2".into()))]);
        let b = state(&[
            ("a", ParameterValue::String("1".into())),
            ("b", ParameterValue::String("2".into())),
        ]);
        assert_ne!(a, b);
    }

    #[test]
    fn fingerprint_distinguishes_value_types() {
        let boolean = state(&[("x", ParameterValue::Boolean(true))]);
        let string = state(&[("x", ParameterValue::String("true".into()))]);
        assert_ne!(boolean, string);
    }

    #[test]
    fn fingerprint_of_an_empty_state_is_stable() {
        assert_eq!(state(&[]), state(&[]));
        assert!(state(&[]).as_str().is_empty());
    }

    #[test]
    fn entry_limit_evicts_the_least_recently_used() {
        let mut cache = RasterCache::new(1, 1 << 20);
        let state = state(&[]);
        cache.insert(key("one", 4, 4, &state), surface(4, 4, 1.0));
        cache.insert(key("two", 4, 4, &state), surface(4, 4, 1.0));
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key("one", 4, 4, &state)).is_none());
        assert!(cache.get(&key("two", 4, 4, &state)).is_some());
        assert_eq!(cache.stats().evictions, 1);
    }

    #[test]
    fn hits_refresh_recency() {
        let mut cache = RasterCache::new(2, 1 << 20);
        let state = state(&[]);
        cache.insert(key("one", 4, 4, &state), surface(4, 4, 1.0));
        cache.insert(key("two", 4, 4, &state), surface(4, 4, 1.0));
        assert!(cache.get(&key("one", 4, 4, &state)).is_some());
        cache.insert(key("three", 4, 4, &state), surface(4, 4, 1.0));
        assert!(cache.get(&key("one", 4, 4, &state)).is_some());
        assert!(cache.get(&key("two", 4, 4, &state)).is_none());
    }

    #[test]
    fn memory_budget_evicts_until_the_new_surface_fits() {
        let probe = surface(4, 4, 1.0);
        let bytes = surface_bytes(&probe);
        let mut cache = RasterCache::new(10, bytes * 2);
        let state = state(&[]);
        cache.insert(key("one", 4, 4, &state), probe);
        cache.insert(key("two", 4, 4, &state), surface(4, 4, 1.0));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), bytes * 2);

        cache.insert(key("three", 4, 4, &state), surface(4, 4, 1.0));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), bytes * 2);
        assert_eq!(cache.stats().evictions, 1);
    }

    #[test]
    fn a_surface_equal_to_the_budget_is_cached() {
        let probe = surface(4, 4, 1.0);
        let bytes = surface_bytes(&probe);
        let mut cache = RasterCache::new(1, bytes);
        assert!(cache.insert(key("icon", 4, 4, &state(&[])), probe));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_surface_one_byte_over_budget_is_not_cached() {
        let probe = surface(4, 4, 1.0);
        let bytes = surface_bytes(&probe);
        let mut cache = RasterCache::new(1, bytes - 1);
        assert!(!cache.insert(key("icon", 4, 4, &state(&[])), probe));
        assert!(cache.is_empty());
    }

    #[test]
    fn oversize_surfaces_are_returned_uncached() {
        let mut cache = RasterCache::new(10, 8);
        let key = key("icon", 4, 4, &state(&[]));
        assert!(!cache.insert(key.clone(), surface(4, 4, 1.0)));
        assert!(cache.get(&key).is_none());
        assert_eq!(cache.stats().evictions, 0);
    }

    #[test]
    fn replacement_adjusts_retained_bytes() {
        let small = surface(2, 2, 1.0);
        let large = surface(8, 8, 0.0);
        let small_bytes = surface_bytes(&small);
        let large_bytes = surface_bytes(&large);
        let mut cache = RasterCache::new(4, 1 << 20);
        let key = key("icon", 2, 2, &state(&[]));
        cache.insert(key.clone(), small);
        assert_eq!(cache.bytes(), small_bytes);
        cache.insert(key, large);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), large_bytes);
    }

    #[test]
    fn clear_resets_entries_bytes_and_stats() {
        let mut cache = RasterCache::new(2, 1 << 20);
        let entry_key = key("icon", 4, 4, &state(&[]));
        cache.insert(entry_key.clone(), surface(4, 4, 1.0));
        let _ = cache.get(&entry_key);
        let _ = cache.get(&key("missing", 4, 4, &state(&[])));
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.bytes(), 0);
        assert_eq!(cache.stats(), CacheStats::default());
        assert!(cache.get(&entry_key).is_none());
    }

    #[test]
    fn stats_count_hits_misses_and_evictions_exactly() {
        let mut cache = RasterCache::new(1, 1 << 20);
        let state = state(&[]);
        let one = key("one", 4, 4, &state);
        let two = key("two", 4, 4, &state);
        assert!(cache.get(&one).is_none());
        cache.insert(one.clone(), surface(4, 4, 1.0));
        assert!(cache.get(&one).is_some());
        assert!(cache.get(&one).is_some());
        cache.insert(two.clone(), surface(4, 4, 1.0));
        assert!(cache.get(&one).is_none());
        assert!(cache.get(&two).is_some());

        let stats = cache.stats();
        assert_eq!(stats.hits, 3);
        assert_eq!(stats.misses, 2);
        assert_eq!(stats.evictions, 1);
        assert_eq!(stats.entries, 1);
        assert!(stats.bytes > 0);
    }

    #[test]
    fn memory_estimate_uses_stride_times_height() {
        let probe = surface(3, 5, 1.0);
        let expected = probe.stride() as usize * probe.height() as usize;
        let mut cache = RasterCache::new(1, 1 << 20);
        cache.insert(key("icon", 3, 5, &state(&[])), probe);
        assert_eq!(cache.bytes(), expected);
    }

    #[test]
    fn zero_limits_disable_caching() {
        let mut zero_entries = RasterCache::new(0, 1 << 20);
        assert!(!zero_entries.insert(key("icon", 4, 4, &state(&[])), surface(4, 4, 1.0)));
        assert!(zero_entries.is_empty());

        let mut zero_bytes = RasterCache::new(4, 0);
        assert!(!zero_bytes.insert(key("icon", 4, 4, &state(&[])), surface(4, 4, 1.0)));
        assert!(zero_bytes.is_empty());
    }

    #[test]
    fn repeated_inserts_force_multiple_evictions() {
        let mut cache = RasterCache::new(1, 1 << 20);
        let state = state(&[]);
        for icon in ["one", "two", "three"] {
            cache.insert(key(icon, 4, 4, &state), surface(4, 4, 1.0));
        }
        assert_eq!(cache.stats().evictions, 2);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn hits_return_the_surface_for_that_exact_key() {
        let mut cache = RasterCache::new(4, 1 << 20);
        let state = state(&[]);
        cache.insert(key("red", 4, 4, &state), surface(4, 4, 1.0));
        cache.insert(key("green", 4, 4, &state), surface(4, 4, 0.0));

        let red = cache.get(&key("red", 4, 4, &state)).unwrap();
        let green = cache.get(&key("green", 4, 4, &state)).unwrap();
        assert_eq!(first_pixel(&red), [0, 0, 255, 255]);
        assert_eq!(first_pixel(&green), [0, 0, 0, 255]);
    }

    #[test]
    fn defaults_are_named_and_stable() {
        let cache = RasterCache::with_defaults();
        assert_eq!(cache.max_entries(), 32);
        assert_eq!(cache.max_bytes(), 8 * 1024 * 1024);
        assert_eq!(DEFAULT_RASTER_ENTRIES, 32);
        assert_eq!(DEFAULT_RASTER_BYTES, 8 * 1024 * 1024);
    }
}
