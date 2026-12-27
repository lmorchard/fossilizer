use anyhow::Result;
use std::path::Path;

const DEFAULT_LOG_LEVEL: &str = "info";

use crate::config;

pub fn init(config_path: &Path, log_level_override: Option<&str>) -> Result<()> {
    config::init(config_path)?;
    init_logging(log_level_override)?;
    Ok(())
}

/// `log_level_override` comes from the CLI flags. `RUST_LOG` still wins when
/// it is set, and the config `log_level` is the fallback.
pub fn init_logging(log_level_override: Option<&str>) -> Result<()> {
    let log_level = match log_level_override {
        Some(level) => level.to_string(),
        None => {
            config::get::<String>("log_level").unwrap_or_else(|_| DEFAULT_LOG_LEVEL.to_string())
        }
    };
    let log_env = env_logger::Env::default().default_filter_or(log_level);
    env_logger::Builder::from_env(log_env).init();

    Ok(())
}
