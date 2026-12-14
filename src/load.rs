//! Reads, merges and validates a configuration, shared by a normal start and setup mode

use std::{
    collections::HashMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

use anyhow::{Context, anyhow, bail};
use indexmap::IndexMap;
use log::{info, warn};

use crate::{
    config::{Config, DefinitionConfig, PoolId, init_location},
    events::{EventMap, EventName, EventType, Events, NextEvent},
    gherkin::{
        definition_factory::create_definitions, definition_parser::create_events_from_definitions,
    },
};

/// Where the text of a configuration file comes from
pub trait ConfigSource {
    fn read(&self, path: &Path) -> anyhow::Result<String>;
}

pub struct Disk;

impl ConfigSource for Disk {
    fn read(&self, path: &Path) -> anyhow::Result<String> {
        fs::read_to_string(path)
            .with_context(|| format!("Unable to load {}", path.to_string_lossy()))
    }
}

/// Files replaced by text that is not saved yet, the rest is read from disk.
/// Paths are matched as they are written in the configuration.
pub struct Overlay(pub HashMap<PathBuf, String>);

impl ConfigSource for Overlay {
    fn read(&self, path: &Path) -> anyhow::Result<String> {
        match self.0.get(path) {
            Some(content) => Ok(content.clone()),
            None => Disk.read(path),
        }
    }
}

pub struct Loaded {
    /// `events` is empty, they are part of `events` below
    pub config: Config,
    pub events: Events,
}

pub fn load(main: &Path, source: &dyn ConfigSource) -> anyhow::Result<Loaded> {
    let mut config: Config = serde_yaml::from_str(&source.read(main)?)
        .with_context(|| anyhow!("Unable to load main {} file", main.to_string_lossy()))?;
    if let Some(l) = &config.location {
        init_location(l.latitude, l.longitude);
    }

    let definition_config: DefinitionConfig = if let Some(p) = &config.definition_path {
        let f = File::open(p).with_context(|| format!("Unable to load {}", p.to_string_lossy()))?;
        serde_yaml::from_reader(f)?
    } else {
        serde_yaml::from_str(include_str!("definitions/definitions.yaml"))?
    };
    let definitions = create_definitions(definition_config)?;

    let events = config.groups.iter().try_fold(
        Events::default(),
        |events, (prefix, file)| -> Result<Events, anyhow::Error> {
            info!(
                "Loading file {} with prefix {prefix}",
                file.to_string_lossy()
            );
            let e: EventMap = serde_yaml::from_str(&source.read(file)?)
                .with_context(|| format!("Unable to load {}", file.to_string_lossy()))?;
            Ok(events.merge_with_prefix(e, prefix))
        },
    )?;
    let events = config.event_files.iter().try_fold(
        events,
        |events, file| -> Result<Events, anyhow::Error> {
            info!("Loading file {}", file.to_string_lossy());
            if file.extension().is_some_and(|e| e == "feature") {
                let (new_events, start_with) = create_events_from_definitions(file, &definitions)?;
                config.start_with.extend(start_with);
                Ok(events.merge(new_events))
            } else {
                let e: EventMap = serde_yaml::from_str(&source.read(file)?)
                    .with_context(|| format!("Unable to load {}", file.to_string_lossy()))?;
                Ok(events.merge(e))
            }
        },
    )?;
    let events = events.merge(std::mem::take(&mut config.events));

    validate_events(&events, &config.start_with, &config.http, &config.devices)?;

    Ok(Loaded { config, events })
}

fn validate_events(
    events: &Events,
    start_events: &Vec<EventName>,
    #[allow(unused_variables)] http_listen: &IndexMap<PoolId, String>,
    devices: &IndexMap<PoolId, PathBuf>,
) -> anyhow::Result<()> {
    if events.is_empty() {
        bail!("No events specified, please define at least one event");
    }
    for (event, text) in events.lookalike_paths() {
        warn!(
            "Event {event} has \"{text}\" which looks like a misspelled path, it is used as plain text"
        );
    }

    for event in events.iter() {
        let EventType::Rules(rules) = &event.event_type else {
            continue;
        };
        if event.next_event.is_some() {
            bail!(
                "Rules event {} must not have next_event, every rule has its own",
                event.name
            );
        }
        rules.validate(&event.name).map_err(anyhow::Error::msg)?;
        for name in rules.cases.iter().flat_map(|r| &r.next_event) {
            if *name == event.name {
                bail!(
                    "Rules event {} sends to itself, a rule must not target its own event",
                    event.name
                );
            }
            if !events.has_event_by_name(name) {
                bail!(
                    "Event with name {name} not found, referenced in {}.rules",
                    event.name
                );
            }
        }
    }

    // validate references
    for event in events.iter() {
        let Some(next_event) = &event.next_event else {
            continue;
        };
        if matches!(next_event, NextEvent::Names(names) if names.is_empty()) {
            bail!("next_events of {} must not be an empty list", event.name);
        }
        for name in next_event.names() {
            if !events.has_event_by_name(name) {
                bail!(
                    "Event with name {name} not found, referenced in {}.event",
                    event.name
                );
            }
        }
    }

    // validate startup
    for name in start_events {
        if !events.has_event_by_name(name) {
            bail!("Event with name {name} not found, referenced in start_with");
        }
    }

    // validate http
    #[cfg(feature = "tiny_http")]
    if http_listen.is_empty()
        && let Some(e) = events
            .iter()
            .find(|e| matches!(e.event_type, EventType::ApiListen(_)))
    {
        bail!(
            "Please provide http configuration e.g. http: default: 127.0.0.1:8222 in order to use api_listen events. api_listen is provided in {}",
            e.name
        );
    }

    // validate scan codes
    if devices.is_empty() {
        #[cfg(all(unix, feature = "evdev"))]
        if let Some(e) = events
            .iter()
            .find(|e| matches!(e.event_type, EventType::ScanCodeRead(_)))
        {
            bail!(
                "Please provide device configuration e.g. devices: default: /dev/input/event0 in order to use scan code read events. scan_code_read is provided in {}",
                e.name
            );
        }
    }

    // validate watch
    #[cfg(feature = "notify")]
    let watch_event = events
        .iter()
        .find(|e| matches!(e.event_type, EventType::Watch(_)));
    #[cfg(feature = "notify")]
    let file_change_event = events
        .iter()
        .find(|e| matches!(e.event_type, EventType::FileChanged(_)));
    #[cfg(feature = "notify")]
    if watch_event.is_some() != file_change_event.is_some() {
        if let Some(w) = watch_event {
            bail!(
                "Watch event {} is defined, but no file_changed events found. Please define at least one file_change event",
                w.name
            );
        }
        if let Some(w) = file_change_event {
            bail!(
                "File change event {} is defined, but no watch events found. Please define at least one watch event",
                w.name
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::events::EventMap;

    use super::*;

    fn validate(yaml: &str) -> anyhow::Result<()> {
        let map: EventMap = serde_yaml::from_str(yaml).unwrap();
        let events = Events::default().merge(map);
        validate_events(&events, &Vec::new(), &IndexMap::new(), &IndexMap::new())
    }

    #[test]
    fn test_validate_checks_every_next_event_name() {
        let error = validate("a: {forward: {}, next_events: [b, nope]}\nb: {forward: {}}")
            .unwrap_err()
            .to_string();
        assert!(error.contains("nope"), "{error}");
        validate("a: {forward: {}, next_events: [b, c]}\nb: {forward: {}}\nc: {forward: {}}")
            .unwrap();
    }

    #[test]
    fn test_validate_rejects_bad_rules() {
        let error = |yaml: &str| validate(yaml).unwrap_err().to_string();

        let e =
            error("r: {rules: {scope: {state: x}, cases: [{when: 'a == 1', next_event: nope}]}}");
        assert!(e.contains("nope") && e.contains("r.rules"), "{e}");

        let e = error(
            "r: {rules: {scope: {state: x}, cases: [{when: 'a == 1', next_event: b}]}, next_event: b}\nb: {forward: {}}",
        );
        assert!(e.contains("must not have next_event"), "{e}");

        let e = error(
            "r: {rules: {scope: {state: x}, cases: [{when: 'a <', next_event: b}]}}\nb: {forward: {}}",
        );
        assert!(e.contains("column 4") && e.contains("rule 1"), "{e}");

        validate(
            "r: {rules: {scope: {state: x}, cases: [{when: 'a == 1', next_events: [b, c]}]}}\nb: {forward: {}}\nc: {forward: {}}",
        )
        .unwrap();
    }

    #[test]
    fn test_validate_rejects_a_rule_that_targets_its_own_event() {
        let e =
            validate("r: {rules: [{when: 'data.x == 1', next_events: [a, r]}]}\na: {forward: {}}")
                .unwrap_err()
                .to_string();
        assert!(e.contains("itself") && e.contains("r"), "{e}");
    }

    #[test]
    fn test_validate_rejects_an_empty_next_event_list() {
        let error = validate("a: {forward: {}, next_events: []}")
            .unwrap_err()
            .to_string();
        assert!(error.contains("empty list"), "{error}");
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;

    fn main_file(dir: &Path, event_file: &str) -> PathBuf {
        let main = dir.join("main.yaml");
        let file = dir.join(event_file);
        std::fs::write(&main, format!("event_files: [{}]\n", file.display())).unwrap();
        std::fs::write(&file, "a: {forward: }\n").unwrap();
        main
    }

    #[test]
    fn overlay_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let main = main_file(dir.path(), "a.yaml");
        let overlay = Overlay([(dir.path().join("a.yaml"), "b: {forward: }\n".into())].into());

        let loaded = load(&main, &overlay).unwrap();

        assert!(loaded.events.has_event_by_name("b"));
        assert!(!loaded.events.has_event_by_name("a"));
    }

    #[test]
    fn file_without_extension_is_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let main = main_file(dir.path(), "noext");

        let loaded = load(&main, &Disk).unwrap();

        assert!(loaded.events.has_event_by_name("a"));
    }
}
