# Weekday Time Expressions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let `time`, `repeat` and `period` use day prefixes such as `mon-fri 10:00`, and let `period` hold several `from`/`to` windows.

**Architecture:** A new `src/events/days.rs` owns the day set and prefix parsing. `ExecuteTime::from_str` strips a day-list prefix and resolves to the next matching instant (`ExecuteTime::DateTime` keeping the original string), so `repeat` recurs through the existing `reset()` re-parse with no executor change. `ExecutionPeriod` gets a `days` field, matched against clock times, and `PeriodEvent` holds a list of windows.

**Tech Stack:** Rust, chrono, serde, `human-date-parser` 0.3, insta snapshots.

**Spec:** `planning/2026-12-12-weekday-time-expressions-design.md`

## Global Constraints

- Work on branch `feat/weekday-time-expressions` (create in Task 1), no new folders or worktree.
- Conventional commits; `cargo fmt` defaults; CI runs `cargo fmt --check`, `cargo clippy`, `./test test_all`.
- No change to `EXECUTION_PERIOD` (1s), cool-down (3s), stacking or merge policies.
- Existing configs behave exactly as before. A single-day expression such as `monday 10:00` keeps going to `human-date-parser` unchanged in `ExecuteTime::from_str`.
- Day names: full or 3-letter, case-insensitive. Keywords: `weekdays`, `weekend`, `daily`. Lists `mon,wed,fri`, ranges `mon-fri` (a range may wrap: `fri-mon`).
- An unrecognised day list is a parse error, never a silent fallback.
- **Scope call (deviates slightly from the design):** after a day-list prefix the remainder must be a clock time (`10:00`, `10:00:30`) or bare `sunrise`/`sunset`. Anything else (`in 2 hours`) is an error, because the library has no way to resolve "the next matching day" for relative phrases.

## Review Focus

- `monday,tuesdya 10:00` (typo in a list) is an error, not "Monday midnight".
- Date-like strings with dashes (`2024-01-05 10:00`) are not mistaken for day ranges.
- A repeat re-armed right after it fires (now = 10:00:00.2) schedules the next matching day, not the same instant.
- A window crossing midnight on the last day of a range (`sun 22:00` to `03:00`) matches Monday 01:00, and does not match Sunday 01:00.
- A day prefix with a non-clock period endpoint (`mon-fri tomorrow`) errors clearly; old single-window configs (`"1 second ago"`, `"tomorrow"`) still pass unchanged.

---

### Task 1: Day set and prefix parser

**Files:**
- Create: `src/events/days.rs`
- Modify: `src/events/mod.rs` (add `pub mod days;`)

**Interfaces:**
- Produces:
  - `pub struct DaySet(u8)` deriving `Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize`
  - `DaySet::ALL: DaySet`, `DaySet::contains(self, day: chrono::Weekday) -> bool`
  - `pub fn split_day_prefix(s: &str) -> Result<Option<(DaySet, &str)>, human_date_parser::ParseError>`: `Ok(None)` when `s` has no day prefix; `Ok(Some((days, rest)))` with `rest` trimmed; `Err(ParseError::InvalidFormat)` for an invalid list. Single days (`sat 11:00`) ARE recognised here; callers decide whether to use them.
  - A first token is a candidate prefix only if its first segment (split on `,` or `-`) is a day name, or the token is `weekdays`/`weekend`/`daily`. This keeps `2024-01-05` out.

- [ ] **Step 1:** `git switch -c feat/weekday-time-expressions`.
- [ ] **Step 2: Write failing tests** in `days.rs` `mod tests`:
  - `test_split_day_prefix_forms`: `"mon-fri 10:00"` → Mon..Fri, rest `"10:00"`; `"Mon,Wed,fri 9:00"` → {Mon,Wed,Fri}; `"weekdays 8:00"` = Mon..Fri; `"weekend 8:00"` = {Sat,Sun}; `"daily 8:00"` = ALL; `"sat 11:00"` = {Sat}; `"fri-mon 7:00"` = {Fri,Sat,Sun,Mon}; `"sunset"`-style rest such as `"weekdays sunset"` gives rest `"sunset"`.
  - `test_split_day_prefix_none`: `"10:00"`, `"in 2 hours"`, `"2024-01-05 10:00"`, `"tomorrow"` → `Ok(None)`.
  - `test_split_day_prefix_invalid`: `"monday,tuesdya 10:00"`, `"mon-xyz 10:00"`, `"mon,,fri 10:00"` → `Err`.
- [ ] **Step 3:** Run `cargo test days::` — expect FAIL (module missing).
- [ ] **Step 4: Implement** `DaySet` as a bitmask over `Weekday::num_days_from_monday()` and `split_day_prefix` per the rules above (split on first whitespace; an empty `rest` is an error).
- [ ] **Step 5:** Run `cargo test days::` — expect PASS.
- [ ] **Step 6:** `cargo fmt && git add -A && git commit -m "feat(time): add day set and day prefix parser"`

### Task 2: Day prefix in `ExecuteTime::from_str`

**Files:**
- Modify: `src/events/time.rs` (`FromStr for ExecuteTime`, tests)

**Interfaces:**
- Consumes: `split_day_prefix`, `DaySet::contains` (Task 1).
- Produces:
  - `fn next_matching(now: NaiveDateTime, days: DaySet, time: NaiveTime) -> NaiveDateTime`: first instant, searching today through today+7, whose weekday is in `days` and which is `> now + EXECUTION_PERIOD`. Pure, so it is testable without the clock.
  - `ExecuteTime::from_str` behaviour: when `split_day_prefix` returns a prefix whose first token is a *list* (contains `,` or `-`, or is a keyword) it is resolved to `ExecuteTime::DateTime((instant, s.to_string()))`. A single-day token (`monday 10:00`, `sat 11:00`) falls through to the existing `human-date-parser` path unchanged. Bare `sunrise`/`sunset` rest uses `crate::sun_time::{sunrise, sunset}` per candidate date with `location()`; missing location is `InvalidFormat`.

- [ ] **Step 1: Write failing tests** in `time.rs` `mod tests`:
  - `test_next_matching`: fixed `now` = Sat 2026-12-12 10:00 with `mon-fri 10:00` → Mon 2026-12-14 10:00; Mon 2026-12-14 09:00 → Mon 10:00 the same day; Mon 10:00:00.2 (just fired) → Tue 2026-12-15 10:00; Fri 10:30 → Mon.
  - `test_parse_day_list_time`: `"mon-fri 10:00".parse::<ExecuteTime>()` is a `DateTime` whose weekday is Mon–Fri and time is 10:00; `"monday,tuesdya 10:00"` is `Err`; `"mon-fri in 2 hours"` is `Err`.
  - `test_single_day_unchanged`: `"monday 10:00"` parses to the same value as before this change (a `DateTime` on a Monday at 10:00).
  - `test_day_list_reset`: `.reset()` of a parsed `"mon-fri 10:00"` is again a `DateTime` on a matching day.
  - `test_day_list_sunset`: with `init_location` set (see existing sun tests), `"weekdays sunset"` resolves to a weekday.
- [ ] **Step 2:** Run `cargo test events::time` — expect the new tests FAIL.
- [ ] **Step 3: Implement** `next_matching` and the prefix branch at the top of `from_str`.
- [ ] **Step 4:** Run `cargo test` — expect all PASS (existing time and executor tests included).
- [ ] **Step 5:** `cargo fmt && git add -A && git commit -m "feat(time): support weekday lists in time expressions"`

### Task 3: Multi-window period with days

**Files:**
- Modify: `src/events/period.rs`, `src/executors/queue.rs:329-337` and its tests (`:511-550`, `:738-743`)

**Interfaces:**
- Consumes: `split_day_prefix`, `DaySet` (Task 1).
- Produces:
  - `ExecutionPeriod { pub days: DaySet, pub from: ExecuteTime, pub to: ExecuteTime }` (Serialize kept).
  - `ExecutionPeriod::new(from: ExecuteTime, to: ExecuteTime) -> Self` (days = `ALL`).
  - `ExecutionPeriod::parse(from: &str, to: &str) -> Result<Self, ParseError>`: strips an optional day prefix from `from` (single days allowed) and parses the rest with `ExecuteTime::from_str`. A prefix on `to`, or a prefix with a `from`/`to` that is not `ExecuteTime::Time`, is an error. Deserialises from `{from: String, to: String}` through this.
  - `ExecutionPeriod::matches(&self, now: NaiveDateTime) -> bool`: without day restriction identical to today's logic. Otherwise, non-crossing window: `days.contains(now.weekday()) && from <= now.time() < to`. Crossing window (`from > to`): `(days.contains(now.weekday()) && now.time() >= from) || (days.contains((now - 1 day).weekday()) && now.time() < to)`.
  - `PeriodEvent(Vec<ExecutionPeriod>)`: deserialises from one `{from, to}` mapping or a list of them (untagged); `PeriodEvent::new(ExecutionPeriod)` kept; `is_within_period` is true if any window matches; `reset` resets every window; `impl Display for PeriodEvent` lists windows. Remove `from()`/`to()` and update the debug log in `queue.rs` to print `{e}`.

- [ ] **Step 1: Write failing tests** in `period.rs`:
  - `test_period_list_from_yaml`: a YAML list `[{from: "mon-fri 9:00", to: "22:00"}, {from: "sat 11:00", to: "22:00"}]` deserialises (use `serde_yaml` if already a dependency, else `serde_json`) and: Mon 09:00 → true; Mon 08:59 → false; Mon 22:00 → false; Sat 10:59 → false; Sat 11:00 → true; Sun 12:00 → false. Use dates in Dec 2026 (Mon = 2026-12-14).
  - `test_period_single_mapping_still_works`: the existing JSON `{"from":"22:00","to":"3:00"}` cases in the current test still pass unmodified.
  - `test_period_midnight_crossing_with_days`: `sun 22:00`→`3:00`: Sun 23:00 true; Mon 01:00 true; Sun 01:00 false; Mon 23:00 false.
  - `test_period_day_prefix_errors`: `{from:"mon-fri tomorrow", to:"22:00"}` and `{from:"mon 9:00", to:"tue 22:00"}` fail to deserialise.
- [ ] **Step 2:** Run `cargo test period` — expect FAIL.
- [ ] **Step 3: Implement** the types above. Update the two `ExecutionPeriod { from, to }` literals in `queue.rs` tests to `ExecutionPeriod::new(from, to)`.
- [ ] **Step 4:** Run `cargo test` — expect PASS; if insta snapshots changed only by the new `days` field, review and accept with `cargo insta accept`.
- [ ] **Step 5:** `cargo fmt && git add -A && git commit -m "feat(period): support weekday windows and multiple periods"`

### Task 4: Gherkin definition, docs and integration

**Files:**
- Modify: `src/definitions/period.rs`, `README.md` (sections "Schedule at specific time and repeat", "Allow event only for specific times"), `examples/scheme.events.yaml`, `CHANGELOG.md` (Keep a Changelog, Unreleased → Added)
- Test: `src/definitions/period.rs` or the existing gherkin tests next to it

**Interfaces:**
- Consumes: `ExecutionPeriod::parse` (Task 3).

- [ ] **Step 1: Write failing test:** a gherkin step `between mon-fri 9:00 and 22:00` builds a period event that matches Mon 10:00 and not Sat 10:00 (follow the pattern of the existing definition tests).
- [ ] **Step 2:** Run it — expect FAIL.
- [ ] **Step 3:** In `create_event` build the period with `ExecutionPeriod::parse(&c.get_required_as::<String>("from")?, &c.get_required_as::<String>("to")?)`.
- [ ] **Step 4:** Document in README: day prefix forms (list in Global Constraints, including the clock-time/sunrise/sunset restriction), `repeat: mon-fri 10:00`, and the multi-window `period` example from the design. Add a period list to `examples/scheme.events.yaml`. Add a CHANGELOG entry.
- [ ] **Step 5:** Run `cargo fmt --check && cargo clippy && cargo test && ./test test_all` — expect all green.
- [ ] **Step 6:** `git add -A && git commit -m "feat(period): weekday windows in gherkin definition and docs"`
