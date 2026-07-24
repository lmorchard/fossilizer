use anyhow::{Context, Result};
use lazy_static::lazy_static;
use rusqlite::Connection;
use rusqlite_migration::{Migrations, M};
use std::fs;
use std::path::Path;

pub mod activities;
pub mod actors;

use crate::config;

lazy_static! {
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

pub fn conn() -> Result<Connection> {
    let config = config::config()?;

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

pub fn upgrade() -> Result<()> {
    let config = config::config()?;

    let mut conn = Connection::open(config.database_path())?;
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(())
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

    const ACTIVITY_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/activity-with-attachment.json");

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
