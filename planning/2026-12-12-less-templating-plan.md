# Less Template Logic Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Express event graphs such as the per-room thermostat with path values, `args`, structured conditions, `next_event` lists, nested `state` blocks and `period: data.hours`, instead of template logic.

**Architecture:** A new `src/resolve.rs` owns the path rules and value resolution (`ResolveContext`). Events gain `args` (declared) and a runtime `incoming_args`. `comparison`, `state`, `next_event` and `period` consume the resolver. A `next_event` list on a source event (mqtt, http, file, time) is delivered through a generated forward event, so executors keep returning one event.

**Tech Stack:** Rust, serde (custom visitors), serde_json/serde_yaml, handlebars (unchanged), insta snapshots.

**Spec:** `planning/2026-12-12-less-templating-design.md` (includes the full target config). Period string format: `planning/2026-12-12-weekday-time-expressions-design.md` Amendment 2 (already merged).

## Global Constraints

- Branch `feat/less-templating`, no worktree (create in Task 1). Conventional commits, rustfmt defaults; CI is `cargo fmt --check`, `cargo clippy`, `./test test_all`. Never run `cargo build --no-default-features` before integration tests: it overwrites `target/debug/hvents`.
- Existing configs behave exactly as before: `metadata`, `next_event_template`, `state.replace`, the flat `comparison` form, `forward_data`, mapping/string `period`.
- Path roots: `data`, `args`, `state`, `segments`, `metadata`. A string is a path when it equals a root or starts with a root and `.`, and contains no whitespace. Everything else is a literal. A string containing `{{` is a template and is rendered by handlebars as today, never treated as a path.
- State stays a flat `IndexMap<String, String>`; `state.sitting_room.temperature` means the flat key `sitting_room.temperature`.
- `args` live for exactly one hop: an event's declared `args` are resolved when it runs and delivered only to its `next_event` target(s).
- Numeric comparison when both operands parse as `f64`, else string comparison. The legacy flat comparison keeps its string comparison.
- `segments.N` is the N-th topic segment of the triggering mqtt message (http: of the url path).
- Narrower than the design on one point (ruling for the builder to ledger): the load warning for look-alike paths fires only when the first segment is within edit distance 1 of a root (`dta.room`, `arg.body`), so literals like `example.com` or `21.5` never warn.

## Review Focus

- `dta.room` warns at load; `example.com`, `21.5`, `hvac/living/set` and `data is ready` do not and stay literals.
- `args` set on event A reach B but not C (`A -> B -> C`); a source event with `args: {room: segments.3}` delivers the right segment.
- `lt: 20.5` against state `"9"` and `"21"` compares numerically; the legacy form still compares `"9" < "15"` as strings; a missing key makes `eq`/`lt` false and `missing` true.
- Fan-out `next_event: [check_cold, check_hot]` runs both gates, each with the same data and args, and passes at most the ones that match; a single name and a template still work.
- `state: {data.room: {power: data.power}}` writes only `sitting_room.power` and leaves `sitting_room.temperature` untouched; an unresolved path logs a warning and skips that key.
- `period: data.hours` with an unparseable or missing value blocks the event with a warning; literal periods are unchanged.

---

### Task 1: Path resolver

**Files:**
- Create: `src/resolve.rs`
- Modify: `src/lib.rs` or `src/main.rs` module list (wherever `renderer` is declared), `src/events/data.rs` (add `args` to `TemplateData`)

**Interfaces:**
- Produces:
  - `pub struct ResolveContext<'a> { pub data: &'a Data, pub args: &'a serde_json::Value, pub state: &'a IndexMap<String, String>, pub metadata: &'a Metadata, pub segments: &'a [String] }`
  - `pub fn is_path(s: &str) -> bool` (rule above)
  - `pub fn near_root(s: &str) -> Option<&'static str>`: the root a look-alike string misspells (first segment before `.`, edit distance exactly 1), else `None`
  - `pub fn lookup(path: &str, ctx: &ResolveContext) -> Option<serde_json::Value>`: `data` is the whole data as JSON (`Json` as is, `String` as a string, `Bytes` as lossy string, `Empty` is `None`), `data.a.b` navigates JSON, `args.x`/`metadata.x` navigate their JSON, `state.a.b` looks up the flat key `a.b` and returns a JSON string, `segments.N` returns the segment as a string
  - `pub fn resolve_value(v: &serde_json::Value, ctx: &ResolveContext) -> Result<serde_json::Value, String>`: string leaves that are paths are looked up (unresolved is `Err` naming the path), other strings are literals, objects and arrays are resolved recursively, object **keys are not resolved**
  - `pub fn flatten_state(tree: &serde_json::Value, ctx: &ResolveContext) -> Vec<Result<(String, String), String>>`: walks a nested mapping; a key that is a path resolves to its string value, other keys are literal segments; segments join with `.`; leaves go through `resolve_value` and become strings (numbers and booleans via `to_string`); null/object leaves are errors
  - `TemplateData` gains `pub args: &'a Value` (serialised so templates can use `{{ args.body }}`)

- [ ] **Step 1:** `git switch -c feat/less-templating`.
- [ ] **Step 2: Write failing tests** in `resolve.rs`: `test_is_path` (true: `data`, `data.room`, `args.body`, `state.a.b`, `segments.3`, `metadata.x`; false: `dta.room`, `database`, `21.5`, `hvac/x`, `data is ready`, `""`); `test_near_root` (`dta.room` -> `data`, `arg.body` -> `args`; `example.com`, `21.5`, `data.room` -> `None`); `test_lookup` (json data field, whole data, args, flat state key via dotted path, segment index, missing key is `None`); `test_resolve_value` (nested object with a path leaf, a literal leaf, a number; unresolved path is `Err` containing the path; keys untouched); `test_flatten_state` (`{data.room: {power: data.power, waiting: "no"}}` with data `{room: "sitting_room", power: "1"}` gives `sitting_room.power = "1"` and `sitting_room.waiting = "no"`; unresolved leaf is an `Err` while its sibling succeeds).
- [ ] **Step 3:** Run `cargo test resolve` — expect FAIL.
- [ ] **Step 4:** Implement. `near_root` uses a small edit-distance helper (no new dependency).
- [ ] **Step 5:** Run `cargo test` — expect PASS (all existing tests; `TemplateData` constructions get `args: &Value::Null`).
- [ ] **Step 6:** `cargo fmt && git add -A src && git commit -m "feat(resolve): add path resolver"`

### Task 2: `args`, resolved `data:` and delivery

**Files:**
- Modify: `src/events/mod.rs` (`ReferencingEvent`, `Events::get_next_event`), `src/executors/queue.rs` (`send_next_event`, template data), `src/executors/mqtt.rs`, `http.rs`, `file.rs`, `evdev.rs`, `time.rs` (delivery call), `src/main.rs` (`validate_events` look-alike warning)

**Interfaces:**
- Consumes: `ResolveContext`, `resolve_value`, `near_root` (Task 1).
- Produces:
  - `ReferencingEvent.args: IndexMap<String, serde_json::Value>` (`#[serde(default)]`, declared in config)
  - `ReferencingEvent.incoming_args: serde_json::Value` (`#[serde(skip)]`, defaults to an empty object; what the previous event delivered)
  - `ReferencingEvent::deliver_to(&self, next: &mut ReferencingEvent, ctx: &ResolveContext) -> Result<(), String>`: resolves `self.args` and the leaves of `self.data` when it is `Data::Json` (strings that are paths only), sets `next.incoming_args`, merges the resolved data into `next` with `next`'s merge policy; an unresolved path is `Err` naming it (caller logs a warning and drops the event)
  - Executors call `deliver_to` where they build the next event today: mqtt with `segments` = topic split on `/` and `data` = the payload, http with url segments, file/evdev/time with empty segments. The queue calls it for every event it processes (including generated forwards); `send_next_event` takes the resolved args.
  - `validate_events` warns (`log::warn!`) for every string leaf in `args`/`data` of an event for which `near_root` is `Some`, naming the event and the string.

- [ ] **Step 1: Write failing tests:**
  - `events/mod.rs` `test_deliver_args_and_data`: event `{args: {room: segments.1, body: "1"}, data: {room: data.room}}` delivered with segments `["hvac","sitting_room"]` and data `{room: "x"}` gives `incoming_args == {room: "sitting_room", body: "1"}` and merged data `{room: "x"}`.
  - `test_args_do_not_leak`: A delivers to B; B declares no `args`; delivering B to C gives C an empty `incoming_args`.
  - `test_deliver_unresolved_path_is_error`: `args: {x: data.missing}` is `Err` containing `data.missing`.
  - `executors/mqtt.rs`: extend `test_handle_incoming` style test: a subscribe event with `args: {room: segments.2}` on topic `a/b/c` delivers `room == "c"`.
  - `queue.rs` test `test_args_reach_next_event_only` using the existing queue test pattern: A (forward) with `args: {k: "v"}` -> B (forward, no args) -> C; the event received for B has `incoming_args == {k: v}` and the one for C has none.
  - `main.rs`/`events` test `test_lookalike_warning_targets`: a helper `lookalike_paths(&Events) -> Vec<(String, String)>` returns `[("e", "dta.room")]` for an event `e` with `args: {r: dta.room}` and nothing for `example.com`.
- [ ] **Step 2:** Run `cargo test` — expect the new tests FAIL.
- [ ] **Step 3:** Implement the interfaces; `validate_events` logs the `lookalike_paths` result.
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(events): add args and path values in data"`

### Task 3: Nested `state` block

**Files:**
- Modify: `src/events/mod.rs` (`StateData`), `src/executors/queue.rs` (state update at the top of the loop)

**Interfaces:**
- Consumes: `flatten_state`, `ResolveContext` (Task 1); `incoming_args` (Task 2).
- Produces: `StateData` keeps `count` and `replace` and gains `#[serde(flatten)] pub values: IndexMap<String, serde_json::Value>`; the queue applies `replace` exactly as today, then `flatten_state(Value::Object(values))`, writes only the named leaves, persists when anything changed, and logs `warn!` (naming the event and path) for each `Err` without stopping the others.

- [ ] **Step 1: Write failing tests:** deserialisation `test_state_block_forms` (`state: {replace: {a: "1"}}` still works; `state: {data.room: {power: data.power}}` fills `values`; both together); queue test `test_nested_state_writes_only_named_leaves` (state starts with `sitting_room.temperature = "20"`; event with data `{room: sitting_room, power: "1"}` and `state: {data.room: {power: data.power}}` leaves temperature and sets `sitting_room.power = "1"`); `test_nested_state_unresolved_leaf_is_skipped` (one leaf unresolved, sibling still written).
- [ ] **Step 2:** Run `cargo test state` — expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(state): add nested state blocks"`

### Task 4: Structured `comparison`

**Files:**
- Modify: `src/events/comparison.rs`, `src/definitions/comparison.rs` (constructor), `src/executors/queue.rs` (comparison arm)

**Interfaces:**
- Consumes: `ResolveContext`, `lookup` (Task 1); `incoming_args` (Task 2).
- Produces:
  - `pub enum ComparisonEvent { Legacy(LegacyComparison), Condition(Condition) }` (`#[serde(untagged)]`, `LegacyComparison` is today's struct with its current `matches` logic)
  - `#[serde(rename_all = "snake_case")] pub enum Condition { Eq(Scoped), Ne(Scoped), Lt(Scoped), Gt(Scoped), Lte(Scoped), Gte(Scoped), Missing(Scoped), All(Vec<Condition>), Any(Vec<Condition>) }` with `pub type Scoped = IndexMap<Scope, serde_json::Value>` and `pub enum Scope { Data, Args, State }` (snake_case)
  - `ComparisonEvent::matches(&self, ctx: &ResolveContext) -> bool`
  - Scoped tree: keys are literal segments or paths (resolved per Task 1 rules), the leaf is the value to compare with (`Missing`: the leaf is the final segment name). `state` joins segments into a flat key; `data`/`args` navigate JSON. A missing key makes every operator false except `Missing`. `All`/`Any` with an empty list is false.

- [ ] **Step 1: Write failing tests** (YAML via `serde_yaml::from_str::<ComparisonEvent>`): `test_numeric_operators` (state `"9"`, `lt: {state: {r: {t: 20.5}}}` true; `gte` with `"21.5"` and `21.5` true); `test_legacy_string_comparison_unchanged` (`"9" < "15"` is false through the legacy form); `test_missing_key` (`eq` false, `missing` true; present key makes `missing` false); `test_all_any` (truth tables including nested `any` inside `all` as in `check_cold` from the spec, and empty lists false); `test_path_key_resolves` (`state: {data.room: {temperature: 20.5}}` with data `{room: sitting_room}` and state `sitting_room.temperature = "19"` makes `lt` true); `test_scopes` (`data` and `args` scope lookups).
- [ ] **Step 2:** Run `cargo test comparison` — expect FAIL.
- [ ] **Step 3:** Implement; the queue arm builds a `ResolveContext` from the received event and calls `matches`. Update the gherkin definition to build `ComparisonEvent::Legacy`; the insta snapshots must not change (accept only if the diff is the intended enum shape, otherwise fix the serialisation).
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(comparison): add numeric operators and all/any/missing"`

### Task 5: `next_event` list

**Files:**
- Modify: `src/events/mod.rs` (`NextEvent`, `get_next_event`, `merge_with_prefix`, `Deref`), `src/executors/queue.rs` (next event names, `send_next_event`), `src/main.rs` (`validate_events`)

**Interfaces:**
- Produces:
  - `NextEvent::Names(Vec<EventName>)` serialised as `next_event`; `NextEvent` deserialises via `#[serde(from = "RawNextEvent")]` where `RawNextEvent` accepts `next_event: <string | list of strings>` and `next_event_template: <string>`; a one-element or single value stays `Name`
  - `Events::get_next_event` returns, for `Names`, a generated forward event (like the template case) whose `next_event` is the list and which carries the source's data; executors need no change
  - The queue resolves its next names to `Vec<String>`, skips (with the existing warning) a name equal to the current event, and calls `send_next_event` once per name with cloned data, args and metadata
  - `validate_events` checks every name; `merge_with_prefix` prefixes every name; `Deref` yields the first name or `"unknown"`

- [ ] **Step 1: Write failing tests:** `test_next_event_forms` (string, list, one-element list, template); `test_validate_checks_every_name` (unknown second name is an error naming it); queue test `test_next_event_list_fans_out` (A -> `[B, C]` delivers one event to B and one to C with the same data and `incoming_args`); `test_fan_out_gates_independently` (B is a comparison that fails, C passes: only C continues); `test_merge_with_prefix_list`.
- [ ] **Step 2:** Run `cargo test next_event` — expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(events): allow a list of next events"`

### Task 6: Path-valued `period`

**Files:**
- Modify: `src/events/period.rs`, `src/executors/queue.rs` (period arm)

**Interfaces:**
- Consumes: `is_path`, `lookup`, `ResolveContext` (Task 1); `parse_hours` (existing).
- Produces: `PeriodWindow::Path(String)` created when a `period` string is a path; `PeriodEvent::is_within_period_with(&self, now: NaiveDateTime, ctx: &ResolveContext) -> bool` resolves each `Path` window to a string, parses it with `parse_hours`, and matches; unresolved or unparseable values `warn!` and count as no match. `is_within_period(now)` stays for literal windows (a `Path` window never matches there). The queue arm uses `is_within_period_with`.

- [ ] **Step 1: Write failing tests:** `test_period_path_from_yaml` (`period: data.hours` deserialises); `test_period_path_resolves` (data `{hours: "mon-fri 6:30-21:00"}`: Mon 07:00 true, Mon 22:00 false); `test_period_path_unresolved_blocks` (no `hours` key: false); `test_period_path_unparseable_blocks` (`hours: "nonsense"`: false); `test_period_list_mixes_path_and_literal`.
- [ ] **Step 2:** Run `cargo test period` — expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(period): resolve period from a path"`

### Task 7: End-to-end thermostat, docs and CI

**Files:**
- Create: `examples/thermostat.yaml` (the target config from the spec, with `topic`/subscriptions adjusted so it loads)
- Modify: `src/executors/queue.rs` tests, `README.md`, `CHANGELOG.md`, `hvents.schema.events.json`, `test` (optional integration test)

- [ ] **Step 1: Write failing test** `test_thermostat_chain` in the queue tests following `test_executor`: load the target config's `schedule_heating`, `check_cold`, `check_hot`, `can_turn_on`, `set_power`, `print_power` subset from YAML (replace `mqtt_publish` by `print` to avoid a broker), feed state `sitting_room.temperature = "19"`, `sitting_room.internal_state = "off"` and data `{room: sitting_room, hours: "daily"}`; assert `set_power` receives `incoming_args == {body: "1", mode: "on"}` and writes `sitting_room.internal_state = "on"`, `sitting_room.waiting = "yes"`; with temperature `"23"` and internal state `"on"` it turns off; with temperature `"21"` neither gate passes.
- [ ] **Step 2:** Run it — expect FAIL until Tasks 1-6 are merged in this branch; then expect PASS.
- [ ] **Step 3:** README: document path values (rule and roots), `args`, the nested `state` block, `comparison` operators with `all`/`any`/`missing`, `next_event` lists and `period: data.hours`, each with a short example from the thermostat. CHANGELOG `Unreleased` Added entries. Schema: `args`, nested `state`, `comparison` conditions, `next_event` string or array, `period` string unchanged.
- [ ] **Step 4:** Run `cargo fmt --check && cargo clippy && cargo test`, then `cargo build` (default features) and the non-mqtt integration tests individually (`test_command test_file_changes test_api test_reschedule test_schedule_on_crash test_time_stack test_time_self_chain test_event_queue_does_not_block test_merge_policies test_many_events`); run `./test test_all` instead if mosquitto is installed. Report any skipped test.
- [ ] **Step 5:** `git add -A README.md CHANGELOG.md hvents.schema.events.json examples src && git commit -m "docs(events): document paths, args and conditions"`
