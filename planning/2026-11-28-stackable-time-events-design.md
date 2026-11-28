# Stackable, restorable time events

## Intent

An mqtt message can schedule a time event ("run X in an hour") and each message
carries its own data and metadata. Today the scheduler is keyed by `event_id`
(defaulting to the event name), so a second push replaces the first and the
first message's data is lost. Pending time events are also only restored after
a crash if their id matches a config-defined event.

## Goals

- Pushing the same time/repeat event many times keeps every instance, each with
  its own data and metadata.
- An explicit `event_id` still overwrites the pending event with that id.
- Every pending instance is persisted and restored after a crash/restart.
- Cool-down keeps working: a repeat event cannot re-fire in a loop.

## Non-goals

- No change to time parsing, execution period (1s) or cool-down length (3s).
- No change to merge policies or `next_event` chaining.

## Anti-goals

- Cool-down must not block two *different* instances of the same event from
  firing close together.
- Restart must not produce duplicate executions of restored events.

## Approaches considered

- **A. Unique instance id per push, one db record each (chosen).**
- B. One db record holding the whole pending list. Rejected: rewrites
  everything on each change and one bad write loses all timers.
- C. Group by event name (`name -> Vec`). Rejected: awkward cool-down and
  explicit-id overwrite, no better restore.

## Design (A)

**Behavior change:** a `time` event without `event_id` now stacks. Only an
explicit `event_id` overwrites. `repeat` events are unchanged (one pending
instance per name): decided after review, because stacking recurring schedules
multiplies them when an event chains back into itself.

**Re-fire guard:** because each push has a new id, the per-id cool-down cannot
stop a `time` event that chains back into itself. The executor therefore also
remembers event names that fired in the last 3s and ignores a `time` push of
such a name that is already due (inside its 1s execution period). Future-dated
pushes are unaffected. Repeat events are excluded; the per-id cool-down covers
their re-queue.

1. **Instance id.** The queue (`src/executors/queue.rs`, `EventType::Time`
   arm) assigns `event_id = "{name}_{unix_nanos}"`
   when none is set. A nanosecond timestamp needs no counter and no new
   dependency: ids are only assigned on the single queue thread, so two pushes
   cannot share a nanosecond in practice, and ids stay unique across restarts.
   The id lives on the event, so a repeat event's re-queue keeps the same id.
2. **Executor** (`src/executors/time.rs`). Map key and cool-down both use the
   instance id. Same-id push overwrites, different ids coexist. The
   `get_event_id` fallback and its panic go away, since every time event now
   arrives with an id.
3. **Persistence.** Records are stored under a `timers/` key prefix, written on
   schedule and removed on fire/expiry as now. Add
   `KeyValueStore::list(prefix) -> Vec<String>`, implemented for the
   filesystem store (the prefix is encoded in the file name, so match on the
   escaped name) and the in-memory store.
4. **Restore** (`src/main.rs`, around line 255). Replace the per-config-event
   lookup with: list `timers/`, load each, keep it unless expired, remove
   expired records. Time-of-day (`Time`) events never expire.
5. **`start_with` skip.** Today a time event in `start_with` is skipped if it
   was restored. Keep that check, but compare against restored events by name
   so a config-defined start event is not started twice.
6. **Queue-built ids** (`{ref_event}_{suffix}` from `overwrite_event_id`) keep
   working as explicit ids, so they overwrite.

## Constraints

- Linux filesystem store uses one file per key; keys are escaped in `path()`.
- Existing db records saved under the bare id are not migrated. On first
  start after the change they are ignored (the previous keys stay on disk
  until overwritten). Acceptable for a home-automation tool; call out in the
  CHANGELOG.

## Left to the builder

- Exact id format and prefix name, as long as ids are unique across restarts.
- Whether `list` returns keys or loaded values.
- Tests: stacking two pushes with data, explicit-id overwrite, repeat
  cool-down, restore of multiple instances (store round trip), expired
  records dropped on restore, and the `./test` integration suite.
