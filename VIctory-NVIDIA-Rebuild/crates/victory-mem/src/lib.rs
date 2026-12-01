//! RAM management: explicit budgets, allocation tracking, reusable pools,
//! bounded caches, eviction, back-pressure, and growth detection.
//!
//! Every allocation in the port goes through a tracked context so memory
//! consumption stays predictable and within the configured budget.

pub mod budget;
pub mod cache;
pub mod guard;
pub mod pool;
pub mod tracker;

use std::sync::OnceLock;

/// Global allocation tracker (one per process). Records every tagged
/// allocation so RAM usage is always visible to diagnostics.
static TRACKER: OnceLock<tracker::Tracker> = OnceLock::new();

/// Report a tagged allocation of `bytes` to the global tracker.
pub fn alloc(tag: &str, bytes: usize) {
    TRACKER.get_or_init(|| tracker::Tracker::new()).alloc(tag, bytes);
}

/// Report a tagged deallocation of `bytes`.
pub fn dealloc(tag: &str, bytes: usize) {
    TRACKER.get_or_init(|| tracker::Tracker::new()).dealloc(tag, bytes);
}

/// Snapshot of current RAM usage.
#[derive(Debug, Clone, Default)]
pub struct RamSnapshot {
    pub used_bytes: u64,
    pub peak_bytes: u64,
    pub alloc_count: u64,
    pub dealloc_count: u64,
    pub tags: Vec<(String, u64)>,
}

/// Return a snapshot of current RAM usage.
pub fn snapshot() -> RamSnapshot {
    TRACKER.get_or_init(|| tracker::Tracker::new()).snapshot()
}

/// Return the total bytes currently allocated.
pub fn used_bytes() -> u64 {
    TRACKER.get_or_init(|| tracker::Tracker::new()).used_bytes()
}

/// Return the peak bytes allocated since start.
pub fn peak_bytes() -> u64 {
    TRACKER.get_or_init(|| tracker::Tracker::new()).peak_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_records_alloc_and_dealloc() {
        alloc("test", 1024);
        let s = snapshot();
        assert!(s.used_bytes >= 1024);
        dealloc("test", 1024);
        let s2 = snapshot();
        // used may not drop below previous allocs from other tests; just
        // ensure dealloc does not panic and count increased.
        assert!(s2.dealloc_count >= s.dealloc_count + 1);
    }

    #[test]
    fn peak_is_monotonic() {
        let p1 = peak_bytes();
        alloc("peak-test", 1 << 20);
        let p2 = peak_bytes();
        assert!(p2 >= p1);
    }
}
