# Period Opening-Hours Format Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `period` accepts an opening-hours style string (`mon-fri 6:30-21:00; sat 8:30-21:00`, `mon 10:00-fri 20:00`, `mon-fri`) next to the existing `from`/`to` mapping.

**Architecture:** A new module `src/events/opening_hours.rs` parses the string into `HoursWindow` values (daily windows on a day set, or a weekly span) and matches them against `now`. `PeriodEvent` holds a list of `PeriodWindow` (the existing mapping window or a `HoursWindow`) and passes when any matches. The mapping form keeps today's semantics but rejects day-list expressions.

**Tech Stack:** Rust, chrono, serde (custom visitors), insta snapshots.

**Spec:** `planning/2026-12-12-weekday-time-expressions-design.md` (Amendment 2). Related, not part of this plan: `planning/2026-12-12-less-templating-design.md` (path-valued `period: data.hours`).

## Global Constraints

- Branch `feat/period-opening-hours`, no worktree (create in Task 1). Conventional commits, rustfmt defaults; CI is `cargo fmt --check`, `cargo clippy`, `./test test_all`.
- Reuse `DaySet` / `split_day_prefix` in `src/events/days.rs`; no change to time/repeat expression parsing.
- Windows are half-open `[start, end)`. Times are clock times `H:MM[:SS]`. Days: day-list syntax of `days.rs` (`mon-fri`, `sat,sun`, `weekdays`, `weekend`, `daily`, full or 3-letter names, case-insensitive).
- Grammar: `window := days | [days] time-time | day time-day time`; windows are separated by `;` in one string; a YAML list may mix strings and `{from, to}` mappings. Spaces around `-` allowed. After the first `time -`, a digit starts a daily window and a letter starts a span.
- End earlier than start crosses midnight and belongs to the start day. Equal start and end, a day list inside a span, unknown day names, non-clock times and empty strings are load errors.
- `{from, to}` mapping keeps today's semantics (parsed once at load, relative phrases and absolute dates). A day **list** prefix (`mon-fri 6:30`, `weekdays`, ...) in it is a load error whose message names the string form. A single day (`monday 10:00`) keeps parsing as today. This is a ruling on the spec's "day prefix": single days stay as they behave on `main`.
- Gherkin `between {from} and {to}` keeps mapping semantics (and the same day-list rejection).

## Review Focus

- `mon-fri 10:00-fri 20:00` (list inside a span) is an error, not a silent daily window.
- `fri 22:00-3:00` matches Saturday 01:00 and not Friday 01:00; `sun 22:00-3:00` matches Monday 01:00.
- `fri 20:00-mon 8:00` wraps the weekend (Saturday noon true, Wednesday false); a span repeats weekly.
- Trailing `;`, empty string, `mon-fri 9:00-9:00` and `25:00-26:00` are errors with a message that shows the offending window.
- `from: mon-fri 6:30` in the mapping errors (message points to the string form) while `from: 1 second ago`, `from: tomorrow` and `from: monday 10:00` still load.

---

### Task 1: Day helpers

**Files:**
- Modify: `src/events/days.rs`, `src/events/time.rs` (`parse_day_list`, use the new helper)

**Interfaces:**
- Produces:
  - `DaySet::single(self) -> Option<chrono::Weekday>`: the day when exactly one bit is set (`Weekday::try_from(trailing_zeros as u8)`).
  - `pub fn parse_day_set(token: &str) -> Result<DaySet, ParseError>`: lowercases and parses a whole day token (`mon-fri`, `weekend`, `sat`); `Err(InvalidFormat)` otherwise.
  - `pub fn has_day_list_prefix(s: &str) -> bool`: true when the first word of `s` is a day *list*: contains `,` or `-` with a day name as its first segment, or is `weekdays`/`weekend`/`daily`. A lone day name (`monday`) is false. It is the check `parse_day_list` does inline today.

- [ ] **Step 1:** `git switch -c feat/period-opening-hours`.
- [ ] **Step 2: Write failing tests** in `days.rs` `mod tests`:
  - `test_single`: `parse_day_set("sat").unwrap().single() == Some(Sat)`; `parse_day_set("mon-fri").unwrap().single() == None`.
  - `test_parse_day_set`: `"Mon,Wed"`, `"weekend"`, `"daily"` parse; `"mon-xyz"`, `"10:00"`, `""` are `Err`.
  - `test_has_day_list_prefix`: true for `"mon-fri 9:00"`, `"weekdays"`, `"sat,sun 8:00"`; false for `"monday 10:00"`, `"sat 11:00"`, `"2024-01-05 10:00"`, `"in 2 hours"`.
- [ ] **Step 3:** Run `cargo test days::` — expect FAIL (functions missing).
- [ ] **Step 4:** Implement the three items in `days.rs`; make `parse_day_list` in `time.rs` call `has_day_list_prefix`.
- [ ] **Step 5:** Run `cargo test` — expect all PASS (existing time tests prove the refactor).
- [ ] **Step 6:** `cargo fmt && git add -A src && git commit -m "refactor(time): expose day set helpers"`

### Task 2: Opening-hours window parser and matcher

**Files:**
- Create: `src/events/opening_hours.rs`
- Modify: `src/events/mod.rs` (`pub mod opening_hours;`)

**Interfaces:**
- Consumes: `DaySet`, `split_day_prefix`, `parse_day_set`, `DaySet::single` (Task 1).
- Produces:
  - `#[derive(Debug, Clone, Serialize, Deserialize)] #[serde(untagged)] pub enum HoursWindow { Daily { days: DaySet, hours: Option<(NaiveTime, NaiveTime)> }, Span { from_day: Weekday, from: NaiveTime, to_day: Weekday, to: NaiveTime } }` (`hours: None` means the whole day).
  - `pub fn parse_hours(s: &str) -> Result<Vec<HoursWindow>, String>`: splits on `;` (a trailing `;` is allowed, an empty result is an error); the `String` error names the offending window and why.
  - `HoursWindow::matches(&self, now: NaiveDateTime) -> bool`:
    - `Daily` with hours `(from, to)`, `from < to`: `days.contains(now.weekday()) && from <= time < to`.
    - `Daily` with `from > to`: `(today in days && time >= from) || (yesterday in days && time < to)`.
    - `Daily` without hours: `days.contains(now.weekday())`.
    - `Span`: week position = `num_days_from_monday * 86_400 + num_seconds_from_midnight`; with `start <= end`: `start <= pos < end`, else `pos >= start || pos < end`.
  - Time parsing accepts `H:MM` and `H:MM:SS` (check `9:00` with a test; chrono parse is lenient with one digit).

- [ ] **Step 1: Write failing tests** in `opening_hours.rs`. Use 2026-12-14 (Monday) as the reference week:
  - `test_parse_forms`: `"mon-fri 9:00-15:00"`, `"mon-fri"`, `"9:00-15:00"`, `"mon 10:00-fri 20:00"`, `"mon 10:00 - fri 20:00"`, `"mon-fri 6:30-21:00; sat 8:30-21:00"` (2 windows), trailing `;` parse.
  - `test_parse_errors`: `""`, `";"`, `"mon-fri 10:00-fri 20:00"`, `"mon-fri 9:00-9:00"`, `"25:00-26:00"`, `"mon-xyz 9:00-10:00"`, `"9:00"`; each error string contains the offending window text.
  - `test_matches_daily`: `mon-fri 9:00-15:00`: Mon 09:00 true, Mon 15:00 false, Sat 10:00 false; `mon-fri` all day: Fri 23:59 true, Sat false; `9:00-15:00` every day.
  - `test_matches_midnight_crossing`: `fri 22:00-3:00`: Fri 23:00 true, Sat 01:00 true, Fri 01:00 false, Sat 23:00 false; `sun 22:00-3:00`: Mon 01:00 true.
  - `test_matches_span`: `mon 10:00-fri 20:00`: Mon 09:59 false, Mon 10:00 true, Wed 03:00 true, Fri 19:59 true, Fri 20:00 false, Sat noon false; `fri 20:00-mon 8:00`: Sat noon true, Mon 07:59 true, Mon 08:00 false, Wed false.
- [ ] **Step 2:** Run `cargo test opening_hours` — expect FAIL.
- [ ] **Step 3:** Implement. Parse each window: if the whole trimmed lowercase text is a day token (`parse_day_set` ok) it is days-only; else `split_day_prefix` gives `(days, rest)` or no days; split `rest` on the first `-` into `a`/`b`; if `b` starts with a letter it is a span (`a` needs a single `from_day` from the prefix, `b` goes through `split_day_prefix` and needs a single day); otherwise both are clock times.
- [ ] **Step 4:** Run `cargo test opening_hours` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(period): add opening hours window parser"`

### Task 3: Period integration

**Files:**
- Modify: `src/events/period.rs`, `src/definitions/period.rs`, `src/executors/queue.rs` (only if the debug log needs it)

**Interfaces:**
- Consumes: `parse_hours`, `HoursWindow` (Task 2), `has_day_list_prefix` (Task 1).
- Produces:
  - `#[serde(untagged)] pub enum PeriodWindow { Instants(ExecutionPeriod), Hours(HoursWindow) }`; `PeriodEvent(Vec<PeriodWindow>)`; `PeriodEvent::new(ExecutionPeriod)` kept (wraps `Instants`); `is_within_period` is true if any window matches (`Instants` uses today's `ExecutionPeriod::matches`); `reset` resets only `Instants` windows; `Display` lists windows.
  - `Deserialize for PeriodEvent` accepts a string (`parse_hours`), a `{from, to}` mapping, or a sequence whose items are strings or mappings; errors keep their own message (use a small `PeriodItem` visitor for items, not an untagged enum). Empty sequence is an error.
  - `ExecutionPeriod` `from`/`to` deserialization rejects a day-list prefix with a message naming the string form (`period: mon-fri 6:30-21:00`). The gherkin `create_event` rejects the same.

- [ ] **Step 1: Write failing tests** in `period.rs` `mod tests`, with the reference week 2026-12-14:
  - `test_period_string_from_yaml`: `serde_yaml::from_str::<PeriodEvent>("mon-fri 6:30-21:00; sat 8:30-21:00")` passes Mon 07:00, fails Mon 22:00, Sat 09:00 true, Sun 09:00 false.
  - `test_period_list_mixes_strings_and_mappings`: `- mon-fri 6:30-21:00` plus `- {from: 1 second ago, to: in 1 second}` parses, and `now()` passes via the mapping.
  - `test_period_mapping_unchanged`: the existing mapping tests still pass untouched.
  - `test_period_mapping_rejects_day_list`: `from: mon-fri 6:30\nto: 21:00` and `from: weekdays 6:30\nto: 21:00` are errors whose message contains `period: mon-fri`; `from: monday 10:00\nto: tomorrow` still parses.
  - `test_period_empty_list_is_an_error` keeps passing.
  In `definitions/period.rs` add `test_create_event_rejects_day_list`: `between "mon-fri 9:00" and "22:00"` is an error.
- [ ] **Step 2:** Run `cargo test period` — expect the new tests FAIL.
- [ ] **Step 3:** Implement the interfaces; add `visit_str` to the period visitor; wrap the `from`/`to` deserializer of `ExecutionPeriod` (around `str_to_time`) with the day-list check; reject in the gherkin `create_event`.
- [ ] **Step 4:** Run `cargo test` — expect PASS; if the mqtt insta snapshot changes, review that only the intended shape changed and accept it.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(period): accept opening hours strings"`

### Task 4: Schema, docs and CI

**Files:**
- Modify: `README.md` (section "Allow event only for specific times"), `CHANGELOG.md`, `hvents.schema.events.json` (`period`), `examples/scheme.events.yaml`

- [ ] **Step 1:** README: document the string forms and rules from the spec (copy the example block from Amendment 2), the mapping form for date and time only, and that day lists in the mapping are rejected.
- [ ] **Step 2:** CHANGELOG `Unreleased`: Added — period opening-hours strings; Changed — day-list expressions in a period `from`/`to` mapping are now rejected (they silently resolved to a fixed date before).
- [ ] **Step 3:** Schema: `period` is `oneOf` string, mapping `{from, to}`, or array of (string or mapping). Keep the JSON valid and indented like the file. Update `examples/scheme.events.yaml` to `period: mon-fri 23:00-5:00` style.
- [ ] **Step 4:** Run `cargo fmt --check && cargo clippy && cargo test` — expect clean. Run `./test test_all`; if mosquitto is missing run the non-mqtt integration tests individually (`test_command test_file_changes test_api test_reschedule test_schedule_on_crash test_time_stack test_time_self_chain test_event_queue_does_not_block test_merge_policies test_many_events`) and say so.
- [ ] **Step 5:** `git add -A README.md CHANGELOG.md hvents.schema.events.json examples && git commit -m "docs(period): document opening hours format"`
