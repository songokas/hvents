# `rules` event: readable decisions with a small expression language

## Intent

Decisions such as the thermostat's `check_cold` / `check_hot` are written today
with `comparison` blocks (`all`, `any`, `eq`, nested keys). They work, but the
nesting in YAML is hard for a human to read. The aim is a flat list of rules,
each a one-line condition in a small language that reads like an `if`, with the
first matching rule deciding where the chain goes.

## Goals

- A new event type **`rules`**: an ordered list of `when` conditions, the first
  one that is true hands over to that rule's `next_event` (one name or a list)
  with that rule's `args`.
- **`when`** is an expression string: literals, names, comparisons, `and`,
  `or`, `not`, parentheses. Written with real words, no `&&`/`||`.
- **`scope`**: bare names read from a prefix, e.g. `scope: { state: data.room }`
  makes `temperature` mean the state key `<room>.temperature`.
- Syntax errors are found when the events are loaded and name the event, the
  rule and the column.
- The existing `comparison` event and everything else keep working unchanged.

## Non-goals

- No arithmetic (`+ - * /`), no functions, no list membership (`in`), no
  string operations. They can be added later without changing this grammar's
  meaning.
- No `else` / default branch: when no rule matches the chain stops (like a
  failed `comparison`).
- No side effects or assignment in expressions.
- No new dependency and no replacement of Handlebars templates.
- `comparison` is not deprecated.

## Anti-goals

- A mistyped name must not silently look fine. Unknown names are `null` by
  design (state keys appear over time), so a typo like `temprature` makes a rule
  never match. Mitigation: names without a scope that are not a path are a load
  error, and every evaluation logs each name with its value at debug level.
- Expressions must never panic or loop; they only read values.

## Approaches considered

- **Expression engine: own small parser (chosen)**, `evalexpr` (rejected:
  AGPL-3.0-only, `&&`/`||`, missing variable is an error), CEL via the `cel`
  crate (rejected: `&&`/`||`, missing keys need `has()`, heavy, programmer
  oriented messages), `rhai` (rejected: full scripting engine).
- **Shape: ordered rules, first match wins (chosen)**; one parenthesised
  expression (rejected: nesting returns), fan-out into many small events (can
  fire twice and spreads one decision over many events).

## Design

### Event

```yaml
decide_power:
  scope: { state: data.room }
  rules:
    - when: temperature > 21.5 and internal_state == "on"
      next_event: turn_off
    - when: temperature < 20.5 and internal_state != "on"
      next_event: [can_turn_on, log_cold]
      args: { reason: "cold" }
```

- `rules` is an event type next to `comparison`; it is processed in the queue.
- Rules are tried in order. The first whose `when` is true sends the event's
  data, metadata and state on to that rule's `next_event` (same rules as an
  event's own `next_event`: name or list). `args` of the rule are resolved like
  any event's args (paths, see the less-templating design) and merged over the
  event's own `args` (rule values win). The rule's args reach the target only.
- No rule matches: nothing is sent, debug log says so.
- Load errors (in `validate_events`): empty `rules`, a rule without
  `next_event`, an unknown event name in a rule, a `next_event` /
  `next_event_template` on the `rules` event itself, an invalid expression, an
  unknown `scope` key.

### Scope and names

- `scope` is a map with any of `state`, `data`, `args`; the value is a key
  prefix: a path (`data.room`) is resolved when the event runs (its string
  value is the prefix), anything else is literal. Scope entries are searched in
  the order written.
- A name is `ident` or dotted `ident.ident...` (segments may be digits, as in
  `segments.1`).
  1. If its first segment is a root (`data`, `args`, `state`, `segments`,
     `metadata`) it is a path, resolved as everywhere else.
  2. Otherwise it is looked up in the scope (`state` scope: key
     `<prefix>.<name>`; `data` scope: `<prefix>.<name>` inside the data JSON;
     `args` likewise).
  3. Not found is `null`.
  4. Without a `scope`, a name that is not a root path is a load error.

### Expression language

```
expr    = or
or      = and { "or" and }
and     = not { "and" not }
not     = "not" not | compare
compare = primary [ ("==" | "!=" | "<" | ">" | "<=" | ">=") primary ]
primary = number | string | "true" | "false" | "null" | name | "(" expr ")"
number  = ["-"] digits ["." digits]
string  = '"' chars '"' | "'" chars "'"      (backslash escapes the quote)
```

- Keywords `and or not true false null` are case sensitive. Whitespace is
  free. Comparison does not chain (`a < b < c` is a syntax error).
- `and`, `or`, `not` take booleans and short-circuit. A non-boolean operand, or
  a `when` that does not evaluate to a boolean, makes the rule not match and
  logs a warning with the rule and the value.
- Comparison reuses the numeric/text rule of `comparison`: numbers (also
  numeric strings such as state values) compare numerically, otherwise as
  text. `null == null` is true, `null == x` is false, `null != x` is true; `<`
  `>` `<=` `>=` with `null` are false.

### Evaluation

Parse once and keep the compiled tree with the rule. `when` is stored as text
and compiled in `validate_events` (and lazily on first use when validation was
not run, e.g. in tests), not while the config is deserialised: event
deserialisation turns every inner error into a generic "unknown event type or
invalid fields" message, which would hide the column of a syntax error.
Evaluate against a context built from the received event: data, args,
state, metadata, no segments. Every evaluation logs `name = value` for the
names used (debug).

## Target config (replaces `check_cold` / `check_hot` in `examples/thermostat.yaml`)

```yaml
schedule_heating:
  repeat: in 10 minutes
  next_event: decide_power

decide_power:
  scope: { state: data.room }
  rules:
    # hot: turn off if we turned it on, or if the last command is unconfirmed
    - when: temperature > 21.5 and internal_state == "on"
      next_event: turn_off
    - when: temperature > 21.5 and external_state == "on" and waiting == "yes"
      next_event: turn_off
    # cold: turn on unless it is on, or send again if the last command is unconfirmed
    - when: temperature < 20.5 and internal_state != "on"
      next_event: can_turn_on
    - when: temperature < 20.5 and external_state == "off" and waiting == "yes"
      next_event: can_turn_on

turn_off:
  forward:
  args: { body: "0", mode: "off" }
  next_event: set_power

can_turn_on:
  period: data.hours
  args: { body: "1", mode: "on" }
  next_event: set_power
```

This must behave exactly like the current `check_cold` / `check_hot` for
`internal_state` in {`on`, `off`, unset}; the existing thermostat tests are
kept and run against it.

## Order of work

1. `src/expression.rs`: tokenizer, parser, evaluator with the grammar and null
   rules above, independent of events.
2. `rules` event type, `scope`, queue handling, validation.
3. Thermostat example switched to `decide_power`, README, schema, CHANGELOG.

## Left to the builder

Tokenizer style (hand written recursive descent), error wording (must contain
the column and the offending text), how the queue hands the chosen target and
args to the common send path, the debug log format, schema and README text.
Tests: truth tables for `null`, short-circuit, numeric strings
(`"9" < 15`), keyword/identifier edge cases (`android`, `order`, `notify` are
names, not `and`/`or`/`not` followed by text), unterminated strings, chained
comparisons, scope resolution order, unknown name without scope, a typo name
that evaluates to null, and the thermostat equivalence tests.
