use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

use fossilizer::{app, config, db};

pub mod build;
pub mod import;
pub mod init;
pub mod mastodon;
pub mod serve;
pub mod upgrade;

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
#[command(propagate_version = true)]
struct Cli {
    /// Sets a custom config file
    #[arg(short, long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Increase log level to debug (overridden by --debug and --quiet)
    #[arg(short, long)]
    verbose: bool,

    /// Reduce logging to errors only (wins over --verbose and --debug)
    #[arg(short, long)]
    quiet: bool,

    /// Turn debugging information on (-d debug, -dd trace)
    #[arg(short, long, action = clap::ArgAction::Count)]
    debug: u8,

    /// Skip the automatic database upgrade that runs before commands
    #[arg(long)]
    no_upgrade: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize the data directory
    Init(init::InitArgs),
    /// Upgrade the database
    Upgrade(upgrade::UpgradeArgs),
    /// Import Mastodon export tarballs
    Import(import::ImportArgs),
    /// Build the static site
    Build(build::BuildArgs),
    /// Serve the static site locally
    Serve(serve::ServeArgs),
    /// Connect to a Mastodon instance
    Mastodon(mastodon::Args),
}

/// Map the global log flags to a filter level. `quiet` wins, then `--debug`
/// count, then `--verbose`.
fn log_level_from_flags(quiet: bool, verbose: bool, debug: u8) -> Option<&'static str> {
    if quiet {
        Some("error")
    } else if debug >= 2 {
        Some("trace")
    } else if debug == 1 || verbose {
        Some("debug")
    } else {
        None
    }
}

pub async fn execute() -> Result<()> {
    let cli = Cli::parse();

    let config_path = match cli.config.as_deref() {
        Some(path) => path,
        None => Path::new("./data/config.toml"),
    };

    app::init(
        config_path,
        log_level_from_flags(cli.quiet, cli.verbose, cli.debug),
    )?;

    // Commands that read or write the archive start from a current schema.
    // `init` has no database yet and `upgrade` exists to run this by hand.
    let manages_own_schema = matches!(&cli.command, Commands::Init(_) | Commands::Upgrade(_));
    if !cli.no_upgrade && !manages_own_schema {
        db::upgrade_if_outdated(&config::config()?)?;
    }

    match &cli.command {
        Commands::Init(args) => init::command(args).await,
        Commands::Upgrade(args) => upgrade::command(args).await,
        Commands::Import(args) => import::command(args).await,
        Commands::Build(args) => build::command(args).await,
        Commands::Serve(args) => serve::command(args).await,
        Commands::Mastodon(args) => mastodon::command(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::log_level_from_flags;

    #[test]
    fn log_flags_map_to_levels() {
        assert_eq!(log_level_from_flags(false, false, 0), None);
        assert_eq!(log_level_from_flags(false, true, 0), Some("debug"));
        assert_eq!(log_level_from_flags(false, false, 1), Some("debug"));
        assert_eq!(log_level_from_flags(false, false, 2), Some("trace"));
        assert_eq!(log_level_from_flags(true, true, 3), Some("error"));
    }
}
