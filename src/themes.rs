use crate::util;
use anyhow::Result;
use rust_embed::RustEmbed;
use std::path::Path;

#[derive(RustEmbed)]
#[folder = "src/resources/themes"]
pub struct ThemeAsset;

pub fn copy_embedded_themes(assets_output_path: &Path) -> Result<()> {
    util::copy_embedded_assets::<ThemeAsset>(assets_output_path, None)?;
    Ok(())
}

pub fn copy_embedded_web_assets(theme_prefix: &str, assets_output_path: &Path) -> Result<()> {
    let prefix = format!("{theme_prefix}/web");
    util::copy_embedded_assets::<ThemeAsset>(assets_output_path, Some(&prefix))?;
    Ok(())
}

pub fn templates_source(theme_prefix: &str) -> Vec<(String, String)> {
    // rust-embed always uses `/`-delimited paths regardless of platform, so
    // build and strip the prefix as a plain string. Using `PathBuf` here made
    // the prefix `\`-delimited on Windows, so nothing matched and no embedded
    // templates loaded (surfaced only when the embedded fallback is exercised).
    let prefix = format!("{theme_prefix}/templates/");
    ThemeAsset::iter()
        .filter(|filename| filename.starts_with(&prefix))
        .map(|filename| {
            let local_path = filename
                .strip_prefix(&prefix)
                .expect("filtered to the prefix above")
                .to_owned();
            let file = std::str::from_utf8(ThemeAsset::get(&filename).unwrap().data.as_ref())
                .unwrap()
                .to_owned();
            (local_path, file)
        })
        .collect::<Vec<(String, String)>>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_source_loads_embedded_default_templates() {
        let sources = templates_source("default");
        let names: Vec<&str> = sources.iter().map(|(name, _)| name.as_str()).collect();
        // Names must be the bare template paths (no theme/`templates/` prefix,
        // no leading separator) so Tera can render them by name. This is the
        // cross-platform regression guard for the Windows `\`-prefix bug.
        assert!(
            names.contains(&"index.html"),
            "expected embedded index.html, got {names:?}"
        );
        assert!(
            names.contains(&"day.html"),
            "expected embedded day.html, got {names:?}"
        );
        assert!(
            names
                .iter()
                .all(|n| !n.starts_with('/') && !n.contains('\\')),
            "template names should be bare, `/`-free of any prefix: {names:?}"
        );
    }
}
