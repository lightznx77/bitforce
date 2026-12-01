//! Eviction policy: chooses which resident GPU resources to evict when VRAM
//! pressure rises, coordinating with the budget and residency registry.

use crate::budget::VramBudget;
use crate::residency::registry;

/// Result of an eviction pass.
#[derive(Debug, Clone, Default)]
pub struct EvictionResult {
    pub bytes_evicted: u64,
    pub resources_evicted: usize,
}

/// Run an eviction pass targeting `target_bytes` freed. Returns how much was
/// freed. Calls the supplied `evict` closure for each chosen resource id.
pub fn evict_to_fit<F>(_budget: &VramBudget, target_bytes: u64, evict: F) -> EvictionResult
where
    F: FnMut(u64) -> bool, // returns true if the resource was actually freed
{
    let mut result = EvictionResult::default();
    if target_bytes == 0 {
        return result;
    }

    let registry = registry();
    let mut to_free = target_bytes;

    // Iterate candidates largest-and-coldest first until we free enough.
    loop {
        let cands = registry.eviction_candidates(64);
        if cands.is_empty() {
            break;
        }
        let mut freed_this_round = 0u64;
        for c in &cands {
            if to_free == 0 {
                break;
            }
            let freed = evict(c.id);
            if freed {
                to_free = to_free.saturating_sub(c.bytes);
                result.bytes_evicted += c.bytes;
                result.resources_evicted += 1;
                freed_this_round += c.bytes;
            }
        }
        if freed_this_round == 0 {
            // Nothing could be freed this round; stop to avoid spinning.
            break;
        }
    }

    result
}

/// Convenience: evict enough to bring usage below the eviction watermark.
pub fn evict_to_watermark<F>(budget: &VramBudget, evict: F) -> EvictionResult
where
    F: FnMut(u64) -> bool,
{
    let resident = budget.resident();
    let budget_bytes = budget.budget();
    let watermark = budget.eviction_watermark();
    let target = resident.saturating_sub((budget_bytes as f64 * watermark) as u64);
    evict_to_fit(budget, target, evict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evict_chooses_largest_cold() {
        let budget = VramBudget::new(10000, 0.85, 0.95);
        let registry = crate::residency::registry();
        registry.clear();
        registry.register(1, 1000, false);
        registry.register(2, 5000, false);
        registry.register(3, 2000, false);
        registry.set_resident(1);
        registry.set_resident(2);
        registry.set_resident(3);
        registry.touch(2); // 2 is newest; 1 and 3 cold

        let result = evict_to_fit(&budget, 6000, |id| { registry.set_evicted(id); true });
        // Cold resources: 3 (2000) then 1 (1000) = 3000 freed.
        assert_eq!(result.resources_evicted, 2);
        assert_eq!(result.bytes_evicted, 3000);
    }
}
