use anyhow::Result;
use clap::Args;
use fossilizer::{config, db};

#[derive(Debug, Args)]
pub struct UpgradeArgs {}

pub async fn command(_args: &UpgradeArgs) -> Result<()> {
    let config = config::config()?;
    db::upgrade(&config)?;
    Ok(())
}
