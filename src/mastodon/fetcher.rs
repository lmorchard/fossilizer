use anyhow::{anyhow, Result};
use megalodon;
use megalodon::entities::Status;
use megalodon::megalodon::GetAccountStatusesInputOptions;
use rusqlite::Connection;

use std::default::Default;

use std::path::PathBuf;
use std::time::Duration;
use url::Url;

use crate::mastodon::instance::InstanceConfig;
use crate::{
    activitystreams::{Activity, Actor, Attachments, CONTENT_TYPE},
    db, downloader,
};

/// A request that can hang forever stalls the unattended backup loop (#61).
const API_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const API_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Convert API statuses to activities, skipping records whose status URI is
/// not a URL instead of panicking on the whole page (#52).
fn statuses_to_activities(statuses: &[Status]) -> Vec<(Status, Activity)> {
    let mut pairs = Vec::new();
    for status in statuses {
        match Activity::try_from(status.clone()) {
            Ok(activity) => pairs.push((status.clone(), activity)),
            Err(err) => warn!("Skipping status {:?}: {err}", status.url),
        }
    }
    pairs
}

/// Fetch an actor document for an account that is not in the database yet
/// (#35). A fetch against a new instance has no imported export behind it, so
/// the first status would otherwise panic on a missing actor row.
async fn fetch_actor(actor_url: &str) -> Result<Actor> {
    let client = reqwest::ClientBuilder::new()
        .timeout(API_REQUEST_TIMEOUT)
        .connect_timeout(API_CONNECT_TIMEOUT)
        .build()?;
    let raw: serde_json::Value = client
        .get(actor_url)
        .header(reqwest::header::ACCEPT, CONTENT_TYPE)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(serde_json::from_value(raw)?)
}
pub struct Fetcher {
    conn: Connection,
    instance: String,
    instance_config: InstanceConfig,
    media_path: PathBuf,
    page: u32,
    max: u32,
    incremental: bool,
}

impl Fetcher {
    pub fn new(
        conn: Connection,
        instance: String,
        instance_config: InstanceConfig,
        media_path: PathBuf,
        page: u32,
        max: u32,
        incremental: bool,
    ) -> Self {
        Self {
            conn,
            instance,
            instance_config,
            media_path,
            page,
            max,
            incremental,
        }
    }

    pub async fn fetch(&mut self) -> Result<()> {
        let max = self.max;
        let page = self.page;
        let incremental: bool = self.incremental;
        let media_path = self.media_path.clone();
        let instance = self.instance.clone();

        let media_downloader = downloader::Downloader::default();
        let media_download_manager = media_downloader.run();

        let access_token = self.instance_config.access_token.clone().ok_or_else(|| {
            anyhow!("no Mastodon access token: run `fossilizer mastodon link` first")
        })?;

        let client = megalodon::generator(
            megalodon::SNS::Mastodon,
            format!("https://{instance}"),
            Some(access_token),
            None,
        )?;

        let account =
            tokio::time::timeout(API_REQUEST_TIMEOUT, client.verify_account_credentials())
                .await
                .map_err(|_| anyhow!("verifying account credentials timed out"))??
                .json();
        trace!("Fetched account {:?}", account);
        info!("Fetching statuses for account {}", account.url);
        // todo: update actor from mastodon data

        let conn = &self.conn;
        let db_activities = db::activities::Activities::new(conn);
        let db_actors = db::actors::Actors::new(conn);
        let mut actors = db_actors.get_actors_by_id()?;

        let mut keep_fetching = true;
        let mut fetched_count = 0;
        let mut current_fetch_options = GetAccountStatusesInputOptions {
            limit: Some(page),
            ..Default::default()
        };

        // todo: should this loop be async to cooperate with the media downloader better? or is it fine as is?
        while keep_fetching && fetched_count < max {
            let statuses_resp = tokio::time::timeout(
                API_REQUEST_TIMEOUT,
                client
                    .get_account_statuses(String::from(&account.id), Some(&current_fetch_options)),
            )
            .await
            .map_err(|_| anyhow!("fetching statuses from {instance} timed out"))??;

            let statuses_and_activities = statuses_to_activities(&statuses_resp.json());

            if statuses_and_activities.is_empty() {
                info!("Reached the end of available activities");
                break;
            }

            if incremental {
                let activity_ids: Vec<String> = statuses_and_activities
                    .iter()
                    .map(|item| item.1.id.clone())
                    .collect();
                let existing_activities_count =
                    db_activities.count_activities_by_ids(&activity_ids)?;
                if existing_activities_count > 0 {
                    keep_fetching = false;
                }
            }

            for (status, activity) in statuses_and_activities {
                trace!("Importing status {:?}", status.url);
                db_activities.import(&status)?;
                fetched_count += 1;
                current_fetch_options.max_id = Some(status.id);

                // If this is a note, import any attachments
                if let Some(object) = activity.object.object() {
                    let actor_id = activity
                        .actor
                        .id()
                        .cloned()
                        .ok_or_else(|| anyhow!("activity {} has no actor id", activity.id))?;
                    if !actors.contains_key(&actor_id) {
                        let actor = fetch_actor(&actor_id).await?;
                        db_actors.import_actor(&actor)?;
                        actors.insert(actor_id.clone(), actor);
                    }
                    let actor = actors
                        .get(&actor_id)
                        .ok_or_else(|| anyhow!("actor {actor_id} missing after import"))?;

                    trace!("Importing {} attachments", &object.attachments().len());
                    for &attachment in &object.attachments() {
                        media_downloader.queue(downloader::DownloadTask {
                            url: Url::parse(attachment.url.as_str())?,
                            destination: attachment.local_media_path(&media_path, actor)?,
                        })?;
                    }
                }
            }

            info!("Fetched {fetched_count} (of {max} max)...");
            if !keep_fetching {
                info!("Stopping incremental fetch after catching up to imported activities");
            }
        }

        // Signal that we're done enqueueing and wait for any remaining downloads to finish
        media_downloader.close()?;
        media_download_manager.await??;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_log::test;

    const JSON_REMOTE_ACTOR: &str = include_str!("../resources/test/actor-remote.json");

    /// #35: a fetch against a new instance has no imported actor, so the
    /// status loop fetches the actor document before using it for media paths.
    #[test(tokio::test)]
    async fn test_fetch_actor_parses_actor_document() -> Result<()> {
        let mut server = mockito::Server::new();
        let mock = server
            .mock("GET", "/users/alice")
            .with_status(200)
            .with_header("content-type", CONTENT_TYPE)
            .with_body(JSON_REMOTE_ACTOR)
            .create();

        let actor = fetch_actor(&format!("{}/users/alice", server.url())).await?;

        mock.assert();
        assert_ne!(actor.id, "");
        Ok(())
    }

    /// #35: a failed actor fetch is an error the fetch command reports, not a
    /// panic on a missing row.
    #[test(tokio::test)]
    async fn test_fetch_actor_reports_http_error() {
        let mut server = mockito::Server::new();
        server
            .mock("GET", "/users/missing")
            .with_status(404)
            .create();

        let err = fetch_actor(&format!("{}/users/missing", server.url()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
    }
}
