# About

Very simple event automation system to manage home events easily by defining it in a configuration file

Supports:

- time events
- mqtt events
- http events
- file events
- external commands

# How to install

## Install deb

amd64

```
wget https://github.com/songokas/hvents/releases/download/v0.6.0/hvents_0.6.0_amd64.deb \
  && sudo apt install ./hvents_0.6.0_amd64.deb
```

armhf

```
wget https://github.com/songokas/hvents/releases/download/v0.6.0/hvents_0.6.0_armhf.deb \
  && sudo apt install ./hvents_0.6.0_armhf.deb
```

arm64

```
wget https://github.com/songokas/hvents/releases/download/v0.6.0/hvents_0.6.0_arm64.deb \
  && sudo apt install ./hvents_0.6.0_arm64.deb
```

## Download binary

https://github.com/hvents/releases

## Install from source

```bash
cargo install --bins --root=. --git=https://github.com/songokas/hvents
```

# How to configure and run

## Start with a minimal configuration

```yaml
# events.yaml
events:
  schedule_print:
    time: in 5 seconds
    data: Executed every 5 seconds
    next_event: print_to_stdout
  print_to_stdout:
    print: stdout

start_with:
  - schedule_print
```

Run

```
hvents events.yaml
```

Add more events as needed

## Configuration options

Create a global configuration file:

```yaml
# events.yaml

# events are loaded from specified files with prefix from the key
# optional
groups:
  hall: events/hall.yaml
  weather: events/weather.yaml

# events are loaded from specified files
# optional
event_files:
  - doors.yaml

# events defined in the same configuration file
# optional
events:
  movement:
    mqtt_subscribe:
      topic: security/hall/movement
      body: "True"
    next_event: light_on
  light_on:
    mqtt_publish:
      topic: cmnd/hall/Power
      body: on

# specify which events to start with
start_with:
  - movement

# configure mqtt clients
# optional
mqtt:
  default: # pool_id - defines which client to use for mqtt events
    host: host
    port: 1883 # optional
    user: user # optional
    pass: pass # optional
    client_id: homeevents # optional

# host and port to listen on for api_listen events
# optional
http:
  # default is the pool id used for api_listen events
  default: 127.0.0.1:8991

# restore events from the directory specified, between startups
# optional, no restore by default
restore: data/

# specify location for sunrise, sunset calculations
# optional
location:
  latitude: 52.37403
  longitude: 4.88969

# specify devices to read scancodes from
# optional
devices:
  default: /dev/input/event0

# enable metrics
# optional
metrics:
  instance_id: unique-service-id
```

## Run

### Manually

```bash
hvents events.yaml
```

### With systemd

Working directory /opt/hvents

```bash
systemctl start hvents
```

## Setup mode

See all events with the links between them and edit them in a browser

```bash
hvents --setup events.yaml
```

No events run in this mode and nothing connects to mqtt or devices. Open the link it prints, it contains a
token that changes on every start. Press an event to edit its YAML, `Check` runs the same checks as a
normal start plus the [events schema](hvents.schema.events.json), `Save` is refused while they fail. The
previous content is kept in `<file>.bak`. Restart hvents to use the changes.

- it listens on `127.0.0.1:8992`, from another machine use a tunnel: `ssh -L 8992:127.0.0.1:8992 host`
- `--listen 0.0.0.0:8992` makes it reachable over the network. The connection is not encrypted, anyone who
  sees the token can change what the machine runs
- the page is read from `index.html` in the current directory, `--page` points somewhere else
- run it from the same directory as the service and as a user that can write the files, with the deb package:

```bash
cd /opt/hvents && sudo -u hvents hvents --setup events.yaml
```

The main file is only shown and changed in its `events` and `start_with` sections, settings such as mqtt
passwords are not sent to the browser. Connections that only go through the state are not drawn, renaming
an event does not update what refers to it.

The page is built from [web](web) with `npm ci && npm run build`, building hvents does not need it.

## Available events

### Publish to mqtt topic

Publish to topic with body from even.data

```yaml
mqtt_publish: announce/back-door
```

```yaml
mqtt_publish:
  topic: announce/back-door
  body: back door open # optional event.data will be used if template is not defined
  pool_id: default # optional client to use for publishing events
```

Publish event can use handlebar templates to define a body as well

```yaml
mqtt_publish:
  topic: announce/weather
  body: '{{#each forecastTimestamps}}{{#if (eq forecastTimeUtc (date-time-format ../forecastToShow "%Y-%m-%d %H:%M:%S"))}}Air temperature {{airTemperature}} degrees{{/if}}{{/each}}'
```

### Subscribe to mqtt topic

```yaml
mqtt_subscribe: security/back-door/open
```

Mqtt request body must match exactly

```yaml
mqtt_subscribe:
  topic: security/back-door/open
  body: "True"
  pool_id: default # optional, client to use for publishing events
```

Mqtt request body must contain a string to match

```yaml
mqtt_subscribe:
  topic: security/back-door/open
  body_contains: "special string"
```

### Read from file

```yaml
file_read: /tmp/file
```

```yaml
file_read:
  file: /tmp/file
  # options: string,json,bytes
  # optional
  data_type: string
```

### Write to file

File will be written with data provided by the previous event or event.data defined in its own configuration

```yaml
file_write: /tmp/file
```

```yaml
file_write:
  file: /tmp/file
  # options: truncate,append
  mode: truncate # default
```

### Call API endpoint

```yaml
api_call: https://api.meteo.lt/v1/places/vilnius/forecasts/long-term
```

```yaml
api_call:
  url: https://api.meteo.lt/v1/places/vilnius/forecasts/long-term
  # optional
  headers:
    X-HEADER: value
  # options: get,post,put,delete
  method: get # optional
  # options: json,text,bytes
  request_content: json # optional
  # request body template to be rendered
  request_body: "{{client_id}}" #optional (event.data is used if not provided)
  # options: json,text,bytes
  response_content: json # optional
```

### Listen for API call

Listen for an http call

event.data or response_body can be used to control what to return as a response

```yaml
api_listen:
  path: /clients/1
  # options: get,post,put,delete
  method: get # optional
  # options: json,text,bytes
  request_content: json # optional
  # expected request headers (must match at least one of the array item fully)
  # optional
  request_headers:
    - Authorization: Basic 3amd
      Test: 1
    - Authorization: Basic 3mdk
  # options: json,text,bytes
  response_content: json # optional
  # response template to be rendered
  response_body: "{{client_id}}" #optional
  pool_id: default # optional references which http server handles the request
```

Keys available in a response body template:

- request
- url
- segments (http request url split by /)
- data

### File changes

```yaml
file_changed:
  path: /tmp/a
  # options: created, written, removed
  when: created # optional
watch:
  path: /tmp
  # options: start, stop
  action: start # optional
  recursive: false # optional
```

### Schedule at specific time

Execute event at 8:00:00

```yaml
time: 8:00
```

Execute event at 8:00:00 with event id

```yaml
time:
  execute_time: 8:00
  event_id: time_events # event id can be used to overwrite a previous event with the same id
```

Scheduling the same `time` event again keeps the previous one pending, each with its own data. `repeat` events keep a single pending instance per name. Only scheduling an event with the same `event_id` overwrites the previous event, which restarts a delay, for example to turn lights off 5 minutes after the _last_ motion:

```yaml
lights_off:
  time:
    execute_time: in 5 minutes
    event_id: lights_off
```

`event_id` can be a template, to keep one pending event for each value instead of one for all. It has access to the same values as other templates, `data`, `args`, `metadata` and `state`:

```yaml
manual_change:
  time:
    execute_time: in 1 hour
    event_id: "manual_change_{{ data.room }}"
```

It is filled in once, when the event is scheduled. If a value it names is missing, an error is logged and the event is not scheduled.

A `repeat` event without `event_id` which receives different data replaces its pending schedule and logs a warning. This also applies to the items of `forward_data`, give an event which receives them a templated `event_id`.

Events removed from the configuration are dropped on restart. All pending events are restored after a restart when `restore` is configured.

All times are in local timezone.

Available date time format can be found on https://lib.rs/crates/human-date-parser#readme-formats

Additional formats supported:

- sunset
- sunset in 1 hours
- sunrise
- sunrise in 20 seconds

### Schedule at specific time and repeat

Execute event at 8:00:00 and repeat tomorrow 8:00:00

```yaml
repeat: 8:00
```

### Schedule on specific days

Time expressions can start with days. The event is scheduled for the next matching day

```yaml
repeat: mon-fri 10:00
```

Days can be a list (`mon,wed,fri`), a range (`mon-fri`, may wrap like `fri-mon`), a single day (`sat`) or one of `weekdays`, `weekend`, `daily`. Full names (`monday`) work as well

After a list of days only a clock time (`10:00`) or `sunrise`/`sunset` is allowed, other expressions such as `mon-fri in 2 hours` are rejected

### Allow event only for specific times

Allow event execution only at specific days and times, written like opening hours

```yaml
period: mon-fri 9:00-15:00
```

More forms

```yaml
period: mon-fri                                   # whole days
period: 9:00-15:00                                # every day
period: mon 10:00-fri 20:00                       # one period spanning days, nights included
period: "mon-fri 6:30-21:00; sat 8:30-21:00"      # several windows in one string
period:                                           # a list, strings and from/to can be mixed
  - mon-fri 6:30-21:00
  - sat-sun 8:30-21:00
```

- days: `mon-fri`, `sat,sun`, `sat`, `weekdays`, `weekend`, `daily` or full names (`monday`)
- windows include the start and exclude the end, any matching window allows the event
- an end before the start crosses midnight and belongs to the day it started on, `fri 22:00-3:00` includes Saturday 00:00 to 03:00
- a span (`mon 10:00-fri 20:00`) needs a single day on both sides, repeats every week and can wrap over Sunday (`fri 20:00-mon 8:00`)

`from` and `to` are still supported for dates and times only, they are parsed once on start and can not contain days

```yaml
period:
  from: 8:00
  to: 10:00
```

`from` and `to` are time expressions like any other, see [Schedule at specific time](#schedule-at-specific-time)

### Execute command

Execute external command

Command takes input from the previous event data

```yaml
execute:
  command: date
  # optional
  args: ["--utc"]
  # render template and replace arguments by index
  # optional
  replace_args:
    0: "--local"
  # options: string,json,bytes
  # optional
  data_type: string
  # provide environment variables
  # optional
  vars:
    ENV_VARIABLE_KEY: value
```

### Read scan codes from the device

```yaml
scan_code_read: 0x7a1a
```

devices needs to be defined globally

### Apply comparison

Apply comparison and if it matches execute next event. For several conditions [rules](#rules) are easier to read

```yaml
comparison:
  lt:
    state:
      sitting_room:
        temperature: 20.5
```

- operators: `eq`, `ne`, `lt`, `gt`, `lte`, `gte` compare numbers when both sides are numbers, text otherwise
- `missing` is true when the key is not set: `missing: {state: {sitting_room: internal_state}}`
- `all` and `any` combine conditions, an empty list does not match
- scopes are `state`, `data` and `args`, nested keys are joined with dots (`state.sitting_room.temperature` is the state key `sitting_room.temperature`)
- a key can be a [path](#paths-and-args), `data.room` is replaced by the room in the data, and the value can be a path too to compare two values
- a key that is not set never matches, except for `missing`

```yaml
comparison:
  all:
    - lt:
        state: { data.room: { temperature: 20.5 } }
    - any:
        - eq:
            state: { data.room: { internal_state: "off" } }
        - missing:
            state: { data.room: internal_state }
```

The previous form with `data_to_compare`, `key`, `operation` and `value` still works and compares text

```yaml
comparison:
  data_to_compare: state
  key: test
  operation: lt
  value: 15
```

### Rules

For decisions with several conditions, `rules` is easier to read than nested comparisons. The rules are tried in order and the first
one whose `when` is true sends the chain to its `next_event` or `next_events`. If none matches the chain stops.

```yaml
decide_power:
  rules:
    scope: { state: data.room }     # bare names are the state keys of the room
    cases:
      - when: temperature > 21.5 and internal_state == "on"
        next_event: turn_off
      - when: temperature < 20.5 and internal_state != "on"
        next_event: turn_on
        args: { reason: "cold" }    # optional, merged over the args of the event
```

`when` is a small expression

- comparisons `==` `!=` `<` `>` `<=` `>=`, combined with `and`, `or`, `not` and parentheses
- numbers (`20.5`), text (`"on"` or `'on'`), `true`, `false` and `null`
- numbers are compared as numbers, also when they are stored as text in the state (`"9" < 15`), everything else as text
- a name that is not set is `null`: `null == null` is true, `x != "on"` is true, `<` and `>` with `null` are false
- `and` and `or` stop as soon as the answer is known
- a name is a [path](#paths-and-args) (`data.room`, `state.sitting_room.temperature`) or, with a `scope`, a key read from it:
  `scope: { state: data.room }` reads `temperature` as the state key `<room>.temperature`, `scope: { data: payload }` reads from the
  data under `payload`. Without a `scope` every name has to be a path, and `rules` can be a plain list of cases
- `when` has to be true or false, anything else is logged and the rule does not match

Expressions are checked when the events are loaded, an error shows the event, the rule and the column. A name that is not set is
`null` and not an error, so a typo in a name (`temprature`) makes a rule never match. Run with `RUST_LOG=debug` to see every name and its
value for each rule.

The same decision with `comparison` needs `all`, `any` and nested keys, see [Apply comparison](#apply-comparison).

### Next event list

`next_events` takes a list, `next_event` a single name. Every event in the list gets the same data and args and decides on its own, for example with a comparison, whether it continues

```yaml
schedule_heating:
  repeat: in 10 minutes
  next_events: [check_temperature, check_battery]
```

## Template data

Unless otherwise stated keys available in templates

- data
- metadata
- state
- args

Template helpers available

{{date-time-format "2022-02-02" "%Y-%m-%d"}} - format date and time

{{otlp-metrics 600}} - output metrics that changed <= 600 seconds ago

{{lookup-word "1 2 3" 1 " "}} - lookup word by index after splitting it with a delimiter

default handlebar helpers

## Event references and data

Each event can reference a next event and define its data, which is merged together
as it goes through the chain depending on the merge policy

- merge_data: yes - always try to merge data
- merge_data: no - do not merge data
- merge_data: overwrite - overwrite any data defined for the event
- merge_data: yes_if_empty - merge data only if no data is defined for the event

example:

```yaml
subscribe:
  mqtt_subscribe:
    topic: weather/data
    body_contains: "forecast"
  next_event: schedule_writing
schedule_writing:
  time: 8:00
  data: schedule_writing_data
  merge_data: yes
  next_event: write_to_file
write_to_file:
  file_write: /tmp/test3
  data: write_to_file_data
  merge_data: yes
```

would write

```
#/tmp/test3
forecast 22.2
schedule_writing_datawrite_to_file_data
```

## Paths and args

Values in `args`, `data` and `state` can point to other values with a path instead of a template.
A string is a path when it is, or starts with, one of these followed by a dot

- `data` - the event data, `data.room` reads the field `room` of JSON data
- `args` - values handed over by the previous event
- `state` - the state, `state.sitting_room.temperature` is the state key `sitting_room.temperature`
- `segments` - the parts of the mqtt topic or api url, `segments.1` is the second one
- `metadata`

Everything else is a plain text, `body: "1"` stays `1`. Templates (`{{ }}`) are not rendered in `args`, nested `state` blocks and `comparison`, use paths there; topics, bodies, urls, `replace` and print templates are rendered as before. A text that looks like
a misspelled path (`dta.room`) is used as text and logged as a warning when the events are loaded.

`args` are handed to the next event only, an event that needs them for the one after has to repeat them.
A path that can not be resolved is logged and the event stops.

```yaml
obtain_temperature:
  mqtt_subscribe:
    topic: "zigbee2mqtt/heating/nodes/+"
  next_event: save_temperature
  args: { room: segments.3 }

save_temperature:
  forward:
  state:
    args.room: { temperature: data.temperature }
  next_event: print_temperature
  args: { room: args.room }
```

`data` of an event that starts a chain (mqtt subscription, api listen, file changes, time) can use paths too,
a path that does not resolve stays a text. Such events can read the received message or request as `data`, `segments` and `metadata`, but not the state.

```yaml
obtain_state:
  mqtt_subscribe:
    topic: "hvac/+/power/get"
  next_event: save_power
  data: { room: segments.1, power: data }
```

### State

Write values to the state without templates. Keys can be nested and can be paths, they are joined with dots,
only the keys that are listed are written

```yaml
save_power:
  forward:
  state:
    data.room:
      external_state: data.power
      waiting: "no"
```

writes `sitting_room.external_state` and `sitting_room.waiting` for the room in the data. `replace` and `count` work as before.

### Period from the data

`period` can be a path to a text with opening hours, for example hours per room

```yaml
can_turn_on:
  period: data.hours
  next_event: turn_on
```

with data `{room: children, hours: "mon-fri 6:30-21:00; sat-sun 8:30-21:00"}`. A value that is missing or not valid stops the event.

See [examples/thermostat.yaml](examples/thermostat.yaml) for all of it used together.

## Event examples

[examples](examples)
