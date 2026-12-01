//! Allocation tracker: records every tagged allocation with size and tag,
//! maintaining totals, peaks, and per-tag breakdowns.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Per-tag allocation state.
#[derive(Debug, Default)]
struct TagState {
    bytes: AtomicU64,
    allocs: AtomicU64,
    deallocs: AtomicU64,
}

/// The global tracker.
pub struct Tracker {
    total: AtomicU64,
    peak: AtomicU64,
    allocs: AtomicU64,
    deallocs: AtomicU64,
    tags: Mutex<HashMap<String, TagState>>,
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            total: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            allocs: AtomicU64::new(0),
            deallocs: AtomicU64::new(0),
            tags: Mutex::new(HashMap::new()),
        }
    }

    /// Record `bytes` allocated under `tag`.
    pub fn alloc(&self, tag: &str, bytes: usize) {
        let bytes = bytes as u64;
        self.total.fetch_add(bytes, Ordering::Relaxed);
        self.allocs.fetch_add(1, Ordering::Relaxed);
        // Update peak (best-effort, monotonic).
        loop {
            let cur = self.peak.load(Ordering::Relaxed);
            if bytes == 0 || cur >= self.total.load(Ordering::Relaxed) {
                break;
            }
            if self
                .peak
                .compare_exchange_weak(cur, self.total.load(Ordering::Relaxed), Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
        }
        let mut tags = self.tags.lock().unwrap_or_else(|e| e.into_inner());
        let state = tags.entry(tag.to_string()).or_default();
        state.bytes.fetch_add(bytes, Ordering::Relaxed);
        state.allocs.fetch_add(1, Ordering::Relaxed);
    }

    /// Record `bytes` deallocated under `tag`.
    pub fn dealloc(&self, tag: &str, bytes: usize) {
        let bytes = bytes as u64;
        self.total.fetch_sub(bytes, Ordering::Relaxed);
        self.deallocs.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut tags) = self.tags.lock() {
            if let Some(state) = tags.get_mut(tag) {
                state.bytes.fetch_sub(bytes, Ordering::Relaxed);
                state.deallocs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Current bytes in use.
    pub fn used_bytes(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Peak bytes since start.
    pub fn peak_bytes(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    /// Snapshot of all tracker state.
    pub fn snapshot(&self) -> super::RamSnapshot {
        let tags = self
            .tags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.bytes.load(Ordering::Relaxed)))
            .collect();
        super::RamSnapshot {
            used_bytes: self.used_bytes(),
            peak_bytes: self.peak_bytes(),
            alloc_count: self.allocs.load(Ordering::Relaxed),
            dealloc_count: self.deallocs.load(Ordering::Relaxed),
            tags,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_increases_used() {
        let t = Tracker::new();
        let before = t.used_bytes();
        t.alloc("a", 100);
        assert_eq!(t.used_bytes(), before + 100);
    }

    #[test]
    fn dealloc_decreases_used() {
        let t = Tracker::new();
        t.alloc("a", 100);
        t.dealloc("a", 100);
        assert_eq!(t.used_bytes(), 0);
    }

    #[test]
    fn peak_tracks_maximum() {
        let t = Tracker::new();
        t.alloc("a", 50);
        let p1 = t.peak_bytes();
        t.alloc("a", 200);
        assert!(t.peak_bytes() >= p1 + 50);
    }
}
