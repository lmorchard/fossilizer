use anyhow::{anyhow, Result};
use megalodon;
use megalodon::entities::attachment::AttachmentType;
use serde::{Deserialize, Serialize};
use std::convert::{From, TryFrom};
use std::path::PathBuf;
use url::Url;

pub static PUBLIC_ID: &str = "https://www.w3.org/ns/activitystreams#Public";
pub static CONTENT_TYPE: &str = "application/activity+json";

/// Sanitize remote-authored HTML before the templates render it verbatim.
///
/// Mastodon cleans its own HTML, but boosts and quotes come from any server on
/// the fediverse. Ammonia keeps a known-good element and attribute allowlist and
/// drops scripts, event handlers, and unsafe URL schemes, so the `| safe`
/// filter in the themes is backed by markup we have inspected (#50).
pub fn sanitize_remote_html(html: &str) -> String {
    ammonia::Builder::default()
        .add_generic_attributes(["class"])
        .link_rel(Some("noopener noreferrer"))
        .clean(html)
        .to_string()
}

/// True when a status author is on another server.
///
/// Local accounts carry a bare username in `acct`; remote accounts carry
/// `user@domain`. Only remote documents need sanitizing: an archived account's
/// own posts are trusted and keep their original markup.
fn is_remote_account(acct: &str) -> bool {
    acct.contains('@')
}

pub trait OrderedItems<TItem: Serialize> {
    fn ordered_items(&self) -> &Vec<TItem>;
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(rename = "type")]
    pub type_field: String,
    pub media_type: String,
    pub url: String,
    pub blurhash: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub name: Option<String>,
    pub summary: Option<String>,
}

impl Attachment {
    pub fn local_media_path(&self, dest_path: &PathBuf, actor: &Actor) -> Result<PathBuf> {
        let id_hash = &actor.id_hash();
        let attachment_url = Url::parse(&actor.id)?.join(&self.url)?;
        let attachment_path = attachment_url.path();

        // Instances prefix media paths differently: /system/media_attachments,
        // a host-derived folder such as /mastohackerstown/media_attachments, or
        // a bare media_attachments/... (#36). Keep only the part from a known
        // media root so downloads and rendered URLs agree.
        let components: Vec<&str> = attachment_path
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        let start = components
            .iter()
            .position(|part| {
                *part == "system" || *part == "media_attachments" || *part == "custom_emojis"
            })
            .ok_or_else(|| anyhow!("no media path in attachment url {:?}", self.url))?;
        let relative_path: PathBuf = components[start..].iter().collect();

        Ok(PathBuf::new()
            .join(dest_path)
            .join(id_hash)
            .join(relative_path))
    }
}

/// Derive a media type from the Mastodon attachment type plus the file
/// extension. The API does not send a mime type, and the templates need one to
/// decide between image, video, and audio rendering (#58).
fn guess_media_type(kind: &AttachmentType, url: &str) -> String {
    let extension = url
        .split(['?', '#'])
        .next()
        .and_then(|path| path.rsplit_once('.'))
        .map_or_default(|(_, extension)| extension.to_ascii_lowercase());

    let by_extension = match extension.as_str() {
        "mp3" => Some("audio/mpeg"),
        "oga" | "ogg" => Some("audio/ogg"),
        "wav" => Some("audio/wav"),
        "m4a" | "mp4" if kind == &AttachmentType::Audio => Some("audio/mp4"),
        "flac" => Some("audio/flac"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        _ => None,
    };
    if let Some(media_type) = by_extension {
        return media_type.to_string();
    }

    match kind {
        AttachmentType::Audio => "audio/mpeg",
        AttachmentType::Image => "image/jpeg",
        AttachmentType::Video | AttachmentType::Gifv => "video/mp4",
        AttachmentType::Unknown => "application/octet-stream",
    }
    .to_string()
}

impl From<megalodon::entities::Attachment> for Attachment {
    fn from(attachment: megalodon::entities::Attachment) -> Self {
        // todo: make this access less awkward? 😅
        let meta_original = attachment.meta.and_then(|meta| meta.original);
        let meta_original = meta_original.as_ref();
        let width = meta_original.and_then(|original| original.width);
        let height = meta_original.and_then(|original| original.height);

        let media_type = guess_media_type(&attachment.r#type, &attachment.url);

        Self {
            // todo use Image based on attachment.type?
            type_field: "Document".to_string(),
            url: attachment.url,
            summary: attachment.description,
            blurhash: attachment.blurhash,
            media_type,
            width,
            height,
            ..Default::default()
        }
    }
}

pub trait Attachments {
    fn attachments(&self) -> Vec<&Attachment>;
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outbox<TItem: Serialize> {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub total_items: u64,
    pub ordered_items: Vec<TItem>,
}
impl<TItem: Serialize> OrderedItems<TItem> for Outbox<TItem> {
    fn ordered_items(&self) -> &Vec<TItem> {
        &self.ordered_items
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderedCollection {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub total_items: u64,
    pub first: String,
    pub last: String,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderedCollectionPage<TItem: Serialize> {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub next: Option<String>,
    pub prev: Option<String>,
    pub ordered_items: Vec<TItem>,
}

impl<TItem: Serialize> OrderedItems<TItem> for OrderedCollectionPage<TItem> {
    fn ordered_items(&self) -> &Vec<TItem> {
        &self.ordered_items
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub following: String,
    pub followers: String,
    pub inbox: String,
    pub outbox: String,
    pub likes: Option<String>,
    pub bookmarks: Option<String>,
    pub preferred_username: String,
    pub name: String,
    pub summary: Option<String>,
    pub url: String,
    pub published: chrono::DateTime<chrono::offset::Utc>,
    pub icon: Option<Attachment>,
    pub image: Option<Attachment>,
    pub public_key: Option<PublicKey>,
}

impl Actor {
    pub fn id_hash(&self) -> String {
        sha256::digest(self.id.as_str())
    }
}

impl Attachments for Actor {
    fn attachments(&self) -> Vec<&Attachment> {
        let mut attachments = Vec::new();
        if let Some(icon) = &self.icon {
            attachments.push(icon);
        }
        if let Some(image) = &self.image {
            attachments.push(image);
        }
        attachments
    }
}

impl TryFrom<serde_json::Value> for Actor {
    type Error = serde_json::Error;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        serde_json::from_value(value)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicKey {}

#[allow(clippy::large_enum_variant)]
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IdOrObject<T> {
    #[default]
    None,
    Id(String),
    Object(T),
}
impl<T> IdOrObject<T> {
    pub fn is_none(&self) -> bool {
        matches!(self, IdOrObject::None)
    }
    pub fn is_id(&self) -> bool {
        matches!(self, IdOrObject::Id(_))
    }
    pub fn is_object(&self) -> bool {
        matches!(self, IdOrObject::Object(_))
    }
    pub fn id(&self) -> Option<&String> {
        match &self {
            IdOrObject::Id(v) => Some(v),
            _ => None,
        }
    }
    pub fn object(&self) -> Option<&T> {
        match &self {
            IdOrObject::Object(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub published: chrono::DateTime<chrono::offset::Utc>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub actor: IdOrObject<Actor>,
    pub object: IdOrObject<Object>,
}

impl Activity {
    pub fn is_public(&self) -> bool {
        let public_id = PUBLIC_ID.to_string();
        self.to.contains(&public_id) || self.cc.contains(&public_id)
    }
}

// actor_url_for_status returns an ActivityPub actor reference for a status.
//
// Local accounts live under /users/<username> on the status host. Remote
// accounts carry user@domain in `acct`, so the status host cannot build their
// actor path; use the account's own profile URL instead of a malformed
// https://status-host/users/user@remote-domain.
fn actor_url_for_status(status: &megalodon::entities::Status, status_uri: &Url) -> String {
    if status.account.acct.contains('@') && !status.account.url.is_empty() {
        return status.account.url.clone();
    }
    let mut uri = status_uri.clone();
    uri.set_path(format!("/users/{}", status.account.acct).as_str());
    uri.into()
}

// in_reply_to_uri_for_status turns the API's `in_reply_to_id` into a status
// URI. Mastodon status ids are unique per server, and a status URI ends in its
// id, so swapping the trailing segment yields the parent's URI when the parent
// lives on the same server as the reply. If the parent is elsewhere (or the
// server uses a different URI shape) the result simply matches nothing in the
// archive, so the reply gets no thread page rather than a wrong one.
fn in_reply_to_uri_for_status(status: &megalodon::entities::Status) -> Option<String> {
    let in_reply_to_id = status.in_reply_to_id.as_ref()?;
    if in_reply_to_id.is_empty() {
        return None;
    }
    let mut uri = url::Url::parse(status.uri.as_str()).ok()?;
    let segments = uri.path_segments()?;
    let mut path: Vec<String> = segments.map(String::from).collect();
    if path.is_empty() {
        return None;
    }
    path.last_mut()?.clone_from(in_reply_to_id);
    uri.set_path(&path.join("/"));
    Some(uri.into())
}

impl TryFrom<megalodon::entities::Status> for Activity {
    type Error = url::ParseError;

    fn try_from(status: megalodon::entities::Status) -> Result<Self, Self::Error> {
        let uri = url::Url::parse(status.uri.as_str())?;
        let actor_url = actor_url_for_status(&status, &uri);

        let mut to = Vec::new();
        if let megalodon::entities::StatusVisibility::Public = status.visibility {
            to.push(PUBLIC_ID.to_string());
        }

        // todo: better account for polls, retoots, etc?
        let content_is_remote = is_remote_account(&status.account.acct);

        let in_reply_to = in_reply_to_uri_for_status(&status);

        let activity_type_field = if status.reblog.is_some() {
            "Announce"
        } else {
            "Create"
        }
        .to_string();

        let object = if let Some(reblog) = status.reblog {
            IdOrObject::Id(reblog.uri)
        } else {
            // Extract quote information if present
            let quote_object = status.quote.and_then(|quoted| {
                // QuotedStatus can be Quote or ShallowQuote - we only handle Quote with full status
                match quoted {
                    megalodon::entities::QuotedStatus::Quote(quote) => {
                        quote.quoted_status.map(|quoted_status| {
                            Box::new(Object {
                                id: quoted_status.uri.clone(),
                                url: quoted_status
                                    .url
                                    .clone()
                                    .unwrap_or_else(|| quoted_status.uri.clone()),
                                type_field: "Note".to_string(),
                                published: quoted_status.created_at,
                                content: Some(sanitize_remote_html(&quoted_status.content)),
                                summary: if quoted_status.spoiler_text.is_empty() {
                                    None
                                } else {
                                    Some(quoted_status.spoiler_text.clone())
                                },
                                attachment: quoted_status
                                    .media_attachments
                                    .iter()
                                    .map(|media_attachment| {
                                        Attachment::from(media_attachment.clone())
                                    })
                                    .collect(),
                                ..Default::default()
                            })
                        })
                    }
                    megalodon::entities::QuotedStatus::ShallowQuote(_) => None,
                }
            });

            IdOrObject::Object(Object {
                id: status.uri.clone(),
                url: status.url.unwrap_or_else(|| status.uri.clone()),
                type_field: "Note".to_string(),
                published: status.created_at,
                in_reply_to,
                content: if content_is_remote {
                    Some(sanitize_remote_html(&status.content))
                } else {
                    Some(status.content)
                },
                summary: if status.spoiler_text.is_empty() {
                    None
                } else {
                    Some(status.spoiler_text)
                },
                attachment: status
                    .media_attachments
                    .iter()
                    .map(|media_attachment| Attachment::from(media_attachment.clone()))
                    .collect(),
                quote: quote_object,
                ..Default::default()
            })
        };

        Ok(Self {
            id: format!("{}/activity", status.uri),
            type_field: activity_type_field,
            published: status.created_at,
            to,
            // cc
            actor: IdOrObject::Id(actor_url),
            object,
            ..Default::default()
        })
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Object {
    pub id: String,
    #[serde(rename = "type")]
    pub type_field: String,
    pub url: String,
    pub published: chrono::DateTime<chrono::offset::Utc>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub in_reply_to: Option<String>,
    pub tag: Vec<Tag>,
    pub attachment: Vec<Attachment>,
    pub quote: Option<Box<Object>>,
}

impl Attachments for Object {
    fn attachments(&self) -> Vec<&Attachment> {
        let mut attachments = Vec::new();
        for attachment in &self.attachment {
            attachments.push(attachment);
        }
        for tag in &self.tag {
            if let Some(icon) = &tag.icon {
                attachments.push(icon);
            }
        }
        attachments
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    #[serde(rename = "type")]
    pub type_field: String,
    pub id: Option<String>,
    pub href: Option<String>,
    pub name: String,
    pub icon: Option<Attachment>,
}

impl Attachments for Tag {
    fn attachments(&self) -> Vec<&Attachment> {
        let mut attachments = Vec::new();
        if let Some(icon) = &self.icon {
            attachments.push(icon);
        }
        attachments
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use std::path::Path;
    use std::str::FromStr;
    use test_log::test;

    const JSON_OUTBOX: &str = include_str!("./resources/test/outbox.json");
    const JSON_ACTIVITY_WITH_EMOJI: &str =
        include_str!("./resources/test/activity-with-emoji.json");
    const JSON_ACTIVITY_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/activity-with-attachment.json");
    const JSON_REMOTE_ACTOR: &str = include_str!("./resources/test/actor-remote.json");
    const JSON_MASTODON_STATUS_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/mastodon-status-with-attachment.json");

    #[test]
    fn test_from_megalodon_status_to_activity() {
        let status: megalodon::entities::Status =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        let activity = Activity::try_from(status.clone()).unwrap();

        trace!("STATUS {:?}", status);
        trace!("ACTIVITY {:?}", activity);

        assert_eq!(
            activity.id,
            "https://hackers.town/users/lmorchard/statuses/110726017288384411/activity"
        );

        assert_eq!(
            activity.actor.id().unwrap(),
            "https://hackers.town/users/lmorchard"
        );

        let object = activity.object.object().unwrap();
        assert_eq!(
            object.id,
            "https://hackers.town/users/lmorchard/statuses/110726017288384411"
        );

        let expected_published: chrono::DateTime<chrono::offset::Utc> =
            chrono::DateTime::from_str("2023-07-16T22:02:21.535Z").unwrap();
        assert_eq!(activity.published, expected_published);
        assert_eq!(object.published, expected_published);
    }

    #[test]
    fn test_status_reply_carries_parent_uri() {
        let mut status: megalodon::entities::Status =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        status.in_reply_to_id = Some("110726017288384410".to_string());
        let activity = Activity::try_from(status).unwrap();
        let object = activity.object.object().unwrap();
        assert_eq!(
            object.in_reply_to.as_deref(),
            Some("https://hackers.town/users/lmorchard/statuses/110726017288384410")
        );
    }

    #[test]
    fn test_status_without_reply_has_no_parent_uri() {
        let status: megalodon::entities::Status =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        let activity = Activity::try_from(status).unwrap();
        let object = activity.object.object().unwrap();
        assert_eq!(object.in_reply_to, None);
    }

    #[test]
    fn test_empty_reply_id_yields_no_parent_uri() {
        let mut status: megalodon::entities::Status =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        status.in_reply_to_id = Some(String::new());
        let activity = Activity::try_from(status).unwrap();
        let object = activity.object.object().unwrap();
        assert_eq!(object.in_reply_to, None);
    }

    #[test]
    fn test_remote_status_uses_account_url_for_actor() {
        let mut value: serde_json::Value =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        value["account"]["acct"] = serde_json::Value::String("lmorchard@mastodon.social".into());
        value["account"]["url"] =
            serde_json::Value::String("https://mastodon.social/@lmorchard".into());
        let status: megalodon::entities::Status = serde_json::from_value(value).unwrap();
        let activity = Activity::try_from(status).unwrap();

        assert_eq!(
            activity.actor.id().unwrap(),
            "https://mastodon.social/@lmorchard"
        );
    }

    #[test]
    fn test_sanitize_remote_html_drops_scripts_and_handlers() {
        let cleaned = sanitize_remote_html(
            r#"<p onmouseover="steal()">hi<script>alert(1)</script> <a href="javascript:evil()">x</a></p>"#,
        );
        assert!(!cleaned.contains("<script"), "script kept: {cleaned}");
        assert!(!cleaned.contains("onmouseover"), "handler kept: {cleaned}");
        assert!(!cleaned.contains("javascript:"), "scheme kept: {cleaned}");
        assert!(cleaned.contains("<p>hi"), "paragraph lost: {cleaned}");
    }

    #[test]
    fn test_sanitize_remote_html_keeps_ordinary_markup() {
        let cleaned = sanitize_remote_html(
            r#"<p>Hello <strong>world</strong> <a href="https://example.com/x">link</a></p>"#,
        );
        assert_eq!(
            cleaned,
            r#"<p>Hello <strong>world</strong> <a href="https://example.com/x" rel="noopener noreferrer">link</a></p>"#
        );
    }

    #[test]
    fn test_remote_status_content_is_sanitized() {
        let mut value: serde_json::Value =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        value["account"]["acct"] = serde_json::Value::String("someone@elsewhere.social".into());
        value["content"] = serde_json::Value::String("<p>hi<script>alert(1)</script></p>".into());
        let status: megalodon::entities::Status = serde_json::from_value(value).unwrap();
        let activity = Activity::try_from(status).unwrap();

        let content = activity
            .object
            .object()
            .unwrap()
            .content
            .as_deref()
            .unwrap();
        assert!(!content.contains("<script"), "script kept: {content}");
        assert!(content.contains("<p>hi"), "paragraph lost: {content}");
    }

    #[test]
    fn test_local_status_content_keeps_its_markup() {
        // The archive owner's own posts are Mastodon-sanitized already and must
        // render unchanged; only other servers' documents are re-sanitized.
        let mut value: serde_json::Value =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        value["content"] = serde_json::Value::String(
            "<p><span class=\"h-card\">hi</span> <a href=\"https://example.com\">x</a></p>".into(),
        );
        let status: megalodon::entities::Status = serde_json::from_value(value).unwrap();
        let activity = Activity::try_from(status).unwrap();

        let content = activity
            .object
            .object()
            .unwrap()
            .content
            .as_deref()
            .unwrap();
        assert_eq!(
            content,
            "<p><span class=\"h-card\">hi</span> <a href=\"https://example.com\">x</a></p>"
        );
    }

    #[test]
    fn test_status_with_malformed_uri_is_an_error() {
        let mut value: serde_json::Value =
            serde_json::from_str(JSON_MASTODON_STATUS_WITH_ATTACHMENT).unwrap();
        value["uri"] = serde_json::Value::String("not a url".into());
        let status: megalodon::entities::Status = serde_json::from_value(value).unwrap();
        assert!(Activity::try_from(status).is_err());
    }

    #[test]
    fn test_malformed_actor_value_is_an_error() {
        let value = serde_json::json!({ "type": "Person" });
        assert!(Actor::try_from(value).is_err());
    }

    #[test]
    fn test_remote_actor_attachments() -> Result<()> {
        let actor: Actor = serde_json::from_str(JSON_REMOTE_ACTOR)?;
        let icon = actor.icon.as_ref().unwrap();
        let image = actor.image.as_ref().unwrap();
        let media_path = PathBuf::new().join("media");
        assert_eq!(
            icon.local_media_path(&media_path, &actor)?,
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/system/accounts/avatars/000/136/533/original/1a8c651efe14fcd6.png"),
        );
        assert_eq!(
            image.local_media_path(&media_path, &actor)?,
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/system/accounts/headers/000/136/533/original/60af00520bbf3704.jpg"),
        );
        Ok(())
    }

    #[test]
    fn test_guess_media_type_uses_extension_and_kind() {
        use megalodon::entities::attachment::AttachmentType;

        assert_eq!(
            guess_media_type(&AttachmentType::Audio, "https://x/a/track.mp3"),
            "audio/mpeg"
        );
        assert_eq!(
            guess_media_type(&AttachmentType::Audio, "https://x/a/track.m4a"),
            "audio/mp4"
        );
        assert_eq!(
            guess_media_type(&AttachmentType::Video, "https://x/a/clip.mp4"),
            "video/mp4"
        );
        assert_eq!(
            guess_media_type(&AttachmentType::Gifv, "https://x/a/clip.webm"),
            "video/webm"
        );
        assert_eq!(
            guess_media_type(&AttachmentType::Image, "https://x/a/photo.jpg?x=1"),
            "image/jpeg"
        );
        // No usable extension: fall back to the attachment kind.
        assert_eq!(
            guess_media_type(&AttachmentType::Audio, "https://x/a/track"),
            "audio/mpeg"
        );
        assert_eq!(
            guess_media_type(&AttachmentType::Unknown, "https://x/a/blob"),
            "application/octet-stream"
        );
    }

    #[test]
    fn test_activity_with_attachments() -> Result<()> {
        let actor: Actor = serde_json::from_str(JSON_REMOTE_ACTOR)?;
        let activity: Activity = serde_json::from_str(JSON_ACTIVITY_WITH_ATTACHMENT)?;
        let media_path = PathBuf::new().join("media");

        let object = activity.object;
        assert!(object.is_object());
        let object = object.object().unwrap();

        let result: Vec<PathBuf> = object
            .attachments()
            .iter()
            .map(|attachment| attachment.local_media_path(&media_path, &actor).unwrap())
            .collect();

        let expected = vec![
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/media_attachments/files/002/337/518/original/ebbb5d342877102f.jpg"),
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/media_attachments/files/002/337/520/original/63a81769839a7ef6.jpg"),
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/system/custom_emojis/images/000/043/882/original/5cd6640bb919cf64.png"),
        ];

        assert_eq!(result, expected);

        Ok(())
    }

    #[test]
    fn test_attachment_path_strips_host_derived_prefix() -> Result<()> {
        // Reported on #36: an export from a new instance prefixed media paths
        // with the host name minus dots.
        let actor: Actor = serde_json::from_str(JSON_REMOTE_ACTOR)?;
        let media_path = PathBuf::new().join("media");
        let attachment = Attachment {
            url: "mastohackerstown/media_attachments/files/114/334/664/463/667/105/original/83ec1c071295d91a.jpeg".into(),
            ..Default::default()
        };

        assert_eq!(
            attachment.local_media_path(&media_path, &actor)?,
            Path::new("media/acc0bb231a7a2757c7e5c63aa68ce3cdbcfd32a43eb67a6bdedffe173c721184/media_attachments/files/114/334/664/463/667/105/original/83ec1c071295d91a.jpeg"),
        );

        Ok(())
    }

    #[test]
    fn test_outbox_parsing_with_local_model() -> Result<()> {
        let outbox: Outbox<Activity> = serde_json::from_str(JSON_OUTBOX)?;

        let ordered_items = outbox.ordered_items;
        assert_ne!(ordered_items.len(), 0);
        let item1 = ordered_items.first().context("no item1")?;
        assert_eq!(
            item1.id,
            "https://mastodon.social/users/lmorchard/statuses/55864/activity"
        );
        assert_eq!(item1.type_field, "Create");
        assert_eq!(
            item1.actor.id().context("no actor id")?,
            "https://mastodon.social/users/lmorchard"
        );

        Ok(())
    }

    #[test]
    fn test_outbox_parsing_with_external_model() -> Result<()> {
        let outbox: Outbox<activitystreams::activity::ActivityBox> =
            serde_json::from_str(JSON_OUTBOX)?;

        let ordered_items = outbox.ordered_items;
        assert!(!ordered_items.is_empty());

        let item1 = &ordered_items[0];
        let item1: activitystreams::activity::Create = item1.clone().into_concrete()?;

        assert_eq!(
            item1.object_props.id.context("no id")?.as_str(),
            "https://mastodon.social/users/lmorchard/statuses/55864/activity"
        );

        // assert_eq!(item1.kind, activitystreams::activity::kind::CreateType);
        assert_eq!(
            item1
                .create_props
                .get_actor_xsd_any_uri()
                .context("no actor")?
                .as_str(),
            "https://mastodon.social/users/lmorchard"
        );
        Ok(())
    }

    #[test]
    fn test_activity_parsing_with_emoji() -> Result<()> {
        let activity: Activity = serde_json::from_str(JSON_ACTIVITY_WITH_EMOJI)?;
        assert_eq!(
            activity.id,
            "https://toot.cafe/users/lmorchard/statuses/100599986688993237/activity",
        );
        Ok(())
    }
}
