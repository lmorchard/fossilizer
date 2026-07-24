use anyhow::{anyhow, Result};
use std::fs;
use std::path::Path;

/// Relocate a legacy `build_path/media` into the durable media store at
/// `media_path`, if one is present. Media is served directly from `media_path`
/// by `serve`; nothing is placed under `build/` and no symlink is created.
///
/// - `build_path/media` is a real directory → move it into `media_path`
///   (non-destructive: errors if BOTH hold media; an empty `media_path` is
///   treated as absent; cross-filesystem safe via `move_dir`).
/// - `build_path/media` is a symlink (a stale artifact of the earlier symlink
///   scheme) → remove the symlink entry; media already lives in `media_path`.
/// - absent → nothing to do.
///
/// # Errors
/// Returns an error if both the legacy directory and `media_path` already hold
/// media (ambiguous — refuses to clobber), if `build_path/media` is neither a
/// directory nor a symlink, or if a filesystem operation fails.
pub fn migrate_legacy_media(build_path: &Path, media_path: &Path) -> Result<()> {
    let link = build_path.join("media");
    let media_existed = media_path.exists();

    match fs::symlink_metadata(&link) {
        Ok(meta) if meta.file_type().is_symlink() => {
            // Stale symlink from the old scheme; media already lives in media_path.
            fs::remove_file(&link)?;
        }
        Ok(meta) if meta.file_type().is_dir() => {
            let legacy_nonempty = dir_has_entries(&link)?;
            let media_nonempty = media_existed && dir_has_entries(media_path)?;
            if legacy_nonempty && media_nonempty {
                return Err(anyhow!(
                    "both {link:?} (legacy media directory) and {media_path:?} contain \
                     media; refusing to migrate automatically. Merge them into \
                     {media_path:?}, remove {link:?}, then re-run."
                ));
            }
            if legacy_nonempty {
                // Promote the legacy dir to become the media store. An empty
                // media_path (if present) is treated as absent: remove it so the
                // move lands cleanly and no legacy content is ever dropped.
                if media_existed {
                    fs::remove_dir_all(media_path)?; // safe: empty (media_nonempty == false here)
                }
                if let Some(parent) = media_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                move_dir(&link, media_path)?;
            } else {
                // Legacy dir is empty: drop it; media_path (if any) is authoritative.
                fs::remove_dir_all(&link)?;
            }
        }
        Ok(_) => {
            return Err(anyhow!(
                "{link:?} exists but is neither a directory nor a symlink; \
                 remove it and re-run."
            ));
        }
        Err(ref e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn dir_has_entries(p: &Path) -> Result<bool> {
    Ok(fs::read_dir(p)?.next().is_some())
}

/// Move a directory, falling back to copy-then-remove when a plain rename is
/// not possible (e.g. `EXDEV` across filesystems).
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        // A plain rename only fails to cross filesystems with `CrossesDevices`
        // (EXDEV); fall back to copy-then-remove for that case alone. Any other
        // error (permissions, unexpected state) is real — surface it rather than
        // masking it behind a copy.
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_dir_across(from, to),
        Err(e) => Err(e.into()),
    }
}

fn copy_dir_across(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir_all(to)?;
    let opts = fs_extra::dir::CopyOptions {
        overwrite: true,
        content_only: true,
        ..Default::default()
    };
    fs_extra::dir::copy(from, to, &opts)?;
    fs::remove_dir_all(from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Fresh, unique temp dir per test; removed first so reruns are clean.
    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fossilizer-media-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn absent_build_media_is_a_noop() {
        let root = test_dir("absent");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(&build).unwrap();

        migrate_legacy_media(&build, &media).unwrap();

        assert!(!build.join("media").exists());
    }

    #[cfg(unix)]
    #[test]
    fn removes_stale_symlink() {
        let root = test_dir("stale-symlink");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(&media).unwrap();
        fs::write(media.join("keep.txt"), b"keep").unwrap();
        fs::create_dir_all(&build).unwrap();
        // A stale symlink from the old scheme.
        std::os::unix::fs::symlink(&media, build.join("media")).unwrap();

        migrate_legacy_media(&build, &media).unwrap();

        // Symlink entry removed; media store untouched.
        assert!(fs::symlink_metadata(build.join("media")).is_err());
        assert_eq!(fs::read(media.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn migrates_legacy_real_dir_when_media_absent() {
        let root = test_dir("migrate");
        let build = root.join("build");
        let media = root.join("media"); // does NOT exist yet
        fs::create_dir_all(build.join("media")).unwrap();
        fs::write(build.join("media").join("old.png"), b"legacy").unwrap();

        migrate_legacy_media(&build, &media).unwrap();

        // Content moved to the media store; build/media no longer exists.
        assert_eq!(fs::read(media.join("old.png")).unwrap(), b"legacy");
        assert!(!build.join("media").exists());
    }

    #[test]
    fn migrates_legacy_dir_when_media_exists_but_empty() {
        let root = test_dir("migrate-empty-media");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(build.join("media")).unwrap();
        fs::write(build.join("media").join("old.png"), b"legacy").unwrap();
        fs::create_dir_all(&media).unwrap(); // exists but empty

        migrate_legacy_media(&build, &media).unwrap();

        assert_eq!(fs::read(media.join("old.png")).unwrap(), b"legacy");
        assert!(!build.join("media").exists());
    }

    #[test]
    fn errors_when_both_legacy_dir_and_media_are_populated() {
        let root = test_dir("ambiguous");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(build.join("media")).unwrap();
        fs::write(build.join("media").join("a.png"), b"a").unwrap();
        fs::create_dir_all(&media).unwrap();
        fs::write(media.join("b.png"), b"b").unwrap();

        let result = migrate_legacy_media(&build, &media);

        assert!(result.is_err(), "must refuse to migrate ambiguous state");
        assert!(build.join("media").join("a.png").exists());
        assert!(media.join("b.png").exists());
    }

    #[test]
    fn legacy_media_survives_a_clean_build_sequence() {
        // Mirrors build's ordering: migrate BEFORE setup_build_path, so a
        // --clean never wipes not-yet-migrated legacy media.
        let root = test_dir("clean-order");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(build.join("media")).unwrap();
        fs::write(build.join("media").join("keep.bin"), b"do-not-lose").unwrap();

        migrate_legacy_media(&build, &media).unwrap();
        crate::site_generator::setup_build_path(&build, true).unwrap();

        assert_eq!(fs::read(media.join("keep.bin")).unwrap(), b"do-not-lose");
        assert!(!build.join("media").exists());
    }

    #[test]
    fn copy_dir_across_moves_content_and_removes_source() {
        let root = test_dir("cross-fs-move");
        let from = root.join("from");
        let to = root.join("to");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("a.bin"), b"data").unwrap();

        copy_dir_across(&from, &to).unwrap();

        assert_eq!(fs::read(to.join("a.bin")).unwrap(), b"data");
        assert!(!from.exists());
    }

    #[test]
    fn move_dir_surfaces_non_crossdevice_errors_without_copy_fallback() {
        let root = test_dir("move-dir-error");
        let from = root.join("does-not-exist");
        let to = root.join("to");

        let result = move_dir(&from, &to);

        assert!(result.is_err());
        assert!(!to.exists());
    }
}
