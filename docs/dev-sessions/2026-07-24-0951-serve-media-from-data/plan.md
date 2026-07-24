# Serve Media from `data/` — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the `build/media` symlink (PR #62) with a `serve`-time `/media` route served from `data/media`, stop placing media under `build/`, and reduce the media module to a move-only legacy migration.

**Architecture:** `serve` composes two warp routes — `/media/*` from `config.media_path()`, everything else from `build_path`. `build` no longer touches `build/media`; it only runs a one-time legacy relocation (`migrate_legacy_media`) *before* `setup_build_path` so a `--clean` can't wipe un-migrated media. The symlink creation / re-point / copy-fallback machinery is deleted.

**Tech Stack:** Rust, warp 0.3 (`fs::dir`, filter composition, `warp::test`), `std::fs`, `fs_extra` (cross-fs move), tokio (`#[tokio::test]`).

## Global Constraints

- Media is served from `config.media_path()` (default `<data_path>/media`, override `APP_MEDIA_PATH`) via `warp::path("media").and(warp::fs::dir(media_path))`, matched before the `build_path` route.
- `build/` never contains media (no symlink, no copy). `build --clean` must not be able to reach media.
- `migrate_legacy_media` MUST be non-destructive: error (don't clobber) if both a populated legacy `build/media` and a populated `media_path` exist; treat an empty `media_path` as absent; cross-filesystem-safe move (`move_dir` falls back to copy-then-remove only on `ErrorKind::CrossesDevices`).
- `migrate_legacy_media` runs BEFORE `setup_build_path` in `build`.
- Each task leaves the whole crate compiling and `cargo test` green.
- Tests use per-test temp dirs under `std::env::temp_dir()`; no new dependencies.
- Document the quirk: `build/` is not self-contained; serve via `fossilizer serve` (or map `/media`→`data/media` in an external server); external publishing consolidates media (#15).

## File Structure

- `src/media.rs` (rewrite) — replace `ensure_build_media` with `migrate_legacy_media`; delete `absolutize`, `copy_dir_contents`, `symlink_dir`; keep `dir_has_entries`, `move_dir`, `copy_dir_across`; rewrite the test module.
- `src/cli/build.rs` (modify) — call `migrate_legacy_media` before `setup_build_path` (same task as the rewrite, so the crate keeps compiling).
- `src/cli/serve.rs` (modify) — add a `routes(build_path, media_path)` filter, use it, add a `warp::test` test.
- `Changes.md` (modify) — replace the (unreleased) #62 media bullet with the final behavior.
- `docs/dev-sessions/2026-07-24-0951-serve-media-from-data/notes.md` (create) — session summary.

---

## Task 1: Move-only migration (`src/media.rs`) + rewire `build`

Rewrite the media module and update its single caller in the same task, so the crate compiles at the end of the task.

**Files:**
- Modify (full rewrite): `src/media.rs`
- Modify: `src/cli/build.rs`

**Interfaces:**
- Consumes: `crate::site_generator::setup_build_path` (in a test); `fs_extra`.
- Produces: `pub fn migrate_legacy_media(build_path: &Path, media_path: &Path) -> Result<(), Box<dyn Error>>` (replaces `ensure_build_media`), wired into `build` before `setup_build_path`.

- [ ] **Step 1: Replace the entire contents of `src/media.rs`**

```rust
use std::error::Error;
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
pub fn migrate_legacy_media(build_path: &Path, media_path: &Path) -> Result<(), Box<dyn Error>> {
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
                return Err(format!(
                    "both {link:?} (legacy media directory) and {media_path:?} contain \
                     media; refusing to migrate automatically. Merge them into \
                     {media_path:?}, remove {link:?}, then re-run."
                )
                .into());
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
            return Err(format!(
                "{link:?} exists but is neither a directory nor a symlink; \
                 remove it and re-run."
            )
            .into());
        }
        Err(ref e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(Box::new(e)),
    }
    Ok(())
}

fn dir_has_entries(p: &Path) -> Result<bool, Box<dyn Error>> {
    Ok(fs::read_dir(p)?.next().is_some())
}

/// Move a directory, falling back to copy-then-remove when a plain rename is
/// not possible (e.g. `EXDEV` across filesystems).
fn move_dir(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        // A plain rename only fails to cross filesystems with `CrossesDevices`
        // (EXDEV); fall back to copy-then-remove for that case alone. Any other
        // error (permissions, unexpected state) is real — surface it rather than
        // masking it behind a copy.
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => copy_dir_across(from, to),
        Err(e) => Err(Box::new(e)),
    }
}

fn copy_dir_across(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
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
        crate::site_generator::setup_build_path(&build, &true).unwrap();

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
```

- [ ] **Step 2: Rewire the `build` command**

In `src/cli/build.rs`, replace these two lines:

```rust
    site_generator::setup_build_path(&config.build_path, &clean)?;
    media::ensure_build_media(&config.build_path, &config.media_path())?;
```

with (note the reversed order — migrate first):

```rust
    // Relocate any legacy build/media into the media store BEFORE the
    // (possibly --clean) build-path reset, so a clean never wipes media that
    // hasn't been migrated yet.
    media::migrate_legacy_media(&config.build_path, &config.media_path())?;
    site_generator::setup_build_path(&config.build_path, &clean)?;
```

The `use fossilizer::{config, db, media, site_generator, templates};` import already includes `media`; leave it.

- [ ] **Step 3: Build and run the suite**

Run: `cargo build 2>&1 | tail -5 && cargo test 2>&1 | grep -E "test result|error\["`
Expected: compiles cleanly; media module reports `test result: ok. 8 passed` (7 on non-unix, since `removes_stale_symlink` is `#[cfg(unix)]`); full suite green. (Serve still uses its old single-route `command` here — that's fine, it's replaced in Task 2.)

- [ ] **Step 4: Confirm the symlink machinery is gone**

Run: `grep -rn "ensure_build_media\|symlink_dir\|absolutize\|copy_dir_contents" src/; echo "exit: $?"`
Expected: no matches (the only remaining symlink reference is `std::os::unix::fs::symlink` inside the `removes_stale_symlink` test).

- [ ] **Step 5: Commit**

```bash
git add src/media.rs src/cli/build.rs
git commit -m "refactor: move-only media migration, run it before build clean"
```

---

## Task 2: Two-route `serve` (`src/cli/serve.rs`)

**Files:**
- Modify: `src/cli/serve.rs`

**Interfaces:**
- Consumes: `config.build_path`, `config.media_path()`.
- Produces: `fn routes(build_path: PathBuf, media_path: PathBuf) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone`, used by `command` and the test.

- [ ] **Step 1: Replace the imports and `command`, add `routes` + tests**

Replace the top imports (lines 1-6) with:

```rust
use anyhow::Result;
use clap::Args;
use fossilizer::config;
use std::error::Error;
use std::ffi::OsStr;
use std::net::SocketAddr;
use std::path::PathBuf;
use warp::Filter;
```

Replace the `command` fn body (from `let config = ...` through the `warp::serve(...)` line) so it reads:

```rust
pub async fn command(args: &ServeArgs) -> Result<(), Box<dyn Error>> {
    let open_browser = args.open;

    let config = config::config()?;
    let build_path = config.build_path;
    let media_path = config.media_path();

    let addr = format!("{}:{}", args.host.clone(), args.port);
    let addr: SocketAddr = addr
        .parse()
        .map_err(|e| format!("invalid host/port {addr:?}: {e}"))?;

    let serving_url = format!("http://{}", addr);

    info!(
        "Serving {} (media from {}) at {}",
        build_path.display(),
        media_path.display(),
        serving_url
    );

    if open_browser {
        open(serving_url);
    }

    warp::serve(routes(build_path, media_path)).run(addr).await;
    Ok(())
}

/// Serve `/media/*` from the durable media store and everything else from the
/// generated site. Media lives in `data/media` (see `fossilizer::media`), not
/// under `build/`, so it is served via its own route rather than from disk
/// alongside the HTML. Consequence: `build/` is not a self-contained tree — an
/// external static server must map `/media` to the media store itself.
fn routes(
    build_path: PathBuf,
    media_path: PathBuf,
) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    let media = warp::path("media").and(warp::fs::dir(media_path));
    media.or(warp::fs::dir(build_path))
}
```

Leave the `ServeArgs` struct and the `open` fn unchanged. Add this test module at the end of the file:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fossilizer-serve-test-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn media_served_from_media_path_site_from_build() {
        let root = test_dir("routes");
        let build = root.join("build");
        let media = root.join("media");
        fs::create_dir_all(&build).unwrap();
        fs::create_dir_all(&media).unwrap();
        fs::write(build.join("index.html"), b"SITE").unwrap();
        fs::write(media.join("pic.txt"), b"MEDIA").unwrap();

        let filter = routes(build.clone(), media.clone());

        let media_resp = warp::test::request()
            .path("/media/pic.txt")
            .reply(&filter)
            .await;
        assert_eq!(media_resp.status(), 200);
        assert_eq!(media_resp.body(), &b"MEDIA"[..]);

        let site_resp = warp::test::request()
            .path("/index.html")
            .reply(&filter)
            .await;
        assert_eq!(site_resp.status(), 200);
        assert_eq!(site_resp.body(), &b"SITE"[..]);
    }
}
```

- [ ] **Step 2: Build, test, lint**

Run: `cargo build 2>&1 | tail -5 && cargo test 2>&1 | grep -E "test result|error\[" && cargo fmt --check 2>&1 | tail -3`
Expected: compiles; full suite green including `media_served_from_media_path_site_from_build`; fmt clean.

- [ ] **Step 3: Clippy**

Run: `cargo clippy --all-targets 2>&1 | tail -8`
Expected: no NEW warnings from `serve.rs`. (Two pre-existing warnings — `status.reblog` in activitystreams and `args.theme` in `cli/build.rs` — may exist on the base; leave them.)

- [ ] **Step 4: Commit**

```bash
git add src/cli/serve.rs
git commit -m "feat: serve media from data/media via a /media route"
```

---

## Task 3: Documentation

**Files:**
- Modify: `Changes.md`
- Create: `docs/dev-sessions/2026-07-24-0951-serve-media-from-data/notes.md`

**Interfaces:** none (docs only).

- [ ] **Step 1: Update `Changes.md`**

Read `Changes.md`. In the unreleased `0.5.0` section, the PR #62 media bullet (describing `build/media` as a symlink) is now inaccurate — the symlink never shipped in a release. Replace that single bullet with:

```
- Media now downloads to `data/media` (durable) instead of `build/media`, and
  `fossilizer serve` serves it from there via a `/media` route. `build/` holds
  only generated HTML — media is no longer copied or symlinked into it, so
  `build --clean` never touches media. A legacy `build/media` (including a stale
  symlink from a pre-release build) is relocated to `data/media` on the next
  `build`. Override the location with `APP_MEDIA_PATH`. Note: `build/` is not
  self-contained — serve through `fossilizer serve`, or map your own static
  server's `/media` to `data/media`; external publishing consolidates media at
  publish time (see #15). Operators: back up `data/`.
```

Do not alter other Changes.md entries.

- [ ] **Step 2: Write session notes**

Create `docs/dev-sessions/2026-07-24-0951-serve-media-from-data/notes.md`:

```markdown
# Serve Media from data/ — Session Notes

## What changed
- `fossilizer serve` now serves `/media/*` from `config.media_path()`
  (`data/media`) and everything else from `build/` (`src/cli/serve.rs::routes`).
- `build` no longer places media under `build/` (no symlink, no copy). It runs a
  one-time `media::migrate_legacy_media` BEFORE `setup_build_path`, so a
  `--clean` can't wipe un-migrated legacy media.
- `src/media.rs` reduced to move-only migration: legacy real `build/media` →
  moved into `data/media` (non-destructive, cross-fs safe); stale symlink →
  removed; absent → no-op. Symlink creation / re-point / copy-fallback removed.

## The quirk (intended)
`build/` is not a self-contained tree. Media resolves only when served through
`fossilizer serve` (or an external server configured to map `/media` →
`data/media`). External publishing consolidates media into the published tree
(issue #15). Documented in `serve.rs`, `Changes.md`, here.

## Migration
- First `build` after this relocates a legacy `build/media` into `data/media`
  and removes any stale `build/media` symlink left by the pre-release symlink
  scheme.
- Backup surface remains `data/`.

## Why (supersedes the PR #62 symlink approach)
The absolute symlink was context-specific (dangled across host/container), its
migration logic was delicate (one data-loss bug fixed), and manual edits didn't
survive a rebuild. Serving media from a route removes the whole class of issues;
the only trade-off is that `build/` is no longer independently servable, which
is fine for this project's serve-through-fossilizer deployment.
```

- [ ] **Step 3: Commit**

```bash
git add Changes.md docs/dev-sessions/2026-07-24-0951-serve-media-from-data/notes.md
git commit -m "docs: document serve-from-data media and the build/ quirk"
```

---

## Self-Review Notes

- **Spec coverage:** two-route serve → Task 2; `build` stops touching `build/media` + migrate-before-clean ordering → Task 1 Step 2 (+ tested by `legacy_media_survives_a_clean_build_sequence`); move-only migration incl. stale-symlink removal → Task 1; safety (media outside build survives clean) → Task 1 test; config unchanged (relies on merged #62); documented quirk → Task 2 doc comment + Task 3. All spec sections map to a task.
- **Every task compiles:** Task 1 rewrites `media.rs` and its only caller (`build.rs`) together, so the crate builds at each task boundary — no cross-task compile gap.
- **Type/name consistency:** `migrate_legacy_media(build_path: &Path, media_path: &Path)` defined and called in Task 1. `routes(build_path: PathBuf, media_path: PathBuf)` defined and used within Task 2.
- **No placeholders:** full file content for `media.rs`; complete edits + test for `serve.rs`; exact reorder for `build.rs`.
- **Migration non-destructiveness preserved:** ambiguity guard runs before any move/remove; `remove_dir_all` only on an empty legacy dir or already-empty `media_path`; stale-symlink path uses `remove_file` (entry only, never the target).
