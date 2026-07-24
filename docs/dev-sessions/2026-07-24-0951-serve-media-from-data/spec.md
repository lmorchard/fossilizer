# Serve Media from `data/` — Design

**Date:** 2026-07-24
**Goal:** Replace the `build/media` symlink (introduced in PR #62) with a `serve`-time route that serves media directly from `data/media`. This removes the symlink machinery entirely and its associated failure modes, at the cost of `build/` no longer being a self-contained servable tree.

## Background

PR #62 moved downloaded media to a durable `data/media` and made `build/media` an
absolute symlink into it, so the generated static site could resolve media under
`build/media`. That symlink turned out to be a persistent source of friction:

- a data-loss bug in the migration branch (fixed, but the logic is delicate);
- an accidental real-repo migration during a smoke test;
- the symlink target is absolute and context-specific, so it dangles on the host
  after an in-container build (and vice versa), and manual edits don't survive the
  next `build` (which re-absolutizes it).

The symlink's only genuine benefit is that `build/` becomes a self-contained
directory any static server can serve. In this project's actual deployment, traffic
is always served **through `fossilizer serve`** (the docker `web` container, or a
reverse proxy in front of it), so that benefit is unused. For external static
hosting, media is consolidated into the published tree at publish time (issue #15),
not relied upon from `build/`.

## Decision

Serve media from `data/media` via a dedicated `serve` route, and stop placing media
in `build/` at all. Retire the symlink.

## Design

### 1. `serve` — two routes (`src/cli/serve.rs`)

```rust
let media = warp::path("media").and(warp::fs::dir(config.media_path()));
let site = warp::fs::dir(build_path);
warp::serve(media.or(site)).run(addr).await;
```

- `/media/*` is served from `config.media_path()` (`data/media`).
- Everything else is served from `build_path` (`build/`).
- The media route is matched first; `build/` handles the rest.

The default theme's templates render media URLs relative to each page
(`site_root` is `../..` for day pages, `.` for the index, so
`media_root = "../../media/<actor_hash>"`). Browsers resolve these against the page
URL before requesting, so the server always receives a root-level `GET /media/...`,
which the top-level route matches. No template changes are required.

Host/port/`--open` behavior is unchanged.

### 2. `build` — no longer touches `build/media` (`src/cli/build.rs`)

`build` stops creating any symlink or media directory under `build/`. Media exists
only in `data/media`. `build/` is purely generated HTML + copied web assets.

### 3. Migration becomes move-only (`src/media.rs`)

The former `ensure_build_media` is reduced to a one-time relocation (rename it to
`migrate_legacy_media(build_path, media_path)`), called once at the start of
`build`:

- `build/media` is a **real directory** → move it into `media_path`
  (non-destructive: keep the ambiguity guard that errors if both the legacy dir and
  `media_path` hold data; keep the cross-filesystem-safe `move_dir` that falls back
  to copy-then-remove only on `ErrorKind::CrossesDevices`).
- `build/media` is a **symlink** (a stale artifact from PR #62, e.g. an
  already-migrated repo) → remove the symlink entry; media is already in
  `media_path`.
- `build/media` is **absent** → nothing to do.

No symlink is ever created. The `symlink_dir` helper and the re-point logic are
removed.

### 4. Safety

With media never under `build/`, `build --clean` (`remove_dir_all(build_path)`)
cannot reach `data/media`. A lightweight regression test asserts `data/media`
survives a clean.

### 5. Configuration — unchanged

`media_path` stays an `Option<PathBuf>` field defaulting to `<data_path>/media`,
overridable via `APP_MEDIA_PATH`. All download call sites already use it.

## The documented quirk

`build/` is **not** a self-contained directory. Media is served separately by
`fossilizer serve` from `data/media`. Consequences to document (code comment on
`serve`, `Changes.md`, session notes):

- Pointing a bare static file server (or `file://`) directly at `build/` will 404
  on media; that server must be given its own `/media` → `data/media` mapping.
- Serving through `fossilizer serve` (the intended deployment) resolves media
  correctly.
- External static hosting requires consolidating media into the published tree
  (issue #15).

## Error handling

- Ambiguous migration (populated real `build/media` **and** populated `media_path`):
  hard error, no clobber (unchanged from #62).
- Cross-filesystem move: copy-then-remove fallback (unchanged from #62).
- Missing `media_path`: created empty by the serve route's `fs::dir` target /
  migration as needed; not an error.

## Testing

- **Two-route serve:** using `warp::test`, assert `GET /media/<file>` is served from
  a temp `media_path` and `GET /<file>` (e.g. `/index.html`) from a temp
  `build_path`, exercising the composed filter directly.
- **Migration (move-only):**
  - legacy real `build/media` with a file, no `media_path` → file ends up in
    `media_path`, `build/media` no longer exists;
  - legacy real dir + empty `media_path` → migrated (not dropped);
  - populated real dir + populated `media_path` → error, nothing destroyed;
  - **stale symlink** at `build/media` → removed, `media_path` untouched;
  - absent `build/media` → no-op.
  - Drop the previous symlink-creation / re-point tests.
- **Clean safety:** `data/media` (outside `build/`) survives `setup_build_path(clean=true)`.
- Existing suite continues to pass.

## Out of scope

- External publishing / media consolidation (issue #15).
- Any change to `fetch`/`import` (they already download to `media_path`).
- Serving media over a non-`/media` URL prefix.

## Migration notes (operators)

- The first `build` after this change relocates a legacy `build/media` into
  `data/media` and removes any stale `build/media` symlink left by PR #62.
- Backup surface remains just `data/`.
- If you front the archive with your own static server pointing directly at
  `build/` (rather than proxying to `fossilizer serve`), add a `/media` →
  `data/media` rule to that server.
