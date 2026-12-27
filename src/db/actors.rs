use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::activitystreams;

pub struct Actors<'a> {
    conn: &'a Connection,
}

impl<'a> Actors<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn import_actor<T: Serialize>(&self, actor: T) -> Result<()> {
        // todo: throw an error if id is null?
        let json_text = serde_json::to_string_pretty(&actor)?;
        // Upsert rather than INSERT OR REPLACE: a replace deletes the row and
        // inserts a new one, which rewrites created_at on every re-import.
        self.conn.execute(
            "INSERT INTO actors (json) VALUES (?1) ON CONFLICT DO UPDATE SET json = excluded.json",
            params![json_text],
        )?;
        Ok(())
    }

    pub fn get_actor<T: for<'de> Deserialize<'de>>(&self, id: &String) -> Result<T> {
        let conn = &self.conn;
        let mut stmt = conn.prepare("SELECT json FROM actors WHERE id = ?")?;
        let json_text: String = stmt.query_row([id], |row| row.get(0))?;
        let actor: T = serde_json::from_str(json_text.as_str())?;
        Ok(actor)
    }

    pub fn get_actors<T: for<'de> Deserialize<'de>>(&self) -> Result<Vec<T>> {
        let conn = &self.conn;
        // todo: fix actor import that results in null id? (i.e. failed request, error imported as "actor")
        let mut stmt = conn.prepare("SELECT json FROM actors WHERE id IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let json_text: String = r.get(0)?;
            // Skip (rather than abort on) actor rows that fail to deserialize,
            // mirroring the resilience of query_activities.
            match serde_json::from_str(json_text.as_str()) {
                Ok(actor) => out.push(actor),
                Err(err) => warn!("skipping un-parseable actor row: {err}"),
            }
        }
        Ok(out)
    }

    pub fn get_actors_by_id(&self) -> Result<HashMap<String, activitystreams::Actor>> {
        Ok(self
            .get_actors::<activitystreams::Actor>()?
            .into_iter()
            .map(|actor| (actor.id.clone(), actor))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;

    /// Re-importing an actor updates its JSON without touching `created_at`.
    #[test]
    fn test_reimport_actor_keeps_created_at() -> Result<()> {
        let conn = open_in_memory()?;
        let actors = Actors::new(&conn);
        let value: serde_json::Value =
            serde_json::from_str(include_str!("../resources/test/actor-remote.json"))?;

        actors.import_actor(&value)?;
        conn.execute("UPDATE actors SET created_at = '2020-03-03 00:00:00'", [])?;

        let mut edited = value.clone();
        edited["summary"] = serde_json::json!("edited");
        actors.import_actor(&edited)?;

        let (count, created_at, summary): (i64, String, String) = conn.query_row(
            "SELECT COUNT(*), MAX(created_at), MAX(json_extract(json, '$.summary')) FROM actors",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(count, 1);
        assert_eq!(created_at, "2020-03-03 00:00:00");
        assert_eq!(summary, "edited");
        Ok(())
    }
}
