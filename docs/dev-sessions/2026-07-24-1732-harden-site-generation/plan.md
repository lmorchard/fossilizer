# Plan — Harden site_generator page generation (#74)

**Goal:** Replace panicking `.unwrap()`s in per-day page generation with error propagation (outer loop) + skip-with-warn (actor resolution).

Single phase — small, focused change with a regression test. TDD.

## Phase 1: Propagate errors + skip unresolved actors

**Files:**
- Modify `src/site_generator.rs`:
  - `generate_activities_pages`: `par_iter().for_each(|d| ...unwrap())` → `par_iter().try_for_each(|d| generate_activity_page(...))`.
  - `generate_activity_page`: rebuild the `items` collection to filter public first, then `filter_map` that skips (with `warn!`) activities whose `actor.id()` is `None` or whose actor is absent from `actors`, instead of `.unwrap()`.

**Key changes:**
```rust
// generate_activities_pages
day_entries
    .par_iter()
    .try_for_each(|day_entry| generate_activity_page(config, build_path, tera, actors, day_entry))
```
```rust
// generate_activity_page — items collection
let items: Vec<activitystreams::Activity> = db_activities
    .get_activities_for_day(day)?
    .iter()
    .filter(|activity| activity.is_public())
    .filter_map(|activity| {
        let actor_id = match activity.actor.id() {
            Some(id) => id,
            None => {
                warn!("skipping activity with no actor id on {day}");
                return None;
            }
        };
        let Some(actor) = actors.get(actor_id) else {
            warn!("skipping activity on {day}: actor {actor_id:?} not found");
            return None;
        };
        let mut activity = activity.clone();
        activity.actor = activitystreams::IdOrObject::Object(actor.clone());
        Some(activity)
    })
    .collect();
```

**Test (append to `src/site_generator.rs` `#[cfg(test)] mod tests`):**
`generate_activities_pages_skips_activity_with_missing_actor` — seed an on-disk DB with one public activity, build an **empty** `actors` map, then call `generate_activities_pages`:
- Before the fix: panics on `actors.get(actor_id).unwrap()`.
- After: returns `Ok`, the day page still renders (orphan skipped).

**Verification — automated:**
- [x] New test FAILED before the change (panicked at the `actors.get(...).unwrap()`), PASSES after
- [x] `make test` passes (44 lib tests, +1)
- [x] `make check` passes (rewrote the first `match` as `let...else` per clippy pedantic)

**Verification — manual:**
- [x] `grep -n "unwrap()" src/site_generator.rs` shows unwraps only in the test module; the actor-resolution path is unwrap-free.
