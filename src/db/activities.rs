use crate::activitystreams::{Activity, OrderedItems};
use anyhow::anyhow;
use anyhow::Result;
use megalodon::entities::Status;
use rusqlite::types::Value;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::string::ToString;
use std::{rc::Rc, str::FromStr};

// todo: make this configurable?
const IMPORT_TRANSACTION_PAGE_SIZE: usize = 500;

const ACTIVITYSCHEMA_ACTIVITY: &str = "fossilizer::activitystreams::Activity";
const ACTIVITYSCHEMA_STATUS: &str = "megalodon::entities::Status";

#[derive(Default, Debug, Clone, PartialEq)]
pub enum ActivitySchema {
    #[default]
    Activity,
    Status,
    Unknown(String),
}
impl FromStr for ActivitySchema {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Ok(match s {
            ACTIVITYSCHEMA_ACTIVITY => ActivitySchema::Activity,
            ACTIVITYSCHEMA_STATUS => ActivitySchema::Status,
            _ => ActivitySchema::Unknown(s.to_string()),
        })
    }
}
impl std::fmt::Display for ActivitySchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActivitySchema::Activity => write!(f, "{ACTIVITYSCHEMA_ACTIVITY}"),
            ActivitySchema::Status => write!(f, "{ACTIVITYSCHEMA_STATUS}"),
            ActivitySchema::Unknown(s) => write!(f, "{s}"),
        }
    }
}
pub trait WhichActivitySchema {
    fn which_activity_schema(&self) -> ActivitySchema;
}
impl WhichActivitySchema for megalodon::entities::Status {
    fn which_activity_schema(&self) -> ActivitySchema {
        ActivitySchema::Status
    }
}
impl WhichActivitySchema for crate::activitystreams::Activity {
    fn which_activity_schema(&self) -> ActivitySchema {
        ActivitySchema::Activity
    }
}

pub struct Activities<'a> {
    conn: &'a Connection,
}

impl<'a> Activities<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn import<T: Serialize + WhichActivitySchema>(&self, item: &T) -> Result<()> {
        let schema = item.which_activity_schema().to_string();
        let json_text = serde_json::to_string_pretty(&item)?;
        // Upsert rather than INSERT OR REPLACE: a replace deletes the row and
        // inserts a new one, which rewrites created_at on every re-import.
        let mut stmt = self.conn.prepare_cached(
            r"
                INSERT INTO activities
                (schema, json)
                VALUES
                (?1, ?2)
                ON CONFLICT DO UPDATE SET json = excluded.json, schema = excluded.schema
            ",
        )?;
        stmt.execute(params![schema, json_text])?;

        Ok(())
    }

    // Import items in page-sized transactions.
    //
    // Each page uses an RAII transaction, so an early `?` return rolls the
    // current page back instead of leaving a transaction open on the shared
    // connection (#53). Earlier pages stay committed, as before.
    fn import_in_batches(
        &self,
        total: usize,
        mut insert: impl FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        let mut tx = self.conn.unchecked_transaction()?;

        for index in 0..total {
            if index > 0 && (index % IMPORT_TRANSACTION_PAGE_SIZE) == 0 {
                info!("Imported {:?} items", index);
                tx.commit()?;
                tx = self.conn.unchecked_transaction()?;
            }
            trace!("Inserting {:?}", index);
            insert(index)?;
        }

        tx.commit()?;

        Ok(())
    }

    pub fn import_activity<T: Serialize>(&self, activity: T) -> Result<()> {
        let json_text = serde_json::to_string_pretty(&activity)?;
        let mut stmt = self.conn.prepare_cached(
            "INSERT INTO activities (json) VALUES (?1) ON CONFLICT DO UPDATE SET json = excluded.json",
        )?;
        stmt.execute(params![json_text])?;

        Ok(())
    }

    pub fn import_collection<T: Serialize>(&self, collection: &impl OrderedItems<T>) -> Result<()> {
        let items = collection.ordered_items();
        self.import_in_batches(items.len(), |index| self.import_activity(&items[index]))
    }

    pub fn get_published_years(&self) -> SingleColumnResult {
        query_single_column(
            self.conn,
            r"
                SELECT publishedYear
                FROM activities
                WHERE isPublic = 1
                GROUP BY publishedYear
            ",
            [],
        )
    }

    pub fn get_published_months_for_year(&self, year: &String) -> SingleColumnResult {
        query_single_column(
            self.conn,
            r"
                SELECT publishedYearMonth
                FROM activities
                WHERE publishedYear = ? AND isPublic = 1
                GROUP BY publishedYearMonth
            ",
            [year],
        )
    }

    pub fn get_published_days_for_month(&self, month: &String) -> SingleColumnResult {
        query_single_column(
            self.conn,
            r"
                SELECT publishedYearMonthDay
                FROM activities
                WHERE publishedYearMonth = ?1 AND isPublic = 1
                GROUP BY publishedYearMonthDay
            ",
            [month],
        )
    }

    pub fn get_published_months(&self) -> SingleColumnResult {
        query_single_column(
            self.conn,
            r"
                SELECT publishedYearMonth
                FROM activities
                WHERE isPublic = 1
                GROUP BY publishedYearMonth
                ORDER BY publishedYearMonth
            ",
            [],
        )
    }

    pub fn get_published_days(&self) -> Result<Vec<(String, usize)>, rusqlite::Error> {
        let conn = self.conn;
        let mut stmt = conn.prepare_cached(
            r"
                SELECT publishedYearMonthDay, count(id)
                FROM activities
                WHERE isPublic = 1
                GROUP BY publishedYearMonthDay
                ORDER BY publishedYearMonthDay
            ",
        )?;
        let res = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(String, usize)>, _>>()?;

        Ok(res)
    }

    pub fn get_activities_for_day(&self, day: &String) -> Result<Vec<Activity>> {
        query_activities(
            self.conn,
            r"
                SELECT json, schema
                FROM activities
                WHERE publishedYearMonthDay = ?1 AND isPublic = 1
                ORDER BY published ASC
            ",
            [day],
        )
    }

    /// All public activities, oldest first. Used by site-wide analyses such as
    /// reply-thread planning that need every post at once.
    pub fn get_public_activities(&self) -> Result<Vec<Activity>> {
        query_activities(
            self.conn,
            r"
                SELECT json, schema
                FROM activities
                WHERE isPublic = 1
                ORDER BY published ASC
            ",
            [],
        )
    }

    pub fn get_activities_by_ids(&self, ids: &[String]) -> Result<Vec<Activity>> {
        query_activities(
            self.conn,
            r"
                SELECT json, schema
                FROM activities
                WHERE id IN rarray(?1)
                ORDER BY published ASC
            ",
            [ids_to_rarray_param(ids)],
        )
    }

    pub fn count_activities_by_ids(&self, ids: &[String]) -> Result<i64> {
        query_count(
            self.conn,
            r"
                SELECT COUNT(id)
                FROM activities
                WHERE id IN rarray(?1)
            ",
            [ids_to_rarray_param(ids)],
        )
    }
}

// todo: move these query utilities into a separate module?

type SingleColumnResult = Result<Vec<String>, rusqlite::Error>;

fn ids_to_rarray_param(ids: &[String]) -> Rc<Vec<rusqlite::types::Value>> {
    Rc::new(ids.iter().cloned().map(Value::from).collect::<Vec<Value>>())
}

fn query_single_column<P>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<String>, rusqlite::Error>
where
    P: rusqlite::Params,
{
    let mut stmt = conn.prepare_cached(sql)?;
    let result = stmt.query_map(params, |r| r.get(0))?.collect();
    result
}

fn query_count<P>(conn: &Connection, sql: &str, params: P) -> Result<i64>
where
    P: rusqlite::Params,
{
    let mut stmt = conn.prepare_cached(sql)?;
    // todo: wow, this is ugly. find a more elegant way to extract count from rows?
    let count = stmt
        .query(params)?
        .next()?
        .ok_or(anyhow!("no count returned"))?
        .get(0)?;
    Ok(count)
}

fn query_activities<P>(conn: &Connection, sql: &str, params: P) -> Result<Vec<Activity>>
where
    P: rusqlite::Params,
{
    let mut stmt = conn.prepare_cached(sql)?;
    let result: Vec<Activity> = stmt
        .query_and_then(params, |r| -> Result<Option<Activity>> {
            let json_data: String = r.get(0)?;
            let schema_str: String = r.get(1)?;
            match schema_str.parse::<ActivitySchema>()? {
                ActivitySchema::Activity => match serde_json::from_str::<Activity>(&json_data) {
                    Ok(activity) => Ok(Some(activity)),
                    Err(e) => {
                        warn!("Failed to deserialize Activity: {}. Skipping.", e);
                        Ok(None)
                    }
                },
                ActivitySchema::Status => {
                    // Try to upgrade old Status JSON format to work with new megalodon version
                    match upgrade_status_json(&json_data) {
                        Ok(upgraded_json) => match serde_json::from_str::<Status>(&upgraded_json) {
                            Ok(status) => match Activity::try_from(status) {
                                Ok(activity) => Ok(Some(activity)),
                                Err(e) => {
                                    warn!("Failed to convert Status to Activity: {}. Skipping.", e);
                                    Ok(None)
                                }
                            },
                            Err(e) => {
                                warn!("Failed to deserialize upgraded Status: {}.", e);
                                // Extract column number from error message if present
                                let error_msg = format!("{e}");
                                if let Some(col_str) = error_msg.split("column ").nth(1) {
                                    if let Some(col) = col_str
                                        .split_whitespace()
                                        .next()
                                        .and_then(|s| s.parse::<usize>().ok())
                                    {
                                        let start = col.saturating_sub(200);
                                        let end = (col + 200).min(upgraded_json.len());
                                        debug!(
                                            "JSON around error at column {}: ...{}...",
                                            col,
                                            &upgraded_json[start..end]
                                        );
                                    }
                                }
                                Ok(None)
                            }
                        },
                        Err(e) => {
                            warn!("Failed to upgrade Status JSON: {}. Skipping.", e);
                            Ok(None)
                        }
                    }
                }
                ActivitySchema::Unknown(name) => Err(anyhow!("unknown schema {name:?}")),
            }
        })?
        .filter_map(|r| r.ok().flatten())
        .collect();
    Ok(result)
}

/// Upgrades old Status JSON format to be compatible with newer megalodon versions
fn upgrade_status_json(json_str: &str) -> Result<String> {
    let mut value: serde_json::Value = serde_json::from_str(json_str)?;

    // Ensure we have an object to work with
    if let Some(obj) = value.as_object_mut() {
        // Handle quote field - old format used boolean, new format uses enum (null or object)
        if let Some(quote_val) = obj.get("quote") {
            if quote_val.is_boolean() {
                // Replace boolean false with null
                obj.insert("quote".to_string(), serde_json::Value::Null);
            }
        } else {
            // Add quote field if missing
            obj.insert("quote".to_string(), serde_json::Value::Null);
        }

        // Add quote_id field if missing
        if !obj.contains_key("quote_id") {
            obj.insert("quote_id".to_string(), serde_json::Value::Null);
        }

        // Add quote_approval field if missing (must be an object, not null)
        if !obj.contains_key("quote_approval") {
            obj.insert(
                "quote_approval".to_string(),
                serde_json::json!({
                    "automatic": [],
                    "manual": [],
                    "current_user": "denied"
                }),
            );
        }

        // Recursively handle reblog field if it exists
        if let Some(reblog) = obj.get_mut("reblog") {
            if let Some(reblog_obj) = reblog.as_object_mut() {
                // Fix quote field in reblogged status too
                if let Some(quote_val) = reblog_obj.get("quote") {
                    if quote_val.is_boolean() {
                        reblog_obj.insert("quote".to_string(), serde_json::Value::Null);
                    }
                } else {
                    reblog_obj.insert("quote".to_string(), serde_json::Value::Null);
                }

                if !reblog_obj.contains_key("quote_id") {
                    reblog_obj.insert("quote_id".to_string(), serde_json::Value::Null);
                }

                if !reblog_obj.contains_key("quote_approval") {
                    reblog_obj.insert(
                        "quote_approval".to_string(),
                        serde_json::json!({
                            "automatic": [],
                            "manual": [],
                            "current_user": "denied"
                        }),
                    );
                }
            }
        }
    }

    Ok(serde_json::to_string(&value)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;
    use test_log::test;

    #[test]
    fn test_activityschema_serde() -> Result<()> {
        let cases = vec![
            (ActivitySchema::Activity, ACTIVITYSCHEMA_ACTIVITY),
            (ActivitySchema::Status, ACTIVITYSCHEMA_STATUS),
            (
                ActivitySchema::Unknown(String::from("lolbutts")),
                "lolbutts",
            ),
        ];
        for (expected_schema, expected_str) in cases {
            assert_eq!(expected_schema.to_string(), expected_str);
            let result_schema: ActivitySchema = expected_str.parse()?;
            assert_eq!(result_schema, expected_schema);
        }
        Ok(())
    }

    #[test]
    fn test_import_in_batches_rolls_back_aborted_page() -> Result<()> {
        // A failing insert must not leave a transaction open on the shared
        // connection (#53); the aborted page rolls back and the next page or
        // caller can start a transaction.
        let conn = open_in_memory()?;
        let activities = Activities::new(&conn);
        let value = serde_json::json!({ "id": "test-activity" });

        let result = activities.import_in_batches(3, |index| {
            activities.import_activity(value.clone())?;
            if index == 1 {
                anyhow::bail!("boom");
            }
            Ok(())
        });
        assert!(result.is_err());

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM activities", [], |row| row.get(0))?;
        assert_eq!(count, 0);

        let tx = conn.unchecked_transaction()?;
        tx.commit()?;

        Ok(())
    }

    /// Re-importing the same activity updates its JSON without touching
    /// `created_at`, so a row keeps the time it was first seen.
    #[test]
    fn test_reimport_activity_keeps_created_at() -> Result<()> {
        let conn = open_in_memory()?;
        let activities = Activities::new(&conn);
        let value: serde_json::Value = serde_json::from_str(include_str!(
            "../resources/test/activity-with-attachment.json"
        ))?;

        activities.import_activity(&value)?;
        conn.execute(
            "UPDATE activities SET created_at = '2020-01-01 00:00:00'",
            [],
        )?;

        let mut edited = value.clone();
        edited["object"]["content"] = serde_json::json!("edited");
        activities.import_activity(&edited)?;

        let (count, created_at, content, same_id): (i64, String, String, i64) = conn.query_row(
            "SELECT COUNT(*), MAX(created_at), MAX(json_extract(json, '$.object.content')),
                    MAX(id = ?1)
             FROM activities",
            params![value["id"].as_str().unwrap()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        assert_eq!(count, 1);
        assert_eq!(created_at, "2020-01-01 00:00:00");
        assert_eq!(content, "edited");
        assert_eq!(same_id, 1);
        Ok(())
    }

    /// The schema-carrying import path upserts too, so importing a status that
    /// already exists keeps its original `created_at`.
    #[test]
    fn test_reimport_with_schema_keeps_created_at() -> Result<()> {
        let conn = open_in_memory()?;
        let activities = Activities::new(&conn);
        let upgraded = upgrade_status_json(include_str!(
            "../resources/test/mastodon-status-with-attachment-legacy.json"
        ))?;
        let status: megalodon::entities::Status = serde_json::from_str(&upgraded)?;

        activities.import(&status)?;
        conn.execute(
            "UPDATE activities SET created_at = '2020-02-02 00:00:00'",
            [],
        )?;
        activities.import(&status)?;

        let (count, created_at, schema): (i64, String, String) = conn.query_row(
            "SELECT COUNT(*), MAX(created_at), MAX(schema) FROM activities",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(count, 1);
        assert_eq!(created_at, "2020-02-02 00:00:00");
        assert_eq!(schema, "megalodon::entities::Status");
        Ok(())
    }

    #[test]
    fn test_upgrade_status_json_legacy_format() -> Result<()> {
        // Test that old Status JSON with quote:false gets upgraded correctly
        const LEGACY_JSON: &str =
            include_str!("../resources/test/mastodon-status-with-attachment-legacy.json");

        // First verify the legacy JSON has the old format
        let legacy_value: serde_json::Value = serde_json::from_str(LEGACY_JSON)?;
        assert_eq!(legacy_value["quote"], false);
        assert!(!legacy_value.as_object().unwrap().contains_key("quote_id"));
        assert!(!legacy_value
            .as_object()
            .unwrap()
            .contains_key("quote_approval"));

        // Upgrade the JSON
        let upgraded_json = upgrade_status_json(LEGACY_JSON)?;
        let upgraded_value: serde_json::Value = serde_json::from_str(&upgraded_json)?;

        // Verify the upgraded JSON has the new format
        assert!(upgraded_value["quote"].is_null());
        assert!(upgraded_value["quote_id"].is_null());
        assert!(upgraded_value["quote_approval"].is_object());
        assert_eq!(
            upgraded_value["quote_approval"]["automatic"],
            serde_json::json!([])
        );
        assert_eq!(
            upgraded_value["quote_approval"]["manual"],
            serde_json::json!([])
        );
        assert_eq!(upgraded_value["quote_approval"]["current_user"], "denied");

        // Verify it can now be deserialized as a Status
        let _status: megalodon::entities::Status = serde_json::from_str(&upgraded_json)?;

        Ok(())
    }

    #[test]
    fn test_upgrade_status_json_modern_format() -> Result<()> {
        // Test that modern Status JSON passes through unchanged
        const MODERN_JSON: &str =
            include_str!("../resources/test/mastodon-status-with-attachment.json");

        // Verify the modern JSON already has the new format
        let modern_value: serde_json::Value = serde_json::from_str(MODERN_JSON)?;
        assert!(modern_value["quote"].is_null());
        assert!(modern_value.as_object().unwrap().contains_key("quote_id"));
        assert!(modern_value
            .as_object()
            .unwrap()
            .contains_key("quote_approval"));

        // Upgrade should not change anything
        let upgraded_json = upgrade_status_json(MODERN_JSON)?;
        let upgraded_value: serde_json::Value = serde_json::from_str(&upgraded_json)?;

        // Should still be the same
        assert!(upgraded_value["quote"].is_null());
        assert!(upgraded_value["quote_approval"].is_object());

        // Verify it can be deserialized as a Status
        let _status: megalodon::entities::Status = serde_json::from_str(&upgraded_json)?;

        Ok(())
    }
}
