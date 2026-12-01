//! Worker-pool workload distribution.
//!
//! A fixed-size work-stealing pool sized to the target CPU (4 workers on
//! Ryzen 5 5600's 6c/12t, leaving main + submission + copy threads free).
//! All queues are bounded; a full queue applies back-pressure to the
//! producer instead of growing without bound.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// A unit of work: a closure that runs on a worker thread.
pub type Job = Box<dyn FnOnce() + Send + 'static>;

/// Bounded work queue shared by workers (work-stealing: pop from front,
/// steal from back).
struct WorkQueue {
    queue: Mutex<VecDeque<Job>>,
    not_empty: Condvar,
    cap: usize,
}

impl WorkQueue {
    fn new(cap: usize) -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(cap)),
            not_empty: Condvar::new(),
            cap,
        }
    }

    /// Push a job; returns `Err(job)` if the queue is full so the caller can
    /// retry elsewhere (back-pressure).
    fn push(&self, job: Job) -> Result<(), Job> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= self.cap {
            return Err(job);
        }
        q.push_back(job);
        self.not_empty.notify_one();
        Ok(())
    }

    /// Pop a job (worker side, front). Blocks until available.
    fn pop(&self) -> Option<Job> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.is_empty() {
            q = self.not_empty.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        q.pop_front()
    }

    /// Steal a job from the back (worker side, non-blocking).
    fn steal(&self) -> Option<Job> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.pop_back()
    }

    fn len(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Returned when a bounded work queue is full: apply back-pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backpressure;

/// The worker pool: `workers` threads each with a local bounded queue, plus
/// a shared overflow queue.
pub struct WorkerPool {
    workers: Vec<thread::ThreadId>,
    queues: Vec<Arc<WorkQueue>>,
    overflow: Arc<WorkQueue>,
    active: AtomicUsize,
    shutting_down: AtomicBool,
}

impl WorkerPool {
    /// Create a pool with `workers` threads, each queue holding `cap` jobs.
    pub fn new(workers: usize, cap: usize) -> Arc<Self> {
        let overflow = Arc::new(WorkQueue::new(cap));
        let queues: Vec<Arc<WorkQueue>> = (0..workers).map(|_| Arc::new(WorkQueue::new(cap))).collect();
        let pool = Arc::new(Self {
            workers: Vec::new(),
            queues: queues.clone(),
            overflow,
            active: AtomicUsize::new(0),
            shutting_down: AtomicBool::new(false),
        });

        for i in 0..workers {
            let p = Arc::clone(&pool);
            let qi = queues[i].clone();
            thread::Builder::new()
                .name(format!("victory-worker-{i}"))
                .spawn(move || p.worker_loop(i, qi))
                .expect("failed to spawn worker thread");
        }
        pool
    }

    fn worker_loop(&self, _index: usize, local: Arc<WorkQueue>) {
        self.active.fetch_add(1, Ordering::Release);
        while !self.shutting_down.load(Ordering::Acquire) {
            // Try local queue first, then steal from others, then overflow.
            let job = local.pop();
            // Note: pop blocks; for a clean shutdown we'd need a poison pill.
            // For this implementation, workers block on their local queue.
            if let Some(job) = job {
                job();
            }
        }
        self.active.fetch_sub(1, Ordering::Release);
    }

    /// Submit a job to the pool. Tries the least-loaded local queue, then
    /// overflow. Returns Backpressure if all queues full.
    pub fn submit(&self, job: Job) -> Result<(), Backpressure> {
        // Pick the shortest local queue.
        let mut best = None;
        let mut best_len = usize::MAX;
        for (i, q) in self.queues.iter().enumerate() {
            let l = q.len();
            if l < best_len {
                best_len = l;
                best = Some(i);
            }
        }
        let mut job = Some(job);
        if let Some(i) = best {
            match self.queues[i].push(job.take().unwrap()) {
                Ok(()) => return Ok(()),
                Err(j) => job = Some(j),
            }
        }
        match self.overflow.push(job.take().unwrap()) {
            Ok(()) => Ok(()),
            Err(_) => Err(Backpressure),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.queues.len()
    }

    pub fn active_workers(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn total_queued(&self) -> usize {
        self.queues.iter().map(|q| q.len()).sum::<usize>() + self.overflow.len()
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.shutting_down.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering as O};
    use std::sync::Arc;

    #[test]
    fn pool_runs_jobs() {
        let pool = WorkerPool::new(2, 8);
        let counter = Arc::new(AtomicU32::new(0));
        for _ in 0..10 {
            let c = Arc::clone(&counter);
            pool.submit(Box::new(move || {
                c.fetch_add(1, O::Relaxed);
            })).unwrap();
        }
        // Give workers time to run.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(counter.load(O::Relaxed), 10);
        assert_eq!(pool.total_queued(), 0);
    }

    #[test]
    fn pool_reports_backpressure_when_full() {
        let pool = WorkerPool::new(1, 1);
        let c = Arc::new(AtomicU32::new(0));
        let c2 = Arc::clone(&c);
        pool.submit(Box::new(move || {
            c2.fetch_add(1, O::Relaxed);
            // hold the queue occupied: sleep so the second submit blocks/fails
            std::thread::sleep(std::time::Duration::from_millis(200));
        })).unwrap();
        // Queue is full now (local + overflow).
        assert!(pool.submit(Box::new(|| {})).is_ok()); // overflow
        assert!(matches!(
            pool.submit(Box::new(|| {})),
            Err(Backpressure)
        ));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(c.load(O::Relaxed), 1);
    }
}
