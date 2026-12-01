//! RAM growth detection.
//!
//! Watches the allocation rate over a rolling window and flags when RAM is
//! growing faster than expected, so the system can trigger eviction or
//! back-pressure before the hard budget is hit.

use std::time::{Duration, Instant};

/// Samples of (timestamp, used_bytes) taken at the reporting interval.
struct Sample {
    instant: Instant,
    bytes: u64,
}

/// Tracks recent allocation growth. Returns a `GrowthSignal` each time
/// `observe` is called with the current used-bytes.
pub struct GrowthGuard {
    window: Duration,
    samples: Vec<Sample>,
    last_bytes: u64,
    warn_fraction: f64,
}

impl GrowthGuard {
    /// Create a guard watching over `window` seconds; `warn_fraction` is the
    /// growth fraction within the window that triggers a warning.
    pub fn new(window_secs: u64, warn_fraction: f64) -> Self {
        Self {
            window: Duration::from_secs(window_secs),
            samples: Vec::new(),
            last_bytes: 0,
            warn_fraction,
        }
    }

    /// Observe the current used-bytes. Returns a signal describing growth.
    pub fn observe(&mut self, bytes: u64, now: Instant) -> GrowthSignal {
        // Prune samples outside the window.
        let cutoff = now.checked_sub(self.window).unwrap_or(now);
        self.samples.retain(|s| s.instant >= cutoff);

        let signal = if self.last_bytes == 0 {
            // First sample: no growth yet.
            GrowthSignal::Stable
        } else {
            let growth = bytes.saturating_sub(self.last_bytes);
            let growth_fraction = if self.last_bytes > 0 {
                growth as f64 / self.last_bytes as f64
            } else {
                0.0
            };
            // Also compute windowed growth rate from oldest in-window sample.
            let windowed = self
                .samples
                .first()
                .map(|first| {
                    if bytes > first.bytes {
                        (bytes - first.bytes) as f64 / first.bytes.max(1) as f64
                    } else {
                        0.0
                    }
                })
                .unwrap_or(0.0);

            if windowed >= self.warn_fraction {
                GrowthSignal::Growing {
                    bytes,
                    growth,
                    fraction: windowed,
                }
            } else if growth > 0 {
                GrowthSignal::Growing {
                    bytes,
                    growth,
                    fraction: growth_fraction,
                }
            } else {
                GrowthSignal::Stable
            }
        };

        self.samples.push(Sample { instant: now, bytes });
        self.last_bytes = bytes;
        signal
    }
}

/// Signal from the growth guard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GrowthSignal {
    /// Allocation is stable or shrinking.
    Stable,
    /// RAM is growing; includes current bytes, delta, and fraction.
    Growing { bytes: u64, growth: u64, fraction: f64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn first_sample_stable() {
        let mut g = GrowthGuard::new(60, 0.05);
        let now = Instant::now();
        assert!(matches!(g.observe(1000, now), GrowthSignal::Stable));
    }

    #[test]
    fn growth_detected() {
        let mut g = GrowthGuard::new(60, 0.05);
        let mut now = Instant::now();
        let _ = g.observe(1000, now);
        now += Duration::from_secs(1);
        let sig = g.observe(1200, now);
        assert!(matches!(sig, GrowthSignal::Growing { .. }));
        if let GrowthSignal::Growing { growth, .. } = sig {
            assert_eq!(growth, 200);
        }
    }

    #[test]
    fn shrink_stable() {
        let mut g = GrowthGuard::new(60, 0.05);
        let mut now = Instant::now();
        let _ = g.observe(1000, now);
        now += Duration::from_secs(1);
        assert!(matches!(g.observe(500, now), GrowthSignal::Stable));
    }
}
