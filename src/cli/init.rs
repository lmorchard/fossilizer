use anyhow::Result;
use clap::Args;

use fossilizer::{config, db, site_generator};

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Delete any existing data directory before initializing
    #[arg(short = 'k', long)]
    clean: bool,
    /// Prepare the data directory with resources for customization
    #[arg(short, long)]
    customize: bool,
}

pub async fn command(args: &InitArgs) -> Result<()> {
    let config = config::config()?;
    site_generator::setup_data_path(&config, args.clean)?;
    db::upgrade(&config)?;
    if args.customize {
        site_generator::unpack_customizable_resources(&config)?;
    }
    Ok(())
}
