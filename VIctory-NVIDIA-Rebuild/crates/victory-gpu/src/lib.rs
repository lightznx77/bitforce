//! Host GPU abstraction over Direct3D 12.
//!
//! Clean, small surface: one device, one graphics queue, one copy queue,
//! timeline fences for multi-frame-in-flight, and tracked GPU resources.
//! This replaces the original's monolithic `Host` (~20K lines) with focused,
//! budget-aware subsystems.

#![cfg_attr(not(windows), allow(dead_code))]

pub mod device;
pub mod queue;
pub mod resource;
pub mod sync;

/// A GPU resource handle, tracked by the VRAM subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuResource(pub u64);

impl GpuResource {
    pub const NULL: GpuResource = GpuResource(0);
}

/// Result of a GPU operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuResult {
    Ok,
    DeviceLost,
    OutOfMemory,
    Unsupported,
}

impl GpuResult {
    pub fn is_ok(self) -> bool {
        self == GpuResult::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_resource_is_defined() {
        assert_eq!(GpuResource::NULL.0, 0);
    }
}
