# Research — codebase seams for test coverage + config injection

Findings from a documentarian pass (neutral, fact-only). File:line refs.

## 1. Global config blast radius

Config API in `src/config.rs`: `init` (77-95), `config` (97-103), `update` (105-114),
`get` (116-122), `try_deserialize` (125-132). Backed by `lazy_static RwLock<AppContext>`
(`src/config.rs:14-18`). **`try_deserialize` has no call sites** (dead code — not our concern).

Call sites by module:

- **app**: `src/app.rs:9` `config::init` (in `init`); `src/app.rs:15` `config::get::<String>("log_level")` (in `init_logging`)
- **db**: `src/db.rs:30` `config::config()` (in `conn`); `src/db.rs:49` `config::config()` (in `upgrade`)
- **site_generator**: `src/site_generator.rs:27` (`setup_data_path`), `:44` (`unpack_customizable_resources`), `:55` (`copy_web_assets`)
- **templates**: `src/templates.rs:17` `config::config()` (in `init`); `:89` in a commented-out test
- **mastodon::instance**: `src/mastodon/instance.rs:35` (in `build_instance_config_path`)
- **cli**: `import.rs:19`, `serve.rs:25`, `build.rs:34` (`update` for `--theme`) + `:40` (`config`), `fetch.rs:20`, `mastodon/fetch.rs:29`

`config::update` used **only** at `build.rs:34` (apply `--theme`).

`AppConfig` path methods (`src/config.rs:53-75`): `media_path`, `database_path` (`data_path/data.sqlite3`),
`config_path`, `themes_path` (`data_path/themes`), `templates_path` (`themes_path/<theme>/templates`),
`web_assets_path` (`themes_path/<theme>/web`).

## 2. Database seam

`db::conn()` — `src/db.rs:29-46`. `pub fn conn() -> Result<Connection>`. Reads global config (`:30`),
derives path via `config.database_path()` (`:32`), `Connection::open` (`:38`), sets WAL +
`foreign_keys=ON` (`:39-40`), loads rarray vtab (`:42`). Returns **owned** `Connection`. No path param.

`db::upgrade()` — `src/db.rs:48-54` — reads config (`:49`), own conn, runs `MIGRATIONS.to_latest`.
Migrations `include_str!`-embedded at `src/db.rs:15-26`.

Connection ownership:
- `Activities<'a>` borrows `&'a Connection` — `src/db/activities.rs:57-64` (`Activities::new(conn)`)
- `Actors<'a>` borrows `&'a Connection` — `src/db/actors.rs:8-15` (`Actors::new(conn)`)
- `Importer` **owns** its `Connection` — `src/mastodon/importer.rs:20-28`

**No existing in-memory/temp SQLite test.** `Connection::open_in_memory` used nowhere.
`src/db/activities.rs:404-494` tests only serde/JSON transforms — no DB connection.

## 3. Templates / Tera seam

`templates::init()` — `src/templates.rs:16-41`. `pub fn init() -> Result<Tera>`. Reads config (`:17`),
uses `config.templates_path()`. If dir exists → `Tera::new(glob)` from filesystem (`:23-28`);
else `Tera::default()` + embedded via `templates_source(&config.theme)` (`:32-34`). Registers
`sha256` + `urlpath` filters (`:37-38`).

`render_to_file` — `src/templates.rs:58-72`. `pub fn render_to_file(tera, file_path, template_name, context: impl Serialize)`.
Creates parent dir, renders, writes. **Does NOT read config.** Called at `site_generator.rs:171, 196`.

## 4. Themes seam

`src/themes.rs`, rust-embed `ThemeAsset` `#[folder = "src/resources/themes"]` (`:6-8`).
- `copy_embedded_themes(path)` (`:10-13`) — explicit path, no config
- `copy_embedded_web_assets(theme_prefix, path)` (`:15-19`) — explicit args, no config
- `templates_source(theme_prefix)` (`:21-41`) — explicit prefix, no config
Config read happens in `site_generator` (`:49, :66`), not in `themes.rs`.
Generic helper `util::copy_embedded_assets<A: RustEmbed>(output_path, strip_prefix)` — `src/util.rs:21-43`.

## 5. CLI wiring / init seam

Startup: `main.rs:22` → `cli::execute()` (`src/cli.rs:52-70`) → resolves config_path (default
`./data/config.toml`) → `app::init(config_path)` (`cli.rs:60`) → `config::init` (`app.rs:9`) =
**the single normal-startup population of the global config** → dispatch subcommand.

`build.rs::command` (`:27-81`) sequence: apply `--theme` via `config::update` (`:34-38`) →
`config::config()` (`:40`) → `media::migrate_legacy_media` (`:46`) → `setup_build_path` (`:47`) →
`copy_web_assets` (`:49-51`) → `templates::init()` (`:54`) → `db::conn()` (`:55`) →
`Activities::new` / `Actors::new` (`:56-57`) → `get_actors_by_id` (`:59`) →
`plan_activities_pages` (`:60`) → `generate_index_page` (`:63`) → `generate_index_json` (`:66`) →
`generate_activities_pages` (`:69-74`).

**`generate_activity_page` opens its OWN `db::conn()`** at `src/site_generator.rs:146` (per rayon worker),
+ builds fresh `Activities` (`:147`) — does not reuse the passed connection.

`init.rs:16-23` — `setup_data_path`, `db::upgrade()`, optional `unpack_customizable_resources`.

## 6. Integration test (`tests/exit_code.rs`)

Single test `exits_nonzero_when_command_fails` (`:9-41`). Runs compiled binary with
`APP_DATA_PATH`/`APP_BUILD_PATH` env → `import /nonexistent...tar.gz` → asserts non-zero exit.
Skips on Unix ENOEXEC (raw OS error 8, qemu case). No fixtures.

## Config-read vs explicit-parameter (target files)

**site_generator.rs** — reads config: `setup_data_path` (27), `unpack_customizable_resources` (44),
`copy_web_assets` (55), `generate_activity_page` indirectly via `db::conn()` (146).
Explicit params (no config): `setup_build_path` (13), `copy_files` (72), `plan_activities_pages` (99),
`generate_activities_pages` (126), `generate_index_page` (185), `generate_index_json` (209).

**importer.rs** — reads **no** config. `Importer::new(conn, media_path, skip_media)` (28-44).
Config read by caller `import.rs`. Tar path: `import_tar` (65) → `handle_entry` (100) →
`handle_media_attachment` (126) joins entry path directly (no `..` check). Zip path uses
`enclosed_name()` (`:87`) which rejects traversal; tar path does not.

**downloader.rs** — reads **no** config. `DownloadTask::execute` (25-43): builds client,
`error_for_status()` (`:32`), writes to `destination`. `Downloader::run` (82) spawns workers;
`join_next()` result **discarded** (`:121`) — per-task failures currently swallowed (that's #51).
Existing `#[cfg(test)]` suite (138-250) uses `mockito` + temp dirs.

**instance.rs** — reads config in `build_instance_config_path` (35, `config.data_path`), used by
`load_instance_config` (41-54) + `save_instance_config` (56-67). `register_client_app` (76-103) no config.
