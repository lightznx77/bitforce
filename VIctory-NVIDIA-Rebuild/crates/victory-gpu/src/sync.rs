//! Multi-frame-in-flight synchronization.
//!
//! Tracks per-frame fences so the CPU can prepare frame N+1 while the GPU
//! executes frame N, only blocking when more than `frames_in_flight` frames
//! are outstanding.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Tracks how many frames are in flight and signals when it's safe to reuse
/// frame resources.
#[derive(Debug)]
pub struct FrameLimiter {
    frames_in_flight: u32,
    submitted: AtomicU64,  // fence value of last submission
    completed: AtomicU64,  // fence value of last GPU completion
}

impl FrameLimiter {
    pub fn new(frames_in_flight: u32) -> Arc<Self> {
        Arc::new(Self {
            frames_in_flight,
            submitted: AtomicU64::new(0),
            completed: AtomicU64::new(0),
        })
    }

    /// Attempt to begin a new frame. Returns `Ok` if within the in-flight
    /// limit, or `Err(Backpressure)` if the GPU is behind and the caller
    /// should wait briefly.
    pub fn begin_frame(&self) -> Result<(), Backpressure> {
        let in_flight = self.submitted.load(Ordering::Acquire).saturating_sub(self.completed.load(Ordering::Acquire));
        if in_flight >= self.frames_in_flight as u64 {
            return Err(Backpressure);
        }
        self.submitted.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// Claim the next fence value for this frame's submission.
    pub fn claim(&self) -> u64 {
        self.submitted.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Record that the GPU completed up to `value`.
    pub fn advance_completed(&self, value: u64) {
        loop {
            let cur = self.completed.load(Ordering::Acquire);
            if value <= cur {
                return;
            }
            if self
                .completed
                .compare_exchange_weak(cur, value, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return;
            }
        }
    }

    pub fn in_flight(&self) -> u64 {
        self.submitted.load(Ordering::Acquire).saturating_sub(self.completed.load(Ordering::Acquire))
    }

    pub fn frames_in_flight(&self) -> u32 {
        self.frames_in_flight
    }
}

/// Returned by `begin_frame` when the GPU is behind the in-flight limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backpressure;

impl std::fmt::Display for Backpressure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GPU behind in-flight limit; apply back-pressure")
    }
}

impl std::error::Error for Backpressure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_frame_respects_limit() {
        let lim = FrameLimiter::new(2);
        assert!(lim.begin_frame().is_ok());
        assert!(lim.begin_frame().is_ok());
        assert!(matches!(lim.begin_frame(), Err(Backpressure)));
        lim.advance_completed(2); // both done
        assert!(lim.begin_frame().is_ok());
    }
}
