//! The events of a configuration and how they lead to each other

use std::{collections::HashMap, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    config::{Config, DefinitionConfig},
    events::{EventMap, EventType, Events, NextEvent, ReferencingEvent},
    gherkin::{
        definition_factory::create_definitions, definition_parser::create_events_from_definitions,
    },
    load::ConfigSource,
    setup::{
        check::{Problem, Severity},
        files::{EditableFile, Part, section},
    },
};

#[derive(Debug, Clone, Serialize)]
pub struct Node {
    /// The name the event runs with, groups add a prefix
    pub name: String,
    pub file: Option<usize>,
    /// The name as written in the file
    pub key: String,
    pub kind: &'static str,
    /// The next event is a template, only known while running
    pub dynamic: bool,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub label: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    /// Files without cards, they are edited as a whole
    pub unparsed: Vec<usize>,
    pub problems: Vec<Problem>,
}

#[derive(Deserialize)]
struct EventsSection {
    events: Option<EventMap>,
}

fn feature_events(path: &Path, config: Option<&Config>) -> anyhow::Result<EventMap> {
    let definitions: DefinitionConfig = match config.and_then(|c| c.definition_path.as_ref()) {
        Some(p) => serde_yaml::from_str(&std::fs::read_to_string(p)?)?,
        None => serde_yaml::from_str(include_str!("../definitions/definitions.yaml"))?,
    };
    let definitions = create_definitions(definitions)?;
    Ok(create_events_from_definitions(path, &definitions)?.0)
}

fn parse(
    file: &EditableFile,
    source: &dyn ConfigSource,
    config: Option<&Config>,
) -> anyhow::Result<EventMap> {
    if file.read_only {
        return feature_events(&file.path, config);
    }
    let text = source.read(&file.path)?;
    let text = text.trim_start_matches('\u{feff}');
    Ok(match file.part {
        Part::Whole => serde_yaml::from_str(text)?,
        Part::EventsSection => match section(text, "events") {
            Some(range) => {
                let section: EventsSection = serde_yaml::from_str(&text[range])?;
                section.events.unwrap_or_default()
            }
            None => EventMap::new(),
        },
    })
}

fn add_links(graph: &mut Graph, event: &ReferencingEvent) {
    let mut link = |to: &str, label: &str| {
        graph.links.push(Link {
            from: event.name.clone(),
            to: to.to_string(),
            label: label.to_string(),
        });
    };
    if let Some(next) = &event.next_event {
        next.names().iter().for_each(|to| link(to, ""));
    }
    if let EventType::Rules(rules) = &event.event_type {
        for case in &rules.cases {
            case.next_event.iter().for_each(|to| link(to, &case.when));
        }
    }
}

pub fn graph(files: &[EditableFile], source: &dyn ConfigSource) -> Graph {
    let config: Option<Config> = files
        .first()
        .and_then(|main| source.read(&main.path).ok())
        .and_then(|text| serde_yaml::from_str(&text).ok());

    let mut graph = Graph::default();
    let mut seen: HashMap<String, &Path> = HashMap::new();
    // the order a normal start merges them in: the events of the main file last
    let ordered = files.iter().skip(1).chain(files.first());
    for file in ordered {
        let map = match parse(file, source, config.as_ref()) {
            Ok(map) => map,
            Err(e) => {
                graph.unparsed.push(file.id);
                if file.part == Part::EventsSection {
                    graph.problems.push(Problem::warning(format!(
                        "The events of the main file can not be read on their own: {e}"
                    )));
                }
                continue;
            }
        };
        let keys: Vec<String> = map.keys().cloned().collect();
        let events = match &file.prefix {
            Some(prefix) => Events::default().merge_with_prefix(map, prefix),
            None => Events::default().merge(map),
        };
        for (event, key) in events.iter().zip(keys) {
            if let Some(first) = seen.get(&event.name) {
                graph.problems.push(Problem::warning(format!(
                    "Event {} is defined in {} and {}, only the first is used",
                    event.name,
                    first.to_string_lossy(),
                    file.path.to_string_lossy()
                )));
                continue;
            }
            seen.insert(event.name.clone(), &file.path);
            graph.nodes.push(Node {
                name: event.name.clone(),
                file: Some(file.id),
                key,
                kind: event.event_type.key(),
                dynamic: matches!(event.next_event, Some(NextEvent::Template(_))),
                read_only: file.read_only,
            });
            add_links(&mut graph, event);
        }
    }
    debug_assert!(
        graph
            .problems
            .iter()
            .all(|p| p.severity == Severity::Warning)
    );
    graph
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{config::Config, load::Overlay, setup::files::editable_files};

    fn graph_of(main: &str, files: &[(&str, &str)]) -> Graph {
        let config: Config = serde_yaml::from_str(main).unwrap();
        let editable = editable_files(Path::new("main.yaml"), &config);
        let mut overlay: std::collections::HashMap<_, _> = files
            .iter()
            .map(|(path, text)| (path.into(), text.to_string()))
            .collect();
        overlay.insert("main.yaml".into(), main.to_string());
        graph(&editable, &Overlay(overlay))
    }

    fn links(graph: &Graph) -> Vec<(&str, &str, &str)> {
        graph
            .links
            .iter()
            .map(|l| (l.from.as_str(), l.to.as_str(), l.label.as_str()))
            .collect()
    }

    #[test]
    fn links_from_next_event_lists_and_cases() {
        let graph = graph_of(
            "groups: {p: g.yaml}\n",
            &[(
                "g.yaml",
                "a: {forward: , next_event: [b, c]}\n\
                 b: {forward: }\n\
                 c: {rules: {cases: [{when: data.x == 1, next_event: b}]}}\n",
            )],
        );

        assert_eq!(
            links(&graph),
            [
                ("p_a", "p_b", ""),
                ("p_a", "p_c", ""),
                ("p_c", "p_b", "data.x == 1")
            ]
        );
        let a = &graph.nodes[0];
        assert_eq!(
            (a.name.as_str(), a.key.as_str(), a.kind, a.file),
            ("p_a", "a", "forward", Some(1))
        );
    }

    #[test]
    fn main_events_and_kinds() {
        let graph = graph_of(
            "events:\n  a: {mqtt_subscribe: t}\n  b: {period: mon}\nmqtt: {default: {host: h}}\n",
            &[],
        );

        let kinds: Vec<_> = graph
            .nodes
            .iter()
            .map(|n| (n.name.as_str(), n.kind))
            .collect();
        assert_eq!(kinds, [("a", "mqtt_subscribe"), ("b", "period")]);
    }

    #[test]
    fn template_marks_the_node_dynamic() {
        let graph = graph_of("events:\n  a: {forward: , next_event_template: x}\n", &[]);

        assert!(graph.nodes[0].dynamic);
        assert!(graph.links.is_empty());
    }

    #[test]
    fn broken_file_does_not_hide_the_others() {
        let graph = graph_of(
            "event_files: [bad.yaml, good.yaml]\n",
            &[
                ("bad.yaml", "a: {nope\n"),
                ("good.yaml", "b: {forward: }\n"),
            ],
        );

        assert_eq!(graph.unparsed, [1]);
        assert_eq!(graph.nodes.len(), 1);
    }

    #[test]
    fn duplicate_names_warn() {
        let graph = graph_of(
            "event_files: [e.yaml]\nevents:\n  a: {forward: }\n",
            &[("e.yaml", "a: {print: stdout}\n")],
        );

        // a normal start keeps the event of the event file
        assert_eq!(graph.nodes.len(), 1);
        assert_eq!(graph.nodes[0].kind, "print");
        let warning = &graph.problems[0];
        assert_eq!(warning.severity, Severity::Warning);
        assert!(
            warning.message.contains("a ")
                && warning.message.contains("e.yaml")
                && warning.message.contains("main.yaml"),
            "{warning:?}"
        );
    }

    #[test]
    fn main_section_that_needs_the_rest_of_the_file_warns() {
        let graph = graph_of("data: &d x\nevents:\n  a: {forward: , data: *d}\n", &[]);

        assert_eq!(graph.unparsed, [0]);
        assert_eq!(graph.problems.len(), 1);
    }

    #[test]
    fn feature_events_are_read_only() {
        let config: Config =
            serde_yaml::from_str("event_files: [examples/state.feature]\n").unwrap();
        let editable = editable_files(Path::new("main.yaml"), &config);
        let overlay = Overlay([("main.yaml".into(), String::new())].into());

        let graph = graph(&editable, &overlay);

        assert!(!graph.nodes.is_empty());
        assert!(graph.nodes.iter().all(|n| n.read_only));
    }
}
