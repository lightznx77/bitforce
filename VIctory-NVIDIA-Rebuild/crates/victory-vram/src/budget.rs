//! VRAM budget enforcement.
//!
//! Mirrors `victory-mem::budget` but for GPU memory, with a
//! back-pressure watermark that pauses uploads when VRAM is nearly full.

use std::sync::atomic::{AtomicU64, Ordering};

/// Outcome of a VRAM allocation attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VramDecision {
    Allow,
    AllowNearWatermark,
    DenyBudgetExceeded,
}

/// Enforces a VRAM budget using the global resident tracker in `victory-vram`.
pub struct VramBudget {
    budget_bytes: u64,
    eviction_watermark: f64,
    backpressure_watermark: f64,
    denied: AtomicU64,
}

impl VramBudget {
    pub fn new(
        budget_bytes: u64,
        eviction_watermark: f64,
        backpressure_watermark: f64,
    ) -> Self {
        assert!(budget_bytes > 0);
        assert!((0.0..=1.0).contains(&eviction_watermark));
        assert!((0.0..=1.0).contains(&backpressure_watermark));
        Self {
            budget_bytes,
            eviction_watermark,
            backpressure_watermark,
            denied: AtomicU64::new(0),
        }
    }

    /// Query whether `bytes` may be made resident right now.
    pub fn decide(&self, bytes: u64) -> VramDecision {
        let resident = crate::resident_bytes();
        let projected = resident.saturating_add(bytes);
        if projected > self.budget_bytes {
            self.denied.fetch_add(1, Ordering::Relaxed);
            return VramDecision::DenyBudgetExceeded;
        }
        let frac = projected as f64 / self.budget_bytes as f64;
        if frac >= self.backpressure_watermark {
            VramDecision::AllowNearWatermark
        } else if frac >= self.eviction_watermark {
            VramDecision::AllowNearWatermark
        } else {
            VramDecision::Allow
        }
    }

    pub fn budget(&self) -> u64 {
        self.budget_bytes
    }

    /// Eviction watermark fraction (0..1).
    pub fn eviction_watermark(&self) -> f64 {
        self.eviction_watermark
    }

    pub fn resident(&self) -> u64 {
        crate::resident_bytes()
    }

    pub fn usage_fraction(&self) -> f64 {
        crate::resident_bytes() as f64 / self.budget_bytes as f64
    }

    pub fn denied(&self) -> u64 {
        self.denied.load(Ordering::Relaxed)
    }

    /// Returns `true` if eviction should be triggered now.
    pub fn should_evict(&self) -> bool {
        self.usage_fraction() >= self.eviction_watermark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_under_budget() {
        let b = VramBudget::new(1024, 0.85, 0.95);
        assert_eq!(b.decide(500), VramDecision::Allow);
    }

    #[test]
    fn deny_over_budget() {
        let b = VramBudget::new(100, 0.85, 0.95);
        assert_eq!(b.decide(150), VramDecision::DenyBudgetExceeded);
        assert_eq!(b.denied(), 1);
    }

    #[test]
    fn usage_fraction() {
        let start = crate::resident_bytes();
        crate::resident_add(500);
        let b = VramBudget::new(1000, 0.85, 0.95);
        let expected = (start + 500) as f64 / 1000.0;
        assert!((b.usage_fraction() - expected).abs() < 0.001);
        crate::resident_sub(500);
    }
}
