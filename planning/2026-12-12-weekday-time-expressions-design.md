# Weekday time expressions and multi-window periods

## Intent

Express schedules like "heating allowed Mon-Fri from 9:00 and Saturday from
11:00, off at 22:00 every day" and "execute something Mon-Fri at 10:00".
`human-date-parser` cannot do this: it handles a single weekday (`monday 10:00`)
and silently drops the rest of lists (`monday,tuesday 10:00` parses as Monday
at midnight, no error). `period` also supports only one `from`/`to` window and
has no weekday concept.

## Goals

- A day prefix in the time parser, usable by `time`, `repeat` and `period`.
- `period` accepts several `from`/`to` windows; any matching window passes.
- Existing configs behave exactly as before.

## Non-goals

- No change to the 1s execution window, the 3s cool-down, event stacking or
  merge policies.
- No new syntax for ranges of dates, months or "every N days".

## Anti-goals

- An unrecognised day prefix must never silently degrade to a different time;
  it fails at config load with a clear error.

## Approaches considered

- **A. Day prefix in `ExecuteTime::from_str`, list of `from`/`to` windows in
  `period` (chosen).** Benefits time, repeat and period with one parser change.
  `repeat` already re-parses its original string after each firing, so it
  recurs with no scheduler change.
- B. A separate `days` field on `period` only. Rejected: time events would
  still lack weekday support.
- C. Compact `mon-fri 9:00-22:00` strings. Rejected: new grammar, awkward with
  phrases such as `sunset in 1 hours`.

## Design

1. **Parser** (`src/events/time.rs`). Optional prefix before any existing time
   expression: `mon-fri`, `mon,wed,fri`, `sat`, `weekdays`, `weekend`, `daily`,
   full or 3-letter names. The remainder (`10:00`, `sunset`, ...) is parsed by
   the existing code. A lone single day such as `monday 10:00` keeps its
   current meaning. The parsed value remembers its day set.
2. **Time events.** A prefixed expression resolves to the next matching
   occurrence (today if still ahead). With `repeat` it recurs through the
   existing `reset()` re-parse. Without `repeat` it fires once.
3. **Period** (`src/events/period.rs`). Deserialises either one
   `{from, to}` or a list of them. `from` may carry the day prefix; `to`
   inherits the days from its `from`. An event passes if any window matches
   the current day and time. A window crossing midnight belongs to the day it
   starts on (`fri 22:00` to `03:00` includes Saturday 00:00-03:00).

```yaml
period:
  - from: mon-fri 9:00
    to: 22:00
  - from: sat 11:00
    to: 22:00
```

## Left to the builder

Internal representation of the day set in `ExecuteTime`, error messages, and
updating README, `definitions.yaml`, examples and CHANGELOG. Tests: parser
(including the silent-drop cases), period matching across days and midnight,
and `repeat` re-arming to the next matching day.

## Amendment 2: period string format (supersedes the period parts above)

`period` gets an opening-hours style string form. The `from`/`to` mapping keeps
exactly its current meaning and only accepts date and time expressions
(parsed once at load, relative phrases and absolute dates included).
A day prefix there (`from: mon-fri 6:30`) is a load error that points to the
string form, instead of silently resolving to a fixed instant.

Forms:

```yaml
period: mon-fri 9:00-15:00           # days and hours
period: mon-fri                      # those days, all day
period: 9:00-15:00                   # every day
period: mon 10:00-fri 20:00          # one span, nights included, wraps the week
period: "mon-fri 6:30-21:00; sat 8:30-21:00"   # ';' separates windows
period:                              # list of strings, mappings may be mixed in
  - mon-fri 6:30-21:00
  - { from: 9:00, to: 19:00 }
```

Grammar: `window := [days] [time '-' time]` or `day time '-' day time`;
`days` is the day-list parser of this design (`mon-fri`, `sat,sun`,
`weekdays`, `weekend`, `daily`, full names); `time` is `H:MM[:SS]`; spaces
around `-` are allowed. After the first `time -`, a digit starts a daily
window and a letter starts a span. A span needs a single day on each side.

Rules: windows are half-open `[start, end)`; any matching window passes.
An end earlier than the start crosses midnight and belongs to the start
day (`fri 22:00-3:00` includes Saturday 00:00-03:00). Equal start and end,
day lists inside a span, unknown day names and non-clock times are load
errors. A span repeats weekly and wraps over Sunday.

Implementation notes: reuse `DaySet` and `split_day_prefix`; the matching
logic of commits `dfd48bc` and `29137a1` (daily windows, midnight rule,
`spans`) is reusable. `ExecuteTime` does not need to be day-aware for periods.
The gherkin `between {from} and {to}` step keeps the mapping semantics.
