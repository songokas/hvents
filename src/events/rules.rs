use std::{cell::RefCell, fmt, sync::OnceLock};

use indexmap::IndexMap;
use log::{debug, warn};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::Value;

use crate::{
    events::comparison::Scope,
    expression::{Expr, parse},
    resolve::{ROOTS, ResolveContext, is_path, lookup, resolve_value},
};

use super::{EventName, NextEvent, deserialize_next_event};

/// Ordered cases, the first one that is true decides where the chain goes.
/// Written as a plain list of cases or with a `scope` next to `cases`.
#[derive(Debug, Clone, Serialize)]
pub struct RulesEvent {
    /// Where bare names are read from, e.g. `state: data.room` reads the state
    /// keys under the room of the data
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub scope: RulesScope,
    pub cases: Vec<Rule>,
}

/// Where bare names are read from, see `RulesEvent`
pub type RulesScope = IndexMap<Scope, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub when: String,
    /// Written as `next_event` or `next_events`
    #[serde(
        flatten,
        deserialize_with = "deserialize_targets",
        serialize_with = "serialize_targets"
    )]
    pub next_event: Vec<EventName>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub args: IndexMap<String, Value>,
    /// Compiled from `when` on first use, see `RulesEvent::validate`
    #[serde(skip)]
    compiled: OnceLock<Result<Expr, String>>,
}

fn deserialize_targets<'de, D>(deserializer: D) -> Result<Vec<EventName>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match deserialize_next_event(deserializer)? {
        Some(NextEvent::Template(_)) => {
            return Err(de::Error::custom(
                "rules take next_event or next_events, not a template",
            ));
        }
        Some(next) => next.names().to_vec(),
        // reported with the rule number when the events are validated
        None => Vec::new(),
    })
}

fn serialize_targets<S: Serializer>(names: &[EventName], serializer: S) -> Result<S::Ok, S::Error> {
    match names {
        [name] => NextEvent::Name(name.clone()),
        names => NextEvent::Names(names.to_vec()),
    }
    .serialize(serializer)
}

impl<'de> Deserialize<'de> for RulesEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Scoped {
            #[serde(default)]
            scope: RulesScope,
            cases: Vec<Rule>,
        }

        struct RulesVisitor;

        impl<'de> Visitor<'de> for RulesVisitor {
            type Value = RulesEvent;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "a list of cases or a mapping with scope and cases")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut cases = Vec::new();
                while let Some(case) = seq.next_element()? {
                    cases.push(case);
                }
                Ok(RulesEvent {
                    scope: Default::default(),
                    cases,
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let Scoped { scope, cases } =
                    de::Deserialize::deserialize(MapAccessDeserializer::new(map))?;
                Ok(RulesEvent { scope, cases })
            }
        }

        deserializer.deserialize_any(RulesVisitor)
    }
}

impl Rule {
    fn expression(&self) -> &Result<Expr, String> {
        self.compiled
            .get_or_init(|| parse(&self.when).map_err(|e| format!("{e} in `{}`", self.when)))
    }

    /// The args of the rule resolved against the received event
    pub fn resolved_args(&self, ctx: &ResolveContext) -> Result<Value, String> {
        let args = self.args.clone().into_iter().collect();
        resolve_value(&Value::Object(args), ctx)
    }
}

const KEYWORDS: [&str; 6] = ["and", "or", "not", "true", "false", "null"];

fn is_root(name: &str) -> bool {
    let first = name.split('.').next().unwrap_or_default();
    ROOTS.contains(&first)
}

impl RulesEvent {
    /// Checks everything that can be known when the events are loaded
    pub fn validate(&self, event_name: &str) -> Result<(), String> {
        if self.cases.is_empty() {
            return Err(format!("rules event {event_name} has no rules"));
        }
        for (index, rule) in self.cases.iter().enumerate() {
            let number = index + 1;
            let expression = rule
                .expression()
                .as_ref()
                .map_err(|e| format!("rules event {event_name} rule {number}: {e}"))?;
            if rule.next_event.is_empty() {
                return Err(format!(
                    "rules event {event_name} rule {number} needs a next_event"
                ));
            }
            for name in expression.names() {
                let lower = name.to_lowercase();
                if name != lower && KEYWORDS.contains(&lower.as_str()) {
                    return Err(format!(
                        "rules event {event_name} rule {number}: {name} is read as a name, keywords are written in lower case: {lower}"
                    ));
                }
            }
            if self.scope.is_empty()
                && let Some(name) = expression.names().into_iter().find(|n| !is_root(n))
            {
                return Err(format!(
                    "rules event {event_name} rule {number}: {name} is not a path (data, args, state, segments, metadata) and there is no scope to read it from, scope is written inside rules next to cases"
                ));
            }
        }
        Ok(())
    }

    /// The first rule whose condition is true
    pub fn decide(&self, event_name: &str, ctx: &ResolveContext) -> Option<&Rule> {
        let prefixes: Vec<(Scope, String)> = self
            .scope
            .iter()
            .filter_map(|(scope, prefix)| {
                if !is_path(prefix) {
                    return Some((*scope, prefix.clone()));
                }
                match lookup(prefix, ctx) {
                    Some(Value::String(s)) => Some((*scope, s)),
                    Some(Value::Number(n)) => Some((*scope, n.to_string())),
                    _ => {
                        warn!("Rules event {event_name}: scope {prefix} could not be resolved");
                        None
                    }
                }
            })
            .collect();

        for (index, rule) in self.cases.iter().enumerate() {
            let number = index + 1;
            let expression = match rule.expression() {
                Ok(expression) => expression,
                Err(e) => {
                    warn!("Rules event {event_name} rule {number}: {e}");
                    continue;
                }
            };
            let seen = RefCell::new(Vec::new());
            let result = expression.eval(&|name| {
                let value = if is_root(name) {
                    lookup(name, ctx)
                } else {
                    prefixes.iter().find_map(|(scope, prefix)| {
                        lookup(&format!("{}.{prefix}.{name}", scope.root()), ctx)
                    })
                }
                .unwrap_or(Value::Null);
                seen.borrow_mut().push(format!("{name} = {value}"));
                value
            });
            debug!(
                "Rules event {event_name} rule {number} `{}`: {} -> {result:?}",
                rule.when,
                seen.borrow().join(", ")
            );
            match result {
                Ok(true) => return Some(rule),
                Ok(false) => (),
                Err(e) => warn!("Rules event {event_name} rule {number}: {e}"),
            }
        }
        debug!("Rules event {event_name}: no rule matches");
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::events::data::{Data, Metadata};

    use super::*;

    #[derive(Deserialize)]
    struct Doc {
        rules: RulesEvent,
    }

    fn rules(yaml: &str) -> Doc {
        serde_yaml::from_str(yaml).unwrap()
    }

    fn decide(event: &Doc, data: Value, state: &[(&str, &str)]) -> Option<String> {
        let (data, metadata) = (Data::Json(data), Metadata::default());
        let state: IndexMap<String, String> = state
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        event
            .rules
            .decide(
                "test",
                &ResolveContext {
                    data: &data,
                    args: &Value::Null,
                    state: &state,
                    metadata: &metadata,
                    segments: &[],
                },
            )
            .map(|rule| rule.next_event.join(","))
    }

    const THERMOSTAT: &str = r#"
rules:
  scope: { state: data.room }
  cases:
    - when: temperature > 21.5 and internal_state == "on"
      next_event: turn_off
    - when: temperature > 21.5 and external_state == "on" and waiting == "yes"
      next_event: turn_off_again
    - when: temperature < 20.5
      next_events: [can_turn_on, log_cold]
      args: { reason: cold, room: data.room }
"#;

    #[test]
    fn test_deserialize() {
        let event = rules(THERMOSTAT);
        assert_eq!(event.rules.cases.len(), 3);
        assert_eq!(event.rules.scope[&Scope::State], "data.room");
        assert_eq!(event.rules.cases[0].next_event, ["turn_off"]);
        assert_eq!(event.rules.cases[2].next_event, ["can_turn_on", "log_cold"]);
        assert_eq!(event.rules.cases[2].args["reason"], json!("cold"));
        for invalid in [
            "rules: {scope: {nope: x}, cases: []}",
            "rules: {scope: {state: x}}",
            "rules: {scope: {state: x}, case: []}",
        ] {
            assert!(serde_yaml::from_str::<Doc>(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn test_validate_ok() {
        let doc = rules(THERMOSTAT);
        doc.rules.validate("decide").unwrap();
        // paths need no scope
        let doc = rules("rules: [{when: 'state.r.t > 1', next_event: a}]");
        doc.rules.validate("decide").unwrap();
    }

    #[test]
    fn test_validate_errors() {
        let error = |yaml: &str| {
            let doc = rules(yaml);
            doc.rules.validate("decide").unwrap_err()
        };

        let e = error("rules: {scope: {state: x}, cases: [{when: 'a <', next_event: b}]}");
        assert!(
            e.contains("decide") && e.contains("rule 1") && e.contains("column 4"),
            "{e}"
        );

        let e = error("rules: []");
        assert!(e.contains("decide") && e.contains("no rules"), "{e}");

        let e = error("rules: {scope: {state: x}, cases: [{when: 'a == 1', next_events: []}]}");
        assert!(e.contains("rule 1") && e.contains("next_event"), "{e}");

        let e = error("rules: [{when: 'temperature < 1', next_event: b}]");
        assert!(e.contains("temperature") && e.contains("scope"), "{e}");
    }

    #[test]
    fn test_validate_keywords_in_the_wrong_case() {
        for name in ["True", "FALSE", "Null", "AND", "Or", "Not"] {
            let doc = rules(&format!(
                "rules: {{scope: {{state: x}}, cases: [{{when: 'power == {name}', next_event: b}}]}}"
            ));
            let error = doc.rules.validate("decide").unwrap_err();
            assert!(
                error.contains(name) && error.contains("lower case"),
                "{error}"
            );
        }
        // names that only contain a keyword are fine
        let doc = rules(
            "rules: {scope: {state: x}, cases: [{when: 'android == 1 and truth == 1', next_event: b}]}",
        );
        doc.rules.validate("decide").unwrap();
    }

    #[test]
    fn test_decide_first_match_wins() {
        let event = rules(THERMOSTAT);
        let data = json!({"room": "r"});
        // both of the first two are true, the first one wins
        let state = [
            ("r.temperature", "23"),
            ("r.internal_state", "on"),
            ("r.external_state", "on"),
            ("r.waiting", "yes"),
        ];
        assert_eq!(
            decide(&event, data.clone(), &state).as_deref(),
            Some("turn_off")
        );
        let state = [
            ("r.temperature", "23"),
            ("r.external_state", "on"),
            ("r.waiting", "yes"),
        ];
        assert_eq!(
            decide(&event, data.clone(), &state).as_deref(),
            Some("turn_off_again")
        );
        let state = [("r.temperature", "19")];
        assert_eq!(
            decide(&event, data.clone(), &state).as_deref(),
            Some("can_turn_on,log_cold")
        );
        assert_eq!(decide(&event, data, &[("r.temperature", "21")]), None);
    }

    #[test]
    fn test_decide_paths_without_scope() {
        let event = rules(
            "rules: [{when: 'state.r.temperature > 21.5 and data.room == \"r\"', next_event: a}]",
        );
        let state = [("r.temperature", "23")];
        assert_eq!(
            decide(&event, json!({"room": "r"}), &state).as_deref(),
            Some("a")
        );
        assert_eq!(decide(&event, json!({"room": "x"}), &state), None);
    }

    #[test]
    fn test_scope_order_and_literal_prefix() {
        let event = rules(
            "rules: {scope: {state: r, data: payload}, cases: [{when: 'mode == \"x\"', next_event: a}, {when: 'extra == 1', next_event: b}]}",
        );
        // the state scope is searched before the data scope
        assert_eq!(
            decide(
                &event,
                json!({"payload": {"mode": "y", "extra": 1}}),
                &[("r.mode", "x")]
            )
            .as_deref(),
            Some("a")
        );
        assert_eq!(
            decide(&event, json!({"payload": {"mode": "x"}}), &[]).as_deref(),
            Some("a")
        );
        assert_eq!(
            decide(&event, json!({"payload": {"extra": 1}}), &[]).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn test_unresolved_scope_prefix_matches_nothing() {
        let event = rules(
            "rules: {scope: {state: data.room}, cases: [{when: 'temperature < 20', next_event: a}, {when: 'temperature == null', next_event: b}]}",
        );
        // no room in the data: every scoped name is null, only the null rule matches
        assert_eq!(
            decide(&event, json!({}), &[("r.temperature", "1")]).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn test_typo_name_is_null() {
        let event = rules(
            "rules: {scope: {state: data.room}, cases: [{when: 'temprature < 20.5', next_event: a}]}",
        );
        assert_eq!(
            decide(&event, json!({"room": "r"}), &[("r.temperature", "1")]),
            None
        );
    }

    #[test]
    fn test_resolved_args() {
        let event = rules(THERMOSTAT);
        let (data, metadata, state) = (
            Data::Json(json!({"room": "r"})),
            Metadata::default(),
            IndexMap::new(),
        );
        let ctx = ResolveContext {
            data: &data,
            args: &Value::Null,
            state: &state,
            metadata: &metadata,
            segments: &[],
        };
        assert_eq!(
            event.rules.cases[2].resolved_args(&ctx).unwrap(),
            json!({"reason": "cold", "room": "r"})
        );
    }
}
