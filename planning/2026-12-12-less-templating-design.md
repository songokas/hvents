# Less template logic: args, paths, structured conditions

## Intent

Event configs such as the per-room thermostat need most of their logic in one
`next_event_template` (nested `if`/`lookup`/`concat`), with room-specific state
keys built by string concatenation. The aim is to express the same behaviour in
the event graph and in small structured blocks, so templates remain only for
building strings (topics, bodies, print text).

The reference config is the thermostat in section "Target config" below. It
must be expressible without any `{{ }}` outside topic, body and print text.

## Goals

- Values are looked up by **path** (`data.room`, `args.body`, `state...`,
  `segments.3`) instead of through templates.
- **`args`**: named values passed to the next event only.
- **Structured conditions** in `comparison` (numeric operators, `all`, `any`,
  `missing`) instead of `{{#if}}` chains.
- **Fan-out**: `next_event` may be a list; each target gates itself.
- **Nested `state` blocks** in config, so no key concatenation is needed.
- **Per-room hours**: `period` `from`/`to` may be paths resolved per execution.
- Existing configs behave exactly as before.

## Non-goals

- State storage is not nested: it stays a flat string map and nested config is
  flattened to dotted keys (`sitting_room.temperature`). Whole-object access such
  as `{{#each state.sitting_room}}` is out of scope.
- No new template helpers; `metadata` and `next_event_template` stay for old
  configs (not deprecated or removed here).
- No `events:` list replacing `forward_data` (the target config keeps
  `forward_data`).
- No else branches and no loops in the graph.

## Anti-goals

- A mistyped path must not silently become a literal string. Strings that look
  like a path (known root followed by `.`) but have an unknown root, and any
  path whose root exists but whose key is missing where a value is required,
  are reported (load warning for the former, runtime warning and event dropped
  for the latter).
- `args` must not leak past the next event.

## Prerequisite (separate issue)

Weekday-aware `period` in the string format (`period: mon-fri 6:30-21:00`),
specified in `2026-12-12-weekday-time-expressions-design.md`, Amendment 2.
It is its own change; this design assumes it works.

## Approaches considered

- **Literal vs path.** (1) Known roots are paths (chosen). (2) A `$` sigil
  marks paths: unambiguous but noisy. Chosen 1 for readability, with a load
  warning for look-alike paths.
- **State shape.** (a) Flat dotted keys (chosen): no storage or migration
  change. (b) Real nested state: allows whole-object access but changes the
  state type and persisted format.
- **Branching.** (a) `next_event` list of self-gating events plus `all`/`any`
  (chosen). (b) A new `if/else` event: more to learn, two edges per event.
  (c) Keep templates: the thing being removed.

## Design

1. **Paths and literals.** In `args`, `data`, `state` and `comparison` blocks a
   string is a path when it equals a root (`data`, `args`, `state`,
   `segments`, `metadata`) or starts with a root and `.`; anything else is a
   literal. A string containing `{{` is rendered as a template first (amended during implementation: only where templates were already rendered, i.e. not in `args`, nested `state` blocks and `comparison`, which use paths). Unknown
   root with a dot: load warning. `segments.N` is the N-th topic segment of
   the triggering mqtt/http event (replaces `metadata.<event>.segments.N`).
2. **`args`.** Declared on an event, values are paths, literals or templates
   evaluated when that event runs, and are delivered only to its
   `next_event`(s). An event that must forward them re-declares them
   (`mode: args.mode`). `data:` on an event sets values in `data`, which keep
   flowing under the existing merge policies.
3. **`state` block.** Nested mapping flattened to dotted keys. A key that is a
   path resolves to its value (`data.room: {power: data.power}` writes
   `sitting_room.power`); other keys are literal segments. Only named leaves are
   written (same as `replace` today). `replace:` is still accepted.
4. **`comparison`.** Operators `eq`, `ne`, `lt`, `gt`, `lte`, `gte` on a
   scope (`state`, `data`, `args`) with the same nested-key syntax, `missing`
   on a key, and `all`/`any` lists. Operands are compared as numbers when both
   parse as numbers, else as strings. The existing flat form
   (`data_to_compare`, `key`, `operation`, `value`) keeps working with its
   current string comparison. A missing key makes the comparison false (except
   `missing`).
5. **`next_event` list.** `next_event: [a, b]` sends to each target with the
   same data and args. A single name keeps working.
6. **Per-room `period`.** `period` may be a path (rule 1) to a string in
   the period string format (see `2026-12-12-weekday-time-expressions-design.md`,
   Amendment 2), resolved against `data`/`args` each time the period event
   runs and then parsed. An unresolvable or unparseable value logs a warning
   and blocks the event. A literal period is parsed once at load.

## Target config

Per-room hours ride in the `forward_data` items as one `hours` string. This is the complete reference
config the implementation must run (four rooms shown as two).

```yaml
schedule_all:
  forward_data:
    - { room: sitting_room, hours: "mon-fri 6:30-21:00; sat-sun 8:30-21:00" }
    - { room: kids_room,    hours: "0:30-21:00" }
  next_event: [schedule_heating, schedule_turn_off]

schedule_heating:
  repeat: 10 minutes
  next_event: [check_cold, check_hot]

check_cold:
  comparison:
    all:
      - lt:
          state: { data.room: { temperature: 20.5 } }
      - any:
          - eq:
              state: { data.room: { internal_state: "off" } }
          - missing:
              state: { data.room: internal_state }
          - all:
              - eq:
                  state: { data.room: { external_state: "off" } }
              - eq:
                  state: { data.room: { waiting: "yes" } }
  next_event: can_turn_on

can_turn_on:
  period: data.hours
  next_event: set_power
  args: { body: "1", mode: "on" }

check_hot:
  comparison:
    all:
      - gt:
          state: { data.room: { temperature: 21.5 } }
      - any:
          - eq:
              state: { data.room: { internal_state: "on" } }
          - all:
              - eq:
                  state: { data.room: { external_state: "on" } }
              - eq:
                  state: { data.room: { waiting: "yes" } }
  next_event: set_power
  args: { body: "0", mode: "off" }

schedule_turn_off:
  repeat: 21:11
  next_event: set_power
  args: { body: "0", mode: "off" }

set_power:
  mqtt_publish:
    topic: "hvac/{{ data.room }}/power/set"
    body: "{{ args.body }}"
  state:
    data.room:
      internal_state: args.mode
      waiting: "yes"
  next_event: print_power
  args: { mode: args.mode }

print_power:
  print:
    output: stdout
    template: "Changing state for {{ data.room }}: {{ args.mode }}"

obtain_temperature:
  mqtt_subscribe:
    topic: "zigbee2mqtt/heating/nodes/+"
  next_event: save_temperature
  args: { room: segments.3 }

save_temperature:
  state:
    args.room: { temperature: data.temperature }

obtain_state:
  mqtt_subscribe:
    topic: "hvac/+/power/get"
  next_event: save_power
  data: { room: segments.1, power: data }

save_power:
  state:
    data.room: { external_state: data.power, waiting: "no" }
  next_event: schedule_internal_state_change

schedule_internal_state_change:
  time: in 1 hour
  next_event: change_internal_state

change_internal_state:
  state:
    data.room: { internal_state: data.power }
```

Note: `forward_data` items are objects here, and `data: { room: ..., power: data }`
in `obtain_state` replaces the payload with an object holding the room and the
original payload. Both must keep working with the existing merge policies.

## Order of work

Each step ships on its own: (1) paths + `args` + `data:` block; (2) `state`
block; (3) `comparison`; (4) `next_event` list; (5) per-room `period`
(requires the prerequisite).

## Left to the builder

Internal representation of resolved values, exact load/run-time warning text,
how `segments` is exposed for http events, schema (`hvents.schema*.json`),
README/CHANGELOG and examples, and tests: look-alike path typo, args not
leaking to the second hop, numeric vs string comparison (`"9" < "15"`),
`all`/`any`/`missing` truth tables, fan-out gating, flattening of nested
`state` with sibling keys preserved.
