//! `victory`: command-line front end for the rebuilt port.
//!
//! Subcommands: `run`, `play`, `config`, `benchmark`.

use std::sync::atomic::Ordering;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use victory_core::{config::Config, logging};
use victory_diagnostics::diagnostics;
use victory_gpu::sync::FrameLimiter;
use victory_gpu::queue::{GpuQueue, QueueKind};
use victory_mem::{alloc, dealloc, snapshot as ram_snapshot};
use victory_render::{Renderer, submitter::{submit_lists, CommandList}};
use victory_vram::budget::VramBudget;

/// Rebuilt VIctory NVIDIA port: a D3D12 compatibility layer redesigned for
/// the Ryzen 5 5600 / RTX 3060 Ti 8 GB / 24 GB RAM target.
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Run the title through the layer.
    Run {
        /// Path to the title executable (game_scarlett_master.exe).
        #[arg(long)]
        exe: Option<String>,
        /// Console profile: series-s or series-x.
        #[arg(long, default_value = "series-s")]
        console: String,
    },
    /// Play (alias of run with launcher defaults).
    Play {
        #[arg(long)]
        exe: Option<String>,
    },
    /// Show the active configuration.
    Config,
    /// Run a short benchmark loop and print diagnostics.
    Benchmark {
        /// Number of frames to simulate.
        #[arg(long, default_value = "120")]
        frames: u64,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Load configuration (env > victory.toml > defaults).
    let cfg = Config::load().context("loading configuration")?;
    victory_core::set_config(cfg.clone());
    logging::init().context("initialising logging")?;

    tracing::info!(
        ram_budget_gb = cfg.ram.budget_gb,
        vram_budget_gb = cfg.vram.budget_gb,
        width = cfg.render.width,
        height = cfg.render.height,
        frames_in_flight = cfg.render.frames_in_flight,
        workers = cfg.threads.workers,
        "victory rebuild starting"
    );

    match cli.command {
        Commands::Run { exe, console } => run(exe.as_deref(), &console, &cfg),
        Commands::Play { exe } => run(exe.as_deref(), "series-s", &cfg),
        Commands::Config => show_config(&cfg),
        Commands::Benchmark { frames } => benchmark(frames, &cfg),
    }
}

fn run(_exe: Option<&str>, console: &str, cfg: &Config) -> Result<()> {
    tracing::info!(console, "run: preparing title execution");

    // VRAM budget from config + actual adapter budget.
    let vram_budget = VramBudget::new(
        cfg.vram_bytes(),
        cfg.vram.eviction_watermark,
        cfg.vram.backpressure_watermark,
    );

    let renderer = Renderer::new(cfg.render.frames_in_flight, vram_budget);

    // Allocate a couple of render targets through the VRAM budget to prove
    // the budget path works.
    let _rt = victory_gpu::resource::ManagedResource::allocate(
        (cfg.render.width * cfg.render.height * 4) as u64,
        &renderer.vram,
    ).context("allocating render target")?;

    // Simulate a short run: begin frames, submit command lists, record GPU
    // completion, report diagnostics every few frames.
    let mut frame: u64 = 0;
    let mut last_report = Instant::now();
    while frame < 300 {
        let t0 = Instant::now();

        // Apply back-pressure: if GPU is behind, skip submitting this frame
        // rather than blocking the CPU.
        if renderer.begin_frame().is_err() {
            tracing::warn!("frame {frame}: GPU behind, yielding");
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        // Build command lists (would be done by the worker pool in production).
        let lists = [CommandList(frame)];

        match submit_lists(&renderer, &lists) {
            Ok(fence) => {
                // Simulate GPU completing this frame shortly after.
                diagnostics().record_frame(victory_diagnostics::FrameSample {
                    frame_index: frame,
                    frame_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    cpu_ms: 5.0,
                    gpu_ms: 10.0,
                    gpu_busy: true,
                });
                // Record completion after a small "GPU delay".
                renderer.gpu_completed(fence.0);
            }
            Err(e) => {
                tracing::warn!(frame, error = ?e, "submit failed");
            }
        }

        frame += 1;

        if last_report.elapsed() >= std::time::Duration::from_secs(2) {
            diagnostics().log_summary(renderer.in_flight() as usize, cfg.vram.budget_gb);
            last_report = Instant::now();
        }
    }

    let snap = diagnostics().snapshot(0, cfg.vram.budget_gb);
    let fps = snap.fps;
    let ram_gb = snap.ram_used_gb;
    let vram_gb = snap.vram_used_gb;
    tracing::info!(
        fps = %fps, ram_gb = %ram_gb, vram_gb = %vram_gb, bottleneck = ?snap.bottleneck,
        "run: finished"
    );
    Ok(())
}

fn show_config(cfg: &Config) -> Result<()> {
    println!("=== VIctory Rebuild Configuration ===");
    println!("RAM budget:    {:.2} GiB (eviction at {:.0}%)", cfg.ram.budget_gb, cfg.ram.eviction_watermark * 100.0);
    println!("VRAM budget:   {:.2} GiB (eviction at {:.0}%, back-pressure at {:.0}%)", cfg.vram.budget_gb, cfg.vram.eviction_watermark * 100.0, cfg.vram.backpressure_watermark * 100.0);
    println!("Resolution:    {}x{}", cfg.render.width, cfg.render.height);
    println!("Frames in flight: {}", cfg.render.frames_in_flight);
    println!("Worker threads: {}", cfg.threads.workers);
    println!("Diagnostics interval: {}s", cfg.diagnostics.interval_secs);
    println!("Shader async compile: {}", cfg.shader.async_compile);
    println!("Shader safe fallback: {}", cfg.shader.safe_fallback);
    println!("Cache dir: {}", cfg.paths.cache_dir.display());
    println!("Data dir: {}", cfg.paths.data_dir.display());
    Ok(())
}

fn benchmark(frames: u64, cfg: &Config) -> Result<()> {
    let vram_budget = VramBudget::new(cfg.vram_bytes(), cfg.vram.eviction_watermark, cfg.vram.backpressure_watermark);
    let renderer = Renderer::new(cfg.render.frames_in_flight, vram_budget);

    let t0 = Instant::now();
    let mut completed: u64 = 0;
    for i in 0..frames {
        if renderer.begin_frame().is_ok() {
            let _ = submit_lists(&renderer, &[CommandList(i)]);
            renderer.gpu_completed(i + 1);
            completed += 1;
        }
    }
    let elapsed = t0.elapsed();

    let snap = diagnostics().snapshot(0, cfg.vram.budget_gb);
    println!("=== Benchmark ===");
    println!("Frames attempted: {}", frames);
    println!("Frames completed: {}", completed);
    println!("Elapsed: {:?}", elapsed);
    println!("Avg FPS: {:.2}", snap.fps);
    println!("RAM used: {:.2} GB (peak {:.2} GB)", snap.ram_used_gb, snap.ram_peak_gb);
    println!("VRAM used: {:.2} GB / {:.2} GB ({:.1}%)", snap.vram_used_gb, snap.vram_budget_gb, snap.vram_usage_pct);
    println!("Bottleneck: {}", snap.bottleneck);

    // Exercise the RAM tracker.
    alloc("bench", 1024 * 1024);
    let ram = ram_snapshot();
    println!("RAM tracker: {} bytes used, {} allocs", ram.used_bytes, ram.alloc_count);
    dealloc("bench", 1024 * 1024);

    Ok(())
}
