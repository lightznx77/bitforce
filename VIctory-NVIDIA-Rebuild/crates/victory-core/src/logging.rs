//! Logging initialisation.
//!
//! Uses `tracing` with `tracing-subscriber` and an env filter. The level is
//! capped at INFO unless `VICTORY_LOG_DIAG=1` (or the `diagnostics` feature
//! of the binary) is set, so release builds stay quiet by default.

use tracing_subscriber::{EnvFilter, fmt};

pub fn init() -> anyhow::Result<()> {
    let diag = std::env::var("VICTORY_LOG_DIAG")
        .map(|v| v == "1")
        .unwrap_or(false);
    let default_level = if diag { "debug" } else { "info" };
    let filter = EnvFilter::try_from_env("VICTORY_LOG")
        .unwrap_or_else(|_| EnvFilter::new(default_level));

    fmt::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_thread_ids(true)
        .with_level(true)
        .with_file(true)
        .with_line_number(true)
        .init();

    tracing::info!("victory-core logging initialised (diagnostics={diag})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_succeeds() {
        assert!(init().is_ok());
    }
}
