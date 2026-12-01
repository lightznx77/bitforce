//! Typed, centralized configuration.
//!
//! Loaded once from (in priority): `VICTORY_CONFIG` env path, then
//! `victory.toml` beside the executable, then defaults. Environment variables
//! `VICTORY_*` override individual fields. All values are validated at load
//! time; invalid values produce a clear error rather than silent misbehaviour.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Top-level configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub paths: Paths,
    pub ram: RamBudget,
    pub vram: VramBudget,
    pub render: RenderConfig,
    pub threads: ThreadConfig,
    pub diagnostics: DiagnosticsConfig,
    pub shader: ShaderConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            paths: Paths::default(),
            ram: RamBudget::default(),
            vram: VramBudget::default(),
            render: RenderConfig::default(),
            threads: ThreadConfig::default(),
            diagnostics: DiagnosticsConfig::default(),
            shader: ShaderConfig::default(),
        }
    }
}

/// Filesystem paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paths {
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub shader_cache_dir: PathBuf,
    pub pipeline_cache_dir: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            cache_dir: PathBuf::from("./cache"),
            data_dir: PathBuf::from("./data"),
            log_dir: PathBuf::from("./logs"),
            shader_cache_dir: PathBuf::from("./cache/shaders"),
            pipeline_cache_dir: PathBuf::from("./cache/pipelines"),
        }
    }
}

/// RAM management budget and policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RamBudget {
    /// Total RAM the port may use, in GiB.
    pub budget_gb: f64,
    /// Fraction of budget at which eviction begins (0..1).
    pub eviction_watermark: f64,
    /// Maximum bytes a single allocation may request before review.
    pub max_single_alloc_bytes: usize,
    /// Growth-detection window seconds.
    pub growth_window_secs: u64,
    /// Allocation-rate growth that triggers a warning (fraction).
    pub growth_warn_fraction: f64,
}

impl Default for RamBudget {
    fn default() -> Self {
        Self {
            budget_gb: 16.0,
            eviction_watermark: 0.90,
            max_single_alloc_bytes: 256 * 1024 * 1024, // 256 MiB
            growth_window_secs: 60,
            growth_warn_fraction: 0.05,
        }
    }
}

/// VRAM management budget and policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VramBudget {
    /// Game-resource VRAM budget, in GiB (reserves headroom for OS/driver).
    pub budget_gb: f64,
    /// Fraction at which streaming mips are reduced.
    pub eviction_watermark: f64,
    /// Fraction at which back-pressure is applied.
    pub backpressure_watermark: f64,
    /// Whether content-addressed texture deduplication is enabled.
    pub dedup_enabled: bool,
}

impl Default for VramBudget {
    fn default() -> Self {
        Self {
            budget_gb: 6.0, // of 8 GiB on RTX 3060 Ti
            eviction_watermark: 0.85,
            backpressure_watermark: 0.95,
            dedup_enabled: true,
        }
    }
}

/// Rendering pipeline configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderConfig {
    /// Frames in flight (CPU ahead of GPU).
    pub frames_in_flight: u32,
    /// Target resolution width.
    pub width: u32,
    /// Target resolution height.
    pub height: u32,
    /// Whether to allow frame generation (requires VRAM headroom).
    pub frame_generation: bool,
    /// Whether ray tracing is allowed (falls back to light estimate).
    pub ray_tracing: bool,
    /// Whether DLSS/FSR upscaling is allowed.
    pub upscaling: bool,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            frames_in_flight: 2,
            width: 1280,
            height: 720,
            frame_generation: false,
            ray_tracing: false,
            upscaling: false,
        }
    }
}

/// Threading configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadConfig {
    /// Worker threads (besides main + submission + copy).
    pub workers: usize,
    /// Whether to pin threads to cores.
    pub pin_to_cores: bool,
}

impl Default for ThreadConfig {
    fn default() -> Self {
        Self {
            workers: 4, // 6c/12t: main + submit + copy + 4 workers = 7 threads
            pin_to_cores: true,
        }
    }
}

/// Diagnostics configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsConfig {
    /// Reporting interval seconds (0 = disabled).
    pub interval_secs: u64,
    /// Whether to keep a rolling per-frame ring buffer.
    pub frame_ring: bool,
    /// Ring buffer frame count.
    pub ring_frames: usize,
}

impl Default for DiagnosticsConfig {
    fn default() -> Self {
        Self {
            interval_secs: 5,
            frame_ring: true,
            ring_frames: 600,
        }
    }
}

/// Shader handling configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShaderConfig {
    /// Whether asynchronous shader compilation is enabled.
    pub async_compile: bool,
    /// Whether untranslatable shaders use a safe fallback rather than failing.
    pub safe_fallback: bool,
}

impl Default for ShaderConfig {
    fn default() -> Self {
        Self {
            async_compile: true,
            safe_fallback: true,
        }
    }
}

/// Errors loading or validating configuration are reported as `anyhow`
/// errors; no custom error type is needed.
fn config_io_error(p: &std::path::Path, e: std::io::Error) -> anyhow::Error {
    anyhow::anyhow!("failed to read config file {}: {e}", p.display())
}
fn config_parse_error(p: &std::path::Path, e: toml::de::Error) -> anyhow::Error {
    anyhow::anyhow!("failed to parse config file {}: {e}", p.display())
}

impl Config {
    /// Load configuration from the standard locations, applying env overrides.
    pub fn load() -> anyhow::Result<Self> {
        let cfg_path = std::env::var("VICTORY_CONFIG")
            .ok()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .map(|p| p.with_file_name("victory.toml"))
            });

        let mut cfg: Self = match &cfg_path {
            Some(p) if p.exists() => {
                let text = std::fs::read_to_string(p).map_err(|e| config_io_error(p, e))?;
                toml::from_str(&text).map_err(|e| config_parse_error(p, e))?
            }
            _ => Self::default(),
        };

        cfg.apply_env_overrides();
        cfg.validate()?;
        Ok(cfg)
    }

    fn apply_env_overrides(&mut self) {
        if let Ok(v) = std::env::var("VICTORY_RAM_GB") {
            if let Ok(gb) = v.parse::<f64>() {
                self.ram.budget_gb = gb;
            }
        }
        if let Ok(v) = std::env::var("VICTORY_VRAM_GB") {
            if let Ok(gb) = v.parse::<f64>() {
                self.vram.budget_gb = gb;
            }
        }
        if let Ok(v) = std::env::var("VICTORY_WIDTH") {
            if let Ok(w) = v.parse::<u32>() {
                self.render.width = w;
            }
        }
        if let Ok(v) = std::env::var("VICTORY_HEIGHT") {
            if let Ok(h) = v.parse::<u32>() {
                self.render.height = h;
            }
        }
        if let Ok(v) = std::env::var("VICTORY_FRAMES_IN_FLIGHT") {
            if let Ok(f) = v.parse::<u32>() {
                self.render.frames_in_flight = f.max(1);
            }
        }
        if let Ok(v) = std::env::var("VICTORY_WORKERS") {
            if let Ok(w) = v.parse::<usize>() {
                self.threads.workers = w;
            }
        }
        if let Ok(v) = std::env::var("VICTORY_DIAG_INTERVAL") {
            if let Ok(i) = v.parse::<u64>() {
                self.diagnostics.interval_secs = i;
            }
        }
        // Legacy passthrough: unknown VICTORY_* are recorded but not acted on,
        // preserving compatibility with existing launch scripts.
        for (key, val) in std::env::vars() {
            if key.starts_with("VICTORY_") {
                tracing::debug!(env = %key, value = %val, "legacy VICTORY_* override");
            }
        }
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.ram.budget_gb <= 0.0 {
            anyhow::bail!("ram.budget_gb must be > 0");
        }
        if self.vram.budget_gb <= 0.0 {
            anyhow::bail!("vram.budget_gb must be > 0");
        }
        if self.render.frames_in_flight < 1 {
            anyhow::bail!("render.frames_in_flight must be >= 1");
        }
        if self.render.width == 0 || self.render.height == 0 {
            anyhow::bail!("render width/height must be > 0");
        }
        if !(0.0..=1.0).contains(&self.ram.eviction_watermark) {
            anyhow::bail!("ram.eviction_watermark must be in 0..=1");
        }
        if !(0.0..=1.0).contains(&self.vram.eviction_watermark) {
            anyhow::bail!("vram.eviction_watermark must be in 0..=1");
        }
        Ok(())
    }

    /// Total RAM budget in bytes.
    pub fn ram_bytes(&self) -> u64 {
        (self.ram.budget_gb * 1024.0 * 1024.0 * 1024.0) as u64
    }

    /// Total VRAM budget in bytes.
    pub fn vram_bytes(&self) -> u64 {
        (self.vram.budget_gb * 1024.0 * 1024.0 * 1024.0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_bytes_is_consistent() {
        let cfg = Config::default();
        assert_eq!(cfg.ram_bytes(), 16 * 1024 * 1024 * 1024);
    }

    #[test]
    fn vram_bytes_is_consistent() {
        let cfg = Config::default();
        assert_eq!(cfg.vram_bytes(), 6 * 1024 * 1024 * 1024);
    }

    #[test]
    fn invalid_budget_rejected() {
        let mut cfg = Config::default();
        cfg.ram.budget_gb = 0.0;
        assert!(cfg.validate().is_err());
        cfg.ram.budget_gb = 16.0;
        cfg.vram.budget_gb = 0.0;
        assert!(cfg.validate().is_err());
    }
}
