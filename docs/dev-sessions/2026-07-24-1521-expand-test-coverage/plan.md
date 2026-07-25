# Expand Test Coverage — Implementation Plan

**Goal:** Test safety net over site_generator / importer / downloader / instance, plus the minimal production changes that unblock testing (#55 config injection, #49 zip-slip fix, #51 download-failure surfacing).

**Approach:** Land the coverage reachable today first (importer, downloader, config-free site_generator) as a safety net, then do #55 as a compiler-checked behavior-preserving refactor under that net, then add the now-unblocked coverage. `&AppConfig` threaded by reference; global stays only at the CLI boundary.

**Tech stack:** Rust 2021, rusqlite (bundled SQLite + generated columns), tera, tar/zip/flate2, tokio, mockito, `tempfile` (new dev-dependency), anyhow.

**Fixtures available** (`src/resources/test/`): `mastodon-export.{tar,tar.gz,zip}`, `actor.json`, `actor-remote.json`, `outbox.json`, `activity-with-attachment.json` (public `Create`, published 2021-07-01), `activity-with-emoji.json`, `mastodon-status-with-attachment{,-legacy}.json`.

**Commit rhythm:** one commit per phase, message `Phase N: <name>`.

---

## Phase 1: In-memory SQLite test helper (foundation)

Add a `#[cfg(test)]` helper that builds an isolated, migrated in-memory DB, so DB-dependent tests are hermetic and parallel-safe. Add `tempfile` dev-dependency for filesystem tests in later phases.

**Files:**
- Modify: `Cargo.toml` — add `tempfile = "3"` under `[dev-dependencies]`.
- Modify: `src/db.rs` — add `#[cfg(test)] pub(crate) fn open_in_memory()` + a small test proving it.

**Key changes:**
```rust
// src/db.rs (test-only, crate-visible)
#[cfg(test)]
pub(crate) fn open_in_memory() -> Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    // NOTE: skip WAL pragma — not applicable to :memory: DBs.
    conn.pragma_update(None, "foreign_keys", "ON")?;
    rusqlite::vtab::array::load_module(&conn)?;
    MIGRATIONS.to_latest(&mut conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::activities::Activities;

    const ACTIVITY_WITH_ATTACHMENT: &str =
        include_str!("./resources/test/activity-with-attachment.json");

    #[test]
    fn in_memory_helper_runs_migrations_and_derives_columns() -> Result<()> {
        let conn = open_in_memory()?;
        let activities = Activities::new(&conn);
        let value: serde_json::Value = serde_json::from_str(ACTIVITY_WITH_ATTACHMENT)?;
        activities.import_activity(&value)?;
        // generated columns compute isPublic + publishedYearMonthDay from json
        let days = activities.get_published_days()?;
        assert_eq!(days, vec![("2021/07/01".to_string(), 1)]);
        Ok(())
    }
}
```

**Verification — automated:**
- [x] `cargo test --locked db::tests::in_memory_helper` passes
- [x] `make test` passes (23 passed, +1)
- [x] `make check` passes

**Verification — manual:**
- [x] Helper is `#[cfg(test)]` only — confirmed `#[cfg(test)] pub(crate) fn open_in_memory` gate.

---

## Phase 2: Downloader — error paths + surface run-loop failures (#51 slice)

TDD the failure surfacing: `Downloader::run` currently discards per-task results (`src/downloader.rs:121`). Make failures observable to the caller (return `Err` after the queue drains if any task failed), and add `execute()` error-path tests. No config involved.

**Files:**
- Modify: `src/downloader.rs` — fix the `join_next` arm to record failures; add tests.

**Key changes:** In `run()` add a failure counter; replace the discarding arm:
```rust
let mut failed = 0usize;
// ...
tokio::select! {
    maybe_joined = workers.join_next(), if !workers.is_empty() => {
        if let Some(joined) = maybe_joined {
            match joined {
                Ok(Ok(_task)) => trace!("Worker done - workers.len() = {}", workers.len()),
                Ok(Err(e)) => { warn!("download task failed: {e:#}"); failed += 1; }
                Err(join_err) => { warn!("download worker panicked: {join_err}"); failed += 1; }
            }
        }
    }
    // ...unchanged new_task_notify / queue_closed arms...
}
// at the break point (tasks empty && workers empty && should_exit_when_empty):
if failed > 0 {
    bail!("{failed} download task(s) failed");
}
break;
```
Failures are logged and counted; the run drains all work, then surfaces a single `Err` (happy path unchanged — all-success still returns `Ok`). Add `use anyhow::bail;`.

**New tests** (append to existing `#[cfg(test)] mod tests`):
```rust
#[test(tokio::test)]
async fn execute_errors_on_non_2xx() -> Result<()> {
    let mut server = mockito::Server::new();
    let m = server.mock("GET", "/nope").with_status(500).create();
    let dir = tempfile::tempdir()?;
    let task = DownloadTask {
        url: Url::parse(&server.url())?.join("/nope")?,
        destination: dir.path().join("out.txt"),
    };
    assert!(task.execute().await.is_err());
    m.assert();
    Ok(())
}

#[test(tokio::test)]
async fn execute_errors_when_destination_unwritable() -> Result<()> {
    let mut server = mockito::Server::new();
    let m = server.mock("GET", "/ok").with_status(200).with_body("data").create();
    // destination parent is a FILE, so create_dir_all / create must fail
    let dir = tempfile::tempdir()?;
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"x")?;
    let task = DownloadTask {
        url: Url::parse(&server.url())?.join("/ok")?,
        destination: blocker.join("child/out.txt"),
    };
    assert!(task.execute().await.is_err());
    let _ = m; // request may or may not fire depending on ordering
    Ok(())
}

#[test(tokio::test)]
async fn run_surfaces_task_failure() -> Result<()> {
    let mut server = mockito::Server::new();
    let m = server.mock("GET", "/fail").with_status(404).create();
    let dir = tempfile::tempdir()?;
    let downloader = Downloader::default();
    let consumer = downloader.run();
    downloader.queue(DownloadTask {
        url: Url::parse(&server.url())?.join("/fail")?,
        destination: dir.path().join("f.txt"),
    })?;
    downloader.close()?;
    let result = consumer.await?; // JoinHandle -> anyhow::Result<()>
    assert!(result.is_err(), "run() should surface the failed download");
    m.assert();
    Ok(())
}
```

**Verification — automated:**
- [x] `cargo test --locked downloader::` passes (5 tests; existing `test_downloadtasks_producer_consumer` happy path still `Ok`)
- [x] `make test` passes (26 passed, +3)
- [x] `make check` passes

**Verification — manual:**
- [x] Re-read the `run()` loop: failures are counted and drained; `bail` only fires post-loop when `failed > 0`, so an all-success queue still returns `Ok(())`.

---

## Phase 3: Importer — zip-slip fix (#49) + dispatch/actor/outbox/media coverage

TDD the zip-slip fix: a crafted `../`-escaping tar entry must fail the import and write nothing. Then broaden importer coverage using the archive + JSON fixtures. No config (Importer takes explicit params).

**Files:**
- Modify: `src/mastodon/importer.rs` — add a path-safety guard in `handle_media_attachment`; add tests.

**Key changes:** Guard before writing an extracted media file (covers both the `media_attachments` normalized path and the avatar/header direct path):
```rust
fn handle_media_attachment<R>(&self, entry_path: &PathBuf, entry_read: &mut R) -> Result<()>
where R: ?Sized + Read {
    // #49 zip-slip guard: reject entries that escape the media dir.
    use std::path::Component;
    if entry_path.components().any(|c| matches!(
        c, Component::ParentDir | Component::RootDir | Component::Prefix(_)
    )) {
        bail!("unsafe archive entry path (path traversal): {entry_path:?}");
    }
    // ...existing extraction unchanged...
}
```
Add `use anyhow::bail;` (module already imports `anyhow`). The zip path (`enclosed_name()`) already rejects traversal; this closes the tar path.

**New tests** (`#[cfg(test)] mod tests` in importer.rs). Helper to craft a malicious tar in-memory and write it to a temp file:
```rust
use tar::{Builder, Header};
fn write_tar_with_entry(path: &std::path::Path, entry_name: &str, data: &[u8]) {
    let f = std::fs::File::create(path).unwrap();
    let mut b = Builder::new(f);
    let mut h = Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_cksum();
    b.append_data(&mut h, entry_name, data).unwrap();
    b.finish().unwrap();
}
```
Tests:
- `import_rejects_zip_slip_tar_entry`: craft tar with entry `media_attachments/../../../../fossilizer-zipslip-escape.jpg`; `Importer::new(open_in_memory()?, media_dir, false).import(&tar_path)` returns `Err`, and the escaped target path does NOT exist.
- `import_unsupported_extension_errors`: `import()` on a `.txt` path → `Err("unsupported archive format")`.
- `import_tar_gz_fixture_ingests_outbox_and_actor`: import `src/resources/test/mastodon-export.tar.gz` into a temp media dir with `skip_media=false`; assert `Activities::get_published_days()` non-empty (outbox ingested), `Actors::get_actors_by_id()` non-empty (actor ingested), and at least one media file exists under `<media>/<actor-hash>/media_attachments/...`.
- `import_zip_fixture_matches_tar_gz`: import `mastodon-export.zip`; assert the same activity count as the tar.gz import (dispatch-by-extension parity).
- `import_skip_media_leaves_media_empty`: import tar.gz with `skip_media=true`; activities present, media dir has no extracted attachment files.
- `handle_outbox_imports_collection` / `handle_actor_imports_actor` via the fixtures already exercised by the archive tests (documented as covered there — no standalone duplicate).

**Verification — automated:**
- [x] `cargo test --locked importer` — zip-slip test FAILED before the guard, PASSES after (confirmed the vuln)
- [x] `make test` passes (31 passed, +5)
- [x] `make check` passes

**Verification — manual:**
- [x] Escaped file absent after rejected import (asserted `!escaped.exists()` + guard-specific error message).
- [x] Legit tar.gz fixture still extracts media (asserted `count_files(&media_path) > 0`).

**Deviations from plan (all noted):**
- Added a second test helper `db::open_migrated_file(&Path)` (file-backed) alongside `open_in_memory` — `Importer` owns its `Connection`, so a file DB reopened by a second connection is needed to query the import result (in-memory can't be shared).
- The `tar` crate's writer refuses to emit a `..` path, so the zip-slip fixture is a hand-built raw tar (512-byte ustar header) rather than `tar::Builder`.
- Corrected fixture-data assumptions: `mastodon-export.tar.gz` outbox has 23 public days (first `2016/11/01` ×7), and `mastodon-export.zip` is a *distinct* export (2022-2023), so the "dispatch parity" test became "zip ingests activities" instead of a tar/zip equality check.

---

## Phase 4: site_generator — config-free coverage (page planning + index JSON)

Cover the functions that already take explicit params, using the Phase-1 in-memory helper. No production change; no Tera needed (HTML rendering deferred to Phase 6, after `templates::init` is injectable).

**Files:**
- Modify: `src/site_generator.rs` — add `#[cfg(test)] mod tests`.

**Key changes:** none to production code.

**New tests:**
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::db::activities::Activities;

    const ACTIVITY: &str = include_str!("./resources/test/activity-with-attachment.json");

    fn seed_conn() -> rusqlite::Connection {
        let conn = db::open_in_memory().unwrap();
        let value: serde_json::Value = serde_json::from_str(ACTIVITY).unwrap();
        Activities::new(&conn).import_activity(&value).unwrap();
        conn
    }
```
- `plan_activities_pages_builds_day_context`: seed 1 public activity; `plan_activities_pages(&build_path, &Activities::new(&conn))` → one `IndexDayContext` with `current.date == "2021/07/01"`, `current.count == 1`, `current.path == 2021/07/01.html`, `previous`/`next` == `None`.
- `plan_activities_pages_links_prev_next`: seed activities on two distinct days (mutate the fixture's `id` + `published` to a second date); assert two entries with correct `previous`/`next` wiring per the pop/push logic (`src/site_generator.rs:116-121`).
- `generate_index_json_writes_pretty_json`: given a `Vec<IndexDayContext>`, `generate_index_json(&tmp_build, &entries)` writes `index.json`; re-read + `serde_json::from_str::<Vec<IndexDayContext>>` round-trips equal.
- `setup_build_path_creates_and_cleans`: `setup_build_path(&dir, false)` creates it; write a marker file; `setup_build_path(&dir, true)` removes the marker (clean); `setup_build_path(&nonexistent, true)` is `Ok` (NotFound tolerated, `src/site_generator.rs:16-20`).

Use `tempfile::tempdir()` for all build paths.

**Verification — automated:**
- [x] `cargo test --locked site_generator` passes (4 tests)
- [x] `make test` passes (35 passed, +4)
- [x] `make check` passes

**Verification — manual:**
- [x] `generate_index_json` round-trip test parses the written file back into `Vec<IndexDayContext>` and asserts equality — confirms the on-disk shape.

---

## Phase 5: #55 — inject `&AppConfig` (behavior-preserving refactor)

Thread `&AppConfig` through every library function that reads the global; CLI commands fetch `config::config()?` once and pass `&config`. The global singleton + `config::init()` stay. **Opt out of TDD** — pure refactor, verified by the compiler + all Phase 1-4 tests + `tests/exit_code.rs`. No behavior change.

**Files & new signatures:**
- `src/db.rs`: `pub fn conn(config: &AppConfig) -> Result<Connection>`; `pub fn upgrade(config: &AppConfig) -> Result<()>` — drop the internal `config::config()?`, use the param. (Add `use crate::config::AppConfig;`.)
- `src/templates.rs`: `pub fn init(config: &AppConfig) -> Result<Tera>` — use param instead of `config::config()?`.
- `src/site_generator.rs`:
  - `setup_data_path(config: &AppConfig, clean: bool)`
  - `unpack_customizable_resources(config: &AppConfig)`
  - `copy_web_assets(config: &AppConfig, build_path: &PathBuf)`
  - `generate_activities_pages(config: &AppConfig, build_path, tera, actors, day_entries)`
  - `generate_activity_page(config: &AppConfig, build_path, tera, actors, day_entry)` — internal `db::conn()` → `db::conn(config)`. The rayon closure at `:135` captures `config` (`&AppConfig` is `Sync`).
- `src/mastodon/instance.rs`:
  - `build_instance_config_path(config: &AppConfig, instance: &String)`
  - `load_instance_config(config: &AppConfig, instance: &String)`
  - `save_instance_config(config: &AppConfig, instance: &String, instance_config: &InstanceConfig)`

**Caller updates** (fetch `config::config()?` once, pass `&config`):
- `src/cli/build.rs:54,55,50,69` — already has `config`; pass `&config` to `templates::init`, `db::conn`, `copy_web_assets`, `generate_activities_pages`.
- `src/cli/import.rs:29` — already has `config`; `db::conn(&config)`.
- `src/cli/init.rs` — add `let config = config::config()?;`; pass to `setup_data_path`, `db::upgrade`, `unpack_customizable_resources`. (Add `config` to the `use fossilizer::{...}` import.)
- `src/cli/upgrade.rs:9` — add `let config = config::config()?;`; `db::upgrade(&config)`. (Add `config` import.)
- `src/cli/fetch.rs:49,86` — already has `config` (`:20`); `db::conn(&config)` at both sites.
- `src/cli/mastodon.rs:34,49` — add `let config = config::config()?;`; pass to `load_instance_config`/`save_instance_config`. (Import `config`.)
- `src/cli/mastodon/fetch.rs:33` — has `config` (`:29`); `db::conn(&config)`.

**Verification — automated:**
- [x] `cargo build --locked` compiles (compiler confirmed every call site updated)
- [x] `make test` passes (35, all Phase 1-4 tests + `tests/exit_code.rs` unchanged and green)
- [x] `make check` passes (fixed one resulting clippy `unnecessary_wraps`: `build_instance_config_path` became infallible)

**Verification — manual:**
- [x] `grep -rn "config::config()" src/` shows call sites ONLY in `src/cli/*` — no library module reads the global. (`app.rs` uses `config::init`/`config::get`, not `config()`.)
- [x] Real `init` → `import` (tar.gz fixture) → `build` against a scratch dir produced `index.html`/`index.json`/web assets + per-day pages; `index.json` shows `2016/11/01` ×7 (matches importer test).

**Extra deviation:** removing the `config::config()?` from `build_instance_config_path` made it infallible, so it now returns `PathBuf` (not `Result<PathBuf>`) and its two callers drop the `?`.

---

## Phase 6: Now-unblocked coverage — rendering, config-dependent site_generator, instance round-trip

With `&AppConfig` injectable, cover the paths that needed it: HTML rendering via embedded templates, `setup_data_path`/`copy_web_assets` against a temp config, and the instance load/save round-trip.

**Files:**
- Modify: `src/site_generator.rs` — extend `#[cfg(test)] mod tests`.
- Modify: `src/mastodon/instance.rs` — add `#[cfg(test)] mod tests`.

**Key changes:** none to production code.

**site_generator tests** — build config with the embedded "default" theme (no on-disk templates dir → `templates::init` uses embedded templates):
```rust
fn test_config(data: &std::path::Path, build: &std::path::Path) -> crate::config::AppConfig {
    crate::config::AppConfig {
        theme: "default".into(),
        data_path: data.to_path_buf(),
        build_path: build.to_path_buf(),
        ..Default::default()
    }
}
```
- `generate_index_page_renders_html`: `let tera = templates::init(&config)?;` seed entries; `generate_index_page(&build, &entries, &tera)?`; assert `index.html` exists and is non-empty HTML (contains `<html` or a known template token).
- `generate_activity_page_renders_day`: use an on-disk temp DB (`config.database_path()`): open `db::conn(&config)?`, import the activity fixture + `actor.json`, drop the conn; call `generate_activities_pages(&config, &build, &tera, &actors, &day_entries)`; assert `build/2021/07/01.html` exists and contains the actor/content. (`generate_activity_page` reopens its own conn from `config`, so fixtures must be committed to the on-disk temp DB first.)
- `copy_web_assets_uses_embedded_when_no_theme_dir`: temp config, no themes dir on disk → `copy_web_assets(&config, &build)` copies embedded default web assets; assert `build/` gains expected static files (e.g. a `.css` or `.js` present in the embedded default theme's `web/`).
- `setup_data_path_creates_and_cleans`: `setup_data_path(&config, false)` creates `data_path`; marker + `setup_data_path(&config, true)` removes it.

**instance tests:**
- `save_then_load_round_trips`: temp `data_path` config; build an `InstanceConfig` with all fields set (`host`, `client_id`, `client_secret`, `vapid_key`, `access_token`, `created_at`); `save_instance_config(&config, &host, &cfg)?`; `load_instance_config(&config, &host)?` equals the original (derive/compare field-by-field; `InstanceConfig` is not `PartialEq` — assert each field, or add `#[derive(PartialEq)]` if trivially clean).
- `load_missing_returns_new_default`: `load_instance_config(&config, &"absent.example")?` returns `InstanceConfig::new("absent.example")` (host set, all options `None`).

**Verification — automated:**
- [x] `cargo test --locked site_generator` (8) + `cargo test --locked instance` (2) pass
- [x] `make test` passes (41 lib tests, up from the original 22; +1 integration, +1 doc)
- [x] `make check` passes

**Verification — manual:**
- [x] `generate_index_page_renders_html` asserts a non-empty `<html>` document; `generate_activity_page_renders_day` asserts the per-day page renders — plus the Phase-5 real build produced valid pages.
- [x] Total suite grew from 24 → 43 (41 lib + 1 integration + 1 doc), covering all four subsystems.

---

## Plan self-review

- **Spec coverage:** #55 → Phase 5 (+ callers). #49 → Phase 3 (guard + regression). #51 slice → Phase 2. Coverage: importer → P3, downloader → P2, site_generator → P4 (config-free) + P6 (rendering/config), instance → P6. In-memory DB helper → P1. ✓
- **Placeholder scan:** no TBD/TODO; every test names concrete assertions; every signature is spelled out. ✓
- **Type consistency:** `open_in_memory` (P1) reused in P3/P4; `&AppConfig` signatures in P5 match the callers listed; `test_config`/`seed_conn` helpers defined where used. `IndexDayContext` fields (`current/previous/next`, `IndexDayEntry{date,path,count}`) match `contexts.rs`. ✓
- **Known deviations to watch:** (a) WAL pragma skipped for `:memory:` (P1). (b) `InstanceConfig` may need a `PartialEq` derive for the round-trip assert — allowed as trivial, else assert field-by-field (P6). (c) P2 changes run-loop behavior to surface (not abort-on) failures — happy path preserved.
