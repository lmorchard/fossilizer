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
