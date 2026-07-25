use crate::config::{AppConfig, DEFAULT_CONFIG};
use crate::templates::contexts;
use crate::themes::{copy_embedded_themes, copy_embedded_web_assets};
use crate::{activitystreams, db, templates, util};
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::io::prelude::*;
use std::path::{Path, PathBuf};
use tera::Tera;

pub fn setup_build_path(build_path: &PathBuf, clean: bool) -> Result<()> {
    if clean {
        info!("Cleaning build path");
        if let Err(err) = fs::remove_dir_all(build_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(err.into());
            }
        }
    }
    fs::create_dir_all(build_path)?;
    Ok(())
}

pub fn setup_data_path(config: &AppConfig, clean: bool) -> Result<()> {
    let data_path = &config.data_path;

    if clean {
        info!("Cleaning data path");
        if let Err(err) = fs::remove_dir_all(data_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(err.into());
            }
        }
    }

    fs::create_dir_all(data_path)?;
    Ok(())
}

pub fn unpack_customizable_resources(config: &AppConfig) -> Result<()> {
    let mut config_outfile = util::open_outfile_with_parent_dir(&config.config_path())?;
    config_outfile.write_all(DEFAULT_CONFIG.as_bytes())?;

    copy_embedded_themes(&config.themes_path())?;

    Ok(())
}

pub fn copy_web_assets(config: &AppConfig, build_path: &PathBuf) -> Result<()> {
    let web_assets_path = config.web_assets_path();
    if web_assets_path.is_dir() {
        let mut web_assets_contents = Vec::new();
        for entry in (web_assets_path.read_dir()?).flatten() {
            web_assets_contents.push(entry.path());
        }
        copy_files(web_assets_contents.as_slice(), build_path)?;
    } else {
        info!("Copying embedded static web assets");
        copy_embedded_web_assets(&config.theme, build_path)?;
    }

    Ok(())
}

pub fn copy_files<P>(media_path: &[P], build_path: &P) -> Result<()>
where
    P: AsRef<Path> + std::fmt::Debug,
{
    info!("Copying {:?} to {:?}", media_path, build_path);
    fs_extra::copy_items_with_progress(
        media_path,
        build_path,
        &fs_extra::dir::CopyOptions {
            overwrite: true,
            skip_exist: false,
            buffer_size: 64000,
            copy_inside: true,
            content_only: false,
            depth: 0,
        },
        |process_info| {
            debug!(
                "Copied {} ({} / {})",
                process_info.file_name, process_info.copied_bytes, process_info.total_bytes
            );
            fs_extra::dir::TransitProcessResult::ContinueOrAbort
        },
    )?;
    Ok(())
}

pub fn plan_activities_pages(
    build_path: &PathBuf,
    db_activities: &db::activities::Activities<'_>,
) -> Result<Vec<contexts::IndexDayContext>> {
    let mut entries: Vec<contexts::IndexDayContext> = Vec::new();
    let all_days = db_activities.get_published_days()?;
    for (date, count) in all_days {
        let day_path = PathBuf::from(build_path).join(&date).with_extension("html");
        let mut context = contexts::IndexDayContext {
            current: contexts::IndexDayEntry {
                date: date.clone(),
                path: day_path.clone().strip_prefix(build_path)?.to_path_buf(),
                count,
            },
            previous: None,
            next: None,
        };
        if let Some(mut previous) = entries.pop() {
            previous.next = Some(context.current.clone());
            context.previous = Some(previous.current.clone());
            entries.push(previous);
        }
        entries.push(context);
    }
    Ok(entries)
}

pub fn generate_activities_pages(
    config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    day_entries: &Vec<contexts::IndexDayContext>,
) -> Result<()> {
    info!("Generating {} per-day pages", day_entries.len());
    day_entries.par_iter().try_for_each(|day_entry| {
        generate_activity_page(config, build_path, tera, actors, day_entry)
    })
}

pub fn generate_activity_page(
    config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    day_entry: &contexts::IndexDayContext,
) -> Result<()> {
    let db_conn = db::conn(config)?;
    let db_activities = db::activities::Activities::new(&db_conn);

    let day = &day_entry.current.date;
    let day_path = &day_entry.current.path;

    let items: Vec<activitystreams::Activity> = db_activities
        .get_activities_for_day(day)?
        .iter()
        .filter(|activity| activity.is_public())
        .filter_map(|activity| {
            // Skip (rather than panic on) activities whose actor can't be
            // resolved — the DB can legitimately lack an actor an activity
            // references (see get_actors, which skips un-parseable rows).
            let Some(actor_id) = activity.actor.id() else {
                warn!("skipping activity with no actor id on {day}");
                return None;
            };
            let Some(actor) = actors.get(actor_id) else {
                warn!("skipping activity on {day}: actor {actor_id:?} not found");
                return None;
            };
            let mut activity = activity.clone();
            activity.actor = activitystreams::IdOrObject::Object(actor.clone());
            Some(activity)
        })
        .collect();

    templates::render_to_file(
        tera,
        &PathBuf::from(&build_path).join(day_path),
        "day.html",
        contexts::DayTemplateContext {
            site_root: "../..".to_string(),
            activities: items,
            day: day_entry.clone(),
        },
    )?;

    Ok(())
}

pub fn generate_index_page(
    build_path: &PathBuf,
    day_entries: &Vec<contexts::IndexDayContext>,
    tera: &tera::Tera,
) -> Result<()> {
    info!("Generating site index page");

    let index_path = PathBuf::from(&build_path)
        .join("index")
        .with_extension("html");

    templates::render_to_file(
        tera,
        &index_path,
        "index.html",
        contexts::IndexTemplateContext {
            site_root: ".".to_string(),
            calendar: day_entries.into(),
        },
    )?;

    Ok(())
}

pub fn generate_index_json(
    build_path: &PathBuf,
    day_entries: &Vec<contexts::IndexDayContext>,
) -> Result<()> {
    info!("Generating site index JSON");

    let file_path = PathBuf::from(&build_path)
        .join("index")
        .with_extension("json");

    let output = serde_json::to_string_pretty(&day_entries)?;

    let file_parent_path = file_path.parent().context("no parent path")?;
    fs::create_dir_all(file_parent_path)?;

    let mut file = fs::File::create(file_path)?;
    file.write_all(output.as_bytes())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::activities::Activities;

    const ACTIVITY: &str = include_str!("./resources/test/activity-with-attachment.json");

    /// Build an in-memory DB seeded with public activities. Each `(id, published)`
    /// pair clones the fixture and overrides its `id` (a UNIQUE generated column)
    /// and top-level `published` (which drives `publishedYearMonthDay`).
    fn seed_conn(entries: &[(&str, &str)]) -> rusqlite::Connection {
        let conn = db::open_in_memory().unwrap();
        let base: serde_json::Value = serde_json::from_str(ACTIVITY).unwrap();
        let activities = Activities::new(&conn);
        for (id, published) in entries {
            let mut value = base.clone();
            value["id"] = serde_json::json!(format!("https://example.test/act/{id}"));
            value["published"] = serde_json::json!(published);
            activities.import_activity(&value).unwrap();
        }
        conn
    }

    #[test]
    fn plan_activities_pages_builds_day_context() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().to_path_buf();
        let conn = seed_conn(&[("a", "2021-07-01T00:53:18Z")]);

        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].current.date, "2021/07/01");
        assert_eq!(entries[0].current.count, 1);
        assert_eq!(entries[0].current.path, PathBuf::from("2021/07/01.html"));
        assert!(entries[0].previous.is_none());
        assert!(entries[0].next.is_none());
        Ok(())
    }

    #[test]
    fn plan_activities_pages_links_prev_next() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().to_path_buf();
        let conn = seed_conn(&[("a", "2021-07-01T00:53:18Z"), ("b", "2021-07-02T12:00:00Z")]);

        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;

        assert_eq!(entries.len(), 2);
        // Days are ascending; each earlier day links forward, each later day back.
        assert_eq!(entries[0].current.date, "2021/07/01");
        assert!(entries[0].previous.is_none());
        assert_eq!(entries[0].next.as_ref().unwrap().date, "2021/07/02");
        assert_eq!(entries[1].current.date, "2021/07/02");
        assert_eq!(entries[1].previous.as_ref().unwrap().date, "2021/07/01");
        assert!(entries[1].next.is_none());
        Ok(())
    }

    #[test]
    fn generate_index_json_round_trips() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().to_path_buf();
        let conn = seed_conn(&[("a", "2021-07-01T00:53:18Z")]);
        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;

        generate_index_json(&build, &entries)?;

        let written = fs::read_to_string(build.join("index.json"))?;
        let parsed: Vec<contexts::IndexDayContext> = serde_json::from_str(&written)?;
        assert_eq!(parsed, entries);
        Ok(())
    }

    #[test]
    fn setup_build_path_creates_and_cleans() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");

        setup_build_path(&build, false)?;
        assert!(build.is_dir());

        let marker = build.join("marker.txt");
        fs::write(&marker, b"x")?;
        setup_build_path(&build, true)?; // clean wipes the dir, then recreates it
        assert!(build.is_dir());
        assert!(!marker.exists(), "clean should have removed prior contents");

        // clean on a nonexistent path tolerates NotFound and recreates it
        let fresh = dir.path().join("never-existed");
        setup_build_path(&fresh, true)?;
        assert!(fresh.is_dir());
        Ok(())
    }

    // --- Phase 6: config-dependent paths, unblocked by #55 injection ---

    const ACTOR: &str = include_str!("./resources/test/actor.json");
    // The activity fixture's `actor` field; the page renderer looks the actor
    // up in the passed-in map by this id.
    const ACTIVITY_ACTOR_ID: &str = "https://hackers.town/users/lmorchard";

    /// A config pointing at temp dirs with the embedded "default" theme. With no
    /// on-disk `themes/default/templates` dir, `templates::init` falls back to
    /// the embedded templates (and `copy_web_assets` to embedded web assets).
    fn test_config(data: &Path, build: &Path) -> AppConfig {
        AppConfig {
            theme: "default".into(),
            data_path: data.to_path_buf(),
            build_path: build.to_path_buf(),
            ..Default::default()
        }
    }

    #[test]
    fn generate_index_page_renders_html() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let config = test_config(&dir.path().join("data"), &build);
        let tera = templates::init(&config)?;
        let conn = seed_conn(&[("a", "2021-07-01T00:53:18Z")]);
        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;

        generate_index_page(&build, &entries, &tera)?;

        let html = fs::read_to_string(build.join("index.html"))?;
        assert!(
            !html.trim().is_empty(),
            "index.html should render non-empty"
        );
        assert!(
            html.to_lowercase().contains("<html"),
            "should render an HTML document"
        );
        Ok(())
    }

    #[test]
    fn generate_activity_page_renders_day() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let data = dir.path().join("data");
        fs::create_dir_all(&data)?;
        let config = test_config(&data, &build);

        // generate_activity_page opens its OWN db::conn(&config), so the fixture
        // must be committed to the on-disk DB at config.database_path() first.
        {
            let conn = db::open_migrated_file(&config.database_path())?;
            let mut activity: serde_json::Value = serde_json::from_str(ACTIVITY)?;
            activity["id"] = serde_json::json!("https://example.test/act/day");
            Activities::new(&conn).import_activity(&activity)?;
            let mut actor: serde_json::Value = serde_json::from_str(ACTOR)?;
            actor["id"] = serde_json::json!(ACTIVITY_ACTOR_ID);
            db::actors::Actors::new(&conn).import_actor(&actor)?;
        }

        let conn = db::open_migrated_file(&config.database_path())?;
        let actors = db::actors::Actors::new(&conn).get_actors_by_id()?;
        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;
        drop(conn);

        let tera = templates::init(&config)?;
        generate_activities_pages(&config, &build, &tera, &actors, &entries)?;

        let page = build.join("2021/07/01.html");
        assert!(page.exists(), "per-day page should be generated");
        let html = fs::read_to_string(page)?;
        assert!(
            html.to_lowercase().contains("<html"),
            "should render a full HTML document"
        );
        // The day template renders `day.current.date`, so the page must carry it.
        assert!(
            html.contains("2021/07/01"),
            "rendered page should show the day"
        );
        Ok(())
    }

    #[test]
    fn copy_web_assets_uses_embedded_when_no_theme_dir() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let config = test_config(&dir.path().join("data"), &build);
        fs::create_dir_all(&build)?;

        copy_web_assets(&config, &build)?;

        assert!(
            fs::read_dir(&build)?.count() > 0,
            "embedded web assets should be copied into the build dir"
        );
        Ok(())
    }

    #[test]
    fn setup_data_path_creates_and_cleans() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("data");
        let config = test_config(&data, &dir.path().join("build"));

        setup_data_path(&config, false)?;
        assert!(data.is_dir());

        let marker = data.join("marker.txt");
        fs::write(&marker, b"x")?;
        setup_data_path(&config, true)?;
        assert!(data.is_dir());
        assert!(!marker.exists(), "clean should have removed prior contents");
        Ok(())
    }

    #[test]
    fn generate_activities_pages_skips_activity_with_missing_actor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let data = dir.path().join("data");
        fs::create_dir_all(&data)?;
        let config = test_config(&data, &build);

        {
            let conn = db::open_migrated_file(&config.database_path())?;
            let mut activity: serde_json::Value = serde_json::from_str(ACTIVITY)?;
            activity["id"] = serde_json::json!("https://example.test/act/orphan");
            Activities::new(&conn).import_activity(&activity)?;
            // Intentionally do NOT import the actor, so it can't be resolved.
        }

        let conn = db::open_migrated_file(&config.database_path())?;
        let actors = db::actors::Actors::new(&conn).get_actors_by_id()?; // empty
        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;
        drop(conn);
        let tera = templates::init(&config)?;

        // Must not panic: the orphaned activity is skipped, the page still renders.
        generate_activities_pages(&config, &build, &tera, &actors, &entries)?;

        let page = build.join("2021/07/01.html");
        assert!(
            page.exists(),
            "day page should render with the orphan skipped"
        );
        assert!(fs::read_to_string(page)?.to_lowercase().contains("<html"));
        Ok(())
    }
}
