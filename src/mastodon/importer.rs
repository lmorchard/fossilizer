use crate::activitystreams::Actor;

use crate::{activitystreams, db};
use anyhow::{anyhow, bail, Result};
use flate2::read::GzDecoder;
use rand::distributions::Alphanumeric;
use rand::{thread_rng, Rng};
use rusqlite::Connection;

use std::convert::From;

use std::fs;
use std::fs::File;

use std::io::{copy, Read};
use std::path::{Component, Path, PathBuf};
use tar::Archive;
use walkdir::WalkDir;

pub struct Importer {
    conn: Connection,
    media_path: PathBuf,
    skip_media: bool,
    current_media_subpath: String,
    // Media is extracted before actor.json is seen. If the import never reaches
    // actor.json, or fails first, this removes what was left behind (#58).
    _tmp_media_guard: TmpMediaGuard,
}

/// Removes media left under a temporary subpath when the import ends without
/// relocating it. A successful `handle_actor` moves the files and deletes the
/// directory, so the drop is then a no-op.
struct TmpMediaGuard {
    dir: PathBuf,
}

impl Drop for TmpMediaGuard {
    fn drop(&mut self) {
        if self.dir.is_dir() {
            warn!(
                "Removing media left under temporary path {:?} (no actor.json imported)",
                self.dir
            );
            if let Err(err) = fs::remove_dir_all(&self.dir) {
                warn!("Failed to remove {:?}: {err}", self.dir);
            }
        }
    }
}

impl Importer {
    pub fn new(conn: Connection, media_path: PathBuf, skip_media: bool) -> Self {
        // Start with a temporary path, until we have found the actor JSON to derive a real path
        let current_media_subpath: String = format!(
            "tmp-{}",
            thread_rng()
                .sample_iter(&Alphanumeric)
                .take(30)
                .map(char::from)
                .collect::<String>()
        );
        let tmp_media_guard = TmpMediaGuard {
            dir: media_path.join(&current_media_subpath),
        };

        Self {
            conn,
            media_path,
            skip_media,
            current_media_subpath,
            _tmp_media_guard: tmp_media_guard,
        }
    }

    pub fn import(&mut self, filepath: &Path) -> Result<()> {
        let file = File::open(filepath)?;

        // todo: do something with filemagic here to auto-detect archive format based on file contents?
        let extension = filepath
            .extension()
            .ok_or(anyhow!("no file extension"))?
            .to_str()
            .ok_or(anyhow!("no file extension"))?;
        match extension {
            "gz" => self.import_tar(file, true)?,
            "tar" => self.import_tar(file, false)?,
            "zip" => self.import_zip(file)?,
            other => return Err(anyhow!("unsupported archive format: {other}")),
        }

        Ok(())
    }

    pub fn import_tar(&mut self, file: File, use_gzip: bool) -> Result<()> {
        // hack: this optional decompression seems funky, but it works
        let file: Box<dyn Read> = if use_gzip {
            Box::new(GzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut archive = Archive::new(file);
        let entries = archive.entries()?;
        for entry in entries {
            let mut entry = entry?;
            let entry_path: PathBuf = entry.path()?.into();
            self.handle_entry(&entry_path, &mut entry)?;
        }
        Ok(())
    }

    pub fn import_zip(&mut self, file: File) -> Result<()> {
        let mut archive = zip::ZipArchive::new(file)?;

        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            let outpath = match file.enclosed_name() {
                Some(path) => path.to_owned(),
                None => continue,
            };
            // is this really the best way to detect that an entry isn't a directory?
            if !(*file.name()).ends_with('/') {
                self.handle_entry(&outpath, &mut file)?;
            }
        }

        Ok(())
    }

    fn handle_entry(&mut self, path: &PathBuf, read: &mut impl Read) -> Result<()> {
        if path.ends_with("outbox.json") {
            self.handle_outbox(read)?;
        } else if path.ends_with("actor.json") {
            self.handle_actor(read)?;
        } else if !self.skip_media {
            if path.to_str().unwrap().contains("media_attachments") {
                // HACK: some exports seem to have leading directory paths before `media_attachments`, so strip that off
                let normalized_path: PathBuf = path
                    .components()
                    .skip_while(|c| match c {
                        Component::Normal(name) => name != &"media_attachments",
                        _ => true,
                    })
                    .collect();
                self.handle_media_attachment(&normalized_path, read)?;
            } else if let Some(ext) = path.extension() {
                // mainly for {avatar,header}.{jpg,png}, but there may be more?
                if "png" == ext || "jpg" == ext {
                    self.handle_media_attachment(path, read)?;
                }
            }
        }
        Ok(())
    }

    fn handle_media_attachment<R>(&self, entry_path: &PathBuf, entry_read: &mut R) -> Result<()>
    where
        R: ?Sized,
        R: Read,
    {
        // #49 zip-slip guard: reject any entry whose path could escape the
        // media directory. The zip path is already protected by
        // `enclosed_name()`; this closes the tar path, which joins entry paths
        // directly. Bail on the whole import — a traversal entry is hostile,
        // not a recoverable data hiccup.
        if entry_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            bail!("unsafe archive entry path (path traversal): {entry_path:?}");
        }

        let media_path = self.media_path.as_path();

        let output_path = PathBuf::new()
            .join(media_path)
            .join(&self.current_media_subpath)
            .join(entry_path);

        debug!("Extracting {:?}", output_path);

        let output_parent_path = output_path.parent().unwrap();
        fs::create_dir_all(output_parent_path)?;

        let mut output_file = fs::File::create(&output_path)?;
        copy(entry_read, &mut output_file)?;

        Ok(())
    }

    fn handle_outbox(&self, read: &mut impl Read) -> Result<()> {
        let outbox: activitystreams::Outbox<serde_json::Value> = serde_json::from_reader(read)?;
        info!("Found {:?} items", outbox.ordered_items.len());
        let activities = db::activities::Activities::new(&self.conn);
        activities.import_collection(&outbox)?;
        Ok(())
    }

    fn handle_actor(&mut self, read: &mut impl Read) -> Result<()> {
        debug!("Found actor");

        // Grab the Actor as a Value to import it with max fidelity
        let actor: serde_json::Value = serde_json::from_reader(read)?;
        let actors = db::actors::Actors::new(&self.conn);
        actors.import_actor(&actor)?;

        // Convert the actor to our local type and figure out the new media subpath
        let local_actor =
            Actor::try_from(actor).map_err(|err| anyhow!("parsing actor document: {err}"))?;
        let previous_media_subpath = String::from(&self.current_media_subpath);
        self.current_media_subpath = local_actor.id_hash();

        let temp_media_path = PathBuf::new()
            .join(&self.media_path)
            .join(&previous_media_subpath);

        // Move everything we have so far to the per-actor media path, if we have anything
        if temp_media_path.is_dir() {
            info!(
                "Moving temporary files from {:?} to {:?}",
                previous_media_subpath, self.current_media_subpath
            );

            let new_media_path = PathBuf::new()
                .join(&self.media_path)
                .join(&self.current_media_subpath);

            for entry in WalkDir::new(&temp_media_path)
                .into_iter()
                .filter_map(std::result::Result::ok)
            {
                if !entry.file_type().is_file() {
                    continue;
                }

                let old_path = entry.path();
                let new_path = &new_media_path.join(old_path.strip_prefix(&temp_media_path)?);

                let new_parent_path = new_path.parent().unwrap();
                fs::create_dir_all(new_parent_path)?;

                trace!(
                    "Moving temporary file from {:?} to {:?}",
                    old_path,
                    new_path
                );
                fs::rename(old_path, new_path)?;
            }

            // Clean up the temporary media path
            fs::remove_dir_all(&temp_media_path)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::activities::Activities;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/resources/test")
            .join(name)
    }

    fn count_files(root: &Path) -> usize {
        WalkDir::new(root)
            .into_iter()
            .filter_map(std::result::Result::ok)
            .filter(|e| e.file_type().is_file())
            .count()
    }

    /// Import an archive fixture into a temp file-backed DB + temp media dir,
    /// then reopen the DB to read back the imported published days.
    fn import_archive(
        fixture_name: &str,
        skip_media: bool,
    ) -> (tempfile::TempDir, PathBuf, Vec<(String, usize)>) {
        let dir = tempfile::tempdir().unwrap();
        let media_path = dir.path().join("media");
        fs::create_dir_all(&media_path).unwrap();
        let db_path = dir.path().join("data.sqlite3");

        let conn = crate::db::open_migrated_file(&db_path).unwrap();
        let mut importer = Importer::new(conn, media_path.clone(), skip_media);
        importer.import(&fixture(fixture_name)).unwrap();
        drop(importer); // release the connection's lock on the db file

        let conn2 = rusqlite::Connection::open(&db_path).unwrap();
        let days = Activities::new(&conn2).get_published_days().unwrap();
        (dir, media_path, days)
    }

    /// Build a raw tar archive containing a single entry with an arbitrary
    /// name. The `tar` crate's writer refuses to emit `..` in a path, so a
    /// hostile archive has to be assembled by hand (512-byte ustar header +
    /// padded data + two zero end-of-archive blocks). This is what lets the
    /// test exercise a real path-traversal entry through `import()`.
    fn raw_tar_with_entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0"); // mode
        header[108..116].copy_from_slice(b"0000000\0"); // uid
        header[116..124].copy_from_slice(b"0000000\0"); // gid
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes()); // size
        header[136..148].copy_from_slice(b"00000000000\0"); // mtime
        header[156] = b'0'; // typeflag: regular file
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        // Checksum: sum of all header bytes with the checksum field as spaces.
        header[148..156].copy_from_slice(b"        ");
        let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        out.resize(out.len() + (512 - data.len() % 512) % 512, 0); // pad data block
        out.resize(out.len() + 1024, 0); // two zero blocks terminate the archive
        out
    }

    #[test]
    fn import_rejects_zip_slip_tar_entry() {
        let dir = tempfile::tempdir().unwrap();
        // Nest the media path so a bounded number of `../` escapes it while
        // staying inside the tempdir (so a broken guard cannot pollute the fs).
        let media_path = dir.path().join("a/b/c/media");
        fs::create_dir_all(&media_path).unwrap();
        // media_attachments/../../../evil.jpg resolves to media_path's parent.
        let escaped = media_path.parent().unwrap().join("evil.jpg");

        let tar_path = dir.path().join("evil.tar");
        fs::write(
            &tar_path,
            raw_tar_with_entry("media_attachments/../../../evil.jpg", b"pwned"),
        )
        .unwrap();

        let conn = crate::db::open_in_memory().unwrap();
        let mut importer = Importer::new(conn, media_path, false);
        let err = importer.import(&tar_path).unwrap_err();

        assert!(
            err.to_string().contains("path traversal"),
            "expected the zip-slip guard to reject the entry, got: {err}"
        );
        assert!(
            !escaped.exists(),
            "traversal entry must not be written outside the media dir"
        );
    }

    #[test]
    fn import_unsupported_extension_errors() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("not-an-archive.txt");
        fs::write(&txt, b"nope").unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let mut importer = Importer::new(conn, dir.path().join("media"), true);
        let err = importer.import(&txt).unwrap_err();
        assert!(err.to_string().contains("unsupported archive format"));
    }

    #[test]
    fn import_without_actor_json_removes_temporary_media() {
        let dir = tempfile::tempdir().unwrap();
        let media_path = dir.path().join("media");
        fs::create_dir_all(&media_path).unwrap();
        let tar_path = dir.path().join("no-actor.tar");
        fs::write(
            &tar_path,
            raw_tar_with_entry("media_attachments/files/x.jpg", b"data"),
        )
        .unwrap();

        let conn = crate::db::open_in_memory().unwrap();
        let mut importer = Importer::new(conn, media_path.clone(), false);
        importer.import(&tar_path).unwrap();
        drop(importer);

        assert_eq!(
            count_files(&media_path),
            0,
            "media extracted without an actor.json must not be left behind"
        );
        let leftovers: Vec<_> = fs::read_dir(&media_path)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary media directory should be removed, found {leftovers:?}"
        );
    }

    #[test]
    fn import_tar_gz_ingests_outbox_actor_and_media() {
        let (_dir, media_path, days) = import_archive("mastodon-export.tar.gz", false);
        // The tar.gz fixture's outbox spans 23 distinct public days; the first
        // is 2016-11-01 with 7 public activities. Asserting the first bucket
        // exercises date derivation + public filtering + grouping together.
        assert_eq!(days.len(), 23, "tar.gz outbox groups into 23 public days");
        assert_eq!(days[0], ("2016/11/01".to_string(), 7));
        assert!(
            count_files(&media_path) > 0,
            "media attachments should be extracted"
        );
    }

    #[test]
    fn import_zip_ingests_activities() {
        // The .zip fixture is a distinct export (2022-2023). This asserts the
        // by-extension dispatch reaches the zip path and ingests its outbox.
        let (_dir, _media_path, days) = import_archive("mastodon-export.zip", true);
        assert!(!days.is_empty(), "zip outbox should import activities");
        assert_eq!(days[0], ("2022/11/10".to_string(), 1));
    }

    #[test]
    fn import_skip_media_leaves_media_empty() {
        let (_dir, media_path, days) = import_archive("mastodon-export.tar.gz", true);
        assert!(
            !days.is_empty(),
            "activities still imported when media is skipped"
        );
        assert_eq!(
            count_files(&media_path),
            0,
            "skip_media must extract no files"
        );
    }
}
