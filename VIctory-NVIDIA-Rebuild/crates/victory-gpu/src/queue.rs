//! Command queues and timeline-fence synchronization.
//!
//! One graphics queue and one copy queue, each with a timeline fence. The
//! submission thread owns the graphics queue; the copy thread owns the copy
//! queue. Timeline fences enable multi-frame-in-flight without CPU busy-waits.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A timeline fence value (monotonically increasing per queue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FenceValue(pub u64);

impl FenceValue {
    pub const ZERO: FenceValue = FenceValue(0);
    pub fn next(self) -> FenceValue {
        FenceValue(self.0 + 1)
    }
}

/// A queue's submission cursor: the next fence value to signal and the last
/// completed value observed.
#[derive(Debug)]
pub struct QueueCursor {
    next_signal: AtomicU64,
    last_completed: AtomicU64,
}

impl QueueCursor {
    pub fn new() -> Self {
        Self {
            next_signal: AtomicU64::new(1),
            last_completed: AtomicU64::new(0),
        }
    }

    /// Claim the next fence value for a submission.
    pub fn claim(&self) -> FenceValue {
        FenceValue(self.next_signal.fetch_add(1, Ordering::AcqRel))
    }

    /// Report that work up to `value` has completed on the GPU.
    pub fn advance_completed(&self, value: FenceValue) {
        loop {
            let cur = self.last_completed.load(Ordering::Acquire);
            if value.0 <= cur {
                return;
            }
            if self
                .last_completed
                .compare_exchange_weak(cur, value.0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return;
            }
        }
    }

    /// How many frames the GPU is behind the CPU (submitted but not completed).
    pub fn in_flight(&self) -> u64 {
        let next = self.next_signal.load(Ordering::Acquire);
        next.saturating_sub(1).saturating_sub(self.last_completed.load(Ordering::Acquire))
    }

    /// Last completed fence value.
    pub fn completed(&self) -> FenceValue {
        FenceValue(self.last_completed.load(Ordering::Acquire))
    }
}

impl Default for QueueCursor {
    fn default() -> Self {
        Self::new()
    }
}

/// A GPU queue: graphics or copy, with its cursor.
#[derive(Debug)]
pub struct GpuQueue {
    pub kind: QueueKind,
    pub cursor: Arc<QueueCursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueKind {
    Graphics,
    Copy,
}

impl GpuQueue {
    pub fn new(kind: QueueKind) -> Arc<Self> {
        Arc::new(Self {
            kind,
            cursor: Arc::new(QueueCursor::new()),
        })
    }

    /// Submit work that will signal `fence_value`. Returns the value claimed.
    #[cfg(windows)]
    pub fn submit(&self, _fence_value: FenceValue) -> crate::GpuResult {
        // Real implementation: ID3D12CommandQueue::ExecuteCommandLists +
        // Signal(fence, value).
        crate::GpuResult::Ok
    }

    #[cfg(not(windows))]
    pub fn submit(&self, _fence_value: FenceValue) -> crate::GpuResult {
        crate::GpuResult::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_claims_and_advances() {
        let c = QueueCursor::new();
        let v1 = c.claim();
        let v2 = c.claim();
        assert_eq!(v2, v1.next());
        assert_eq!(c.in_flight(), 2);
        c.advance_completed(v1);
        assert_eq!(c.in_flight(), 1);
        c.advance_completed(v2);
        assert_eq!(c.in_flight(), 0);
    }

    #[test]
    fn in_flight_never_negative() {
        let c = QueueCursor::new();
        c.advance_completed(FenceValue(100));
        assert_eq!(c.in_flight(), 0);
    }
}
