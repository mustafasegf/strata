use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::RwLock;

/// Block size for caching (64KB)
const BLOCK_SIZE: u64 = 64 * 1024;

/// Cache key combining path and block number
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CacheKey {
    path: String,
    block: u64,
}

/// Cache entry with data and LRU timestamp
struct CacheEntry {
    data: Vec<u8>,
    last_access: u64,
}

/// Simple LRU cache for file blocks
pub struct CacheLayer {
    #[allow(dead_code)]
    cache_path: PathBuf,
    max_size: u64,
    current_size: AtomicU64,
    access_counter: AtomicU64,
    entries: RwLock<HashMap<CacheKey, CacheEntry>>,
}

impl CacheLayer {
    pub fn new(cache_path: PathBuf, max_size: u64) -> Self {
        Self {
            cache_path,
            max_size,
            current_size: AtomicU64::new(0),
            access_counter: AtomicU64::new(0),
            entries: RwLock::new(HashMap::new()),
        }
    }

    /// Get data from cache if available
    pub async fn get(&self, path: &str, offset: u64, size: u32) -> Option<Vec<u8>> {
        let start_block = offset / BLOCK_SIZE;
        let end_block = (offset + size as u64 - 1) / BLOCK_SIZE;

        // For now, only handle single-block reads from cache
        if start_block != end_block {
            return None;
        }

        let key = CacheKey {
            path: path.to_string(),
            block: start_block,
        };

        let entries = self.entries.read().await;
        if let Some(entry) = entries.get(&key) {
            let block_offset = (offset % BLOCK_SIZE) as usize;
            let available = entry.data.len().saturating_sub(block_offset);
            let read_size = std::cmp::min(size as usize, available);

            if read_size > 0 {
                return Some(entry.data[block_offset..block_offset + read_size].to_vec());
            }
        }

        None
    }

    /// Put data into cache
    pub async fn put(&self, path: &str, offset: u64, data: &[u8]) {
        if data.is_empty() {
            return;
        }

        // Calculate which blocks this data spans
        let start_block = offset / BLOCK_SIZE;
        let block_offset = offset % BLOCK_SIZE;

        // Only cache if data starts at block boundary and is full block or smaller
        if block_offset != 0 {
            return;
        }

        // Only cache complete blocks or partial blocks at end of file
        if data.len() > BLOCK_SIZE as usize {
            return;
        }

        let key = CacheKey {
            path: path.to_string(),
            block: start_block,
        };

        let access_time = self.access_counter.fetch_add(1, Ordering::Relaxed);

        // Check if we need to evict
        let data_size = data.len() as u64;
        if self.current_size.load(Ordering::Relaxed) + data_size > self.max_size {
            self.evict(data_size).await;
        }

        let mut entries = self.entries.write().await;

        // Remove old entry if exists
        if let Some(old) = entries.remove(&key) {
            self.current_size.fetch_sub(old.data.len() as u64, Ordering::Relaxed);
        }

        entries.insert(
            key,
            CacheEntry {
                data: data.to_vec(),
                last_access: access_time,
            },
        );
        self.current_size.fetch_add(data_size, Ordering::Relaxed);
    }

    /// Evict old entries to make room
    async fn evict(&self, needed: u64) {
        let mut entries = self.entries.write().await;

        // Collect entries sorted by last_access
        let mut sorted: Vec<_> = entries
            .iter()
            .map(|(k, v)| (k.clone(), v.last_access, v.data.len() as u64))
            .collect();
        sorted.sort_by_key(|(_, access, _)| *access);

        let mut freed = 0u64;
        let target = needed + (self.max_size / 10); // Free 10% extra

        for (key, _, size) in sorted {
            if freed >= target {
                break;
            }
            if entries.remove(&key).is_some() {
                freed += size;
                self.current_size.fetch_sub(size, Ordering::Relaxed);
            }
        }
    }

    /// Clear all cache entries
    #[allow(dead_code)]
    pub async fn clear(&self) {
        let mut entries = self.entries.write().await;
        entries.clear();
        self.current_size.store(0, Ordering::Relaxed);
    }
}
