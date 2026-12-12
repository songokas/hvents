# `rules` Event Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a `rules` event: an ordered list of one-line `when` expressions where the first match decides the next event, plus the small expression language behind it, and switch the thermostat example to it.

**Architecture:** `src/expression.rs` is a self-contained tokenizer, parser and evaluator over `serde_json::Value` with names resolved by a callback. `src/events/rules.rs` holds `RulesEvent` (rules, scope), compiles the expressions in validation and picks the matching rule from a `ResolveContext`. The queue runs `EventType::Rules` and overrides its next event names and args with the chosen rule's.

**Tech Stack:** Rust, serde, serde_json, no new dependencies.

**Spec:** `planning/2026-12-12-rules-event-design.md`. Builds on `planning/2026-12-12-less-templating-design.md` (paths, `args`, `ResolveContext`, `comparison`).

## Global Constraints

- Branch `feat/rules-event`, no worktree. Conventional commits, rustfmt defaults; CI is `cargo fmt --check`, `cargo clippy`, `./test test_all`. Never run `cargo build --no-default-features` before integration tests (it overwrites `target/debug/hvents`); run a plain `cargo build` before them.
- No new dependency. `comparison`, `args`, paths and all existing configs keep working unchanged.
- Keywords `and or not true false null` are case sensitive and only whole words (`android`, `order`, `notify` are names). Strings use `"` or `'` with backslash escaping the quote. Numbers: optional `-`, digits, optional `.digits`. Comparison does not chain.
- Comparison: numbers (also numeric strings) numerically, otherwise as text, via the existing `order` in `src/events/comparison.rs` (make it `pub(crate)`). `null == null` true, `null == x` false, `null != x` true, `<` `>` `<=` `>=` with null false.
- `and`/`or`/`not` need booleans and short-circuit. A non-boolean operand or result is an `Err` at evaluation; the rule then does not match and a warning is logged.
- Names: `ident` or dotted `ident.ident...` (segments may be digits). A first segment that is a root (`data args state segments metadata`) is a path resolved with `lookup`; otherwise the name is looked up in the scope; not found is `null`; without a scope a non-root name is a load error.
- `when` is stored as text and compiled in `validate_events`, never while deserialising (event deserialisation hides inner errors behind a generic message); also compile lazily on first use.

## Review Focus

- `android`, `order`, `notify`, `nothing` are names; `not(a == 1)` and `not a == 1` both parse; `a < b < c`, an unterminated string and a trailing operator are errors with the column.
- A typo name (`temprature`) in a rule with a scope never matches and logs its value as null; without a scope it is a load error naming the event, rule and name.
- First match wins in order, equal to the old `else if` chain: for every combination of temperature (19, 21, 23), internal state (unset, on, off) and external/waiting (unset, on+yes, off+yes, off+no) `decide_power` ends with the same state as `check_cold`/`check_hot`.
- A `rules` event with its own `next_event`, an unknown rule target, an empty `rules` list, a rule without `next_event` and a bad expression are rejected when the events are validated.
- A scope prefix path that does not resolve (`scope: { state: data.room }` with no `room` in the data) makes every scoped name null, so nothing matches and a warning says why.

---

### Task 1: Expression language

**Files:**
- Create: `src/expression.rs`
- Modify: `src/lib.rs` (`pub mod expression;`), `src/events/comparison.rs` (`order` becomes `pub(crate)`)

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, PartialEq)] pub enum Expr { Literal(serde_json::Value), Name(String), Not(Box<Expr>), And(Box<Expr>, Box<Expr>), Or(Box<Expr>, Box<Expr>), Compare(Box<Expr>, CompareOp, Box<Expr>) }` and `pub enum CompareOp { Eq, Ne, Lt, Gt, Lte, Gte }` (`Debug, Clone, Copy, PartialEq`)
  - `#[derive(Debug, PartialEq)] pub struct ParseError { pub column: usize, pub message: String }` (column is 1-based) with `Display`: `"{message} at column {column}"`
  - `pub fn parse(source: &str) -> Result<Expr, ParseError>`
  - `Expr::eval(&self, names: &dyn Fn(&str) -> serde_json::Value) -> Result<bool, String>`: `names` returns `Value::Null` for unknown names; the result must be a boolean, otherwise `Err` naming the value
  - `Expr::names(&self) -> Vec<String>` (each name once, in order of first use)

- [ ] **Step 1:** `git switch -c feat/rules-event`.
- [ ] **Step 2: Write failing tests** in `expression.rs` (use a `names` closure built from a small `json!` map):
  - `test_parse_forms`: `a == 1`, `a != "x"`, `a < 20.5 and b == 'on'`, `a or b and c` (and binds tighter than or), `not a`, `not (a == 1)`, `(a or b) and c`, `x.y.1 >= -3`, `true`, `null == a`.
  - `test_keywords_are_whole_words`: `android == 1`, `order == 1`, `notify == 1`, `nothing == 1` parse as comparisons of those names.
  - `test_parse_errors`: `""`, `a <`, `a < b < c`, `a == "x`, `(a == 1`, `a == 1)`, `a $ 1`, `and`, `a == == b`; each error has the expected `column` (assert at least `a < b < c` -> column 7, `a == "x` -> column 6, `a $ 1` -> column 3) and a message that names the problem.
  - `test_eval_comparison`: numbers vs numeric strings (`"9" < 15` true, `"21.0" == 21` true), text (`"off" == 'off'`), booleans, `null` rules (`null == null` true, `a == 1` with a null false, `a != 1` with a null true, `a < 1` with a null false, `a >= 1` with a null false).
  - `test_eval_logic`: truth tables of `and`/`or`/`not`; short-circuit (`false and (x < 1)` and `true or (x < 1)` do not evaluate `x`, shown by a names closure that panics for `x`); `1 and true` and a bare number `1` are `Err`.
  - `test_names`: `a == 1 and (b or a)` gives `["a", "b"]`.
- [ ] **Step 3:** Run `cargo test expression` — expect FAIL.
- [ ] **Step 4: Implement** a hand written tokenizer plus recursive descent parser following the grammar in the spec (precedence: `or` < `and` < `not` < comparison) and the evaluator using `order`.
- [ ] **Step 5:** Run `cargo test` — expect PASS.
- [ ] **Step 6:** `cargo fmt && git add -A src && git commit -m "feat(expression): add a small expression language"`

### Task 2: `rules` event type

**Files:**
- Create: `src/events/rules.rs`
- Modify: `src/events/mod.rs` (`pub mod rules;`, `EventType::Rules(RulesEvent)` and its `Display` arm `"rules"`), `src/executors/queue.rs` (new arm, override of the next event names and args), `src/main.rs` (`validate_events`)

**Interfaces:**
- Consumes: `parse`, `Expr` (Task 1); `ResolveContext`, `lookup`, `is_path`, `resolve_value` (resolve.rs); `Scope` (comparison.rs); `resolve_declared_args` (events/mod.rs).
- Produces:
  - `RulesEvent { pub scope: IndexMap<Scope, String>, pub rules: Vec<Rule> }` with `#[serde(default)]` on `scope`; `Rule { pub when: String, #[serde(deserialize_with = one_or_many)] pub next_event: Vec<EventName>, #[serde(default)] pub args: IndexMap<String, Value>, #[serde(skip)] compiled: OnceLock<Result<Expr, String>> }` (`Debug, Clone, Serialize, Deserialize`; `Clone` of the `OnceLock` may drop the cache)
  - `RulesEvent::validate(&self, event_name: &str) -> Result<(), String>`: every `when` parses (message: event, 1-based rule number, the `ParseError`), rules not empty, every rule has at least one `next_event`, and without a scope every name has a root as first segment (message names event, rule and name)
  - `RulesEvent::decide(&self, event_name: &str, ctx: &ResolveContext) -> Option<&Rule>`: tries rules in order; the names callback resolves a root path with `lookup`, otherwise walks `scope` in written order (prefix is `lookup`ed when it `is_path`, its string value used, otherwise the literal; key `<root>.<prefix>.<name>`), first non-null wins, else `Null`; logs `debug!("{event_name} rule {n}: {name} = {value}")` per name and `warn!` on an evaluation error or an unresolvable scope prefix
  - `Rule::resolved_args(&self, ctx) -> Result<Value, String>`: `resolve_value` over the rule's args as an object
  - Queue arm `EventType::Rules(r)`: `r.decide(..)`; no match -> `debug!` and `continue`; match -> next event names become the rule's and the outgoing args become `event args` (resolved as today) overridden by the rule's resolved args. To do this make `next_event_names` mutable and add `let mut args_override: Option<Value> = None;` used by the final send.
  - `validate_events`: calls `RulesEvent::validate` for every `Rules` event, checks every rule target exists (message like the existing "Event with name {name} not found, referenced in {event}.event"), and rejects a `rules` event that has its own `next_event` or `next_event_template`.

- [ ] **Step 1: Write failing tests:**
  - `rules.rs`: `test_deserialize` (YAML with `scope`, a rule with a single `next_event`, one with a list, one with `args`); `test_validate_errors` (bad expression names event, rule number and column; empty `rules`; rule without `next_event`; name without scope; unknown scope key is a deserialisation error); `test_decide_first_match` (state `r.temperature = "23"`, `r.internal_state = "on"`, data `{room: r}`, scope `{state: data.room}`: rule 1 `temperature > 21.5 and internal_state == "on"` wins over a later also-true rule; none matching gives `None`); `test_decide_unscoped_paths` (`state.r.temperature > 21.5` without scope); `test_scope_order_and_literal_prefix` (`scope: {state: r, data: payload}` finds a name in state first, then data); `test_unresolved_scope_prefix_matches_nothing`; `test_typo_name_is_null` (with scope, `temprature < 20.5` does not match).
  - `queue.rs` tests with `run_chain`: `test_rules_first_match_hands_over` (two time targets, only the first matching rule's target is reached, with that rule's args in `incoming_args`, event args merged under rule args); `test_rules_fan_out_list` (a rule with `next_event: [b, c]` reaches both); `test_rules_no_match_stops`.
  - `main.rs`: `test_validate_rejects_bad_rules` (unknown target names it; `next_event` on the rules event is an error; bad expression error text contains the column).
- [ ] **Step 2:** Run `cargo test rules` — expect FAIL.
- [ ] **Step 3:** Implement the interfaces; `one_or_many` is a small `deserialize_with` helper accepting a string or a list of strings.
- [ ] **Step 4:** Run `cargo test` — expect PASS.
- [ ] **Step 5:** `cargo fmt && git add -A src && git commit -m "feat(rules): add the rules event"`

### Task 3: Thermostat switched to rules

**Files:**
- Modify: `examples/thermostat.yaml`, `src/executors/queue.rs` (test helpers and thermostat tests)

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces: `examples/thermostat.yaml` with `decide_power`, `turn_off` and `can_turn_on` exactly as in the spec's target config, `check_cold` and `check_hot` removed, `schedule_heating` going to `decide_power`.

- [ ] **Step 1: Write failing tests** in the queue tests: change `thermostat_yaml` so the test entry `tick` is `{forward: {}, next_event: decide_power}`; keep the six existing `test_thermostat_*` tests unchanged (they must now exercise the rules). Add `LEGACY_THERMOSTAT_CHECKS` (a const YAML string with the previous `check_cold`, `check_hot`, `can_turn_on`, `tick` -> `[check_cold, check_hot]` and the unchanged `set_power`/`print_power` copied from the example) and `thermostat_equivalence(temperature)`: for internal state in `[none, "on", "off"]` and (external, waiting) in `[(none,none), ("on","yes"), ("off","yes"), ("off","no")]` run both configs through `run_chain` with `hours: "daily"` and `assert_eq!` the final states. Add three tests `test_rules_equal_old_checks_cold`/`_in_range`/`_hot` calling it with 19, 21 and 23 (separate tests so they run in parallel).
- [ ] **Step 2:** Run `cargo test thermostat test_rules_equal` — expect FAIL (`decide_power` missing in the example).
- [ ] **Step 3:** Update `examples/thermostat.yaml`; keep the comments that explain internal/external/waiting.
- [ ] **Step 4:** Run `cargo test` — expect PASS. Run `cargo build` and `./target/debug/hvents examples/thermostat.yaml` for 3 seconds: expect "Loaded N events" and no warning or error other than the missing broker.
- [ ] **Step 5:** `cargo fmt && git add -A examples src && git commit -m "feat(example): decide the thermostat with rules"`

### Task 4: Docs, schema and CI

**Files:**
- Modify: `README.md`, `CHANGELOG.md`, `hvents.schema.events.json`

- [ ] **Step 1:** README: a "Rules" section after "Apply comparison": the `rules` event, `scope`, the expression language (operators, `and`/`or`/`not`, literals, names and roots, null rules, numeric vs text), first match wins, no else, a note that an unscoped name must be a path, the debug log hint for typos, and the thermostat `decide_power` example. Mention in "Apply comparison" that long conditions are easier to write as rules.
- [ ] **Step 2:** CHANGELOG `Unreleased` Added: `rules` event with `scope` and a small expression language. Schema: `rules` event (`scope` object, `rules` array of `{when, next_event (string or array), args}`).
- [ ] **Step 3:** Run `cargo fmt --check && cargo clippy && cargo test`; run `cargo build` (default features), then the non-mqtt integration tests (`test_command test_file_changes test_api test_reschedule test_schedule_on_crash test_time_stack test_time_self_chain test_event_queue_does_not_block test_merge_policies test_many_events`) — expect all exit 0. If the broker at `172.17.0.1:1883` accepts anonymous clients, also run a copy of `test` with `host: localhost` replaced by `host: 172.17.0.1` for `test_mqtt`; otherwise report it as not run.
- [ ] **Step 4:** `git add -A README.md CHANGELOG.md hvents.schema.events.json && git commit -m "docs(rules): document the rules event"`
