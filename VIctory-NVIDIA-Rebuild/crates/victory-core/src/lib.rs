//! Core services: configuration, logging, and process-wide guards.
//!
//! Configuration is typed and centralized: one `victory.toml` plus environment
//! overrides, parsed once at startup into `Config`. This replaces the
//! original's 482 scattered `VICTORY_*` env switches with a single registry.

pub mod config;
pub mod logging;

use crate::config::Config;
use std::sync::OnceLock;

/// The live configuration, set once at startup.
pub static CONFIG: OnceLock<Config> = OnceLock::new();

/// Convenience: read the live configuration.
pub fn config() -> &'static Config {
    CONFIG.get().expect("victory-core config not initialized")
}

/// Set the live configuration (called exactly once at startup).
pub fn set_config(cfg: Config) {
    let _ = CONFIG.set(cfg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_loads() {
        let cfg = Config::default();
        assert!(cfg.ram.budget_gb > 0.0);
        assert!(cfg.vram.budget_gb > 0.0);
        assert!(cfg.render.frames_in_flight >= 1);
    }

    #[test]
    fn config_set_and_get() {
        set_config(Config::default());
        assert_eq!(config().ram.budget_gb, Config::default().ram.budget_gb);
    }
}
