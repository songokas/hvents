use core::{cmp::Ordering, str::FromStr};

use indexmap::IndexMap;
use serde_json::Value;

use serde::{Deserialize, Serialize};
use strum::EnumString;

use crate::resolve::{ResolveContext, flatten_leaves, lookup};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonOperation {
    Equal,
    NotEqual,
    Lt,
    Gt,
}

impl FromStr for ComparisonOperation {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "is equal to" => ComparisonOperation::Equal,
            "is not equal to" => ComparisonOperation::NotEqual,
            "is above" | "is greater than" => ComparisonOperation::Gt,
            "is below" | "is lower than" => ComparisonOperation::Lt,
            s => return Err(format!("Unknown comparison {s}")),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, EnumString)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum DataToCompare {
    Data,
    Metadata,
    State,
}

/// The original comparison of one key with a value, always compares strings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyComparison {
    pub data_to_compare: DataToCompare,
    pub key: String,
    pub operation: ComparisonOperation,
    pub value: String,
}

impl LegacyComparison {
    pub fn matches(&self, ctx: &ResolveContext) -> bool {
        let v = match self.data_to_compare {
            DataToCompare::Data => ctx.data.get(&self.key),
            DataToCompare::Metadata => ctx.metadata.get(&self.key),
            DataToCompare::State => ctx.state.get(&self.key).map(|s| s.as_str()),
        };
        let Some(v) = v else {
            return false;
        };

        match self.operation {
            ComparisonOperation::Equal => v == self.value,
            ComparisonOperation::NotEqual => v != self.value,
            ComparisonOperation::Lt => v < self.value.as_str(),
            ComparisonOperation::Gt => v > self.value.as_str(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ComparisonEvent {
    Legacy(LegacyComparison),
    Condition(Condition),
}

impl ComparisonEvent {
    pub fn matches(&self, ctx: &ResolveContext) -> bool {
        match self {
            Self::Legacy(c) => c.matches(ctx),
            Self::Condition(c) => c.matches(ctx),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Data,
    Args,
    State,
}

impl Scope {
    /// The path root that reads this scope
    pub fn root(self) -> &'static str {
        match self {
            Scope::Data => "data",
            Scope::Args => "args",
            Scope::State => "state",
        }
    }
}

/// Keys (literal or paths) leading to the value to compare with, per scope
pub type Scoped = IndexMap<Scope, Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Eq(Scoped),
    Ne(Scoped),
    Lt(Scoped),
    Gt(Scoped),
    Lte(Scoped),
    Gte(Scoped),
    /// True when none of the keys is set
    Missing(Scoped),
    All(Vec<Condition>),
    Any(Vec<Condition>),
}

impl Condition {
    pub fn matches(&self, ctx: &ResolveContext) -> bool {
        match self {
            Self::Eq(s) => compare(s, ctx, |o| o == Ordering::Equal),
            Self::Ne(s) => compare(s, ctx, |o| o != Ordering::Equal),
            Self::Lt(s) => compare(s, ctx, |o| o == Ordering::Less),
            Self::Gt(s) => compare(s, ctx, |o| o == Ordering::Greater),
            Self::Lte(s) => compare(s, ctx, |o| o != Ordering::Greater),
            Self::Gte(s) => compare(s, ctx, |o| o != Ordering::Less),
            Self::Missing(s) => entries(s, ctx, true)
                .is_some_and(|e| e.iter().all(|(path, _)| lookup_in(path, ctx).is_none())),
            Self::All(list) => !list.is_empty() && list.iter().all(|c| c.matches(ctx)),
            Self::Any(list) => list.iter().any(|c| c.matches(ctx)),
        }
    }
}

type Entry = ((Scope, Vec<String>), Value);

/// Keys with the value to compare with, `None` when a key can not be resolved
/// or nothing is listed
fn entries(scoped: &Scoped, ctx: &ResolveContext, leaf_is_segment: bool) -> Option<Vec<Entry>> {
    let mut found = Vec::new();
    for (scope, tree) in scoped {
        for leaf in flatten_leaves(tree, ctx, leaf_is_segment) {
            let (path, expected) = leaf.ok()?;
            found.push(((*scope, path), expected));
        }
    }
    (!found.is_empty()).then_some(found)
}

fn lookup_in(path: &(Scope, Vec<String>), ctx: &ResolveContext) -> Option<Value> {
    lookup(&format!("{}.{}", path.0.root(), path.1.join(".")), ctx)
}

fn compare(scoped: &Scoped, ctx: &ResolveContext, accepts: fn(Ordering) -> bool) -> bool {
    let Some(entries) = entries(scoped, ctx, false) else {
        return false;
    };
    entries.iter().all(|(path, expected)| {
        lookup_in(path, ctx)
            .and_then(|actual| order(&actual, expected))
            .is_some_and(accepts)
    })
}

fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn as_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Numbers when both sides are numbers, text otherwise
pub(crate) fn order(actual: &Value, expected: &Value) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (as_number(actual), as_number(expected)) {
        return a.partial_cmp(&b);
    }
    Some(as_text(actual)?.cmp(&as_text(expected)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::events::data::{Data, Metadata};

    use super::*;

    fn matches(yaml: &str, data: Value, args: Value, state: &[(&str, &str)]) -> bool {
        let condition: ComparisonEvent = serde_yaml::from_str(yaml).unwrap();
        let (data, metadata) = (Data::Json(data), Metadata::default());
        let state: IndexMap<String, String> = state
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        condition.matches(&ResolveContext {
            data: &data,
            args: &args,
            state: &state,
            metadata: &metadata,
            segments: &[],
        })
    }

    fn state_matches(yaml: &str, state: &[(&str, &str)]) -> bool {
        matches(yaml, json!({"room": "r"}), Value::Null, state)
    }

    #[test]
    fn test_deserialize() {
        let json = r#"{
            "data_to_compare": "state",
            "key": "test",
            "operation": "lt",
            "value": "15"
        }"#;

        let event: ComparisonEvent = serde_json::from_str(json).unwrap();
        assert!(matches!(event, ComparisonEvent::Legacy(_)));
    }

    #[test]
    fn test_numeric_operators() {
        let lt = "lt: {state: {r: {t: 20.5}}}";
        assert!(state_matches(lt, &[("r.t", "9")]));
        assert!(state_matches(lt, &[("r.t", "20.4")]));
        assert!(!state_matches(lt, &[("r.t", "21")]));
        assert!(!state_matches(lt, &[("r.t", "20.5")]));
        assert!(state_matches(
            "lte: {state: {r: {t: 20.5}}}",
            &[("r.t", "20.5")]
        ));
        assert!(state_matches("gt: {state: {r: {t: 9}}}", &[("r.t", "15")]));
        assert!(state_matches(
            "gte: {state: {r: {t: 21.5}}}",
            &[("r.t", "21.5")]
        ));
        assert!(!state_matches(
            "gte: {state: {r: {t: 21.5}}}",
            &[("r.t", "21.4")]
        ));
        assert!(state_matches(
            "eq: {state: {r: {t: 21}}}",
            &[("r.t", "21.0")]
        ));
        assert!(state_matches("ne: {state: {r: {t: 21}}}", &[("r.t", "22")]));
    }

    #[test]
    fn test_string_comparison_when_not_numbers() {
        assert!(state_matches(
            "eq: {state: {r: {mode: 'off'}}}",
            &[("r.mode", "off")]
        ));
        assert!(!state_matches(
            "eq: {state: {r: {mode: 'off'}}}",
            &[("r.mode", "on")]
        ));
        assert!(state_matches(
            "ne: {state: {r: {mode: 'off'}}}",
            &[("r.mode", "on")]
        ));
    }

    #[test]
    fn test_legacy_string_comparison_unchanged() {
        let legacy =
            r#"{"data_to_compare": "state", "key": "k", "operation": "lt", "value": "15"}"#;
        let event: ComparisonEvent = serde_json::from_str(legacy).unwrap();
        let (data, metadata) = (Data::Empty, Metadata::default());
        let state: IndexMap<String, String> =
            [("k".to_string(), "9".to_string())].into_iter().collect();
        // "9" < "15" is false as strings
        assert!(!event.matches(&ResolveContext {
            data: &data,
            args: &Value::Null,
            state: &state,
            metadata: &metadata,
            segments: &[],
        }));
    }

    #[test]
    fn test_missing_key() {
        assert!(!state_matches("eq: {state: {r: {t: 1}}}", &[]));
        assert!(!state_matches("lt: {state: {r: {t: 1}}}", &[]));
        assert!(state_matches("missing: {state: {r: t}}", &[]));
        assert!(!state_matches("missing: {state: {r: t}}", &[("r.t", "1")]));
    }

    #[test]
    fn test_all_any() {
        let cold = r#"
all:
  - lt: {state: {data.room: {temperature: 20.5}}}
  - any:
      - eq: {state: {data.room: {internal_state: "off"}}}
      - missing: {state: {data.room: internal_state}}
      - all:
          - eq: {state: {data.room: {external_state: "off"}}}
          - eq: {state: {data.room: {waiting: "yes"}}}
"#;
        let data = json!({"room": "r"});
        let check = |state: &[(&str, &str)]| matches(cold, data.clone(), Value::Null, state);
        assert!(check(&[
            ("r.temperature", "19"),
            ("r.internal_state", "off")
        ]));
        assert!(check(&[("r.temperature", "19")]));
        assert!(check(&[
            ("r.temperature", "19"),
            ("r.internal_state", "on"),
            ("r.external_state", "off"),
            ("r.waiting", "yes"),
        ]));
        assert!(!check(&[
            ("r.temperature", "19"),
            ("r.internal_state", "on"),
            ("r.external_state", "off"),
            ("r.waiting", "no"),
        ]));
        assert!(!check(&[
            ("r.temperature", "22"),
            ("r.internal_state", "off")
        ]));
        assert!(!state_matches("all: []", &[]));
        assert!(!state_matches("any: []", &[]));
    }

    #[test]
    fn test_path_key_and_scopes() {
        let data = json!({"room": "sitting_room", "level": {"x": 5}});
        let args = json!({"limit": "4"});
        assert!(matches(
            "lt: {state: {data.room: {temperature: 20.5}}}",
            data.clone(),
            Value::Null,
            &[("sitting_room.temperature", "19")]
        ));
        assert!(matches(
            "gt: {data: {level: {x: 4}}}",
            data.clone(),
            Value::Null,
            &[]
        ));
        assert!(matches(
            "eq: {args: {limit: 4}}",
            data.clone(),
            args.clone(),
            &[]
        ));
        assert!(!matches("eq: {args: {limit: 5}}", data, args, &[]));
    }

    #[test]
    fn test_compare_with_another_value() {
        let data = json!({"room": "r", "target": "21"});
        assert!(matches(
            "gt: {state: {r: {t: data.target}}}",
            data.clone(),
            Value::Null,
            &[("r.t", "22")]
        ));
        assert!(!matches(
            "gt: {state: {r: {t: data.missing}}}",
            data,
            Value::Null,
            &[("r.t", "22")]
        ));
    }
}
