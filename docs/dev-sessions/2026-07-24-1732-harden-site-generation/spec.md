# Harden site_generator page generation against malformed data (#74)

**Goal:** A malformed or incomplete import must not crash `build`; `generate_activities_pages` / `generate_activity_page` should surface errors and skip un-resolvable activities instead of panicking.

**Source:** GitHub issue #74 (follow-up from #73's Copilot review).

## Current state

`src/site_generator.rs`:
- `generate_activities_pages` runs `day_entries.par_iter().for_each(|d| generate_activity_page(...).unwrap())` — a failing render panics a rayon worker instead of returning `Err`.
- Inside `generate_activity_page`, actor resolution unwraps: `activity.actor.id().unwrap()` and `actors.get(actor_id).unwrap()`. A public activity with a missing actor id, or whose actor isn't in the passed-in `actors` map, panics mid-build.

The `actors` map comes from `db::actors::Actors::get_actors_by_id` (`src/db/actors.rs`), which already **skips** un-parseable actor rows with a `warn!` — so the DB can legitimately lack an actor an activity references.

## Desired end state

- `generate_activities_pages` propagates a genuine render/IO error via `Result` (rayon `try_for_each`) rather than panicking.
- `generate_activity_page` skips (with a `warn!`) any activity whose actor id is absent or whose actor isn't in the map, rather than unwrapping. A missing actor degrades one activity, not the whole build.
- No `.unwrap()` on the actor-resolution path remains.
- A test proves a day containing an activity with an unresolved actor renders without panic (the activity is skipped).

## Design decisions

- **Skip-with-warn for unresolved actors** (not bail): mirrors the existing resilience in `get_actors` (`src/db/actors.rs:45-48`), and a single orphaned activity shouldn't fail the whole site build. Genuine render/IO failures still propagate as `Err`.
  - **Rejected:** bail on the whole page for a missing actor — too brittle for real-world exports with occasional missing/ un-parseable actors.
- **`par_iter().try_for_each(...)`** to propagate the first real error out of the parallel loop instead of `for_each(...).unwrap()`.

## Patterns to follow

- Skip-with-`warn!` resilience: `src/db/actors.rs:44-48` (`get_actors` skips un-parseable rows).
- `activitystreams::IdOrObject::Object(...)` substitution already used in `generate_activity_page`.

## What we're NOT doing

- Not changing the per-day connection strategy (`generate_activity_page` still opens its own `db::conn(config)`).
- Not touching `plan_activities_pages`, index generation, or any other module.
- Not altering rendered output for well-formed data (behavior-preserving on the happy path).

## Open questions

None.
