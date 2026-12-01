//! Reusable fixed-size block pools.
//!
//! Pools return blocks to a free list instead of freeing them to the system
//! allocator, eliminating per-frame churn for small, same-sized objects such
//! as command-buffer steps and descriptor records. The pool itself is
//! reference-counted so a `PooledBlock` can return its block on drop.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A pool of fixed-size blocks. Wrap in `Arc` and use [`BlockPool::acquire`]
/// to get [`PooledBlock`] handles that return the block on drop.
pub struct BlockPool {
    block_size: usize,
    free: Mutex<Vec<NonNull<u8>>>,
    allocated: AtomicUsize,
    peak: AtomicUsize,
}

impl BlockPool {
    /// Create a pool that hands out blocks of `block_size` bytes, pre-growing
    /// to `initial` blocks.
    pub fn new(block_size: usize, initial: usize) -> Arc<Self> {
        let mut free = Vec::with_capacity(initial);
        for _ in 0..initial {
            unsafe {
                let layout = std::alloc::Layout::from_size_align(block_size, 8).unwrap();
                let ptr = std::alloc::alloc(layout);
                if !ptr.is_null() {
                    free.push(NonNull::new_unchecked(ptr));
                }
            }
        }
        Arc::new(Self {
            block_size,
            free: Mutex::new(free),
            allocated: AtomicUsize::new(initial),
            peak: AtomicUsize::new(initial),
        })
    }

    /// Take a block from the pool, allocating a fresh one if empty.
    pub fn acquire(pool: &Arc<Self>) -> PooledBlock {
        let block_size = pool.block_size;
        let block = {
            let mut free = pool.free.lock().unwrap_or_else(|e| e.into_inner());
            free.pop()
        };
        let ptr = match block {
            Some(p) => p,
            None => {
                unsafe {
                    let layout = std::alloc::Layout::from_size_align(block_size, 8).unwrap();
                    let p = std::alloc::alloc(layout);
                    if p.is_null() {
                        std::alloc::handle_alloc_error(layout);
                    }
                    NonNull::new_unchecked(p)
                }
            }
        };
        pool.allocated.fetch_add(1, Ordering::Relaxed);
        let mut peak = pool.peak.load(Ordering::Relaxed);
        while pool.allocated.load(Ordering::Relaxed) > peak {
            if pool
                .peak
                .compare_exchange_weak(peak, pool.allocated.load(Ordering::Relaxed), Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
            peak = pool.peak.load(Ordering::Relaxed);
        }
        PooledBlock {
            ptr,
            size: block_size,
            pool: Arc::clone(pool),
        }
    }

    /// Return a block to the pool (called by `PooledBlock::drop`).
    fn release(pool: &Arc<Self>, ptr: NonNull<u8>) {
        unsafe {
            std::ptr::write_bytes(ptr.as_ptr(), 0, pool.block_size);
        }
        pool.free.lock().unwrap_or_else(|e| e.into_inner()).push(ptr);
        pool.allocated.fetch_sub(1, Ordering::Release);
    }

    pub fn block_size(&self) -> usize {
        self.block_size
    }
}

impl Drop for BlockPool {
    fn drop(&mut self) {
        let free = self.free.get_mut().unwrap();
        for ptr in free.drain(..) {
            unsafe {
                let layout = std::alloc::Layout::from_size_align(self.block_size, 8).unwrap();
                std::alloc::dealloc(ptr.as_ptr(), layout);
            }
        }
    }
}

/// A handle to a pooled block; returns the block to the pool on drop.
pub struct PooledBlock {
    ptr: NonNull<u8>,
    size: usize,
    pool: Arc<BlockPool>,
}

impl PooledBlock {
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn as_slice_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.size) }
    }
}

impl Drop for PooledBlock {
    fn drop(&mut self) {
        BlockPool::release(&self.pool, self.ptr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn acquire_and_return_reuses_block() {
        let pool = BlockPool::new(64, 4);
        let b1 = BlockPool::acquire(&pool);
        let addr = b1.as_ptr() as usize;
        drop(b1);
        let b2 = BlockPool::acquire(&pool);
        assert_eq!(b2.as_ptr() as usize, addr);
    }

    #[test]
    fn pool_grows_when_empty() {
        let pool = BlockPool::new(64, 0);
        let _b = BlockPool::acquire(&pool);
        assert!(pool.allocated.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn block_zeroed_on_return() {
        let pool = BlockPool::new(64, 1);
        let mut b = BlockPool::acquire(&pool);
        b.as_slice_mut()[0] = 0xAA;
        drop(b);
        let mut b2 = BlockPool::acquire(&pool);
        assert_eq!(b2.as_slice_mut()[0], 0x00);
    }
}
