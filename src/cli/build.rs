use anyhow::Result;
use clap::Args;
use fossilizer::{config, db, media, site_generator, templates};

#[derive(Debug, Args)]
pub struct BuildArgs {
    /// Delete build directory before proceeding
    #[arg(short = 'k', long)]
    clean: bool,
    /// Skip building index page
    #[arg(long)]
    skip_index: bool,
    /// Skip building index JSON page
    #[arg(long)]
    skip_index_json: bool,
    /// Skip building pages for activities
    #[arg(long)]
    skip_activities: bool,
    /// Skip building reply-thread pages
    #[arg(long)]
    skip_threads: bool,
    /// Skip copying over web assets
    #[arg(long)]
    skip_assets: bool,
    /// Theme to use in building the static site
    #[arg(long)]
    theme: Option<String>,
}

pub async fn command(args: &BuildArgs) -> Result<()> {
    let clean = args.clean;
    let skip_index = args.skip_index;
    let skip_index_json = args.skip_index_json;
    let skip_activities = args.skip_activities;
    let skip_threads = args.skip_threads;
    let skip_assets = args.skip_assets;

    config::update(|config| {
        if let Some(theme) = &args.theme {
            config.theme.clone_from(theme);
        }
    })?;

    let config = config::config()?;
    debug!("Using theme {:?}", config.theme);

    // Relocate any legacy build/media into the media store BEFORE the
    // (possibly --clean) build-path reset, so a clean never wipes media that
    // hasn't been migrated yet.
    media::migrate_legacy_media(&config.build_path, &config.media_path())?;
    site_generator::setup_build_path(&config.build_path, clean)?;

    if !skip_assets {
        site_generator::copy_web_assets(&config, &config.build_path)?;
    }

    if !skip_activities || !skip_index || !skip_index_json {
        let tera = templates::init(&config)?;
        let db_conn = db::conn(&config)?;
        let db_activities = db::activities::Activities::new(&db_conn);
        let db_actors = db::actors::Actors::new(&db_conn);

        let actors = db_actors.get_actors_by_id()?;
        let day_entries =
            site_generator::plan_activities_pages(&config.build_path, &db_activities)?;
        let thread_plan =
            site_generator::plan_thread_pages(&db_activities.get_public_activities()?);
        if !skip_index {
            site_generator::generate_index_page(&config.build_path, &day_entries, &tera)?;
        }
        if !skip_index_json {
            site_generator::generate_index_json(&config.build_path, &day_entries)?;
        }
        if !skip_activities {
            site_generator::generate_activities_pages(
                &config,
                &config.build_path,
                &tera,
                &actors,
                &day_entries,
                &thread_plan,
            )?;
        }
        if !skip_threads {
            site_generator::generate_thread_pages(
                &config,
                &config.build_path,
                &tera,
                &actors,
                &thread_plan,
            )?;
        }
    }

    info!("Build finished");

    Ok(())
}
