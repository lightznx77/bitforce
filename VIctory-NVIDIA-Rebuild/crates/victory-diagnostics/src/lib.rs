//! Diagnostics and profiling: FPS, frame time, CPU/GPU/RAM/VRAM, cache
//! stats, queue depths, allocation rates, and bottleneck detection.
//!
//! Always-on, low-overhead, sampled reporting (not per-frame logging). A
//! rolling ring buffer keeps the last N frames for on-demand queries.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use victory_mem::snapshot as ram_snapshot;
use victory_vram::snapshot as vram_snapshot;
use victory_shader::cache as shader_cache;

/// A single frame's timing sample.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameSample {
    pub frame_index: u64,
    pub frame_time_ms: f64,
    pub cpu_ms: f64,
    pub gpu_ms: f64,
    pub gpu_busy: bool,
}

/// Rolling frame-time ring buffer.
#[derive(Debug, Default)]
pub struct FrameRing {
    samples: VecDeque<FrameSample>,
    capacity: usize,
}

impl FrameRing {
    pub fn with_capacity(capacity: usize) -> Self {
        Self { samples: VecDeque::with_capacity(capacity), capacity }
    }

    pub fn push(&mut self, s: FrameSample) {
        if self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn avg_frame_time_ms(&self) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        self.samples.iter().map(|s| s.frame_time_ms).sum::<f64>() / self.samples.len() as f64
    }

    /// Approximate FPS from the average frame time.
    pub fn avg_fps(&self) -> f64 {
        let avg = self.avg_frame_time_ms();
        if avg <= 0.0 { return 0.0; }
        1000.0 / avg
    }

    /// 1% low FPS: average frame time of the slowest 1% of samples.
    pub fn p1_low_fps(&self) -> f64 {
        let n = self.samples.len();
        if n == 0 { return 0.0; }
        let mut times: Vec<f64> = self.samples.iter().map(|s| s.frame_time_ms).collect();
        times.sort_by(|a, b| b.partial_cmp(a).unwrap()); // descending (slowest first)
        let k = (n as f64 * 0.01).ceil().max(1.0) as usize;
        let slow: f64 = times.iter().take(k).sum::<f64>() / k as f64;
        if slow <= 0.0 { return 0.0; }
        1000.0 / slow
    }
}

/// Cumulative counters.
#[derive(Debug, Default)]
pub struct Counters {
    pub frames: AtomicU64,
    pub draws: AtomicU64,
    pub upload_bytes: AtomicU64,
    pub gpu_idle_ms: AtomicU64,
    pub cpu_wait_ms: AtomicU64,
}

/// A complete diagnostics snapshot.
#[derive(Debug, Clone)]
pub struct DiagnosticsSnapshot {
    pub fps: f64,
    pub p1_low_fps: f64,
    pub avg_frame_ms: f64,
    pub cpu_util_percent: f64,
    pub gpu_util_percent: f64,
    pub ram_used_gb: f64,
    pub ram_peak_gb: f64,
    pub vram_used_gb: f64,
    pub vram_budget_gb: f64,
    pub vram_usage_pct: f64,
    pub shader_hits: u64,
    pub shader_misses: u64,
    pub shader_fallbacks: u64,
    pub queue_depth: usize,
    pub upload_bytes_per_sec: f64,
    pub gpu_idle_ms: u64,
    pub cpu_wait_ms: u64,
    pub bottleneck: Bottleneck,
}

/// Auto-detected bottleneck indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bottleneck {
    CpuBound,
    GpuBound,
    MemoryBound,
    SubmissionBound,
    Balanced,
    Unknown,
}

impl std::fmt::Display for Bottleneck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Bottleneck::CpuBound => write!(f, "CPU-bound"),
            Bottleneck::GpuBound => write!(f, "GPU-bound"),
            Bottleneck::MemoryBound => write!(f, "memory-bound"),
            Bottleneck::SubmissionBound => write!(f, "submission-bound"),
            Bottleneck::Balanced => write!(f, "balanced"),
            Bottleneck::Unknown => write!(f, "unknown"),
        }
    }
}

/// The diagnostics collector: accumulates counters and produces snapshots.
pub struct Diagnostics {
    frame_ring: Mutex<FrameRing>,
    counters: Counters,
    last_report: Mutex<Instant>,
    last_upload_bytes: Mutex<u64>,
}

static DIAGNOSTICS: OnceLock<Diagnostics> = OnceLock::new();

/// The global diagnostics collector.
pub fn diagnostics() -> &'static Diagnostics {
    DIAGNOSTICS.get_or_init(|| Diagnostics {
        frame_ring: Mutex::new(FrameRing::with_capacity(600)),
        counters: Counters::default(),
        last_report: Mutex::new(Instant::now()),
        last_upload_bytes: Mutex::new(0),
    })
}

impl Diagnostics {
    /// Record a completed frame sample.
    pub fn record_frame(&self, sample: FrameSample) {
        self.frame_ring.lock().unwrap_or_else(|e| e.into_inner()).push(sample);
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// Add draw count.
    pub fn add_draws(&self, n: u64) {
        self.counters.draws.fetch_add(n, Ordering::Relaxed);
    }

    /// Add uploaded bytes this frame.
    pub fn add_upload_bytes(&self, n: u64) {
        self.counters.upload_bytes.fetch_add(n, Ordering::Relaxed);
    }

    /// Add GPU idle milliseconds.
    pub fn add_gpu_idle_ms(&self, ms: u64) {
        self.counters.gpu_idle_ms.fetch_add(ms, Ordering::Relaxed);
    }

    /// Add CPU wait milliseconds.
    pub fn add_cpu_wait_ms(&self, ms: u64) {
        self.counters.cpu_wait_ms.fetch_add(ms, Ordering::Relaxed);
    }

    /// Produce a full snapshot. `queue_depth` is the current submit/worker
    /// queue depth (supplied by the caller). `vram_budget_gb` is the VRAM
    /// budget.
    pub fn snapshot(&self, queue_depth: usize, vram_budget_gb: f64) -> DiagnosticsSnapshot {
        let ring = self.frame_ring.lock().unwrap_or_else(|e| e.into_inner());
        let ram = ram_snapshot();
        let vram = vram_snapshot(vram_budget_gb as u64 * 1024 * 1024 * 1024);
        let shader = shader_cache().stats();

        let now = Instant::now();
        let mut last = self.last_report.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = now.duration_since(*last).as_secs_f64().max(0.001);
        let upload_bytes = self.counters.upload_bytes.load(Ordering::Relaxed);
        let last_up = *self.last_upload_bytes.lock().unwrap_or_else(|e| e.into_inner());
        let upload_per_sec = (upload_bytes.saturating_sub(last_up)) as f64 / elapsed;
        *self.last_upload_bytes.lock().unwrap_or_else(|e| e.into_inner()) = upload_bytes;
        *last = now;

        let ram_gb = ram.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let ram_peak_gb = ram.peak_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let vram_gb = vram.resident_bytes as f64 / (1024.0 * 1024.0 * 1024.0);

        let bottleneck = Self::detect_bottleneck(&ring, &self.counters, &vram);

        DiagnosticsSnapshot {
            fps: ring.avg_fps(),
            p1_low_fps: ring.p1_low_fps(),
            avg_frame_ms: ring.avg_frame_time_ms(),
            cpu_util_percent: 0.0, // populated by platform sampler
            gpu_util_percent: 0.0, // populated by platform sampler
            ram_used_gb: ram_gb,
            ram_peak_gb: ram_peak_gb,
            vram_used_gb: vram_gb,
            vram_budget_gb,
            vram_usage_pct: vram.usage_fraction * 100.0,
            shader_hits: shader.hits,
            shader_misses: shader.misses,
            shader_fallbacks: shader.fallbacks,
            queue_depth,
            upload_bytes_per_sec: upload_per_sec,
            gpu_idle_ms: self.counters.gpu_idle_ms.load(Ordering::Relaxed),
            cpu_wait_ms: self.counters.cpu_wait_ms.load(Ordering::Relaxed),
            bottleneck,
        }
    }

    fn detect_bottleneck(
        _ring: &FrameRing,
        counters: &Counters,
        vram: &victory_vram::VramSnapshot,
    ) -> Bottleneck {
        if vram.usage_fraction > 0.95 {
            return Bottleneck::MemoryBound;
        }
        let gpu_idle = counters.gpu_idle_ms.load(Ordering::Relaxed);
        let cpu_wait = counters.cpu_wait_ms.load(Ordering::Relaxed);
        if cpu_wait > gpu_idle * 2 && cpu_wait > 1000 {
            Bottleneck::SubmissionBound
        } else if gpu_idle > cpu_wait * 2 && gpu_idle > 1000 {
            Bottleneck::GpuBound
        } else if cpu_wait > 1000 {
            Bottleneck::CpuBound
        } else {
            Bottleneck::Balanced
        }
    }

    /// Log a one-line summary of the current snapshot at `info!` level.
    pub fn log_summary(&self, queue_depth: usize, vram_budget_gb: f64) {
        let s = self.snapshot(queue_depth, vram_budget_gb);
        tracing::info!(
            "frame fps={:.2} p1_low={:.2} frame_ms={:.2} ram_gb={:.2} vram_gb={:.2}/{:.0} ({:.1}%) shader={}/{} hits/miss {} fallbacks queue={} bottleneck={:?}",
            s.fps, s.p1_low_fps, s.avg_frame_ms,
            s.ram_used_gb, s.vram_used_gb, s.vram_budget_gb, s.vram_usage_pct,
            s.shader_hits, s.shader_misses, s.shader_fallbacks,
            s.queue_depth, s.bottleneck,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_fps_and_p1() {
        let mut ring = FrameRing::with_capacity(100);
        for i in 0..100 {
            ring.push(FrameSample { frame_index: i, frame_time_ms: 33.3, cpu_ms: 10.0, gpu_ms: 20.0, gpu_busy: true });
        }
        assert!((ring.avg_fps() - 30.03).abs() < 0.1);
        assert!((ring.p1_low_fps() - 30.03).abs() < 0.1);
    }

    #[test]
    fn p1_low_detects_stutters() {
        let mut ring = FrameRing::with_capacity(100);
        for i in 0..99 {
            ring.push(FrameSample { frame_index: i, frame_time_ms: 16.6, cpu_ms: 5.0, gpu_ms: 10.0, gpu_busy: true });
        }
        ring.push(FrameSample { frame_index: 99, frame_time_ms: 200.0, cpu_ms: 50.0, gpu_ms: 100.0, gpu_busy: true });
        let fps = ring.avg_fps();
        let p1 = ring.p1_low_fps();
        assert!(p1 < fps, "1% low should be below average ({p1} < {fps})");
    }

    #[test]
    fn bottleneck_detects_memory() {
        let ring = FrameRing::default();
        let counters = Counters::default();
        let vram = victory_vram::VramSnapshot { usage_fraction: 0.98, ..Default::default() };
        assert_eq!(Diagnostics::detect_bottleneck(&ring, &counters, &vram), Bottleneck::MemoryBound);
    }
}
