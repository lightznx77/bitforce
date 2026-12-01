//! RAM budget enforcement: hard budget, eviction watermark, and
//! back-pressure when the budget is approached.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Outcome of an allocation attempt against the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocDecision {
    /// Allocation is allowed.
    Allow,
    /// Allocation is allowed but budget is near the eviction watermark.
    AllowNearWatermark,
    /// Allocation is denied: back-pressure, caller should free or wait.
    DenyBudgetExceeded,
}

/// The RAM budget enforcer. Tracks used bytes against a configured budget and
/// reports decisions so callers can apply back-pressure before exceeding it.
pub struct Budget {
    budget_bytes: u64,
    eviction_watermark: f64, // 0..1
    used: AtomicU64,
    /// Set when eviction is in progress (callers may wait briefly).
    evicting: AtomicBool,
    /// Total bytes denied (for diagnostics).
    denied: AtomicU64,
}

impl Budget {
    /// Create a budget of `budget_bytes` with eviction starting at
    /// `eviction_watermark` (0..1) of it.
    pub fn new(budget_bytes: u64, eviction_watermark: f64) -> Self {
        assert!(budget_bytes > 0);
        assert!((0.0..=1.0).contains(&eviction_watermark));
        Self {
            budget_bytes,
            eviction_watermark,
            used: AtomicU64::new(0),
            evicting: AtomicBool::new(false),
            denied: AtomicU64::new(0),
        }
    }

    /// Query whether `bytes` may be allocated right now, without reserving it.
    pub fn decide(&self, bytes: u64) -> AllocDecision {
        let used = self.used.load(Ordering::Relaxed);
        let projected = used.saturating_add(bytes);
        if projected > self.budget_bytes {
            self.denied.fetch_add(1, Ordering::Relaxed);
            return AllocDecision::DenyBudgetExceeded;
        }
        let frac = projected as f64 / self.budget_bytes as f64;
        if frac >= self.eviction_watermark {
            AllocDecision::AllowNearWatermark
        } else {
            AllocDecision::Allow
        }
    }

    /// Reserve `bytes` against the budget. Returns true if reserved.
    /// Callers should pair this with `release` when the memory is freed.
    pub fn reserve(&self, bytes: u64) -> bool {
        loop {
            let used = self.used.load(Ordering::Relaxed);
            let projected = used.saturating_add(bytes);
            if projected > self.budget_bytes {
                self.denied.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            if self
                .used
                .compare_exchange_weak(used, projected, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }

    /// Release previously-reserved `bytes`.
    pub fn release(&self, bytes: u64) {
        self.used.fetch_sub(bytes, Ordering::Release);
    }

    /// Current reserved bytes.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// Total budget bytes.
    pub fn budget(&self) -> u64 {
        self.budget_bytes
    }

    /// Total allocations denied due to budget.
    pub fn denied(&self) -> u64 {
        self.denied.load(Ordering::Relaxed)
    }

    /// Mark eviction as in progress.
    pub fn set_evicting(&self, v: bool) {
        self.evicting.store(v, Ordering::Release);
    }

    /// Whether eviction is currently in progress.
    pub fn is_evicting(&self) -> bool {
        self.evicting.load(Ordering::Acquire)
    }

    /// Usage fraction (0..1).
    pub fn usage_fraction(&self) -> f64 {
        self.used.load(Ordering::Relaxed) as f64 / self.budget_bytes as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_under_budget() {
        let b = Budget::new(1024, 0.9);
        assert_eq!(b.decide(500), AllocDecision::Allow);
        assert!(b.reserve(500));
    }

    #[test]
    fn deny_over_budget() {
        let b = Budget::new(1024, 0.9);
        assert!(b.reserve(1024));
        assert!(!b.reserve(1));
        assert_eq!(b.decide(1), AllocDecision::DenyBudgetExceeded);
        assert_eq!(b.denied(), 2);
    }

    #[test]
    fn near_watermark() {
        let b = Budget::new(1000, 0.9);
        assert_eq!(b.decide(900), AllocDecision::AllowNearWatermark);
        assert_eq!(b.decide(899), AllocDecision::Allow);
    }

    #[test]
    fn release_frees_budget() {
        let b = Budget::new(1024, 0.9);
        assert!(b.reserve(1024));
        b.release(512);
        assert!(b.reserve(512));
    }
}
