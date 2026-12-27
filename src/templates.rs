use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::value::{to_value, Value};
use std::collections::HashMap;
use std::fs;
use std::io::prelude::*;
use std::path::PathBuf;
use tera::Tera;
use url::Url;

use crate::config::AppConfig;
use crate::themes::templates_source;

pub mod contexts;

pub fn init(config: &AppConfig) -> Result<Tera> {
    let mut tera: Tera;
    let templates_path = config.templates_path();
    if templates_path.is_dir() {
        debug!("Using templates from {:?}", templates_path);
        let templates_glob = templates_path.join("**/*.html");
        tera = Tera::new(
            templates_glob
                .to_str()
                .context("failed to construct templates glob")?,
        )?;
    } else {
        debug!("Using embedded templates");
        tera = Tera::default();
        let templates = templates_source(&config.theme);
        debug!("TEMPLATES {:?} {:?}", templates, &config);
        tera.add_raw_templates(templates)?;
    }

    tera.register_filter("sha256", filter_sha256);
    tera.register_filter("urlpath", filter_urlpath);
    tera.register_filter("safeurl", filter_safeurl);

    Ok(tera)
}

/// Produce the sha256 hash of a string
pub fn filter_sha256(value: &Value, _: &HashMap<String, Value>) -> tera::Result<Value> {
    let s = try_get_value!("filter_sha256", "value", String, value);
    Ok(to_value(sha256::digest(s)).unwrap())
}

/// Strip a URL down to just its path
pub fn filter_urlpath(value: &Value, _: &HashMap<String, Value>) -> tera::Result<Value> {
    let s = try_get_value!("filter_urlpath", "value", String, value);
    let url = Url::parse("http://example.com")
        .and_then(|base| base.join(s.as_str()))
        .map_err(tera::Error::msg)?;
    Ok(to_value(url.path()).unwrap())
}

/// Keep an absolute http(s) URL, or produce an empty string.
///
/// Remote actors and attachments supply URLs that end up in `href` and `src`
/// attributes. Autoescaping alone stops attribute breakout, but not a scheme
/// such as `javascript:`; only http and https survive here (#50).
pub fn filter_safeurl(value: &Value, _: &HashMap<String, Value>) -> tera::Result<Value> {
    let s = try_get_value!("filter_safeurl", "value", String, value);
    // Return the parsed URL's own serialization rather than the raw input:
    // url::Url percent-encodes quotes and angle brackets, so the result cannot
    // break out of an attribute even though the templates mark it safe.
    let safe = match Url::parse(s.as_str()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url.to_string(),
        _ => String::new(),
    };
    Ok(to_value(safe).unwrap())
}

pub fn render_to_file(
    tera: &Tera,
    file_path: &PathBuf,
    template_name: &str,
    context: impl Serialize,
) -> Result<()> {
    let file_parent_path = file_path.parent().context("no parent path")?;
    fs::create_dir_all(file_parent_path)?;
    let context = tera::Context::from_serialize(context)?;
    let output = tera.render(template_name, &context)?;
    let mut file = fs::File::create(file_path)?;
    file.write_all(output.as_bytes())?;
    debug!("Wrote {} to {:?}", template_name, file_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::init;
    use crate::activitystreams::{Activity, Actor, Attachment, IdOrObject};
    use crate::config::AppConfig;

    const JSON_ACTIVITY_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/activity-with-attachment.json");
    const JSON_ACTOR: &str = include_str!("./resources/test/actor.json");

    // Renders the embedded default theme through one attachment, so the
    // image/video/audio branches are exercised without depending on files on
    // disk. The old disabled test needed a checkout-relative config path.
    fn render_attachment(attachment: Attachment) -> anyhow::Result<String> {
        let config = AppConfig {
            theme: "default".to_string(),
            ..Default::default()
        };
        let tera = init(&config)?;

        let mut activity: Activity = serde_json::from_str(JSON_ACTIVITY_WITH_ATTACHMENT)?;
        let actor: Actor = serde_json::from_str(JSON_ACTOR)?;
        activity.actor = IdOrObject::Object(actor);
        if let IdOrObject::Object(object) = &mut activity.object {
            object.attachment = vec![attachment];
        }

        let mut context = tera::Context::new();
        context.insert("site_root", "../..");
        context.insert("activity", &activity);
        Ok(tera.render("activity.html", &context)?)
    }

    fn attachment(media_type: &str) -> Attachment {
        Attachment {
            type_field: "Document".into(),
            url: "media_attachments/files/a/file".into(),
            media_type: media_type.into(),
            ..Default::default()
        }
    }

    #[test]
    fn safeurl_keeps_http_and_https_only() -> anyhow::Result<()> {
        let cases: Vec<(serde_json::Value, &str)> = vec![
            (
                serde_json::json!("https://mastodon.social/@x"),
                "https://mastodon.social/@x",
            ),
            (
                serde_json::json!("http://example.com/a?b=1&c=2"),
                "http://example.com/a?b=1&c=2",
            ),
            (serde_json::json!("javascript:alert(1)"), ""),
            (serde_json::json!("data:text/html,<b>x</b>"), ""),
            (serde_json::json!("media/relative/path"), ""),
            (serde_json::json!(""), ""),
            // Quotes and angle brackets are percent-encoded by the parser, so a
            // validated URL cannot close the attribute it lands in.
            (
                serde_json::json!("https://example.com/\"><script>"),
                "https://example.com/%22%3E%3Cscript%3E",
            ),
        ];
        for (input, expected) in cases {
            let got = super::filter_safeurl(&input, &std::collections::HashMap::new())?;
            assert_eq!(got, serde_json::json!(expected), "input {input}");
        }
        Ok(())
    }

    #[test]
    fn remote_actor_with_an_unsafe_url_gets_no_href() -> anyhow::Result<()> {
        let config = AppConfig {
            theme: "default".to_string(),
            ..Default::default()
        };
        let tera = init(&config)?;

        let mut activity: Activity = serde_json::from_str(JSON_ACTIVITY_WITH_ATTACHMENT)?;
        let mut actor: Actor = serde_json::from_str(JSON_ACTOR)?;
        actor.url = "javascript:alert(1)".to_string();
        activity.actor = IdOrObject::Object(actor);

        let mut context = tera::Context::new();
        context.insert("site_root", "../..");
        context.insert("activity", &activity);
        let rendered = tera.render("activity.html", &context)?;

        // The URL may still appear as escaped text; what must not happen is an
        // href or src carrying the scheme.
        assert!(
            !rendered.contains("href=\"javascript:") && !rendered.contains("src=\"javascript:"),
            "scheme leaked into an attribute: {rendered}"
        );
        assert!(
            rendered.contains("href=\"\" target=\"_blank\""),
            "guard missing: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn activity_template_renders_audio_attachments() -> anyhow::Result<()> {
        let rendered = render_attachment(attachment("audio/mpeg"))?;
        assert!(
            rendered.contains("<audio controls"),
            "audio element: {rendered}"
        );
        assert!(rendered.contains(r#"type="audio/mpeg""#));
        assert!(!rendered.contains(r#"<img class="photo-thumb""#));
        Ok(())
    }

    #[test]
    fn activity_template_renders_video_attachments_with_their_mime_type() -> anyhow::Result<()> {
        let rendered = render_attachment(attachment("video/webm"))?;
        assert!(rendered.contains("<video controls"));
        assert!(rendered.contains(r#"type="video/webm""#));
        Ok(())
    }

    #[test]
    fn activity_template_renders_images_and_links_unknown_media() -> anyhow::Result<()> {
        let image = render_attachment(attachment("image/jpeg"))?;
        assert!(image.contains(r#"<img class="photo-thumb""#));

        let other = render_attachment(attachment("application/octet-stream"))?;
        assert!(other.contains(r#"class="attachment-link""#));
        assert!(!other.contains(r#"<img class="photo-thumb""#));
        Ok(())
    }
}
