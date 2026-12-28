# For Developers

This section covers information useful for folks aiming to help contribute to or customize this software.

## Getting Started

### Using GitHub Codespaces / Devcontainer

The easiest way to get started with development is to use GitHub Codespaces or a local devcontainer. The repository includes a `.devcontainer` configuration that sets up:

- Rust toolchain with rust-analyzer
- Clippy for linting
- Recommended VS Code extensions
- All necessary dependencies

Simply open the repository in GitHub Codespaces or use VS Code's "Reopen in Container" feature.

### Manual Setup

1. Install Rust via [rustup](https://rustup.rs/)
2. Clone the repository
3. Run `cargo build` to build the project
4. Run `cargo test` to run the test suite

## Crate Documentation

`fossilizer` has not yet been published as a crate, but you can see the module docs here:

- [Crate fossilizer](../doc/fossilizer/index.html)

## Database migrations

Schema changes live in `src/db/migrations/` as `.sql` files and are registered in
`MIGRATIONS` in `src/db.rs`. Every migration is `M::up`: **migrations are
forward-only**. There are no `down` steps and no rollback path, so a mistake in
a released migration has to be corrected by a later migration, not by reverting.

`rusqlite_migration` records progress in SQLite's `user_version` pragma, and
only the count is stored. That has two consequences worth knowing before you
edit a file:

- A migration that has already run is never re-run, so changing its text does
  not affect an existing database. It does affect a fresh install, which
  executes the current text.
- Because forward-only means old text can never be recovered, correcting an
  applied migration in place is acceptable when the correction is equivalent
  for a fresh install and harmless for an existing one — for example, quoting a
  JSON path literal that used to rely on double-quoted string fallback. Treat
  anything else as a new migration.

`src/db.rs` runs the migrations against a fresh in-memory database in tests
(`migrations_apply_with_dqs_disabled`), so a fresh install executes exactly what
the tests see.

## Odds & Ends

- For some details on how SQLite is used here as an ad-hoc document database, check out this blog post on [Using SQLite as a document database for Mastodon exports](https://blog.lmorchard.com/2023/05/12/toots-in-sqlite/). TL;DR: JSON is stored as the main column in each row, while `json_extract()` is used mainly to generate virtual columns for lookup indexes.

- When ingesting data, care is taken to attempt to store JSON as close to the original source as possible from APIs and input files. That way, data parsing and models can be incrementally upgraded over time without having lost any information from imported sources.
