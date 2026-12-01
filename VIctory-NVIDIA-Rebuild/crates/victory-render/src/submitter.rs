//! Submission path: serializes command lists onto the GPU graphics queue,
//! signals timeline fences, and reports GPU completion back to the frame
//! limiter. Runs on a dedicated submission thread so the main thread never
//! blocks on the GPU.

use crate::Renderer;
use victory_gpu::queue::FenceValue;
use victory_gpu::GpuResult;

/// Error from submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    GpuBehind,
    GpuResult(GpuResult),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubmitError::GpuBehind => write!(f, "submit: GPU behind in-flight limit"),
            SubmitError::GpuResult(r) => write!(f, "submit: GPU result {r:?}"),
        }
    }
}

impl std::error::Error for SubmitError {}

/// A command list ready to submit (opaque handle; real impl wraps an
/// ID3D12CommandList).
#[derive(Debug, Clone, Copy)]
pub struct CommandList(pub u64);

impl CommandList {
    pub const NULL: CommandList = CommandList(0);
}

/// Submit a batch of command lists to the graphics queue. Returns the fence
/// value signaled; the renderer advances completion when the GPU reports it.
pub fn submit_lists(renderer: &Renderer, _lists: &[CommandList]) -> Result<FenceValue, SubmitError> {
    // Back-pressure check: don't submit more than the in-flight limit allows.
    if renderer.in_flight() >= renderer.limiter.frames_in_flight() as u64 {
        return Err(SubmitError::GpuBehind);
    }

    let fence = renderer.graphics.cursor.claim();
    let result = renderer.graphics.submit(fence);
    match result {
        GpuResult::Ok => {}
        r => return Err(SubmitError::GpuResult(r)),
    }

    Ok(fence)
}

/// Record GPU completion for a fence value (called when the GPU signals).
pub fn record_completion(renderer: &Renderer, fence: FenceValue) {
    renderer.limiter.advance_completed(fence.0);
    renderer.gpu_completed(fence.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Renderer;
    use victory_vram::budget::VramBudget;

    #[test]
    fn submit_respects_in_flight() {
        let vram = VramBudget::new(6 * 1024 * 1024 * 1024, 0.85, 0.95);
        let r = Renderer::new(2, vram);
        assert!(r.begin_frame().is_ok());    // submitted=1
        assert!(r.begin_frame().is_ok());    // submitted=2, in_flight=2
        assert!(matches!(r.begin_frame(), Err(SubmitError::GpuBehind)));
        record_completion(&r, FenceValue(2)); // completed=2, in_flight=0
        assert!(r.begin_frame().is_ok());    // submitted=3, in_flight=1
    }
}
