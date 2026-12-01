//! Resource residency tracking.
//!
//! Tracks each GPU resource's residency state, size, last-used frame, and
//! protection level so the eviction subsystem can choose cold, large,
//! unprotected resources first.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

/// Residency state of a single resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Residency {
    /// Not allocated on the GPU.
    Unallocated,
    /// Allocated and bound; may be evicted when cold.
    Resident,
    /// Evicted to make room; must be re-uploaded before use.
    Evicted,
    /// Protected: bound this frame, must not be evicted.
    Protected,
}

/// Metadata for one tracked GPU resource.
#[derive(Debug, Clone)]
pub struct ResourceInfo {
    pub id: u64,
    pub bytes: u64,
    pub residency: Residency,
    /// Frame index when last used/bound.
    pub last_used_frame: u64,
    /// Whether the resource is a render target (higher protection).
    pub render_target: bool,
}

impl ResourceInfo {
    pub fn new(id: u64, bytes: u64) -> Self {
        Self {
            id,
            bytes,
            residency: Residency::Unallocated,
            last_used_frame: 0,
            render_target: false,
        }
    }
}

/// Global residency registry.
pub struct ResidencyRegistry {
    resources: Mutex<HashMap<u64, ResourceInfo>>,
    current_frame: std::sync::atomic::AtomicU64,
}

static REGISTRY: OnceLock<ResidencyRegistry> = OnceLock::new();

/// Get-or-initialize the global registry.
fn registry_inner() -> &'static ResidencyRegistry {
    REGISTRY.get_or_init(|| ResidencyRegistry {
        resources: Mutex::new(HashMap::new()),
        current_frame: std::sync::atomic::AtomicU64::new(0),
    })
}

pub fn registry() -> &'static ResidencyRegistry {
    registry_inner()
}

impl ResidencyRegistry {
    pub fn new() -> Self {
        Self {
            resources: Mutex::new(HashMap::new()),
            current_frame: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn frame(&self) -> u64 {
        self.current_frame.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_frame(&self, frame: u64) {
        self.current_frame.store(frame, std::sync::atomic::Ordering::Relaxed);
    }

    /// Register or update a resource's size and render-target flag.
    pub fn register(&self, id: u64, bytes: u64, render_target: bool) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        r.entry(id)
            .and_modify(|e| {
                e.bytes = bytes;
                e.render_target = render_target;
            })
            .or_insert_with(|| ResourceInfo::new(id, bytes));
    }

    /// Mark a resource resident (allocated on GPU).
    pub fn set_resident(&self, id: u64) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = r.get_mut(&id) {
            e.residency = Residency::Resident;
            e.last_used_frame = self.frame();
        }
    }

    /// Mark a resource evicted.
    pub fn set_evicted(&self, id: u64) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = r.get_mut(&id) {
            e.residency = Residency::Evicted;
        }
    }

    /// Mark a resource protected (bound this frame).
    pub fn protect(&self, id: u64) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = r.get_mut(&id) {
            e.residency = Residency::Protected;
            e.last_used_frame = self.frame();
        }
    }

    /// Record that a resource was used this frame (clears protection, updates last-used).
    pub fn touch(&self, id: u64) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = r.get_mut(&id) {
            let f = self.current_frame.fetch_add(1, Ordering::Relaxed);
            e.last_used_frame = f + 1;
            // Protection is cleared at end of frame by `unprotect_all`.
        }
    }

    /// Clear all protection flags (call at end of frame).
    pub fn unprotect_all(&self) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        for e in r.values_mut() {
            if e.residency == Residency::Protected {
                e.residency = Residency::Resident;
            }
        }
    }

    /// Remove all tracked resources and reset the frame counter (for tests).
    #[cfg(test)]
    pub fn clear(&self) {
        let mut r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        r.clear();
        self.current_frame.store(0, Ordering::Relaxed);
    }

    /// List candidate resources for eviction: cold, resident, not render
    /// target, sorted largest first.
    pub fn eviction_candidates(&self, limit: usize) -> Vec<ResourceInfo> {
        let r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        let frame = self.frame();
        let mut v: Vec<&ResourceInfo> = r
            .values()
            .filter(|e| {
                e.residency == Residency::Resident
                    && !e.render_target
                    && frame.saturating_sub(e.last_used_frame) > 0
            })
            .collect();
        // Largest and coldest first.
        v.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| b.last_used_frame.cmp(&a.last_used_frame))
        });
        v.into_iter()
            .take(limit)
            .cloned()
            .collect()
    }

    /// Total resident bytes according to the registry.
    pub fn resident_bytes(&self) -> u64 {
        let r = self.resources.lock().unwrap_or_else(|e| e.into_inner());
        r.values()
            .filter(|e| e.residency == Residency::Resident
                || e.residency == Residency::Protected)
            .map(|e| e.bytes)
            .sum()
    }

    pub fn count(&self) -> usize {
        self.resources.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_protect() {
        let r = ResidencyRegistry::new();
        r.register(1, 1024, false);
        r.set_resident(1);
        r.protect(1);
        assert_eq!(
            r.resources.lock().unwrap().get(&1).unwrap().residency,
            Residency::Protected
        );
        r.unprotect_all();
        assert_eq!(
            r.resources.lock().unwrap().get(&1).unwrap().residency,
            Residency::Resident
        );
    }

    #[test]
    fn eviction_candidates_exclude_protected_and_rt() {
        let r = ResidencyRegistry::new();
        r.register(1, 4096, false);
        r.register(2, 8192, true); // render target, protected
        r.register(3, 2048, false);
        r.set_resident(1);
        r.set_resident(2);
        r.set_resident(3);
        r.protect(2);
        r.touch(1); // frame 1 -> 1 is newest, 3 is oldest
        let cands = r.eviction_candidates(10);
        assert_eq!(cands.len(), 1); // only resource 3 (1 is touched/newest, 2 is RT+protected)
        assert_eq!(cands[0].id, 3);
    }
}
