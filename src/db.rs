use anyhow::{Context, Result};
use lazy_static::lazy_static;
use rusqlite::Connection;
use rusqlite_migration::{Migrations, M};
use std::fs;
use std::path::Path;

pub mod activities;
pub mod actors;

use crate::config::AppConfig;

lazy_static! {
    // Forward-only: every entry is `M::up`, there are no `down` steps, and
    // rusqlite_migration tracks progress by count in `user_version`. An applied
    // migration therefore never re-runs, and a fresh install runs only the
    // current text. See "Database migrations" in docs/src/developers/README.md.
    // TODO: iterate through directory using rust_embed?
    static ref MIGRATIONS: Migrations<'static> = Migrations::new(vec![
        M::up(include_str!("./db/migrations/202306241304-init.sql")),
        M::up(include_str!(
            "./db/migrations/202306261338-object-type-and-indexes-up.sql"
        )),
        M::up(include_str!("./db/migrations/202306262036-actors-up.sql")),
        M::up(include_str!("./db/migrations/202307021314-ispublic-up.sql")),
        M::up(include_str!("./db/migrations/202307021325-index-ispublic-up.sql")),
        M::up(include_str!("./db/migrations/202307191416-ingest-mastodon-statuses-up.sql")),
        M::up(include_str!("./db/migrations/202404140958-id-from-mastodon-status.sql")),
        M::up(include_str!("./db/migrations/202404141112-drop-old-activities.sql")),
    ]);
}

pub fn conn(config: &AppConfig) -> Result<Connection> {
    let database_path = config.database_path();
    let database_parent_path = Path::new(&database_path)
        .parent()
        .context("database path has no parent directory")?;
    fs::create_dir_all(database_parent_path)?;

    let conn = Connection::open(&database_path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;

    rusqlite::vtab::array::load_module(&conn)?;

    trace!("database connection opened {:?}", database_path);
    Ok(conn)
}

pub fn upgrade(config: &AppConfig) -> Result<()> {
    let mut conn = Connection::open(config.database_path())?;
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(())
}

/// Bring the database up to the newest migration before a command uses it, but
/// only when the database already exists. A missing file is left alone so this
/// never creates an archive where `init` was not run. Returns the version pair
/// when a migration happened, `None` when the file is absent or already current.
pub fn upgrade_if_outdated(config: &AppConfig) -> Result<Option<(usize, usize)>> {
    let database_path = config.database_path();
    if !database_path.exists() {
        trace!(
            "skipping database upgrade, no database at {:?}",
            database_path
        );
        return Ok(None);
    }
    let mut conn = Connection::open(database_path)?;
    migrate_if_outdated(&mut conn)
}

fn migrate_if_outdated(conn: &mut Connection) -> Result<Option<(usize, usize)>> {
    let from: usize = MIGRATIONS.current_version(conn)?.into();
    // `to_latest` is a no-op when the database is current, so this doubles as
    // the check.
    MIGRATIONS.to_latest(conn)?;
    let to: usize = MIGRATIONS.current_version(conn)?.into();
    if to > from {
        info!("upgraded database from version {from} to {to}");
        Ok(Some((from, to)))
    } else {
        Ok(None)
    }
}

/// Open an isolated, fully-migrated in-memory database for tests. Mirrors
/// [`conn`] (rarray vtab + `foreign_keys`) but reads no config and skips the
/// WAL pragma, which does not apply to `:memory:` databases. Each call yields
/// a fresh connection, so tests stay hermetic and parallel-safe.
#[cfg(test)]
pub(crate) fn open_in_memory() -> Result<Connection> {
    prepare_test_conn(Connection::open_in_memory()?)
}

/// Open a fully-migrated file-backed database for tests. Needed when a test
/// hands the connection to something that takes ownership (e.g. `Importer`)
/// and still wants to query the result afterward via a second connection —
/// which an in-memory database cannot share.
#[cfg(test)]
pub(crate) fn open_migrated_file(path: &Path) -> Result<Connection> {
    prepare_test_conn(Connection::open(path)?)
}

#[cfg(test)]
fn prepare_test_conn(mut conn: Connection) -> Result<Connection> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    rusqlite::vtab::array::load_module(&conn)?;
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::activities::Activities;
    use rusqlite::config::DbConfig;
    use rusqlite::params;

    const ACTIVITY_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/activity-with-attachment.json");
    const LEGACY_STATUS: &str =
        include_str!("./resources/test/mastodon-status-with-attachment-legacy.json");
    /// Number of migrations that predate the 2024-04-14 rebuild of `activities`,
    /// which is the point a legacy Mastodon status has to survive.
    const MIGRATIONS_BEFORE_REBUILD: usize = 6;

    #[test]
    fn migrations_validate() -> Result<()> {
        MIGRATIONS.validate()?;
        Ok(())
    }

    /// The migration SQL must not depend on SQLite's legacy double-quoted
    /// string fallback. Turning DQS off makes any remaining double-quoted
    /// literal fail as an unknown identifier.
    #[test]
    fn migrations_apply_with_dqs_disabled() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
        rusqlite::vtab::array::load_module(&conn)?;

        MIGRATIONS.to_latest(&mut conn)?;

        conn.execute(
            "INSERT INTO activities (json) VALUES (?1)",
            params![ACTIVITY_WITH_ATTACHMENT],
        )?;
        let (id, is_public, day): (String, i64, String) = conn.query_row(
            "SELECT id, isPublic, publishedYearMonthDay FROM activities",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(
            id,
            "https://hackers.town/users/lmorchard/statuses/106502605909434719/activity"
        );
        assert_eq!(is_public, 1);
        assert_eq!(day, "2021/07/01");
        Ok(())
    }

    /// A database written before the 2024 rebuild stores Mastodon statuses with
    /// a `megalodon::entities::Status` schema. The rebuild has to keep those
    /// rows and give them an ActivityPub-shaped id.
    #[test]
    fn legacy_status_rows_survive_the_rebuild() -> Result<()> {
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        rusqlite::vtab::array::load_module(&conn)?;
        MIGRATIONS.to_version(&mut conn, MIGRATIONS_BEFORE_REBUILD)?;

        conn.execute(
            "INSERT INTO activities (schema, json) VALUES (?1, ?2)",
            params!["megalodon::entities::Status", LEGACY_STATUS],
        )?;
        conn.execute(
            "INSERT INTO activities (schema, json) VALUES (?1, ?2)",
            params![
                "fossilizer::activitystreams::Activity",
                ACTIVITY_WITH_ATTACHMENT
            ],
        )?;

        MIGRATIONS.to_latest(&mut conn)?;

        let legacy: serde_json::Value = serde_json::from_str(LEGACY_STATUS)?;
        let expected_legacy_id = format!("{}/activity", legacy["uri"].as_str().unwrap());
        let (id, schema, is_public): (String, String, i64) = conn.query_row(
            "SELECT id, schema, isPublic FROM activities WHERE json = ?1",
            params![LEGACY_STATUS],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(id, expected_legacy_id);
        assert_eq!(schema, "megalodon::entities::Status");
        assert_eq!(is_public, 1);

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM activities", [], |row| row.get(0))?;
        assert_eq!(count, 2);
        Ok(())
    }

    #[test]
    fn upgrade_if_outdated_migrates_a_waiting_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut conn = Connection::open(dir.path().join("data.sqlite3"))?;
        MIGRATIONS.to_version(&mut conn, 3)?;
        let seeded: usize = MIGRATIONS.current_version(&conn)?.into();
        assert_eq!(seeded, 3);
        drop(conn);

        let config = AppConfig {
            data_path: dir.path().to_path_buf(),
            ..AppConfig::default()
        };
        let result = upgrade_if_outdated(&config)?;
        let Some((from, to)) = result else {
            panic!("expected an upgrade to run");
        };
        assert_eq!(from, 3);
        assert!(to > from);

        let conn = Connection::open(config.database_path())?;
        let after: usize = MIGRATIONS.current_version(&conn)?.into();
        assert_eq!(after, to);
        // A second call is a no-op, so running it on every command is cheap.
        assert_eq!(upgrade_if_outdated(&config)?, None);
        Ok(())
    }

    #[test]
    fn upgrade_if_outdated_leaves_a_missing_database_alone() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = AppConfig {
            data_path: dir.path().join("absent"),
            ..AppConfig::default()
        };
        assert_eq!(upgrade_if_outdated(&config)?, None);
        // Running before `init` must not create an archive directory or file.
        assert!(!config.database_path().exists());
        assert!(!config.data_path.exists());
        Ok(())
    }

    #[test]
    fn in_memory_helper_runs_migrations_and_derives_columns() -> Result<()> {
        let conn = open_in_memory()?;
        let activities = Activities::new(&conn);
        let value: serde_json::Value = serde_json::from_str(ACTIVITY_WITH_ATTACHMENT)?;
        activities.import_activity(&value)?;
        // The generated columns compute isPublic + publishedYearMonthDay from the
        // stored JSON, so a public activity dated 2021-07-01 lands on that day.
        let days = activities.get_published_days()?;
        assert_eq!(days, vec![("2021/07/01".to_string(), 1)]);
        Ok(())
    }
}
