# Stackable, Restorable Time Events Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let the same time/repeat event be pending many times (each with its own data and metadata), and restore every pending instance after a crash.

**Architecture:** The queue gives every time/repeat event without an `event_id` a unique instance id (`{name}_{unix_nanos}`) that travels with the event. The timer executor keys its pending map, cool-down and db record on that id, so same id overwrites and different ids coexist. Records live under a `timers/` key prefix; a new `KeyValueStore::list(prefix)` lets startup restore all of them.

**Tech Stack:** Rust, serde_json, indexmap, chrono. No new dependencies.

**Spec:** `planning/2026-11-28-stackable-time-events-design.md`

## Global Constraints

- Instance id format: `{name}_{unix_nanos}`. No counter, no new dependency.
- Explicit `event_id` is used verbatim and overwrites the pending event with that id.
- db key for a pending timer: `timers/{event_id}`.
- Cool-down (`COOL_DOWN_DURATION` 3000 ms) and execution period (`EXECUTION_PERIOD` 1000 ms) are unchanged.
- `Time` (time-of-day) events never expire; `DateTime`/`Date` events expire per `TimeEvent::expired`.
- Old records stored under bare ids are not migrated.
- Conventional commits. CLAUDE.md rules: `cargo fmt --check`, `cargo clippy` and `./test test_all` must pass (CI).
- Changelog file in this repo is named `CHAGELOG.md` (sic), keep-a-changelog format.

## Review Focus

1. Two pushes of the same event within the cool-down window both fire (cool-down must not block distinct instances). Pinned in Task 3.
2. A repeat event re-queues with the same id: one db record, no duplicate, cool-down still prevents an immediate re-fire. Pinned in Task 3.
3. Restore must ignore non-timer keys (for example the queue state key) and drop expired records. Pinned in Tasks 1 and 4.
4. Event names containing `/`, `\` or `%` must round-trip through `list`. Pinned in Task 1.
5. A `start_with` time event that was restored must not be started a second time. Pinned in Task 4.

---

### Task 1: `KeyValueStore::list`

**Files:**
- Modify: `src/database.rs` (trait, `Store`, `filesystem::FileSystem`, tests)

**Interfaces:**
- Produces: `fn list(&self, prefix: &str) -> Vec<String>` on trait `KeyValueStore`. Returns the full, unescaped keys that start with `prefix`, in no guaranteed order. Implemented for `Store` (dispatching to `Dir` and `Memory`).

- [ ] **Step 1: Write the failing tests** in `src/database.rs` tests module:
  - `test_list_memory`: insert `timers/a`, `timers/b`, `state`; `list("timers/")` sorted equals `["timers/a", "timers/b"]`.
  - `test_list_filesystem_escaped_keys`: temp dir store (same pattern as `test_filesystem_key_with_slash`); insert `timers/run a/b \ 100%` and `other`; `list("timers/")` equals `["timers/run a/b \\ 100%"]`; clean up dir.
- [ ] **Step 2: Run** `cargo test database::` and confirm FAIL (method not found).
- [ ] **Step 3: Implement** `list` on the trait and both stores. For the filesystem store read the directory and unescape file names (`%2F` to `/`, `%5C` to `\`, then `%25` to `%`, in that order); filter with `starts_with(prefix)` on the unescaped key. Skip entries that are not valid UTF-8.
- [ ] **Step 4: Run** `cargo test database::` and confirm PASS.
- [ ] **Step 5: Commit** `feat(database): list keys by prefix`

### Task 2: Instance id assignment in the queue

**Files:**
- Modify: `src/events/time.rs` (helper on `TimeEvent`)
- Modify: `src/executors/queue.rs` (`EventType::Time` and `EventType::Repeat` arms near line 340; unit tests near line 580)

**Interfaces:**
- Produces: `TimeEvent::ensure_event_id(&mut self, name: &str)` in `src/events/time.rs`. If `event_id` is `None`, sets it to `format!("{name}_{nanos}")` where `nanos` is `chrono::Utc::now().timestamp_nanos_opt()` (fall back to `0` is not allowed; use `.expect`). Does nothing if an id is already set.

- [ ] **Step 1: Write the failing tests**
  - In `src/events/time.rs`: `test_ensure_event_id_generates_unique_ids` (two fresh `TimeEvent`s with the same name get different ids, both starting with `"name_"`) and `test_ensure_event_id_keeps_explicit` (explicit `"abc"` stays `"abc"`).
  - In `src/executors/queue.rs`: update the existing timer test (asserts `event.event_id() == "test1"` at the two places near lines 583 and 592) to assert `event.event_id().starts_with("test1_")`. Keep the explicit-id assertions that exist elsewhere unchanged.
- [ ] **Step 2: Run** `cargo test ensure_event_id executors::queue` and confirm FAIL.
- [ ] **Step 3: Implement** `ensure_event_id` and call it in both queue arms before `e.reset()`, binding the arm pattern as `mut e` and passing `&received.name`.
- [ ] **Step 4: Run** `cargo test` and confirm PASS.
- [ ] **Step 5: Commit** `feat(queue): assign unique instance id to time events`

### Task 3: Executor keyed by instance id, persisted under `timers/`

**Files:**
- Modify: `src/executors/time.rs` (loop body lines 28-91, tests)

**Interfaces:**
- Consumes: `KeyValueStore::{insert, remove, list}` from Task 1; events arrive with ids from Task 2 (tests may still send `event_id: None`, in which case `event_id()` falls back to the name).
- Produces: `pub const TIMER_KEY_PREFIX: &str = "timers/"` and `pub fn timer_key(event_id: &str) -> String` in `src/executors/time.rs` (used by Task 4).

- [ ] **Step 1: Write the failing tests** in `src/executors/time.rs` (use `create_time_event`; share a `Store::in_memory()` clone only where the test inspects the db, otherwise as existing tests do):
  - `test_executor_stacks_events_with_distinct_ids`: send two events named `test1` with ids `test1_1` and `test1_2`, different data, both `next_event: test2`, both due now. Assert two `test2` events arrive, each carrying its own data (`{"a": 1}` and `{"b": 2}` merged as appropriate) and that both arrive within 200 ms of each other (cool-down does not block the second).
  - `test_executor_overwrites_same_explicit_id`: existing `test_executor_overwrite_by_event_id` already covers this; keep it passing unchanged.
  - `test_executor_persists_under_timer_prefix`: schedule a future event with id `abc`; poll the executor's db clone (an `Arc<Mutex<>>` is not available, so run the executor for one iteration via a helper that accepts a `Store` and returns after `timer_rx` closes, or assert through a second `Store::Dir` temp directory shared with the thread) to show the key `timers/abc` exists, and that after the event fires it is gone. Choose the temp-dir approach.
  - `test_executor_repeat_keeps_single_record`: repeat event with id `abc` fires, is re-queued by the test harness back into `timer_tx` (the harness forwards `queue_rx` events of `EventType::Repeat` back to the timer), and the db holds exactly one `timers/` key throughout.
- [ ] **Step 2: Run** `cargo test executors::time` and confirm the new tests FAIL.
- [ ] **Step 3: Implement.** Remove the `get_event_id` branch and its panic in the `timer_rx` loop: `let event_id = time_event.event_id().to_string();`. Replace every db call with `timer_key(&event_id)` (insert, the remove after firing, the remove for expired events). Leave the cool-down keyed by instance id.
- [ ] **Step 4: Run** `cargo test` and confirm PASS.
- [ ] **Step 5: Commit** `feat(time): stack time events by instance id and persist under timers prefix`

### Task 4: Restore all pending timers on startup

**Files:**
- Modify: `src/executors/time.rs` (new function and tests)
- Modify: `src/main.rs` (restore block lines 256-283)

**Interfaces:**
- Consumes: `TIMER_KEY_PREFIX`, `timer_key` (Task 3), `KeyValueStore::{list, get, remove}` (Task 1).
- Produces:
  - `pub fn restore_time_events(database: &mut impl KeyValueStore, now: NaiveDateTime) -> IndexMap<String, ReferencingEvent>` in `src/executors/time.rs`. Loads every `timers/` record, removes expired ones from the db, keys the returned map by the instance id (the key with the prefix stripped).
  - `pub fn is_restored(time_events: &IndexMap<String, ReferencingEvent>, name: &str) -> bool` in `src/executors/time.rs`: true if any restored event has `name`.

- [ ] **Step 1: Write the failing tests** in `src/executors/time.rs`:
  - `test_restore_returns_all_pending_instances`: store two `test1` records (`test1_1`, `test1_2`) and one `Time` event; `restore_time_events` returns three entries keyed by instance id.
  - `test_restore_drops_expired_and_cleans_db`: a `DateTime` event two seconds in the past is not returned and its `timers/` key is removed.
  - `test_restore_ignores_non_timer_keys`: a record under the queue state key is neither returned nor removed.
  - `test_is_restored_matches_by_name`: true for a restored name, false for another.
- [ ] **Step 2: Run** `cargo test executors::time::tests::test_restore` and confirm FAIL.
- [ ] **Step 3: Implement** both functions. In `src/main.rs` replace the per-config-event lookup with `restore_time_events(&mut database, now())`, and in the `start_with` loop replace the `contains_key(event_id)` check with `is_restored(&time_events, name)`.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy` and confirm clean.
- [ ] **Step 5: Commit** `feat(main): restore every pending time event after restart`

### Task 5: Integration test, changelog, final verification

**Files:**
- Modify: `test` (add `test_time_stack`, register it in `test_all`)
- Modify: `CHAGELOG.md`
- Modify: `README.md` only if it documents `event_id` overwrite behavior (grep first)

- [ ] **Step 1: Add `test_time_stack`** following `test_api` style: one trigger event writes via a time event `in 2 seconds` with `next_event: write_to_file`; fire the trigger twice one second apart with different data (use two start events or two mqtt publishes, matching what the other tests in this file already use) and assert the output file contains both payloads. Run `./test test_time_stack` and confirm it fails before Task 2-3 behavior would be present, passes now.
- [ ] **Step 2: Changelog.** Under `## [Unreleased]` add `### Changed`: time/repeat events without `event_id` now stack instead of overwriting; only an explicit `event_id` overwrites. `### Fixed`: all pending time events are restored after a crash. `### Removed`/note: records saved by earlier versions under bare event ids are ignored.
- [ ] **Step 3: Run the full CI set:** `cargo fmt --check && cargo clippy && ./test test_all`. All must pass.
- [ ] **Step 4: Commit** `test: cover stacked time events` and `docs: update changelog`
