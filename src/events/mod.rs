#[cfg(feature = "reqwest")]
pub mod api_call;
#[cfg(feature = "tiny_http")]
pub mod api_listen;
pub mod command;
pub mod comparison;
pub mod data;
pub mod days;
pub mod file_changed;
pub mod file_read;
pub mod file_watch;
pub mod file_write;
pub mod mqtt_publish;
pub mod mqtt_subscribe;
pub mod mqtt_unsubscribe;
pub mod opening_hours;
pub mod period;
pub mod print;
pub mod rules;
#[cfg(all(unix, feature = "evdev"))]
pub mod scan_code_read;
pub mod time;

use command::CommandEvent;
use core::{fmt::Display, ops::Deref};
use data::{Data, Metadata};
use indexmap::{IndexMap, IndexSet};
#[cfg(feature = "rumqttc")]
use mqtt_unsubscribe::MqttUnsubscribeEvent;
use period::PeriodEvent;
use print::PrintEvent;
use serde::{Deserialize, Serialize, de};
use serde_json::Value;
use std::{borrow::Borrow, hash::Hash, path::PathBuf};
use time::{ExecuteTime, TimeEvent, str_to_time};

#[cfg(feature = "tiny_http")]
use api_listen::ApiListenEvent;
#[cfg(feature = "notify")]
use file_changed::FileChangedEvent;
use file_read::FileReadEvent;
#[cfg(feature = "notify")]
use file_watch::WatchEvent;
use file_write::FileWriteEvent;
#[cfg(feature = "rumqttc")]
use mqtt_publish::MqttPublishEvent;
#[cfg(feature = "rumqttc")]
use mqtt_subscribe::MqttSubscribeEvent;

#[cfg(feature = "reqwest")]
use api_call::ApiCallEvent;

use crate::events::{comparison::ComparisonEvent, print::Output};
use crate::resolve::{ResolveContext, near_root, resolve_value, resolve_value_lenient};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    #[cfg(feature = "rumqttc")]
    #[serde(deserialize_with = "deserialize_mqtt_publish_event")]
    MqttPublish(MqttPublishEvent),
    #[cfg(feature = "rumqttc")]
    #[serde(deserialize_with = "deserialize_mqtt_subscribe_event")]
    MqttSubscribe(MqttSubscribeEvent),
    #[cfg(feature = "rumqttc")]
    #[serde(deserialize_with = "deserialize_mqtt_unsubscribe_event")]
    MqttUnsubscribe(MqttUnsubscribeEvent),
    #[serde(deserialize_with = "deserialize_time_event")]
    Time(TimeEvent),
    #[serde(deserialize_with = "deserialize_time_event")]
    Repeat(TimeEvent),
    Period(PeriodEvent),
    #[cfg(feature = "reqwest")]
    #[serde(deserialize_with = "deserialize_api_call_event")]
    ApiCall(ApiCallEvent),
    #[cfg(feature = "tiny_http")]
    #[serde(deserialize_with = "deserialize_api_listen_event")]
    ApiListen(ApiListenEvent),
    #[serde(deserialize_with = "deserialize_file_read_event")]
    FileRead(FileReadEvent),
    #[serde(deserialize_with = "deserialize_file_write_event")]
    FileWrite(FileWriteEvent),
    #[cfg(feature = "notify")]
    #[serde(deserialize_with = "deserialize_watch_event")]
    Watch(WatchEvent),
    #[cfg(feature = "notify")]
    #[serde(deserialize_with = "deserialize_file_changed_event")]
    FileChanged(FileChangedEvent),
    Execute(CommandEvent),
    #[serde(deserialize_with = "deserialize_print_event")]
    Print(PrintEvent),
    ForwardData(Vec<Data>),
    Forward,
    #[cfg(all(unix, feature = "evdev"))]
    ScanCodeRead(scan_code_read::ScanCodeReadEvent),
    Comparison(ComparisonEvent),
    Rules(rules::RulesEvent),
}

impl EventType {
    /// The key the type is written with in the configuration, `Display` is
    /// what metrics are labelled with and differs
    pub fn key(&self) -> &'static str {
        match self {
            #[cfg(feature = "rumqttc")]
            Self::MqttPublish(_) => "mqtt_publish",
            #[cfg(feature = "rumqttc")]
            Self::MqttSubscribe(_) => "mqtt_subscribe",
            #[cfg(feature = "rumqttc")]
            Self::MqttUnsubscribe(_) => "mqtt_unsubscribe",
            Self::Time(_) => "time",
            Self::Repeat(_) => "repeat",
            Self::Period(_) => "period",
            #[cfg(feature = "reqwest")]
            Self::ApiCall(_) => "api_call",
            #[cfg(feature = "tiny_http")]
            Self::ApiListen(_) => "api_listen",
            Self::FileRead(_) => "file_read",
            Self::FileWrite(_) => "file_write",
            #[cfg(feature = "notify")]
            Self::Watch(_) => "watch",
            #[cfg(feature = "notify")]
            Self::FileChanged(_) => "file_changed",
            Self::Execute(_) => "execute",
            Self::Print(_) => "print",
            Self::ForwardData(_) => "forward_data",
            Self::Forward => "forward",
            #[cfg(all(unix, feature = "evdev"))]
            Self::ScanCodeRead(_) => "scan_code_read",
            Self::Comparison(_) => "comparison",
            Self::Rules(_) => "rules",
        }
    }
}

impl Display for EventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(feature = "rumqttc")]
            EventType::MqttPublish(_) => write!(f, "mqtt_publish"),
            #[cfg(feature = "rumqttc")]
            EventType::MqttSubscribe(_) => write!(f, "mqtt_publish"),
            #[cfg(feature = "rumqttc")]
            EventType::MqttUnsubscribe(_) => write!(f, "mqtt_unsubscribe"),
            EventType::Time(_) => write!(f, "time"),
            EventType::Repeat(_) => write!(f, "time_repeat"),
            EventType::Period(_) => write!(f, "time_period"),
            #[cfg(feature = "reqwest")]
            EventType::ApiCall(_) => write!(f, "api_call"),
            #[cfg(feature = "tiny_http")]
            EventType::ApiListen(_) => write!(f, "api_listen"),
            EventType::FileRead(_) => write!(f, "file_read"),
            EventType::FileWrite(_) => write!(f, "file_write"),
            #[cfg(feature = "notify")]
            EventType::Watch(_) => write!(f, "watch"),
            #[cfg(feature = "notify")]
            EventType::FileChanged(_) => write!(f, "file_changed"),
            EventType::Execute(_) => write!(f, "execute"),
            EventType::Print(_) => write!(f, "print"),
            EventType::Forward => write!(f, "pass"),
            EventType::ForwardData(_) => write!(f, "forward data"),
            #[cfg(all(unix, feature = "evdev"))]
            EventType::ScanCodeRead(_) => write!(f, "scan_code_read"),
            EventType::Comparison(_) => write!(f, "comparison"),
            EventType::Rules(_) => write!(f, "rules"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferencingEvent {
    #[serde(default)]
    pub name: EventName,
    #[serde(flatten)]
    #[serde(deserialize_with = "deserialize_event_type")]
    pub event_type: EventType,
    #[serde(flatten, deserialize_with = "deserialize_next_event")]
    pub next_event: Option<NextEvent>,
    #[serde(default)]
    pub metadata: Metadata,
    pub state: Option<StateData>,
    #[serde(default)]
    pub data: Data,
    #[serde(default)]
    pub merge_data: MergePolicy,
    /// Values handed to the next event only, paths are resolved when this event runs
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub args: IndexMap<String, Value>,
    /// What the previous event handed over
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub incoming_args: Value,
    /// Hands the incoming args on unchanged (generated forwarding events)
    #[serde(skip)]
    pub pass_args: bool,
    /// The filled in `event_id` of a scheduled timer, set once by the queue
    #[serde(rename = "_timer_id", default, skip_serializing_if = "Option::is_none")]
    pub timer_id: Option<String>,
}

// #[cfg(test)]
impl Default for ReferencingEvent {
    fn default() -> Self {
        Self {
            name: Default::default(),
            event_type: EventType::Forward,
            next_event: Default::default(),
            metadata: Default::default(),
            state: Default::default(),
            data: Default::default(),
            merge_data: Default::default(),
            args: Default::default(),
            incoming_args: Default::default(),
            pass_args: Default::default(),
            timer_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateData {
    pub count: Option<String>,
    #[serde(default)]
    pub replace: IndexMap<String, String>,
    /// Nested values written to dotted state keys, keys and values may be paths
    #[serde(flatten)]
    pub values: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
pub enum NextEvent {
    #[serde(rename = "next_event")]
    Name(EventName),
    /// Every event in the list gets the same data and args
    #[serde(rename = "next_events")]
    Names(Vec<EventName>),
    #[serde(rename = "next_event_template")]
    Template(String),
}

/// Reads whichever of the keys names what follows, at most one can be used.
/// An empty list is kept and rejected when the events are validated
pub(crate) fn deserialize_next_event<'de, D>(deserializer: D) -> Result<Option<NextEvent>, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct Keys {
        next_event: Option<EventName>,
        next_events: Option<Vec<EventName>>,
        next_event_template: Option<String>,
    }

    let keys = Keys::deserialize(deserializer).map_err(|e| {
        de::Error::custom(format!(
            "next_event takes one name, next_events a list of names: {e}"
        ))
    })?;
    Ok(
        match (keys.next_event, keys.next_events, keys.next_event_template) {
            (None, None, None) => None,
            (Some(name), None, None) => Some(NextEvent::Name(name)),
            (None, Some(mut names), None) if names.len() == 1 => {
                Some(NextEvent::Name(names.remove(0)))
            }
            (None, Some(names), None) => Some(NextEvent::Names(names)),
            (None, None, Some(template)) => Some(NextEvent::Template(template)),
            _ => {
                return Err(de::Error::custom(
                    "use only one of next_event, next_events and next_event_template",
                ));
            }
        },
    )
}

impl NextEvent {
    /// Names of the events that follow, a template is not known before it runs
    pub fn names(&self) -> &[EventName] {
        match self {
            NextEvent::Name(name) => std::slice::from_ref(name),
            NextEvent::Names(names) => names,
            NextEvent::Template(_) => &[],
        }
    }
}

impl Deref for NextEvent {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        match self {
            NextEvent::Name(s) => s.deref(),
            NextEvent::Names(names) => names.first().map(String::as_str).unwrap_or("unknown"),
            NextEvent::Template(_) => "unknown",
        }
    }
}

impl From<&'static str> for NextEvent {
    fn from(value: &'static str) -> Self {
        Self::Name(value.to_string())
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize, Copy)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    #[default]
    YesIfEmpty,
    Yes,
    No,
    Overwrite,
}

impl ReferencingEvent {
    pub fn merge(&mut self, data: Data) {
        self.data.merge_with_policy(data, self.merge_data);
    }

    pub fn try_merge_bytes(&mut self, bytes: &[u8]) {
        match self.merge_data {
            MergePolicy::YesIfEmpty => {
                if self.data == Data::Empty {
                    self.data.try_merge_bytes(bytes)
                }
            }
            MergePolicy::Yes => self.data.try_merge_bytes(bytes),
            MergePolicy::No => (),
            MergePolicy::Overwrite => self.data = Data::Bytes(bytes.to_vec()),
        }
    }

    pub fn event_id(&self) -> &str {
        if let EventType::Time(t) | EventType::Repeat(t) = &self.event_type {
            self.timer_id
                .as_deref()
                .or(t.event_id.as_deref())
                .unwrap_or(&self.name)
        } else {
            &self.name
        }
    }

    pub fn time_event(&self) -> Option<&TimeEvent> {
        if let EventType::Time(t) | EventType::Repeat(t) = &self.event_type {
            Some(t)
        } else {
            None
        }
    }

    fn generated(name: &str, next_event: NextEvent) -> ReferencingEvent {
        Self {
            name: format!("generated_from_{name}"),
            next_event: next_event.into(),
            event_type: EventType::Forward,
            metadata: Default::default(),
            state: Default::default(),
            data: Default::default(),
            merge_data: Default::default(),
            args: Default::default(),
            incoming_args: Default::default(),
            pass_args: true,
            timer_id: None,
        }
    }

    /// Resolves the declared args against what is known while this event runs
    pub fn resolve_args(&self, ctx: &ResolveContext) -> Result<Value, String> {
        resolve_declared_args(&self.args, self.pass_args, &self.incoming_args, ctx)
    }

    /// Like `deliver_to` but the data is passed on as it is, for events that
    /// went through the queue and carry runtime data
    pub fn deliver_plain(
        &self,
        next: &mut ReferencingEvent,
        ctx: &ResolveContext,
    ) -> Result<(), String> {
        next.incoming_args = self.resolve_args(ctx)?;
        next.merge(self.data.clone());
        Ok(())
    }

    /// Hands args and data of this event over to the next event, used by
    /// executors that start a chain
    pub fn deliver_to(
        &self,
        next: &mut ReferencingEvent,
        ctx: &ResolveContext,
    ) -> Result<(), String> {
        let args = self.resolve_args(ctx)?;
        let data = match &self.data {
            // data is plain content, a string that only looks like a path stays
            Data::Json(v) => Data::Json(resolve_value_lenient(v, ctx)),
            other => other.clone(),
        };
        next.incoming_args = args;
        next.merge(data);
        Ok(())
    }
}

/// Resolves declared args, or hands the incoming ones on when `pass_args` is set
pub fn resolve_declared_args(
    args: &IndexMap<String, Value>,
    pass_args: bool,
    incoming_args: &Value,
    ctx: &ResolveContext,
) -> Result<Value, String> {
    if pass_args {
        return Ok(incoming_args.clone());
    }
    let resolved = args
        .iter()
        .map(|(k, v)| Ok((k.clone(), resolve_value(v, ctx)?)))
        .collect::<Result<serde_json::Map<_, _>, String>>()?;
    Ok(Value::Object(resolved))
}

impl Eq for ReferencingEvent {}

impl PartialEq for ReferencingEvent {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Hash for ReferencingEvent {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl Borrow<str> for ReferencingEvent {
    fn borrow(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct Events(IndexSet<ReferencingEvent>);

impl Events {
    pub fn new(events: IndexSet<ReferencingEvent>) -> Self {
        Self(events)
    }

    pub fn get_event_by_name(&self, name: &str) -> Option<ReferencingEvent> {
        self.0.get(name).cloned()
    }

    pub fn get_next_event(&self, event: &ReferencingEvent) -> Option<ReferencingEvent> {
        // generate a new pass event since next event is unknown and only event executor
        // knows how to handle it
        match &event.next_event {
            Some(next @ (NextEvent::Template(_) | NextEvent::Names(_))) => {
                ReferencingEvent::generated(&event.name, next.clone()).into()
            }
            Some(NextEvent::Name(s)) => self.0.get(s.as_str()).cloned(),
            None => None,
        }
    }

    /// Event names and strings in `args`/`data` that look like a misspelled path
    pub fn lookalike_paths(&self) -> Vec<(String, String)> {
        fn strings(value: &Value, out: &mut Vec<String>, keys: bool) {
            match value {
                Value::String(s) => out.push(s.clone()),
                Value::Array(list) => list.iter().for_each(|v| strings(v, out, keys)),
                Value::Object(map) => {
                    for (k, v) in map {
                        if keys {
                            out.push(k.clone());
                        }
                        strings(v, out, keys);
                    }
                }
                _ => (),
            }
        }

        let mut found = Vec::new();
        for event in self.iter() {
            let mut leaves = Vec::new();
            event
                .args
                .values()
                .for_each(|v| strings(v, &mut leaves, false));
            if let Data::Json(data) = &event.data {
                strings(data, &mut leaves, false);
            }
            if let Some(state) = &event.state {
                state.values.iter().for_each(|(k, v)| {
                    leaves.push(k.clone());
                    strings(v, &mut leaves, true);
                });
            }
            if let EventType::Comparison(c) = &event.event_type
                && let Ok(tree) = serde_json::to_value(c)
            {
                strings(&tree, &mut leaves, true);
            }
            found.extend(
                leaves
                    .into_iter()
                    .filter(|s| near_root(s).is_some())
                    .map(|s| (event.name.clone(), s)),
            );
        }
        found
    }

    pub fn has_event_by_name(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &ReferencingEvent> {
        self.0.iter()
    }

    pub fn merge_with_prefix(mut self, events: EventMap, prefix: &str) -> Self {
        self.0.extend(events.into_iter().map(|(name, mut event)| {
            event.name = format!("{prefix}_{name}");
            if let EventType::Rules(rules) = &mut event.event_type {
                for name in rules.cases.iter_mut().flat_map(|r| r.next_event.iter_mut()) {
                    *name = format!("{prefix}_{name}");
                }
            }
            event.next_event = match event.next_event {
                Some(NextEvent::Name(name)) => NextEvent::Name(format!("{prefix}_{name}")).into(),
                Some(NextEvent::Names(names)) => NextEvent::Names(
                    names
                        .into_iter()
                        .map(|name| format!("{prefix}_{name}"))
                        .collect(),
                )
                .into(),
                other => other,
            };
            event
        }));
        self
    }

    pub fn merge(mut self, events: EventMap) -> Self {
        self.0.extend(events.into_iter().map(|(name, mut event)| {
            event.name = name;
            event
        }));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

pub type EventName = String;
pub type EventMap = IndexMap<EventName, ReferencingEvent>;

fn deserialize_time_event<'de, D>(deserializer: D) -> Result<TimeEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum TimeOrFull {
        #[serde(deserialize_with = "str_to_time")]
        OnlyTime(ExecuteTime),
        Full(TimeEvent),
    }
    let s: TimeOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        TimeOrFull::OnlyTime(execute_time) => Ok(TimeEvent {
            execute_time,
            event_id: None,
        }),
        TimeOrFull::Full(t) => Ok(t),
    }
}

fn deserialize_file_read_event<'de, D>(deserializer: D) -> Result<FileReadEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(PathBuf),
        Full(FileReadEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(file) => Ok(FileReadEvent {
            file,
            data_type: Default::default(),
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

fn deserialize_file_write_event<'de, D>(deserializer: D) -> Result<FileWriteEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(PathBuf),
        Full(FileWriteEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(file) => Ok(FileWriteEvent {
            file,
            mode: Default::default(),
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

fn deserialize_print_event<'de, D>(deserializer: D) -> Result<PrintEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(Output),
        Full(PrintEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(output) => Ok(PrintEvent {
            output,
            template: "{{data}}".to_string(),
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

fn deserialize_event_type<'de, D>(deserializer: D) -> Result<EventType, D::Error>
where
    D: de::Deserializer<'de>,
{
    let s: Option<EventType> = de::Deserialize::deserialize(deserializer)?;
    match s {
        Some(e) => Ok(e),
        None => Err(de::Error::custom(
            "unknown event type or invalid fields provided",
        )),
    }
}

#[cfg(feature = "rumqttc")]
fn deserialize_mqtt_publish_event<'de, D>(deserializer: D) -> Result<MqttPublishEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(String),
        Full(MqttPublishEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(topic) => Ok(MqttPublishEvent {
            topic,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "rumqttc")]
fn deserialize_mqtt_subscribe_event<'de, D>(deserializer: D) -> Result<MqttSubscribeEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(String),
        Full(MqttSubscribeEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(topic) => Ok(MqttSubscribeEvent {
            topic,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "rumqttc")]
fn deserialize_mqtt_unsubscribe_event<'de, D>(
    deserializer: D,
) -> Result<MqttUnsubscribeEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(String),
        Full(MqttUnsubscribeEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(topic) => Ok(MqttUnsubscribeEvent {
            topic,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "notify")]
fn deserialize_watch_event<'de, D>(deserializer: D) -> Result<WatchEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(PathBuf),
        Full(WatchEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(path) => Ok(WatchEvent {
            path,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "notify")]
fn deserialize_file_changed_event<'de, D>(deserializer: D) -> Result<FileChangedEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(PathBuf),
        Full(FileChangedEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(path) => Ok(FileChangedEvent {
            path,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "tiny_http")]
fn deserialize_api_listen_event<'de, D>(deserializer: D) -> Result<ApiListenEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(String),
        Full(ApiListenEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(path) => Ok(ApiListenEvent {
            path,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(feature = "reqwest")]
fn deserialize_api_call_event<'de, D>(deserializer: D) -> Result<ApiCallEvent, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum OneOrFull {
        One(String),
        Full(ApiCallEvent),
    }
    let s: OneOrFull = de::Deserialize::deserialize(deserializer)?;
    match s {
        OneOrFull::One(url) => Ok(ApiCallEvent {
            url,
            ..Default::default()
        }),
        OneOrFull::Full(t) => Ok(t),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn resolve_ctx<'a>(
        data: &'a Data,
        args: &'a Value,
        state: &'a IndexMap<String, String>,
        metadata: &'a Metadata,
        segments: &'a [String],
    ) -> ResolveContext<'a> {
        ResolveContext {
            data,
            args,
            state,
            metadata,
            segments,
        }
    }

    fn event_from_yaml(yaml: &str) -> ReferencingEvent {
        serde_yaml::from_str(yaml).unwrap()
    }

    #[test]
    fn test_deliver_args_and_data() {
        let source = event_from_yaml(
            "forward: {}\nargs: {room: segments.1, body: '1'}\ndata: {room: data.room}",
        );
        let mut next = ReferencingEvent::default();
        let (data, args, state, metadata) = (
            Data::Json(json!({"room": "x"})),
            Value::Null,
            IndexMap::new(),
            Metadata::default(),
        );
        let segments = vec!["hvac".to_string(), "sitting_room".to_string()];
        let ctx = resolve_ctx(&data, &args, &state, &metadata, &segments);

        source.deliver_to(&mut next, &ctx).unwrap();

        assert_eq!(
            next.incoming_args,
            json!({"room": "sitting_room", "body": "1"})
        );
        assert_eq!(next.data, json!({"room": "x"}));
    }

    #[test]
    fn test_state_block_forms() {
        let state = |yaml: &str| {
            event_from_yaml(&format!("forward: {{}}\nstate:\n{yaml}"))
                .state
                .unwrap()
        };
        let old = state("  replace: {a: '1'}\n  count: k");
        assert_eq!(old.replace.len(), 1);
        assert_eq!(old.count.as_deref(), Some("k"));
        assert!(old.values.is_empty());

        let nested = state("  data.room:\n    power: data.power");
        assert_eq!(nested.values["data.room"], json!({"power": "data.power"}));

        let both = state("  replace: {a: '1'}\n  data.room: {power: x}");
        assert_eq!(both.replace.len(), 1);
        assert_eq!(both.values.len(), 1);
    }

    #[test]
    fn test_next_event_forms() {
        let next = |yaml: &str| event_from_yaml(&format!("forward: {{}}\n{yaml}")).next_event;
        assert!(matches!(next("next_event: a"), Some(NextEvent::Name(n)) if n == "a"));
        assert!(
            matches!(next("next_events: [a, b]"), Some(NextEvent::Names(n)) if n == ["a", "b"])
        );
        assert!(matches!(next("next_events: [a]"), Some(NextEvent::Name(n)) if n == "a"));
        assert!(matches!(
            next("next_event_template: '{{x}}'"),
            Some(NextEvent::Template(_))
        ));
        assert!(next("").is_none());
        assert!(matches!(next("next_events: []"), Some(NextEvent::Names(n)) if n.is_empty()));
    }

    #[test]
    fn test_next_event_mistakes_are_errors() {
        for yaml in [
            "next_event: [a, b]",
            "next_events: a",
            "next_event: a\nnext_events: [b]",
            "next_event: a\nnext_event_template: x",
            "next_events: [a]\nnext_event_template: x",
        ] {
            let error = serde_yaml::from_str::<ReferencingEvent>(&format!("forward: {{}}\n{yaml}"))
                .expect_err(yaml)
                .to_string();
            assert!(error.contains("next_events"), "{yaml}: {error}");
        }
        // errors of a rule are reported like any other invalid event field
        for yaml in [
            "rules: [{when: 'data.x == 1', next_event: [a, b]}]",
            "rules: [{when: 'data.x == 1', next_event: a, next_events: [b]}]",
        ] {
            assert!(
                serde_yaml::from_str::<ReferencingEvent>(yaml).is_err(),
                "{yaml}"
            );
        }
    }

    #[test]
    fn test_next_events_serialise_and_load_again() {
        let event = event_from_yaml("forward: {}\nnext_events: [a, b]");
        let yaml = serde_yaml::to_string(&event).unwrap();
        assert!(yaml.contains("next_events:"), "{yaml}");
        let again: ReferencingEvent = serde_yaml::from_str(&yaml).unwrap();
        assert!(matches!(again.next_event, Some(NextEvent::Names(n)) if n == ["a", "b"]));

        let rules = event_from_yaml(
            "rules: [{when: 'data.x == 1', next_events: [a, b]}, {when: 'data.x == 2', next_event: c}]",
        );
        let yaml = serde_yaml::to_string(&rules).unwrap();
        let again: ReferencingEvent = serde_yaml::from_str(&yaml).unwrap();
        let EventType::Rules(again) = again.event_type else {
            panic!("expected rules: {yaml}");
        };
        assert_eq!(again.cases[0].next_event, ["a", "b"]);
        assert_eq!(again.cases[1].next_event, ["c"]);
    }

    #[test]
    fn test_get_next_event_for_a_list_is_a_forward_to_the_list() {
        let mut map = EventMap::new();
        map.insert(
            "a".to_string(),
            event_from_yaml("forward: {}\nnext_events: [b, c]"),
        );
        let events = Events::default().merge(map);
        let source = events.get_event_by_name("a").unwrap();

        let next = events.get_next_event(&source).unwrap();

        assert!(matches!(next.event_type, EventType::Forward));
        assert!(next.pass_args);
        assert!(matches!(next.next_event, Some(NextEvent::Names(n)) if n == ["b", "c"]));
    }

    #[test]
    fn test_merge_with_prefix_renames_rule_targets() {
        let mut map = EventMap::new();
        map.insert(
            "r".to_string(),
            event_from_yaml(
                "rules: [{when: 'data.x == 1', next_events: [b, c]}, {when: 'data.x == 2', next_event: d}]",
            ),
        );
        let events = Events::default().merge_with_prefix(map, "p");
        let event = events.get_event_by_name("p_r").unwrap();
        let EventType::Rules(rules) = event.event_type else {
            panic!("expected a rules event");
        };
        assert_eq!(rules.cases[0].next_event, ["p_b", "p_c"]);
        assert_eq!(rules.cases[1].next_event, ["p_d"]);
    }

    #[test]
    fn test_merge_with_prefix_list() {
        let mut map = EventMap::new();
        map.insert(
            "a".to_string(),
            event_from_yaml("forward: {}\nnext_events: [b, c]"),
        );
        let events = Events::default().merge_with_prefix(map, "p");
        let event = events.get_event_by_name("p_a").unwrap();
        assert!(matches!(event.next_event, Some(NextEvent::Names(n)) if n == ["p_b", "p_c"]));
    }

    #[test]
    fn test_args_do_not_leak() {
        let a = event_from_yaml("forward: {}\nargs: {k: v}");
        let b = event_from_yaml("forward: {}");
        let (data, state, metadata) = (Data::Empty, IndexMap::new(), Metadata::default());
        let mut next_b = ReferencingEvent::default();
        a.deliver_to(
            &mut next_b,
            &resolve_ctx(&data, &Value::Null, &state, &metadata, &[]),
        )
        .unwrap();
        assert_eq!(next_b.incoming_args, json!({"k": "v"}));

        let mut next_c = ReferencingEvent::default();
        b.deliver_to(
            &mut next_c,
            &resolve_ctx(&data, &next_b.incoming_args, &state, &metadata, &[]),
        )
        .unwrap();
        assert_eq!(next_c.incoming_args, json!({}));
    }

    #[test]
    fn test_resolve_args_unresolved_path_is_error() {
        let event = event_from_yaml("forward: {}\nargs: {x: data.missing}");
        let (data, state, metadata) = (Data::Empty, IndexMap::new(), Metadata::default());
        let error = event
            .resolve_args(&resolve_ctx(&data, &Value::Null, &state, &metadata, &[]))
            .unwrap_err();
        assert!(error.contains("data.missing"), "{error}");
    }

    #[test]
    fn test_incoming_args_survive_persistence() {
        let mut event = event_from_yaml("time: now");
        event.incoming_args = json!({"room": "x"});
        let stored = serde_json::to_string(&event).unwrap();
        let restored: ReferencingEvent = serde_json::from_str(&stored).unwrap();
        assert_eq!(restored.incoming_args, json!({"room": "x"}));
        // nothing is written when there are no args
        let plain = serde_json::to_string(&event_from_yaml("time: now")).unwrap();
        assert!(!plain.contains("incoming_args"), "{plain}");
    }

    #[test]
    fn test_lookalike_paths_in_state_and_comparison() {
        let mut events = EventMap::new();
        events.insert(
            "s".to_string(),
            event_from_yaml("forward: {}\nstate: {dta.room: {power: data.power}}"),
        );
        events.insert(
            "c".to_string(),
            event_from_yaml("comparison: {eq: {state: {dta.room: {x: '1'}}}}"),
        );
        events.insert(
            "ok".to_string(),
            event_from_yaml("forward: {}\nstate: {data.room: {power: data.power}}"),
        );
        let found = Events::default().merge(events).lookalike_paths();
        assert_eq!(
            found,
            vec![
                ("s".to_string(), "dta.room".to_string()),
                ("c".to_string(), "dta.room".to_string())
            ]
        );
    }

    #[test]
    fn test_lookalike_paths() {
        let mut events = EventMap::new();
        events.insert(
            "e".to_string(),
            event_from_yaml("forward: {}\nargs: {r: dta.room, ok: example.com, fine: data.room}"),
        );
        let events = Events::default().merge(events);
        assert_eq!(
            events.lookalike_paths(),
            vec![("e".to_string(), "dta.room".to_string())]
        );
    }

    #[test]
    fn test_deserialize_pass_event_type() {
        let expected = ReferencingEvent {
            name: "test1".to_string(),
            event_type: EventType::Forward,
            next_event: NextEvent::Name("test2".to_string()).into(),
            metadata: json!({"meta1":"metavalue1"}).into(),
            state: StateData {
                count: "count_key".to_string().into(),
                replace: IndexMap::new(),
                values: IndexMap::new(),
            }
            .into(),
            data: Data::Json(json!({"data1": "value1"})),
            merge_data: MergePolicy::Overwrite,
            ..Default::default()
        };
        let yaml = r#"
                forward:
                name: test1
                next_event: test2
                metadata:
                    meta1: metavalue1
                state: 
                    count: count_key
                data:
                    data1: value1
                merge_data: overwrite
        "#;
        let event: ReferencingEvent = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(event, expected);
    }

    #[test]
    fn test_deserialize_mqtt_subscribe() {
        let expected = ReferencingEvent {
            name: "test1".to_string(),
            event_type: EventType::MqttSubscribe(MqttSubscribeEvent {
                topic: "topic".to_string(),
                body: None,
                pool_id: "".to_string(),
                fuzzy_threshold: 0f32,
            }),
            next_event: None,
            metadata: json!({}).into(),
            state: StateData {
                count: None,
                replace: [("count_key".to_string(), "1".to_string())]
                    .into_iter()
                    .collect(),
                values: IndexMap::new(),
            }
            .into(),
            data: Data::String("datavalue".to_string()),
            merge_data: MergePolicy::No,
            ..Default::default()
        };
        let yaml = r#"
                name: test1
                mqtt_subscribe: topic
                state: 
                    replace: 
                        count_key: 1
                data: datavalue
                merge_data: no
        "#;
        let event: ReferencingEvent = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(event, expected);
    }

    #[test]
    #[should_panic]
    fn test_deserialize_error() {
        let yaml = r#"
name: test1
api_call:
endpoint: http://servas.lan:9090/api/v1/otlp/v1/metrics
headers:
    Authorization: "Basic as"
request_content: json
request_body: "{{otlp-metrics}}"
        "#;
        let _event: ReferencingEvent = serde_yaml::from_str(yaml).unwrap();
    }
}
