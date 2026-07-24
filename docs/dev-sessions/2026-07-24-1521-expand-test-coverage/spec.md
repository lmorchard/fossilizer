# Expand Test Coverage (site_generator, importer, downloader, instance) Spec

**Goal:** Build a real test safety net around fossilizer's largest side-effecting subsystems, and land the minimal production changes that unblock testing them — so the reliability issues (#49, #51, #57) can't regress silently.

**Source:** GitHub issue #60 (with #55 and #49 pulled in, plus the "surface failures" slice of #51).

## Current state

Coverage is concentrated in the parsing layer (`activitystreams`, schema-upgrade serde). The
side-effecting subsystems are largely untested. Key seams (see `research.md` for full file:line map):

- **Global config** is a process-wide `lazy_static RwLock<AppContext>` (`src/config.rs:14-18`). ~15 call
  sites read it via `config::config()`; only `src/cli/build.rs:34` mutates it (`update`, for `--theme`).
  Library functions read the singleton directly, so unit tests can't construct isolated config (the #55
  problem). `config::try_deserialize` is dead code (no call sites).
- **db::conn()** (`src/db.rs:29-46`) reads global config for the DB path, returns an owned `Connection`.
  `Activities`/`Actors` borrow `&Connection`. **No in-memory SQLite test exists anywhere.**
- **site_generator**: `plan_activities_pages`, `generate_index_page`, `generate_index_json`,
  `setup_build_path`, `copy_files` already take explicit params; `setup_data_path`,
  `unpack_customizable_resources`, `copy_web_assets` read config; `generate_activity_page`
  (`src/site_generator.rs:146`) opens its own `db::conn()` per rayon worker.
- **importer** reads no config (`Importer::new(conn, media_path, skip_media)`). The **tar** path
  (`import_tar`→`handle_entry`→`handle_media_attachment`) joins entry paths directly with no `..` check
  — the zip-slip hole (#49). The **zip** path is already safe via `enclosed_name()` (`src/mastodon/importer.rs:87`).
- **downloader** reads no config. `DownloadTask::execute` already returns `Err` on non-2xx
  (`error_for_status()`, `src/downloader.rs:32`). `Downloader::run` **discards per-task JoinHandle
  results** (`src/downloader.rs:121`) — per-task failures are silently swallowed (the #51 surfacing bug).
- **instance** reads config for `data_path` in `build_instance_config_path` (`src/mastodon/instance.rs:35`),
  used by `load_instance_config`/`save_instance_config`.
- **templates::init()** reads config; `render_to_file` does not (pure — `src/templates.rs:58-72`).

## Desired end state

1. **Config injectable (#55).** Library functions that need config take `&AppConfig` explicitly.
   The global singleton remains, populated once by `config::init()` at startup; CLI commands call
   `config::config()?` once at the boundary and pass `&config` down. No library code reads the global.
2. **Zip-slip fixed (#49).** The tar import path rejects any entry that escapes the media dir
   (a component of `ParentDir`, `RootDir`, or `Prefix`), returning an `Err` that aborts the whole import.
   A regression test with a crafted `../` tar entry proves it (fails before the fix, passes after).
3. **Download failures surfaced (#51 slice).** `Downloader::run` no longer silently drops per-task
   errors; a failed download is observable to the caller. Tested.
4. **Coverage** across the four subsystems:
   - **importer**: extension dispatch, zip-slip regression, actor/outbox handling, media path normalization.
   - **downloader**: `execute` error paths (non-2xx, unwritable destination) + run-loop failure surfacing.
   - **site_generator**: page planning, index HTML/JSON generation, per-day page rendering, asset copying.
   - **instance**: config load/save round-trip.
5. `make check` and `make test` green; the full test suite grows meaningfully beyond today's 24.

## Design decisions

- **Decision:** Inject config as `&AppConfig` threaded through the ~10 functions that need it.
  - **Why:** Smallest change that unblocks isolated, parallel-safe unit tests; idiomatic Rust DI;
    compiler-checked so the refactor is behavior-preserving. `&AppConfig` is `Sync`, so the rayon
    workers in `generate_activities_pages` can borrow it — no `Arc` needed.
  - **Rejected:** `Arc<AppConfig>` (adds clone/Arc noise for a sharing need nothing here has);
    test-only global setter (keeps the shared-global order-dependence that blocks parallel tests).
  - **Deferred (documented, not done):** graduating to an `AppContext`/services struct that bundles
    config + db + tera. That's the maintainable-at-scale shape, but over-engineering now; `&AppConfig`
    threading is a mechanical stepping stone toward it. Revisit if parameter drilling gets noisy.
- **Decision:** Zip-slip → **bail** (fail the whole import) on a traversal entry.
  - **Why:** A crafted `../`/absolute entry is a security event, not a recoverable data hiccup; failing
    loudly is safer than partial extraction. Mirror the zip path's implicit rejection with an explicit one.
  - **Rejected:** skip-entry-and-warn (gives a hostile archive partial success).
- **Decision:** Fix the `Downloader::run` error swallowing now (the #51 surfacing slice only).
  - **Why:** It's a one-loop change directly in the coverage path, and testing "current behavior" would
    mean asserting a known bug. Surface per-task failures so the caller/test can observe them.
  - **Rejected:** deferring the entire behavior to #51 (would force tests to codify the bug).
- **Decision:** Add a `#[cfg(test)]` in-memory SQLite helper (open_in_memory + run embedded `MIGRATIONS`
  + load rarray vtab) to build isolated DBs for db-dependent tests.
  - **Why:** No such helper exists; `plan_activities_pages` and per-day rendering need a real schema with
    fixture rows. Keeps DB tests hermetic and parallel-safe (each test its own connection).

## Patterns to follow

- **Existing test style:** `mockito` + temp dirs for downloader (`src/downloader.rs:138-250`); serde-only
  unit tests (`src/db/activities.rs:404-494`); `AppConfig { ..Default::default() }` construction in
  config tests (`src/config.rs:138-155`).
- **Embedded migrations** for the in-memory DB helper: `src/db.rs:15-26` (`include_str!` + `MIGRATIONS.to_latest`).
- **rust-embed themes** for template/asset tests: `ThemeAsset` (`src/themes.rs:6-8`),
  `templates_source(theme_prefix)` (`src/themes.rs:21-41`), `render_to_file` is pure (`src/templates.rs:58-72`).
- **Path-component inspection** for the zip-slip check: `std::path::Component` matching, mirroring the
  existing `skip_while` over components in `handle_entry` (`src/mastodon/importer.rs:109-114`).
- **anyhow everywhere**; `bail!`/`anyhow!` with `.context(...)` per project CLAUDE.md.
- **Integration test** precedent: `tests/exit_code.rs` drives the real binary via `APP_*` env vars.

## Sequencing

Refactors are safest with tests already present, but #60 says some tests need #55 first. Resolution —
three ordered phases (details in `plan.md`):

1. **Baseline coverage reachable today** (no #55): importer (incl. zip-slip fix + regression via TDD),
   downloader (execute error paths + run-loop surfacing fix), and the config-free site_generator
   functions (`plan_activities_pages`, `generate_index_page`, `generate_index_json`) using the new
   in-memory DB helper. Establishes the safety net.
2. **#55 config injection** as a compiler-checked, behavior-preserving refactor: thread `&AppConfig`
   through db::conn/upgrade, site_generator `setup_*`/`copy_web_assets`/`unpack`/`generate_activity_page`,
   `templates::init`, instance load/save; update CLI callers to fetch-once-and-pass. Existing tests +
   `tests/exit_code.rs` + phase-1 tests verify no behavior change.
3. **Now-unblocked coverage:** `generate_activity_page` rendering, `setup_data_path`/`copy_web_assets`
   against a temp `AppConfig`, and instance load/save round-trip.

## What we're NOT doing

- **Not** the rest of #51: no request timeouts, no shared/reused reqwest client, no streaming-to-disk.
  Only the run-loop failure surfacing.
- **Not** #57 (remote-actor URL derivation) — untouched.
- **Not** removing dead code (`config::try_deserialize`) or unrelated clippy/idiom sweeps.
- **Not** the broad `&String`→`&str` / `&PathBuf`→`&Path` signature sweep (deferred project-wide).
- **Not** an `AppContext`/services-struct refactor (documented as a future step only).
- **Not** changing user-visible CLI behavior, output format, or the on-disk data/build layout.
- **Not** end-to-end golden-file tests of full site builds; unit/functional coverage of the seams instead.

## Open questions

None blocking. Default assumptions if a detail surfaces during execution:
- If threading `&AppConfig` into `db::conn` proves awkward for a caller, `db::conn` may instead take the
  derived `db_path: &Path` — still injection, no global read. (Default: try `&AppConfig` first.)
- Media-path-normalization test asserts the documented `media_attachments`-prefix-stripping behavior
  (`src/mastodon/importer.rs:107-114`) as-is; if it reveals a bug, file separately rather than fixing here.
