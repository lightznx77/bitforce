//! Render pipeline: frame graph, parallel command generation, submission,
//! and multi-frame-in-flight workload distribution.
//!
//! The renderer owns the GPU queues and schedules work so the CPU prepares
//! frame N+1 while the GPU executes frame N.

pub mod framegraph;
pub mod submitter;
pub mod workload;

use std::sync::Arc;
use victory_gpu::{queue::GpuQueue, sync::FrameLimiter, GpuResult};
use victory_vram::budget::VramBudget;

/// The renderer: queues, frame limiter, and VRAM budget.
pub struct Renderer {
    pub graphics: Arc<GpuQueue>,
    pub copy: Arc<GpuQueue>,
    pub limiter: Arc<FrameLimiter>,
    pub vram: VramBudget,
    pub frame_index: std::sync::atomic::AtomicU64,
}

impl Renderer {
    /// Create a renderer with `frames_in_flight` frames of overlap and the
    /// given VRAM budget.
    pub fn new(frames_in_flight: u32, vram: VramBudget) -> Self {
        Self {
            graphics: GpuQueue::new(victory_gpu::queue::QueueKind::Graphics),
            copy: GpuQueue::new(victory_gpu::queue::QueueKind::Copy),
            limiter: FrameLimiter::new(frames_in_flight),
            vram,
            frame_index: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Begin a frame, applying back-pressure if the GPU is behind.
    pub fn begin_frame(&self) -> Result<(), submitter::SubmitError> {
        self.limiter.begin_frame().map_err(|_| submitter::SubmitError::GpuBehind)?;
        self.frame_index.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Record that the GPU completed the frame at fence `value`.
    pub fn gpu_completed(&self, value: u64) {
        self.limiter.advance_completed(value);
    }

    pub fn frame_index(&self) -> u64 {
        self.frame_index.load(Ordering::Relaxed)
    }

    pub fn in_flight(&self) -> u64 {
        self.limiter.in_flight()
    }
}

use std::sync::atomic::Ordering;

/// Error from the submission path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    GpuBehind,
    GpuResult(GpuResult),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::GpuBehind => write!(f, "GPU behind in-flight limit"),
            RenderError::GpuResult(r) => write!(f, "GPU result: {r:?}"),
        }
    }
}

impl std::error::Error for RenderError {}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_vram::budget::VramBudget;

    #[test]
    fn renderer_limits_in_flight() {
        let vram = VramBudget::new(6 * 1024 * 1024 * 1024, 0.85, 0.95);
        let r = Renderer::new(2, vram);
        assert!(r.begin_frame().is_ok());
        assert!(r.begin_frame().is_ok()); // 2 in flight OK
        assert!(matches!(r.begin_frame(), Err(submitter::SubmitError::GpuBehind)));
        r.gpu_completed(2);
        assert!(r.begin_frame().is_ok());
    }
}
