# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0] - 2026-12-14

### Added

- `rules` event: ordered rules with a `when` expression (`temperature > 21.5 and internal_state == "on"`), the first match decides the next event; `rules: {scope: {state: data.room}, cases: [...]}` lets expressions use bare names such as the state keys of a room, without a `scope` a plain list of cases works too
- `args` on events: values handed to the next event only, `args.room: segments.3`
- paths (`data.room`, `args.body`, `state.a.b`, `segments.1`, `metadata.x`) as values in `args`, `data`, `state` and `comparison`, see README
- nested `state` blocks written to dotted keys, `state: {data.room: {power: data.power}}`
- `comparison` with numeric operators (`eq`, `ne`, `lt`, `gt`, `lte`, `gte`), `missing`, `all` and `any`; the previous form still works
- `next_events` takes a list of events, in events and in `rules` cases; `next_event` takes one name
- `period` can be a path to opening hours, e.g. `period: data.hours`
- `args` are available in templates
- example `examples/thermostat.yaml`
- time expressions accept a list of days before a clock time or `sunrise`/`sunset`, e.g. `repeat: mon-fri 10:00`, `weekdays 8:00`, `sat,sun sunset`
- `period` accepts opening hours strings, e.g. `mon-fri 9:00-15:00`, `mon-fri`, `mon 10:00-fri 20:00` or `"mon-fri 6:30-21:00; sat 8:30-21:00"`
- `period` accepts a list of windows, strings and `from`/`to` mappings can be mixed, the event is allowed when any of them matches
- setup mode: `hvents --setup events.yaml` serves a browser editor that shows events and the links between them, checks and saves them. No events run in this mode. `--listen` (default `127.0.0.1:8992`) and `--page` (default `index.html`) change where it listens and which page it serves
- cargo feature `setup`, enabled by default
- warning log when the time executor stalls for more than 500ms
- `event_id` of `time` and `repeat` events can be a template, e.g. `manual_change_{{ data.room }}`, to keep one pending event for each value
- warning log when a `repeat` event without `event_id` replaces a pending schedule which had other data

### Changed

- **BREAKING:** time events without `event_id` are now stacked instead of overwriting each other, so the same event can be pending many times, each with its own data and metadata; only an explicit `event_id` overwrites a pending event. Repeat events are unchanged and keep one pending instance per name. Configs that rely on a new push restarting a delay (for example "motion -> turn off in 5 minutes") must set `event_id` on that time event to keep the old behaviour
- **BREAKING:** `forward_data` no longer adds the item position to the `event_id` of the events it starts, so an explicit `event_id` applies to them; `repeat` events which receive the items need a templated `event_id` to keep one schedule per item
- a list of days in a `period` `from`/`to` (e.g. `from: mon-fri 6:30`) is rejected instead of silently resolving to one fixed date, use the opening hours format
- the deb package installs `hvents.service` to `/usr/lib/systemd/system/` and lets cargo-deb manage the unit: upgrades restart a running service, removal stops and masks it, purge cleans up its state; the service is still not enabled or started automatically
- `index.html` is the setup mode editor, it replaces the page that generated configuration from forms
- the events JSON schema rejects unknown keys, events without exactly one type and more than one of `next_event`, `next_events` and `next_event_template`
- the deb package installs `/opt/hvents/index.html`
- pending time events are saved under the `timers/` database key prefix; records saved by earlier versions under a bare event id are ignored and can be deleted from the `restore` directory (everything except `queue_state` and `timers%2F*`)
- time events that are no longer defined in the configuration are dropped on restart instead of being kept
- a time event pushed while it is already due, right after the same event fired (for example an event chaining back into itself), is ignored so it cannot fire repeatedly inside its execution period

### Fixed

- installing or upgrading the deb package reloads systemd units, so it no longer warns that `hvents.service` changed on disk
- installing the deb package over an existing install no longer warns that user `hvents` already exists
- every pending time event is restored after a crash or restart, not only one per configured event
- expired `repeat` events are scheduled again from their time definition, on restart and while running, instead of being removed and never repeating; expired one-shot `time` events are still removed

## [0.5.2] - 2026-11-05

### Added

- more http and mqtt definition handlers

### Fixed

- do not exit timed_executor if database insert fails
- time event missing metadata

## [0.5.1] - 2026-03-12

### Added

- ability to define events using gherkin (check examples/)
- define initial state using configuration
- handlebars helper: concat

### Changed

- bump package versions
- scheme json is using local url

## [0.5.0] - 2025-07-24

### Added

- more mqtt subscription matching capabilities (matching a list and fuzzy matches)

### Changed

- command event remove empty command line arguments before execution
- default merge policy for data - merge only if data is not defined (breaking change)
- mqtt subscription event: pass own data to the next event

## [0.4.1] - 2025-05-13

### Changed

- datetime parsing library upgrade
- optional features introduced

## [0.4.0] - 2025-03-06

### Changed

- dependencies updated
- using otlp format for metrics
- templates can use otlp-metrics helper to render metrics
- api_listen event can match on provided request_headers
- api_listen event can provide response_headers

### Fixed

- resubscribe to topics on reconnect
- do not load expired events from filesystem

## [0.3.2] - 2025-02-08

### Added

- json scheme files for yaml configuration
- cli arguments to provide version information
- prometheus metrics

### Fixed

- evdev wait for device to be available
- randomize mqtt client id when it is not provided

## [0.3.1] - 2024-09-07

### Added

- introduce evdev library for scancode reading (check evdev_events.yaml example)
- arm-unknown-linux-gnueabihf binary build

### Changed

- use debian buster for deb builds

### Fixed

- restore all time events instead of the ones defined in startup

## [0.3.0] - 2024-09-01

### Added

- state field for all events to manipulate data between events
- metadata field for all events to return additional information
- merge policy to control when data should be merged
- command event can replace arguments with the template data

### Changed

- reduce amount of required fields for yaml definitions
- renamed mqtt_publish.template to mqtt_publish.body
- renamed api_listen.template to api_listen.response_body

### Fixed

- prevent self referencing events
- event.data can be in yaml

## [0.2.0] - 2024-08-10

### Added

- period event - for allowing execution within period defined
- repeat event - repeat event at the time specified

### Changed

- time event contains only execution time
- time event does not reschedule

### Fixed

- time event, http event queue not removing events
- event queue do not block on command and api call events

## [0.1.1] - 2024-08-04

### Changed

- build time options

### Fixed

- sunset/sunrise parser

## [0.1.0] - 2024-08-03

### Added

- Initial project
