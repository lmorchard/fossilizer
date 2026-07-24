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
