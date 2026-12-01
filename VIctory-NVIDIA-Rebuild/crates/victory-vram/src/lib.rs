//! VRAM management: budget, residency, streaming, eviction, and deduplication
//! for an 8 GiB RTX 3060 Ti.
//!
//! Game resources are capped at a configurable budget (default 6 GiB of 8,
//! leaving headroom for the OS, driver, and frame generation). Resources are
//! tracked resident/evicted; only resident resources are bound to command
//! buffers. Cold resources are evicted under pressure; duplicates are merged
//! by content hash.

pub mod budget;
pub mod eviction;
pub mod residency;
pub mod streaming;

use std::sync::atomic::{AtomicU64, Ordering};

/// Total VRAM currently resident (tracked by this subsystem).
static RESIDENT_BYTES: AtomicU64 = AtomicU64::new(0);
/// Total VRAM ever allocated (high-water).
static VRAM_HIGH_WATER: AtomicU64 = AtomicU64::new(0);
pub fn resident_add(bytes: u64) {
    let mut cur = RESIDENT_BYTES.load(Ordering::Relaxed);
    let mut next = cur.saturating_add(bytes);
    while RESIDENT_BYTES
        .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        cur = RESIDENT_BYTES.load(Ordering::Relaxed);
        next = cur.saturating_add(bytes);
    }
    let mut hw = VRAM_HIGH_WATER.load(Ordering::Relaxed);
    while next > hw
        && VRAM_HIGH_WATER
            .compare_exchange_weak(hw, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        hw = VRAM_HIGH_WATER.load(Ordering::Relaxed);
    }
}

/// Record that `bytes` of GPU memory were evicted/freed.
pub fn resident_sub(bytes: u64) {
    RESIDENT_BYTES.fetch_sub(bytes, Ordering::Release);
}

/// Current resident bytes.
pub fn resident_bytes() -> u64 {
    RESIDENT_BYTES.load(Ordering::Relaxed)
}

/// High-water resident bytes.
pub fn high_water_bytes() -> u64 {
    VRAM_HIGH_WATER.load(Ordering::Relaxed)
}

/// Snapshot of VRAM state.
#[derive(Debug, Clone, Default)]
pub struct VramSnapshot {
    pub resident_bytes: u64,
    pub high_water_bytes: u64,
    pub budget_bytes: u64,
    pub usage_fraction: f64,
}

/// Build a snapshot against `budget_bytes`.
pub fn snapshot(budget_bytes: u64) -> VramSnapshot {
    let resident = resident_bytes();
    VramSnapshot {
        resident_bytes: resident,
        high_water_bytes: high_water_bytes(),
        budget_bytes,
        usage_fraction: if budget_bytes > 0 {
            resident as f64 / budget_bytes as f64
        } else {
            0.0
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_add_and_sub() {
        resident_add(1024);
        assert_eq!(resident_bytes(), 1024);
        resident_sub(512);
        assert_eq!(resident_bytes(), 512);
        assert_eq!(high_water_bytes(), 1024);
    }
}
