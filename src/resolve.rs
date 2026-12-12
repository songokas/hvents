use indexmap::IndexMap;
use serde_json::Value;

use crate::events::data::{Data, Metadata};

/// Names a path can start with, anything else is a literal
pub const ROOTS: [&str; 5] = ["data", "args", "state", "segments", "metadata"];

/// Everything a path can point to while an event runs
pub struct ResolveContext<'a> {
    pub data: &'a Data,
    pub args: &'a Value,
    pub state: &'a IndexMap<String, String>,
    pub metadata: &'a Metadata,
    pub segments: &'a [String],
}

/// A string is a path when it is a root or starts with a root and a dot
pub fn is_path(s: &str) -> bool {
    !s.contains(char::is_whitespace)
        && ROOTS
            .iter()
            .any(|root| s == *root || s.strip_prefix(root).is_some_and(|r| r.starts_with('.')))
}

/// The root a look-alike string misspells (`dta.room`), if any
pub fn near_root(s: &str) -> Option<&'static str> {
    if s.contains(char::is_whitespace) {
        return None;
    }
    let (first, _) = s.split_once('.')?;
    ROOTS
        .into_iter()
        .find(|root| edit_distance(first, root) == 1)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

fn data_value(data: &Data) -> Option<Value> {
    match data {
        Data::Json(v) => Some(v.clone()),
        Data::String(s) => Some(Value::String(s.clone())),
        Data::Bytes(b) => Some(Value::String(String::from_utf8_lossy(b).into_owned())),
        Data::Empty => None,
    }
}

fn navigate(value: &Value, segments: &[&str]) -> Option<Value> {
    let mut current = value;
    for segment in segments {
        current = match current {
            Value::Object(map) => map.get(*segment)?,
            Value::Array(list) => list.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    (!current.is_null()).then(|| current.clone())
}

pub fn lookup(path: &str, ctx: &ResolveContext) -> Option<Value> {
    let mut parts = path.split('.');
    let root = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    match root {
        "data" => navigate(&data_value(ctx.data)?, &rest),
        "args" => navigate(ctx.args, &rest),
        "metadata" => navigate(ctx.metadata.as_value(), &rest),
        "state" if !rest.is_empty() => ctx
            .state
            .get(&rest.join("."))
            .map(|v| Value::String(v.clone())),
        "segments" => ctx
            .segments
            .get(rest.first()?.parse::<usize>().ok()?)
            .map(|v| Value::String(v.clone())),
        _ => None,
    }
}

/// Looks up path strings in a value, everything else is kept as it is
pub fn resolve_value(v: &Value, ctx: &ResolveContext) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) if is_path(s) => {
            lookup(s, ctx).ok_or_else(|| format!("{s} could not be resolved"))?
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), resolve_value(v, ctx)?)))
                .collect::<Result<_, String>>()?,
        ),
        Value::Array(list) => Value::Array(
            list.iter()
                .map(|v| resolve_value(v, ctx))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// Like `resolve_value` but a path that can not be resolved stays as it is,
/// for plain data where such a string may be an ordinary value
pub fn resolve_value_lenient(v: &Value, ctx: &ResolveContext) -> Value {
    match v {
        Value::String(s) if is_path(s) => lookup(s, ctx).unwrap_or_else(|| v.clone()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), resolve_value_lenient(v, ctx)))
                .collect(),
        ),
        Value::Array(list) => {
            Value::Array(list.iter().map(|v| resolve_value_lenient(v, ctx)).collect())
        }
        other => other.clone(),
    }
}

fn scalar_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

type Leaf = Result<(Vec<String>, Value), String>;

/// Walks a nested mapping into key segments and resolved leaf values. A key
/// that is a path resolves to its value, other keys are literal segments. With
/// `leaf_is_segment` a string leaf is the last key segment instead of a value.
pub fn flatten_leaves(tree: &Value, ctx: &ResolveContext, leaf_is_segment: bool) -> Vec<Leaf> {
    fn walk(
        value: &Value,
        prefix: &[String],
        ctx: &ResolveContext,
        leaf_is_segment: bool,
        out: &mut Vec<Leaf>,
    ) {
        if let Value::Object(map) = value {
            for (key, child) in map {
                let segment = if is_path(key) {
                    match lookup(key, ctx).as_ref().and_then(scalar_to_string) {
                        Some(s) => s,
                        None => {
                            out.push(Err(format!("key {key} could not be resolved")));
                            continue;
                        }
                    }
                } else {
                    key.clone()
                };
                let mut path = prefix.to_vec();
                path.push(segment);
                walk(child, &path, ctx, leaf_is_segment, out);
            }
            return;
        }

        if leaf_is_segment {
            let mut path = prefix.to_vec();
            match value.as_str() {
                Some(last) => {
                    path.push(last.to_string());
                    out.push(Ok((path, Value::Null)));
                }
                None => out.push(Err(format!("{} needs a key name", prefix.join(".")))),
            }
            return;
        }
        out.push(resolve_value(value, ctx).map(|v| (prefix.to_vec(), v)));
    }

    let mut out = Vec::new();
    walk(tree, &[], ctx, leaf_is_segment, &mut out);
    out
}

/// Walks a nested mapping into flat dotted state keys and string values
pub fn flatten_state(tree: &Value, ctx: &ResolveContext) -> Vec<Result<(String, String), String>> {
    flatten_leaves(tree, ctx, false)
        .into_iter()
        .map(|leaf| {
            let (segments, value) = leaf?;
            let key = segments.join(".");
            scalar_to_string(&value)
                .map(|v| (key.clone(), v))
                .ok_or_else(|| format!("{key} has no value"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Fixture {
        data: Data,
        args: Value,
        state: IndexMap<String, String>,
        metadata: Metadata,
        segments: Vec<String>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                data: json!({"room": "sitting_room", "power": "1", "nested": {"a": {"b": 5}}})
                    .into(),
                args: json!({"body": "1", "mode": "on"}),
                state: [("sitting_room.temperature".to_string(), "19".to_string())]
                    .into_iter()
                    .collect(),
                metadata: json!({"topic": "a/b"}).into(),
                segments: vec!["hvac".to_string(), "sitting_room".to_string()],
            }
        }

        fn ctx(&self) -> ResolveContext<'_> {
            ResolveContext {
                data: &self.data,
                args: &self.args,
                state: &self.state,
                metadata: &self.metadata,
                segments: &self.segments,
            }
        }
    }

    #[test]
    fn test_is_path() {
        for s in [
            "data",
            "data.room",
            "args.body",
            "state.a.b",
            "segments.3",
            "metadata.x",
        ] {
            assert!(is_path(s), "{s}");
        }
        for s in [
            "dta.room",
            "database",
            "21.5",
            "hvac/x",
            "data is ready",
            "",
        ] {
            assert!(!is_path(s), "{s}");
        }
    }

    #[test]
    fn test_near_root() {
        assert_eq!(near_root("dta.room"), Some("data"));
        assert_eq!(near_root("arg.body"), Some("args"));
        for s in ["example.com", "21.5", "data.room", "data", "hvac/x"] {
            assert_eq!(near_root(s), None, "{s}");
        }
    }

    #[test]
    fn test_lookup() {
        let f = Fixture::new();
        let ctx = f.ctx();
        assert_eq!(lookup("data.room", &ctx), Some(json!("sitting_room")));
        assert_eq!(lookup("data.nested.a.b", &ctx), Some(json!(5)));
        assert_eq!(lookup("data", &ctx).unwrap()["power"], json!("1"));
        assert_eq!(lookup("args.mode", &ctx), Some(json!("on")));
        assert_eq!(
            lookup("state.sitting_room.temperature", &ctx),
            Some(json!("19"))
        );
        assert_eq!(lookup("segments.1", &ctx), Some(json!("sitting_room")));
        assert_eq!(lookup("metadata.topic", &ctx), Some(json!("a/b")));
        for missing in [
            "data.nope",
            "args.nope",
            "state.nope",
            "segments.9",
            "segments.x",
        ] {
            assert_eq!(lookup(missing, &ctx), None, "{missing}");
        }
    }

    #[test]
    fn test_lookup_whole_string_data() {
        let mut f = Fixture::new();
        f.data = Data::String("on".to_string());
        assert_eq!(lookup("data", &f.ctx()), Some(json!("on")));
        f.data = Data::Empty;
        assert_eq!(lookup("data", &f.ctx()), None);
    }

    #[test]
    fn test_resolve_value() {
        let f = Fixture::new();
        let resolved = resolve_value(
            &json!({"room": "segments.1", "body": "1", "n": 2, "list": ["args.mode", "x"], "args.mode": "kept"}),
            &f.ctx(),
        )
        .unwrap();
        assert_eq!(
            resolved,
            json!({"room": "sitting_room", "body": "1", "n": 2, "list": ["on", "x"], "args.mode": "kept"})
        );

        let error = resolve_value(&json!({"x": "data.missing"}), &f.ctx()).unwrap_err();
        assert!(error.contains("data.missing"), "{error}");
    }

    #[test]
    fn test_resolve_value_lenient_keeps_unresolved_paths() {
        let f = Fixture::new();
        let resolved = resolve_value_lenient(
            &json!({"room": "data.room", "kind": "state", "n": 1}),
            &f.ctx(),
        );
        assert_eq!(
            resolved,
            json!({"room": "sitting_room", "kind": "state", "n": 1})
        );
    }

    #[test]
    fn test_flatten_state() {
        let f = Fixture::new();
        let tree = json!({"data.room": {"power": "data.power", "waiting": "no", "count": 3}});
        let mut flat: Vec<_> = flatten_state(&tree, &f.ctx())
            .into_iter()
            .map(Result::unwrap)
            .collect();
        flat.sort();
        assert_eq!(
            flat,
            vec![
                ("sitting_room.count".to_string(), "3".to_string()),
                ("sitting_room.power".to_string(), "1".to_string()),
                ("sitting_room.waiting".to_string(), "no".to_string()),
            ]
        );
    }

    #[test]
    fn test_flatten_state_unresolved_leaf_keeps_siblings() {
        let f = Fixture::new();
        let tree = json!({"data.room": {"power": "data.missing", "waiting": "no"}});
        let flat = flatten_state(&tree, &f.ctx());
        assert_eq!(flat.len(), 2);
        assert!(flat[0].as_ref().unwrap_err().contains("data.missing"));
        assert_eq!(
            flat[1],
            Ok(("sitting_room.waiting".to_string(), "no".to_string()))
        );
    }

    #[test]
    fn test_flatten_state_null_leaf_is_error() {
        let f = Fixture::new();
        let flat = flatten_state(&json!({"a": null}), &f.ctx());
        assert!(flat[0].is_err());
    }
}
