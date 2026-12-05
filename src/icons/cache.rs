//! Shared cache observability types.

/// Snapshot of cache counters.
///
/// `bytes` is meaningful only for caches that estimate memory use; prepared
/// icons report zero because they do not own raster memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: usize,
}
