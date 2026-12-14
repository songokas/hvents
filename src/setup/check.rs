//! Problems of a configuration before it is saved: everything a normal start
//! checks, and the schema, which also knows about misspelled keys

use std::{path::Path, sync::LazyLock};

use jsonschema::{Validator, error::ValidationErrorKind};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    load::{ConfigSource, load},
    setup::files::settings,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
}

impl Problem {
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
        }
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
        }
    }
}

static SCHEMA: LazyLock<Validator> = LazyLock::new(|| {
    let schema = serde_json::from_str(include_str!("../../hvents.schema.events.json"))
        .expect("events schema is json");
    jsonschema::validator_for(&schema).expect("events schema is valid")
});

/// Schema errors of a mapping of events, every message starts with the event name
pub fn schema_problems(events_yaml: &serde_yaml::Value) -> Vec<Problem> {
    let events = to_json(events_yaml);
    // a file or section without any events
    if events.is_null() {
        return Vec::new();
    }
    SCHEMA
        .iter_errors(&events)
        .map(|error| {
            let path = error.instance_path().to_string();
            let mut segments = path.split('/').skip(1);
            let Some(event) = segments.next() else {
                return Problem::error(error.to_string());
            };
            let inside: Vec<&str> = segments.collect();
            if inside.is_empty() {
                let message = match error.kind() {
                    ValidationErrorKind::OneOfNotValid { .. } => {
                        "needs an event type such as time, mqtt_publish or forward".to_string()
                    }
                    ValidationErrorKind::OneOfMultipleValid { .. } => {
                        "has more than one event type".to_string()
                    }
                    ValidationErrorKind::Not { .. } => {
                        "use only one of next_event, next_events and next_event_template"
                            .to_string()
                    }
                    _ => error.to_string(),
                };
                Problem::error(format!("{event}: {message}"))
            } else {
                Problem::error(format!("{event}: {}: {error}", inside.join(".")))
            }
        })
        .collect()
}

/// Json only has text keys, yaml keys such as argument positions become text
fn to_json(value: &serde_yaml::Value) -> Value {
    use serde_yaml::Value as Yaml;

    match value {
        Yaml::Null => Value::Null,
        Yaml::Bool(b) => Value::Bool(*b),
        Yaml::Number(n) => serde_json::to_value(n).unwrap_or(Value::Null),
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Sequence(list) => Value::Array(list.iter().map(to_json).collect()),
        Yaml::Mapping(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let key = match k {
                        Yaml::String(s) => s.clone(),
                        other => to_json(other).to_string(),
                    };
                    (key, to_json(v))
                })
                .collect::<Map<_, _>>(),
        ),
        Yaml::Tagged(tagged) => to_json(&tagged.value),
    }
}

pub fn check(main: &Path, source: &dyn ConfigSource) -> Vec<Problem> {
    let mut problems = Vec::new();
    if let Err(e) = load(main, source) {
        problems.push(Problem::error(format!("{e:#}")));
    }

    // files that can not be read or parsed are already reported by the load above
    let Ok(text) = source.read(main) else {
        return problems;
    };
    let Ok(config) = settings(&text) else {
        return problems;
    };
    if let Ok(document) = serde_yaml::from_str::<serde_yaml::Value>(&text)
        && let Some(events) = document.get("events")
        && !events.is_null()
    {
        problems.extend(schema_problems(events));
    }
    let event_files = config
        .groups
        .values()
        .chain(&config.event_files)
        .filter(|f| f.extension().is_none_or(|e| e != "feature"));
    for file in event_files {
        let parsed = source
            .read(file)
            .ok()
            .and_then(|text| serde_yaml::from_str::<serde_yaml::Value>(&text).ok());
        if let Some(events) = parsed {
            problems.extend(schema_problems(&events));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::load::Overlay;

    fn errors(problems: &[Problem]) -> Vec<&str> {
        problems
            .iter()
            .filter(|p| p.severity == Severity::Error)
            .map(|p| p.message.as_str())
            .collect()
    }

    #[test]
    fn all_examples_pass() {
        let mut paths = vec!["example.yaml".into()];
        paths.extend(
            fs::read_dir("examples")
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|e| e == "yaml"))
                // a skeleton with empty events, a normal start rejects it too
                .filter(|p| !p.ends_with("scheme.yaml")),
        );
        for path in paths {
            let document: serde_yaml::Value =
                serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            // a main file has its events under `events`, an event file is all events
            let events = match (document.get("events"), document.get("start_with")) {
                (Some(events), _) => events,
                (None, None) if document.get("event_files").is_none() => &document,
                _ => continue,
            };
            let problems = schema_problems(events);
            assert!(problems.is_empty(), "{path:?}: {:?}", errors(&problems));
        }
    }

    #[test]
    fn unknown_keys_are_reported() {
        for yaml in [
            "a: {forward: , scope: {}}",
            "a: {mqtt_publish: {topic: t, boddy: x}}",
            "a: {forward: , print: stdout}",
            "a: {forward: , next_event: b, next_event_template: c}",
            "a: {rules: {cases: [{when: 'data.x == 1', next_event: a, agrs: {}}]}}",
            "a: {comparison: {lt: {stat: {x: 1}}}}",
            "a: {next_event: b}",
            "a: {forward: , next_event: [b, c]}",
            "a: {forward: , next_events: b}",
            "a: {forward: , next_event: b, next_events: [c]}",
            "a: {rules: [{when: 'data.x == 1', next_event: [a]}]}",
            "a: {rules: [{when: 'data.x == 1'}]}",
        ] {
            let problems = schema_problems(&serde_yaml::from_str(yaml).unwrap());
            assert!(
                errors(&problems).iter().any(|m| m.starts_with("a:")),
                "{yaml}: {problems:?}"
            );
        }
    }

    fn check_events(events: &str) -> Vec<Problem> {
        let main = Path::new("main.yaml");
        let overlay = Overlay([(main.into(), format!("events:\n  {events}\n"))].into());
        check(main, &overlay)
    }

    #[test]
    fn a_valid_configuration_has_no_problems() {
        assert!(check_events("a: {forward: }").is_empty());
    }

    #[test]
    fn broken_input_never_panics() {
        let deep = format!("a: {}", "[".repeat(10_000));
        let rule = |when: String| format!("a: {{rules: [{{when: '{when}', next_event: a}}]}}");
        let parentheses = rule(format!(
            "{}1{} == 1",
            "(".repeat(50_000),
            ")".repeat(50_000)
        ));
        let nots = rule(format!("{}true", "not ".repeat(100_000)));
        let terms = rule(format!("true{}", " or true".repeat(100_000)));
        for events in [
            "a: {time: ''}",
            "a: {time: in 99999999999999 years}",
            "a: {time: sunrise in 99999999999999 hours}",
            "a: {repeat: mon-fri in 2 hours}",
            "a: {period: {}}",
            "a: {period: 99999999999:00-1:00}",
            "a: {rules: {cases: [{when: '((((', next_event: a}]}}",
            "- not a mapping",
            "a: *missing",
            deep.as_str(),
            parentheses.as_str(),
            nots.as_str(),
            terms.as_str(),
        ] {
            let problems = check_events(events);
            assert!(!errors(&problems).is_empty(), "{:.60}", events);
        }
    }
}
