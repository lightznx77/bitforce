//! GPU resource management integrated with the VRAM budget.
//!
//! Resources allocate through `victory-vram::budget`, are tracked in the
//! residency registry, and can be evicted/re-created under pressure.

use crate::{GpuResource, GpuResult};
use anyhow::Result;
use std::sync::atomic::{AtomicU64, Ordering};
use victory_vram::{budget::VramBudget, resident_add, resident_sub, residency::registry};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A tracked GPU resource: size, residency, and budget reservation.
#[derive(Debug)]
pub struct ManagedResource {
    pub id: GpuResource,
    pub bytes: u64,
    /// Whether the resource is currently resident (budget reserved).
    pub resident: bool,
}

impl ManagedResource {
    /// Allocate `bytes` of GPU memory through the VRAM budget. Returns the
    /// managed resource or an error if the budget denies it.
    pub fn allocate(bytes: u64, budget: &VramBudget) -> Result<Self> {
        use victory_vram::budget::VramDecision;
        match budget.decide(bytes) {
            VramDecision::Allow | VramDecision::AllowNearWatermark => {}
            VramDecision::DenyBudgetExceeded => {
                return Err(anyhow::anyhow!("VRAM budget exceeded: requested {bytes} bytes"));
            }
        }
        let id = GpuResource(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        resident_add(bytes);
        registry().register(id.0, bytes, false);
        registry().set_resident(id.0);
        Ok(Self { id, bytes, resident: true })
    }

    /// Free the resource, releasing its VRAM reservation.
    pub fn free(&mut self, _budget: &VramBudget) {
        if self.resident {
            resident_sub(self.bytes);
            registry().set_evicted(self.id.0);
            self.resident = false;
        }
    }

    pub fn gpu_result() -> GpuResult {
        GpuResult::Ok
    }
}

impl Drop for ManagedResource {
    fn drop(&mut self) {
        // No budget reference here; callers should call `free` explicitly.
        // Best-effort: notify residency of eviction if still resident.
        if self.resident {
            resident_sub(self.bytes);
            registry().set_evicted(self.id.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_vram::budget::VramBudget;

    #[test]
    fn allocate_and_free() {
        let budget = VramBudget::new(1024 * 1024, 0.85, 0.95);
        let mut r = ManagedResource::allocate(256 * 1024, &budget).unwrap();
        assert!(r.resident);
        r.free(&budget);
        assert!(!r.resident);
    }

    #[test]
    fn allocate_exceeds_budget_errors() {
        let budget = VramBudget::new(100, 0.85, 0.95);
        assert!(ManagedResource::allocate(200, &budget).is_err());
    }
}
