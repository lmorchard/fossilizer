use crate::config::{AppConfig, DEFAULT_CONFIG};
use crate::templates::contexts;
use crate::themes::{copy_embedded_themes, copy_embedded_web_assets};
use crate::{activitystreams, db, templates, util};
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// A reply chain with at least two posts, rendered as one page.
pub struct ThreadPage {
    /// Object (status) id of the chain root; thread pages are keyed by it
    pub root_id: String,
    /// Date of the root post, in yyyy/mm/dd
    pub date: String,
    /// Path of the thread page, relative to the build root
    pub path: PathBuf,
    /// Posts in the chain, oldest first
    pub activities: Vec<activitystreams::Activity>,
}

/// Result of planning thread pages across the whole archive.
pub struct ThreadPlan {
    pub pages: Vec<ThreadPage>,
    /// Activity id -> thread page path (relative to the build root), for every
    /// post that belongs to a chain of two or more.
    pub thread_links: HashMap<String, String>,
    /// Activity id -> day page path (relative to the build root).
    pub day_links: HashMap<String, String>,
}

/// Group public activities into reply chains and plan one page per chain of
/// two or more posts. A chain is keyed by its root — the oldest ancestor the
/// archive holds — so a chain that crosses midnight still gets exactly one
/// page, and a lone post gets none.
pub fn plan_thread_pages(activities: &[activitystreams::Activity]) -> ThreadPlan {
    // `inReplyTo` names a post's object id (the status), not the activity id
    // (`<status>/activity`), so parent lookups go through object ids.
    let mut by_object_id: HashMap<&str, &activitystreams::Activity> = HashMap::new();
    for activity in activities {
        if let Some(object) = activity.object.object() {
            by_object_id.insert(object.id.as_str(), activity);
        }
    }

    // Follow in_reply_to up to the oldest ancestor present in the archive.
    // The visited set bounds a malformed chain that loops back on itself; a
    // cycle resolves to the smallest id it contains, so every post in the
    // cycle agrees on one root.
    let root_of = |start: &str| -> String {
        let mut current = start.to_string();
        let mut visited: HashSet<String> = HashSet::new();
        loop {
            if !visited.insert(current.clone()) {
                return visited.into_iter().min().unwrap_or(current);
            }
            let Some(parent) = by_object_id
                .get(current.as_str())
                .and_then(|activity| activity.object.object())
                .and_then(|object| object.in_reply_to.as_ref())
            else {
                return current;
            };
            if !by_object_id.contains_key(parent.as_str()) {
                return current;
            }
            current.clone_from(parent);
        }
    };

    let mut day_links = HashMap::new();
    let mut chains: BTreeMap<String, Vec<activitystreams::Activity>> = BTreeMap::new();
    for activity in activities {
        day_links.insert(
            activity.id.clone(),
            format!("{}.html", activity.published.format("%Y/%m/%d")),
        );
        let Some(object) = activity.object.object() else {
            continue;
        };
        chains
            .entry(root_of(object.id.as_str()))
            .or_default()
            .push(activity.clone());
    }

    let mut pages = Vec::new();
    let mut thread_links = HashMap::new();
    for (root_id, mut chain) in chains {
        if chain.len() < 2 {
            continue;
        }
        chain.sort_by(|a, b| a.published.cmp(&b.published).then_with(|| a.id.cmp(&b.id)));
        let path = PathBuf::from("threads").join(format!("{}.html", sha256::digest(&root_id)));
        let path_string = path.to_string_lossy().to_string();
        for activity in &chain {
            thread_links.insert(activity.id.clone(), path_string.clone());
        }
        pages.push(ThreadPage {
            root_id: root_id.clone(),
            date: chain[0].published.format("%Y/%m/%d").to_string(),
            path,
            activities: chain,
        });
    }
    pages.sort_by(|a, b| a.root_id.cmp(&b.root_id));

    ThreadPlan {
        pages,
        thread_links,
        day_links,
    }
}

/// Resolve each activity's actor from `actors`, skipping (rather than
/// panicking on) activities whose actor the archive cannot resolve.
fn resolve_actors(
    activities: Vec<activitystreams::Activity>,
    actors: &HashMap<String, activitystreams::Actor>,
) -> Vec<activitystreams::Activity> {
    activities
        .into_iter()
        .filter_map(|mut activity| {
            let Some(actor_id) = activity.actor.id() else {
                warn!("skipping activity with no actor id");
                return None;
            };
            let Some(actor) = actors.get(actor_id) else {
                warn!("skipping activity: actor {actor_id:?} not found");
                return None;
            };
            activity.actor = activitystreams::IdOrObject::Object(actor.clone());
            Some(activity)
        })
        .collect()
}

pub fn generate_thread_pages(
    config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    plan: &ThreadPlan,
) -> Result<()> {
    info!("Generating {} thread pages", plan.pages.len());
    plan.pages
        .par_iter()
        .try_for_each(|page| generate_thread_page(config, build_path, tera, actors, plan, page))
}

pub fn generate_thread_page(
    _config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    plan: &ThreadPlan,
    page: &ThreadPage,
) -> Result<()> {
    let activities = resolve_actors(page.activities.clone(), actors);
    if activities.len() < 2 {
        debug!("skipping thread {} with unresolved posts", page.root_id);
        return Ok(());
    }
    let date = activities[0].published.format("%Y/%m/%d").to_string();
    templates::render_to_file(
        tera,
        &PathBuf::from(build_path).join(&page.path),
        "thread.html",
        contexts::ThreadTemplateContext {
            // Thread pages live at threads/<hash>.html, one level deep.
            site_root: "..".to_string(),
            date: date.clone(),
            root_id: page.root_id.clone(),
            activities,
            thread_links: plan.thread_links.clone(),
            day_links: plan.day_links.clone(),
        },
    )
}

pub fn generate_activities_pages(
    config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    day_entries: &Vec<contexts::IndexDayContext>,
    plan: &ThreadPlan,
) -> Result<()> {
    info!("Generating {} per-day pages", day_entries.len());
    day_entries.par_iter().try_for_each(|day_entry| {
        generate_activity_page(config, build_path, tera, actors, day_entry, plan)
    })
}

pub fn generate_activity_page(
    config: &AppConfig,
    build_path: &PathBuf,
    tera: &Tera,
    actors: &HashMap<String, activitystreams::Actor>,
    day_entry: &contexts::IndexDayContext,
    plan: &ThreadPlan,
) -> Result<()> {
    let db_conn = db::conn(config)?;
    let db_activities = db::activities::Activities::new(&db_conn);

    let day = &day_entry.current.date;
    let day_path = &day_entry.current.path;

    let items: Vec<activitystreams::Activity> = resolve_actors(
        db_activities
            .get_activities_for_day(day)?
            .into_iter()
            .filter(activitystreams::Activity::is_public)
            .collect(),
        actors,
    );

    templates::render_to_file(
        tera,
        &PathBuf::from(&build_path).join(day_path),
        "day.html",
        contexts::DayTemplateContext {
            site_root: "../..".to_string(),
            activities: items,
            day: day_entry.clone(),
            thread_links: plan.thread_links.clone(),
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
            value["id"] = serde_json::json!(format!("https://example.test/act/{id}/activity"));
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
        let plan = plan_thread_pages(&[]);
        generate_activities_pages(&config, &build, &tera, &actors, &entries, &plan)?;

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
        let plan = plan_thread_pages(&[]);
        generate_activities_pages(&config, &build, &tera, &actors, &entries, &plan)?;

        let page = build.join("2021/07/01.html");
        assert!(
            page.exists(),
            "day page should render with the orphan skipped"
        );
        assert!(fs::read_to_string(page)?.to_lowercase().contains("<html"));
        Ok(())
    }

    // --- Reply threads (#24) ---

    /// Seed public activities, each with an optional `inReplyTo` pointed at
    /// another activity id in the same set.
    fn seed_thread_conn(entries: &[(&str, &str, Option<&str>)]) -> rusqlite::Connection {
        let conn = db::open_in_memory().unwrap();
        let base: serde_json::Value = serde_json::from_str(ACTIVITY).unwrap();
        let activities = Activities::new(&conn);
        for (id, published, parent) in entries {
            let mut value = base.clone();
            value["id"] = serde_json::json!(format!("https://example.test/act/{id}/activity"));
            value["object"]["id"] = serde_json::json!(format!("https://example.test/act/{id}"));
            value["published"] = serde_json::json!(published);
            value["object"]["inReplyTo"] = match parent {
                Some(parent) => serde_json::json!(format!("https://example.test/act/{parent}")),
                None => serde_json::Value::Null,
            };
            activities.import_activity(&value).unwrap();
        }
        conn
    }

    fn public_activities(conn: &rusqlite::Connection) -> Vec<activitystreams::Activity> {
        Activities::new(conn).get_public_activities().unwrap()
    }

    #[test]
    fn plan_thread_pages_groups_a_chain_oldest_first() {
        let conn = seed_thread_conn(&[
            ("c", "2021-07-01T12:02:00Z", Some("b")),
            ("a", "2021-07-01T12:00:00Z", None),
            ("b", "2021-07-01T12:01:00Z", Some("a")),
        ]);

        let plan = plan_thread_pages(&public_activities(&conn));

        assert_eq!(plan.pages.len(), 1);
        let page = &plan.pages[0];
        assert_eq!(page.root_id, "https://example.test/act/a");
        let ids: Vec<&str> = page.activities.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "https://example.test/act/a/activity",
                "https://example.test/act/b/activity",
                "https://example.test/act/c/activity"
            ]
        );
        assert_eq!(
            page.path,
            PathBuf::from("threads").join(format!("{}.html", sha256::digest(&page.root_id)))
        );
        // Every post in the chain links to the same thread page.
        let expected = page.path.to_string_lossy().to_string();
        for id in ids {
            assert_eq!(plan.thread_links.get(id), Some(&expected));
        }
    }

    #[test]
    fn plan_thread_pages_gives_a_lone_post_no_page() {
        let conn = seed_thread_conn(&[("a", "2021-07-01T12:00:00Z", None)]);

        let plan = plan_thread_pages(&public_activities(&conn));

        assert!(plan.pages.is_empty());
        assert!(plan.thread_links.is_empty());
        assert_eq!(
            plan.day_links.get("https://example.test/act/a/activity"),
            Some(&"2021/07/01.html".to_string())
        );
    }

    #[test]
    fn plan_thread_pages_keeps_a_cross_day_chain_on_one_page() {
        let conn = seed_thread_conn(&[
            ("a", "2021-07-01T23:59:00Z", None),
            ("b", "2021-07-02T00:01:00Z", Some("a")),
        ]);

        let plan = plan_thread_pages(&public_activities(&conn));

        assert_eq!(plan.pages.len(), 1);
        assert_eq!(plan.pages[0].date, "2021/07/01");
        assert_eq!(plan.pages[0].activities.len(), 2);
    }

    #[test]
    fn plan_thread_pages_ignores_a_reply_whose_parent_is_missing() {
        let conn = seed_thread_conn(&[("b", "2021-07-01T12:01:00Z", Some("absent"))]);

        let plan = plan_thread_pages(&public_activities(&conn));

        assert!(plan.pages.is_empty());
        assert!(plan.thread_links.is_empty());
    }

    #[test]
    fn plan_thread_pages_survives_a_reply_cycle() {
        let conn = seed_thread_conn(&[
            ("a", "2021-07-01T12:00:00Z", Some("b")),
            ("b", "2021-07-01T12:01:00Z", Some("a")),
        ]);

        // Must terminate rather than walk the cycle forever.
        let plan = plan_thread_pages(&public_activities(&conn));

        assert_eq!(plan.pages.len(), 1);
        assert_eq!(plan.pages[0].activities.len(), 2);
    }

    /// Seed an on-disk database (which `generate_activity_page` reopens by
    /// itself) with a two-post chain plus its actor.
    fn seed_thread_database(config: &AppConfig) -> Result<()> {
        let conn = db::open_migrated_file(&config.database_path())?;
        let base: serde_json::Value = serde_json::from_str(ACTIVITY)?;
        let activities = Activities::new(&conn);
        for (id, published, parent) in [
            ("a", "2021-07-01T12:00:00Z", None),
            ("b", "2021-07-01T12:01:00Z", Some("a")),
        ] {
            let mut value = base.clone();
            value["id"] = serde_json::json!(format!("https://example.test/act/{id}/activity"));
            value["object"]["id"] = serde_json::json!(format!("https://example.test/act/{id}"));
            value["published"] = serde_json::json!(published);
            value["content"] = serde_json::json!(format!("body of {id}"));
            value["object"]["content"] = serde_json::json!(format!("body of {id}"));
            value["object"]["inReplyTo"] = match parent {
                Some(parent) => serde_json::json!(format!("https://example.test/act/{parent}")),
                None => serde_json::Value::Null,
            };
            activities.import_activity(&value)?;
        }
        let mut actor: serde_json::Value = serde_json::from_str(ACTOR)?;
        actor["id"] = serde_json::json!(ACTIVITY_ACTOR_ID);
        db::actors::Actors::new(&conn).import_actor(&actor)?;
        Ok(())
    }

    #[test]
    fn generate_thread_pages_renders_a_chain_and_links_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let data = dir.path().join("data");
        fs::create_dir_all(&data)?;
        let config = test_config(&data, &build);
        seed_thread_database(&config)?;

        let conn = db::open_migrated_file(&config.database_path())?;
        let actors = db::actors::Actors::new(&conn).get_actors_by_id()?;
        let entries = plan_activities_pages(&build, &Activities::new(&conn))?;
        let plan = plan_thread_pages(&public_activities(&conn));
        drop(conn);

        let tera = templates::init(&config)?;
        generate_activities_pages(&config, &build, &tera, &actors, &entries, &plan)?;
        generate_thread_pages(&config, &build, &tera, &actors, &plan)?;

        let thread_page = build.join(&plan.pages[0].path);
        assert!(thread_page.exists(), "thread page should be generated");
        let html = fs::read_to_string(&thread_page)?;
        let first = html.find("body of a").expect("root post rendered");
        let second = html.find("body of b").expect("reply rendered");
        assert!(first < second, "posts should render in reply order");
        // The thread page links back to the day page of its posts.
        assert!(
            html.contains("href=\"../2021/07/01.html\" title=\"View this post in its day\""),
            "thread page should link each post to its day page"
        );

        // The day page links the posts into the thread.
        let day_html = fs::read_to_string(build.join("2021/07/01.html"))?;
        let thread_href = format!(
            "href=\"../../{}\" title=\"View this reply thread\"",
            plan.pages[0].path.to_string_lossy()
        );
        assert!(
            day_html.contains(&thread_href),
            "day page should link to the thread page: {thread_href}"
        );
        Ok(())
    }

    #[test]
    fn generate_thread_pages_skips_chain_with_unresolved_posts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let build = dir.path().join("build");
        let data = dir.path().join("data");
        fs::create_dir_all(&data)?;
        let config = test_config(&data, &build);
        // Same chain, but no actor imported at all.
        {
            let conn = db::open_migrated_file(&config.database_path())?;
            let base: serde_json::Value = serde_json::from_str(ACTIVITY)?;
            for (id, parent) in [("a", None), ("b", Some("a"))] {
                let mut value = base.clone();
                value["id"] = serde_json::json!(format!("https://example.test/act/{id}/activity"));
                value["object"]["id"] = serde_json::json!(format!("https://example.test/act/{id}"));
                value["object"]["inReplyTo"] = match parent {
                    Some(parent) => serde_json::json!(format!("https://example.test/act/{parent}")),
                    None => serde_json::Value::Null,
                };
                Activities::new(&conn).import_activity(&value)?;
            }
        }

        let conn = db::open_migrated_file(&config.database_path())?;
        let actors = db::actors::Actors::new(&conn).get_actors_by_id()?;
        let plan = plan_thread_pages(&public_activities(&conn));
        drop(conn);

        let tera = templates::init(&config)?;
        generate_thread_pages(&config, &build, &tera, &actors, &plan)?;

        assert!(
            !build.join(&plan.pages[0].path).exists(),
            "thread page should not render without resolvable posts"
        );
        Ok(())
    }
}
