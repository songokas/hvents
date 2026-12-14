use std::{
    sync::mpsc::{Receiver, Sender},
    thread::{Builder, scope},
};

use indexmap::IndexMap;
use log::{debug, error, info, trace, warn};
use metrics::counter;
#[cfg(feature = "notify")]
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
#[cfg(feature = "rumqttc")]
use rumqttc::QoS;
use serde_json::Value;

#[cfg(feature = "tiny_http")]
use crate::events::api_listen::ApiListenAction;
#[cfg(feature = "notify")]
use crate::events::file_watch::WatchAction;
#[cfg(feature = "handlebars")]
use crate::events::time::TimeEvent;
#[cfg(feature = "reqwest")]
use crate::pools::api::ClientPool;
#[cfg(feature = "tiny_http")]
use crate::pools::http::HttpQueuePool;
#[cfg(feature = "rumqttc")]
use crate::pools::mqtt::MqttPool;

use crate::{
    config::{QueueState, now},
    database::KeyValueStore,
    events::{
        EventType, Events, NextEvent, ReferencingEvent,
        data::{Data, Metadata, TemplateData},
        resolve_declared_args,
    },
    resolve::{ResolveContext, flatten_state},
};

pub const STATE_KEY: &str = "queue_state";

/// The args an event hands to the next one, resolved against its data after
/// its action ran. Takes the fields of the event so threads that own parts of
/// it can use it.
macro_rules! outgoing_args {
    ($event:expr, $data:expr, $state:expr) => {
        resolve_declared_args(
            &$event.args,
            $event.pass_args,
            &$event.incoming_args,
            &ResolveContext {
                data: $data,
                args: &$event.incoming_args,
                state: $state,
                metadata: &$event.metadata,
                segments: &[],
            },
        )
    };
}

#[cfg(feature = "handlebars")]
fn remove_nulls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, v| !v.is_null());
            fields.values_mut().for_each(remove_nulls);
        }
        Value::Array(items) => items.iter_mut().for_each(remove_nulls),
        _ => (),
    }
}

/// Fills in a templated `event_id`. The result is kept on the event, a repeat
/// or a restored timer is not rendered again as it may hold text from a message
#[cfg(feature = "handlebars")]
fn render_timer_id(
    filled: Option<&str>,
    time: &TimeEvent,
    strict: &handlebars::Handlebars,
    data: &TemplateData,
) -> Result<Option<String>, String> {
    if let Some(id) = filled {
        return Ok(Some(id.to_string()));
    }
    let Some(template) = time.event_id.as_deref().filter(|id| id.contains("{{")) else {
        return Ok(None);
    };
    // strict mode lets a null through as empty, without it the value is missing
    let mut values = serde_json::to_value(data).map_err(|e| e.to_string())?;
    remove_nulls(&mut values);
    match strict.render_template(template, &values) {
        Ok(id) if !id.trim().is_empty() => Ok(Some(id.trim().to_string())),
        Ok(_) => Err(format!("event_id {template} is empty")),
        Err(e) => Err(format!("unable to fill in event_id {template}: {e}")),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn event_executor(
    events: &Events,
    queue_rx: Receiver<ReferencingEvent>,
    queue_tx: Sender<ReferencingEvent>,
    timer_tx: Sender<ReferencingEvent>,
    mut database: impl KeyValueStore,
    #[cfg(feature = "notify")] mut file_watcher: Option<RecommendedWatcher>,
    #[cfg(feature = "rumqttc")] mqtt_pool: MqttPool,
    #[cfg(feature = "reqwest")] client_pool: ClientPool,
    #[cfg(feature = "tiny_http")] http_queue_pool: HttpQueuePool,
    #[cfg(feature = "handlebars")] handlebars: &handlebars::Handlebars,
) -> Result<(), anyhow::Error> {
    let mut state: QueueState = database.get(STATE_KEY).unwrap_or_default();
    info!("Initial state {state:?}");
    // a timer id with a missing value would be shared by unrelated timers
    #[cfg(feature = "handlebars")]
    let strict_handlebars = {
        let mut strict = handlebars.clone();
        strict.set_strict_mode(true);
        strict
    };
    let send_next_event =
        |data: Data, metadata: Metadata, args: Value, next_event_names: Vec<String>| {
            for ref_event in next_event_names {
                let Some(mut event_to_execute) = events.get_event_by_name(&ref_event) else {
                    continue;
                };
                event_to_execute.merge(data.clone());
                event_to_execute.metadata.merge(metadata.clone());
                event_to_execute.incoming_args = args.clone();
                debug!("Queue next event={}", event_to_execute.event_id());
                queue_tx.send(event_to_execute).expect("event queue");
            }
        };
    scope(|thread_scope| {
        #[allow(unused_labels)]
        'main: for mut received in queue_rx {
            counter!("hvents.queue.received_events", "event_type" => received.event_type.to_string())
                .increment(1);

            trace!("Received new event={received:?}");

            if let Some(key) = received.state.as_ref().and_then(|s| s.count.as_deref()) {
                state
                    .entry(key.to_string())
                    .and_modify(|e| *e = (e.parse::<u64>().unwrap_or(0) + 1).to_string())
                    .or_insert_with(|| 0.to_string());
            }
            if let Some(map) = received.state.as_ref().map(|s| &s.replace) {
                let mut new_state: IndexMap<String, String, _> = IndexMap::new();
                #[cfg(feature = "handlebars")]
                let template_data = TemplateData {
                    data: &received.data,
                    metadata: &received.metadata,
                    state: &state,
                    args: &received.incoming_args,
                };
                for (k, v) in map {
                    #[cfg(feature = "handlebars")]
                    let k = match handlebars.render_template(k, &template_data) {
                        Ok(s) => s.trim().to_string(),
                        Err(e) => {
                            error!("Failed to render for template for state key {k} {e}");
                            continue;
                        }
                    };
                    #[cfg(not(feature = "handlebars"))]
                    let k = k.clone();
                    if k.is_empty() {
                        trace!("Ignoring empty state key for {}", received.event_id());
                        continue;
                    }
                    #[cfg(feature = "handlebars")]
                    let v = match handlebars.render_template(v, &template_data) {
                        Ok(s) => s.trim().to_string(),
                        Err(e) => {
                            error!("Failed to render for template for state key {k} {e}");
                            continue;
                        }
                    };
                    #[cfg(not(feature = "handlebars"))]
                    let v = v.clone();
                    new_state.insert(k, v);
                }
                let state_changed = !new_state.is_empty();
                state.extend(new_state);
                if state_changed && let Err(e) = database.insert(STATE_KEY, &state) {
                    warn!("Unable to save state {e}");
                }
            }

            if let Some(values) = received
                .state
                .as_ref()
                .map(|s| &s.values)
                .filter(|v| !v.is_empty())
            {
                let tree = Value::Object(values.clone().into_iter().collect());
                let mut new_state: IndexMap<String, String> = IndexMap::new();
                for leaf in flatten_state(
                    &tree,
                    &ResolveContext {
                        data: &received.data,
                        args: &received.incoming_args,
                        state: &state,
                        metadata: &received.metadata,
                        segments: &[],
                    },
                ) {
                    match leaf {
                        Ok((key, value)) => {
                            new_state.insert(key, value);
                        }
                        Err(e) => warn!("State of event={} skipped: {e}", received.name),
                    }
                }
                let state_changed = !new_state.is_empty();
                state.extend(new_state);
                if state_changed && let Err(e) = database.insert(STATE_KEY, &state) {
                    warn!("Unable to save state {e}");
                }
            }

            let template_data = TemplateData {
                data: &received.data,
                metadata: &received.metadata,
                state: &state,
                args: &received.incoming_args,
            };

            let mut next_event_names: Vec<String> = match &received.next_event {
                Some(NextEvent::Template(s)) => {
                    #[cfg(feature = "handlebars")]
                    match handlebars.render_template(s, &template_data) {
                        Ok(s) => vec![s.trim().to_string()],
                        Err(e) => {
                            error!("Failed to render event template {e}");
                            Vec::new()
                        }
                    }
                    #[cfg(not(feature = "handlebars"))]
                    vec![s.clone()]
                }
                Some(next_event) => next_event.names().to_vec(),
                None => Vec::new(),
            };

            if next_event_names.contains(&received.name) {
                warn!(
                    "Current event={} and next event must not be the same event. Ignoring",
                    received.name
                );
                continue;
            }

            trace!("Running event={} state={state:?}", received.event_id());

            // set by a matching rule, merged over the args of the event
            let mut rule_args: Option<Value> = None;

            match received.event_type {
                #[cfg(feature = "rumqttc")]
                EventType::MqttSubscribe(e) => {
                    if let Some(c) = mqtt_pool.get(&e.pool_id) {
                        if let Err(e) = c.try_subscribe(&e.topic, QoS::AtMostOnce) {
                            error!("Failed to subscribe {e}")
                        } else {
                            info!("Subscribed to topic={}", e.topic);
                        }
                    } else {
                        warn!(
                            "Mqtt subscribed for topic={} expected, but no client is defined. Ignoring",
                            e.topic
                        );
                    }
                    // subscription events begin in mqtt_executor
                    continue;
                }
                #[cfg(feature = "rumqttc")]
                EventType::MqttUnsubscribe(e) => {
                    if let Some(c) = mqtt_pool.get(&e.pool_id) {
                        if let Err(e) = c.try_unsubscribe(&e.topic) {
                            error!("Failed to subscribe {e}")
                        } else {
                            info!("Unsubscribed topic={}", e.topic);
                        }
                    } else {
                        warn!(
                            "Mqtt unsubscribe for topic={} expected, but no client is defined. Ignoring",
                            e.topic
                        );
                    }
                }
                #[cfg(feature = "rumqttc")]
                EventType::MqttPublish(ref e) => {
                    if let Some(c) = mqtt_pool.get(&e.pool_id) {
                        #[cfg(feature = "handlebars")]
                        let topic = match handlebars.render_template(&e.topic, &template_data) {
                            Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
                            Ok(_) => {
                                info!("Empty topic provided for event={}. Ignoring", received.name);
                                continue;
                            }
                            Err(e) => {
                                error!("Failed to render template event={} {e}", received.name);
                                continue;
                            }
                        };
                        #[cfg(not(feature = "handlebars"))]
                        let topic = e.topic.clone();
                        let payload = if let Some(template) = &e.body {
                            let mut payload = Vec::default();
                            #[cfg(feature = "handlebars")]
                            if let Err(e) = handlebars.render_template_to_write(
                                template,
                                &template_data,
                                &mut payload,
                            ) {
                                error!("Failed to render template event={} {e}", received.name);
                                continue;
                            }
                            #[cfg(not(feature = "handlebars"))]
                            payload.extend(template.as_bytes().to_vec());
                            payload.into()
                        } else {
                            match received.data.as_bytes() {
                                Ok(b) => b,
                                Err(e) => {
                                    error!("Mqtt publish unable to obtain bytes from data {e}");
                                    continue;
                                }
                            }
                        };
                        if payload.is_empty() {
                            info!("Empty body provided for topic={topic}. Ignoring");
                            continue;
                        }
                        counter!("hvents.mqtt.client.sent.messages").increment(1);
                        debug!("Publish to topic={topic} body={payload:?}");
                        if let Err(e) = c.try_publish(&topic, QoS::AtLeastOnce, e.retain, payload) {
                            error!("Failed to publish topic={topic} {e}");
                            continue;
                        }
                    } else {
                        warn!(
                            "Mqtt publish for {} received, but not client is defined. Ignoring",
                            e.topic
                        );
                    }
                }
                #[cfg(feature = "reqwest")]
                EventType::ApiCall(mut e) => {
                    let state_snapshot = state.clone();
                    if let Some(client) = client_pool.get(&e.pool_id) {
                        #[cfg(feature = "handlebars")]
                        match handlebars.render_template(&e.url, &template_data) {
                            Ok(url) => e.url = url.trim().to_string(),
                            Err(e) => {
                                error!("Failed to render url template {e}");
                                continue 'main;
                            }
                        };
                        #[cfg(feature = "handlebars")]
                        if let Some(body) = &e.request_body {
                            match handlebars.render_template(body, &template_data) {
                                Ok(body) => {
                                    use crate::events::MergePolicy;
                                    received.data = Data::String(body.trim().to_string());
                                    received.merge_data = MergePolicy::Overwrite;
                                }
                                Err(e) => {
                                    error!("Failed to render request_body template {e}");
                                    continue 'main;
                                }
                            }
                        }

                        counter!("hvents.http.client.sent.requests", "method" => e.method.to_string())
                            .increment(1);

                        let result = Builder::new()
                            .name(format!("api_call {}", e.url))
                            .spawn_scoped(thread_scope, move || {
                                debug!("Call api url={}", e.url);
                                match e.call_api(client, &received.data, &received.name) {
                                    Ok((d, m)) => {
                                        received.data.merge_with_policy(d, received.merge_data);
                                        received.metadata.merge(m);
                                        match outgoing_args!(
                                            received,
                                            &received.data,
                                            &state_snapshot
                                        ) {
                                            Ok(args) => send_next_event(
                                                received.data,
                                                received.metadata,
                                                args,
                                                next_event_names,
                                            ),
                                            Err(e) => warn!(
                                                "Unable to resolve args for event={} {e}",
                                                received.name
                                            ),
                                        }
                                    }
                                    Err(e) => {
                                        error!("Failed to call api event={} {e}", received.name);
                                    }
                                }
                            });
                        if let Err(e) = result {
                            error!("Unable to call api {e}");
                        }
                        continue;
                    } else {
                        warn!("No client found for {}", e.pool_id);
                        continue;
                    }
                }
                #[cfg(feature = "tiny_http")]
                EventType::ApiListen(ref e) => match e.action {
                    ApiListenAction::Start => {
                        if let Some(queue) = http_queue_pool.get(&e.pool_id) {
                            debug!("Listen for an api url={}", e.path);
                            queue.lock().expect("http queue lock").replace(received);
                        } else {
                            warn!("No http queue found for {}", e.pool_id);
                        }
                        // listen events begin in http executor
                        continue;
                    }
                    ApiListenAction::Stop => {
                        if let Some(queue) = http_queue_pool.get(&e.pool_id) {
                            debug!("Listen api stop url={}", e.path);
                            queue
                                .lock()
                                .expect("http queue lock")
                                .shift_remove(received.name.as_str());
                        } else {
                            warn!("No http queue found for {}", e.pool_id);
                        }
                    }
                },
                EventType::Period(e) => {
                    let ctx = ResolveContext {
                        data: &received.data,
                        args: &received.incoming_args,
                        state: &state,
                        metadata: &received.metadata,
                        segments: &[],
                    };
                    if !e.is_within_period_with(now(), &ctx) {
                        debug!(
                            "Event is not scheduled for period defined in {} {}",
                            received.name, e
                        );
                        continue;
                    }
                }
                EventType::Time(mut e) => {
                    #[cfg(feature = "handlebars")]
                    match render_timer_id(
                        received.timer_id.as_deref(),
                        &e,
                        &strict_handlebars,
                        &template_data,
                    ) {
                        Ok(timer_id) => received.timer_id = timer_id,
                        Err(error) => {
                            error!("Not scheduling event={} {error}", received.name);
                            continue;
                        }
                    }
                    e.ensure_event_id(&received.name);
                    received.event_type = EventType::Time(e.reset());
                    timer_tx.send(received).expect("timer queue");
                    continue;
                }
                EventType::Repeat(e) => {
                    // a repeat keeps one pending instance per name (or explicit
                    // event_id), stacking recurring schedules would multiply them
                    #[cfg(feature = "handlebars")]
                    match render_timer_id(
                        received.timer_id.as_deref(),
                        &e,
                        &strict_handlebars,
                        &template_data,
                    ) {
                        Ok(timer_id) => received.timer_id = timer_id,
                        Err(error) => {
                            error!("Not scheduling event={} {error}", received.name);
                            continue;
                        }
                    }
                    received.event_type = EventType::Repeat(e.reset());
                    timer_tx.send(received).expect("timer queue");
                    continue;
                }
                EventType::FileRead(ref f) => match f.read() {
                    Ok((d, m)) => {
                        debug!("File read path={}", f.file.to_string_lossy());
                        received.merge(d);
                        received.metadata.merge(m);
                    }
                    Err(e) => {
                        error!("Error while reading file {e}");
                        continue;
                    }
                },
                EventType::FileWrite(ref f) => {
                    if let Err(e) = f.write(&received.data) {
                        error!("Error while writing file {e}");
                        continue;
                    } else {
                        debug!("File write path={}", f.file.to_string_lossy());
                    }
                }
                #[cfg(feature = "notify")]
                EventType::FileChanged(_) => continue,
                #[cfg(feature = "notify")]
                EventType::Watch(f) => match f.action {
                    WatchAction::Start => {
                        let mode = if f.recursive {
                            RecursiveMode::Recursive
                        } else {
                            RecursiveMode::NonRecursive
                        };
                        if let Err(e) = file_watcher
                            .as_mut()
                            .map(|w| w.watch(&f.path, mode))
                            .transpose()
                        {
                            error!("Unable to watch {} {e}", f.path.to_string_lossy());
                        } else {
                            debug!("Watching path={} for changes", f.path.to_string_lossy());
                        }
                    }
                    WatchAction::Stop => {
                        if let Err(e) = file_watcher
                            .as_mut()
                            .map(|w| w.unwatch(&f.path))
                            .transpose()
                        {
                            error!("Unable to unwatch {} {e}", f.path.to_string_lossy());
                        } else {
                            debug!(
                                "Stopped watching path={} for changes",
                                f.path.to_string_lossy()
                            );
                        }
                    }
                },
                #[allow(unused_mut)]
                EventType::Execute(mut c) => {
                    let state_snapshot = state.clone();
                    debug!(
                        "Executing command name={} with initial arguments {:?}",
                        c.command, c.args
                    );
                    #[cfg(feature = "handlebars")]
                    let args = &mut c.args;
                    #[cfg(feature = "handlebars")]
                    for (index, template) in &c.replace_args {
                        match handlebars.render_template(template, &template_data) {
                            Ok(a) if args.get(*index).is_some() => {
                                args[*index] = a.trim().to_string()
                            }
                            Ok(_) => {
                                warn!("Failed to replace argument at index {index} {template}");
                                continue 'main;
                            }
                            Err(e) => {
                                warn!("Failed to render command argument {template} {e}");
                                continue 'main;
                            }
                        };
                    }
                    #[cfg(feature = "handlebars")]
                    args.retain(|s| !s.trim().is_empty());

                    counter!("hvents.command.executed", "command" => c.command.to_string())
                        .increment(1);

                    let result = Builder::new()
                        .name(format!("command {}", c.command))
                        .spawn_scoped(thread_scope, move || match c.run(&received.data) {
                            Ok((d, m)) => {
                                debug!("Command name={} finished with data {d:?}", c.command);
                                received.data.merge_with_policy(d, received.merge_data);
                                received.metadata.merge(m);
                                match outgoing_args!(received, &received.data, &state_snapshot) {
                                    Ok(args) => send_next_event(
                                        received.data,
                                        received.metadata,
                                        args,
                                        next_event_names,
                                    ),
                                    Err(e) => warn!(
                                        "Unable to resolve args for event={} {e}",
                                        received.name
                                    ),
                                }
                            }
                            Err(e) => error!("Failed to execute command {} {e}", c.command),
                        });
                    if let Err(e) = result {
                        error!("Unable to run command {e}");
                    }
                    continue;
                }
                EventType::Print(e) => {
                    #[cfg(feature = "handlebars")]
                    match handlebars.render_template(&e.template, &template_data) {
                        Ok(s) => e.display(s.trim()),
                        Err(e) => error!("Failed to render print template {e}"),
                    }
                    #[cfg(not(feature = "handlebars"))]
                    e.debug(&template_data.data)
                }
                EventType::Forward => (),
                #[cfg(all(unix, feature = "evdev"))]
                EventType::ScanCodeRead(_) => continue,
                EventType::ForwardData(forward_data) => {
                    for (i, data) in forward_data.into_iter().enumerate() {
                        // every item is the data of its own chain
                        let args = match outgoing_args!(received, &data, &state) {
                            Ok(args) => args,
                            Err(e) => {
                                warn!(
                                    "Unable to resolve args for event={} item {i} {e}",
                                    received.name
                                );
                                continue;
                            }
                        };
                        send_next_event(data, Metadata::default(), args, next_event_names.clone());
                    }
                    continue;
                }
                EventType::Rules(r) => {
                    let ctx = ResolveContext {
                        data: &received.data,
                        args: &received.incoming_args,
                        state: &state,
                        metadata: &received.metadata,
                        segments: &[],
                    };
                    let Some(rule) = r.decide(&received.name, &ctx) else {
                        continue;
                    };
                    match rule.resolved_args(&ctx) {
                        Ok(args) => rule_args = Some(args),
                        Err(e) => {
                            warn!("Unable to resolve args for event={} {e}", received.name);
                            continue;
                        }
                    }
                    next_event_names = rule.next_event.clone();
                }
                EventType::Comparison(c) => {
                    let ctx = ResolveContext {
                        data: &received.data,
                        args: &received.incoming_args,
                        state: &state,
                        metadata: &received.metadata,
                        segments: &[],
                    };
                    if c.matches(&ctx) {
                        trace!("Comparison matched {c:?}");
                    } else {
                        continue;
                    }
                }
            }

            // args are resolved where an event hands over, after its action ran,
            // events that start a chain (subscriptions, timers) get them when they fire
            let mut args = match outgoing_args!(received, &received.data, &state) {
                Ok(args) => args,
                Err(e) => {
                    warn!("Unable to resolve args for event={} {e}", received.name);
                    continue;
                }
            };
            if let (Some(Value::Object(rule_args)), Value::Object(args)) = (rule_args, &mut args) {
                args.extend(rule_args);
            }
            send_next_event(received.data, received.metadata, args, next_event_names);
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::{sync::mpsc::channel, thread::spawn};

    use handlebars::Handlebars;
    use serde_json::{Value, json};

    use crate::{
        database::Store,
        events::{
            StateData,
            data::Data,
            mqtt_publish::MqttPublishEvent,
            period::{ExecutionPeriod, PeriodEvent},
            time::TimeEvent,
        },
    };

    use super::*;

    static RUN_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn events_from_yaml(yaml: &str) -> Vec<ReferencingEvent> {
        let map: crate::events::EventMap = serde_yaml::from_str(yaml).unwrap();
        map.into_iter()
            .map(|(name, mut event)| {
                event.name = name;
                event
            })
            .collect()
    }

    /// Runs the queue with `start` and returns the events that reached the
    /// timer (events of type `time`) and the final state
    fn run_chain(
        yaml: &str,
        start: &str,
        data: Value,
        state: &[(&str, &str)],
    ) -> (Vec<ReferencingEvent>, QueueState) {
        use crate::database::KeyValueStore;

        let id = RUN_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("hvents_test_queue_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = crate::database::init(dir.to_str());
        let initial: QueueState = state
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        store.insert(STATE_KEY, &initial).unwrap();

        let events = events_from_yaml(yaml);
        let mut first = events
            .iter()
            .find(|e| e.name == start)
            .expect("start event")
            .clone();
        first.data = Data::Json(data);
        let result = run_event(events, first, store);
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    fn run_event(
        events: Vec<ReferencingEvent>,
        first: ReferencingEvent,
        store: crate::database::Store,
    ) -> (Vec<ReferencingEvent>, QueueState) {
        use crate::database::KeyValueStore;

        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        queue_tx.send(first).unwrap();
        let executor_store = store.clone();
        spawn(move || {
            let events = Events::new(events.into_iter().collect());
            event_executor(
                &events,
                queue_rx,
                queue_tx,
                timer_tx,
                executor_store,
                None,
                MqttPool::default(),
                ClientPool::default(),
                HttpQueuePool::default(),
                &Handlebars::new(),
            )
            .unwrap();
        });

        let mut reached = Vec::new();
        while let Ok(event) = timer_rx.recv_timeout(Duration::from_millis(300)) {
            reached.push(event);
        }
        let state = store.get(STATE_KEY).unwrap_or_default();
        (reached, state)
    }

    #[test]
    fn test_args_reach_next_event_only() {
        let yaml = r#"
a:
  forward: {}
  args: {k: v}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].incoming_args, json!({"k": "v"}));

        let yaml = r#"
a:
  forward: {}
  args: {k: v}
  next_event: b
b:
  forward: {}
  next_event: c
c:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].name, "c");
        assert_eq!(reached[0].incoming_args, json!({}));
    }

    #[test]
    fn test_declared_args_resolve_paths_in_queue() {
        let yaml = r#"
a:
  forward: {}
  args: {room: data.room, body: "1"}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({"room": "sitting_room"}), &[]);
        assert_eq!(
            reached[0].incoming_args,
            json!({"room": "sitting_room", "body": "1"})
        );
    }

    #[test]
    fn test_unresolved_args_drop_the_event() {
        let yaml = r#"
a:
  forward: {}
  args: {x: data.missing}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert!(reached.is_empty());
    }

    #[test]
    fn test_args_are_available_in_templates() {
        let yaml = r#"
a:
  forward: {}
  args: {target: c}
  next_event: b
b:
  forward: {}
  next_event_template: "{{ args.target }}"
c:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].name, "c");
    }

    #[test]
    fn test_args_pass_through_a_template_next_event() {
        let yaml = r#"
a:
  forward: {}
  args: {k: v}
  next_event_template: c
c:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert_eq!(reached[0].incoming_args, json!({"k": "v"}));
    }

    #[test]
    fn test_nested_state_writes_only_named_leaves() {
        let yaml = r#"
a:
  forward: {}
  state:
    data.room:
      power: data.power
  next_event: end
end:
  time: now
"#;
        let (reached, state) = run_chain(
            yaml,
            "a",
            json!({"room": "sitting_room", "power": "1"}),
            &[("sitting_room.temperature", "19")],
        );
        assert_eq!(reached.len(), 1);
        assert_eq!(state["sitting_room.power"], "1");
        assert_eq!(state["sitting_room.temperature"], "19");
    }

    #[test]
    fn test_nested_state_unresolved_leaf_is_skipped() {
        let yaml = r#"
a:
  forward: {}
  state:
    data.room:
      power: data.missing
      waiting: "no"
  next_event: end
end:
  time: now
"#;
        let (reached, state) = run_chain(yaml, "a", json!({"room": "sitting_room"}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(state["sitting_room.waiting"], "no");
        assert!(!state.contains_key("sitting_room.power"));
    }

    #[test]
    fn test_replace_and_nested_state_together() {
        let yaml = r#"
a:
  forward: {}
  state:
    replace:
      old_key: "{{ data.room }}"
    data.room:
      power: "1"
  next_event: end
end:
  time: now
"#;
        let (_, state) = run_chain(yaml, "a", json!({"room": "sitting_room"}), &[]);
        assert_eq!(state["old_key"], "sitting_room");
        assert_eq!(state["sitting_room.power"], "1");
    }

    #[test]
    fn test_next_event_list_fans_out() {
        let yaml = r#"
a:
  forward: {}
  args: {k: v}
  next_events: [b, c]
b:
  time: now
c:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({"x": 1}), &[]);
        let mut names: Vec<_> = reached.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["b", "c"]);
        for event in &reached {
            assert_eq!(event.incoming_args, json!({"k": "v"}));
            assert_eq!(event.data, json!({"x": 1}));
        }
    }

    #[test]
    fn test_fan_out_gates_independently() {
        let yaml = r#"
a:
  forward: {}
  next_events: [fails, passes]
fails:
  comparison:
    eq: {state: {x: "2"}}
  next_event: from_fails
passes:
  comparison:
    eq: {state: {x: "1"}}
  next_event: from_passes
from_fails:
  time: now
from_passes:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[("x", "1")]);
        let names: Vec<_> = reached.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["from_passes"]);
    }

    #[test]
    fn test_single_next_event_and_template_still_work() {
        let yaml = r#"
a:
  forward: {}
  next_event_template: "{{ data.target }}"
b:
  time: now
c:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({"target": "c"}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].name, "c");
    }

    #[test]
    fn test_period_from_a_path_gates_the_chain() {
        let yaml = r#"
a:
  period: data.hours
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({"hours": "daily"}), &[]);
        assert_eq!(reached.len(), 1);
        let (reached, _) = run_chain(yaml, "a", json!({"hours": "nonsense"}), &[]);
        assert!(reached.is_empty());
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert!(reached.is_empty());
    }

    /// The thermostat example without its schedule, started through `tick`
    fn thermostat_yaml() -> String {
        let file: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../examples/thermostat.yaml")).unwrap();
        let mut events = file["events"].clone();
        events["tick"] = serde_yaml::from_str("{forward: {}, next_event: decide_power}").unwrap();
        serde_yaml::to_string(&events).unwrap()
    }

    /// The decisions of the thermostat as they were written with `comparison`
    /// events before `rules` existed
    const LEGACY_THERMOSTAT_CHECKS: &str = r#"
check_cold:
  comparison:
    all:
      - lt:
          state: { data.room: { temperature: 20.5 } }
      - any:
          - eq:
              state: { data.room: { internal_state: "off" } }
          - missing:
              state: { data.room: internal_state }
          # command was not confirmed, send it again
          - all:
              - eq:
                  state: { data.room: { external_state: "off" } }
              - eq:
                  state: { data.room: { waiting: "yes" } }
  next_event: can_turn_on

can_turn_on:
  period: data.hours
  next_event: set_power
  args: { body: "1", mode: "on" }

check_hot:
  comparison:
    all:
      - gt:
          state: { data.room: { temperature: 21.5 } }
      - any:
          - eq:
              state: { data.room: { internal_state: "on" } }
          - all:
              - eq:
                  state: { data.room: { external_state: "on" } }
              - eq:
                  state: { data.room: { waiting: "yes" } }
  next_event: set_power
  args: { body: "0", mode: "off" }
"#;

    /// The thermostat example with its decisions written as comparisons
    fn legacy_thermostat_yaml() -> String {
        let file: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../examples/thermostat.yaml")).unwrap();
        let mut events = file["events"].clone();
        let map = events.as_mapping_mut().unwrap();
        for name in ["decide_power", "turn_off", "can_turn_on"] {
            map.remove(name);
        }
        let legacy: serde_yaml::Value = serde_yaml::from_str(LEGACY_THERMOSTAT_CHECKS).unwrap();
        for (name, event) in legacy.as_mapping().unwrap() {
            map.insert(name.clone(), event.clone());
        }
        events["tick"] =
            serde_yaml::from_str("{forward: {}, next_events: [check_cold, check_hot]}").unwrap();
        serde_yaml::to_string(&events).unwrap()
    }

    /// Both thermostats must end in the same state for every situation
    fn thermostat_equivalence(temperature: &str) {
        let (current, legacy) = (thermostat_yaml(), legacy_thermostat_yaml());
        let data = json!({"room": "sitting_room", "hours": "daily"});
        for internal in [None, Some("on"), Some("off")] {
            for (external, waiting) in [
                (None, None),
                (Some("on"), Some("yes")),
                (Some("off"), Some("yes")),
                (Some("off"), Some("no")),
            ] {
                let mut state = vec![("sitting_room.temperature", temperature)];
                for (key, value) in [
                    ("sitting_room.internal_state", internal),
                    ("sitting_room.external_state", external),
                    ("sitting_room.waiting", waiting),
                ] {
                    if let Some(value) = value {
                        state.push((key, value));
                    }
                }
                let new = run_chain(&current, "tick", data.clone(), &state).1;
                let old = run_chain(&legacy, "tick", data.clone(), &state).1;
                assert_eq!(new, old, "temperature {temperature} state {state:?}");
            }
        }
    }

    #[test]
    fn test_rules_equal_old_checks_when_cold() {
        thermostat_equivalence("19");
    }

    #[test]
    fn test_rules_equal_old_checks_in_range() {
        thermostat_equivalence("21");
    }

    #[test]
    fn test_rules_equal_old_checks_when_hot() {
        thermostat_equivalence("23");
    }

    fn thermostat(state: &[(&str, &str)], hours: &str) -> QueueState {
        let data = json!({"room": "sitting_room", "hours": hours});
        run_chain(&thermostat_yaml(), "tick", data, state).1
    }

    #[test]
    fn test_thermostat_turns_on_when_cold() {
        let state = thermostat(
            &[
                ("sitting_room.temperature", "19"),
                ("sitting_room.internal_state", "off"),
            ],
            "daily",
        );
        assert_eq!(state["sitting_room.internal_state"], "on");
        assert_eq!(state["sitting_room.waiting"], "yes");
    }

    #[test]
    fn test_thermostat_turns_on_when_nothing_is_known_yet() {
        let state = thermostat(&[("sitting_room.temperature", "9")], "daily");
        assert_eq!(state["sitting_room.internal_state"], "on");
    }

    #[test]
    fn test_thermostat_turns_off_when_hot() {
        let state = thermostat(
            &[
                ("sitting_room.temperature", "23"),
                ("sitting_room.internal_state", "on"),
            ],
            "daily",
        );
        assert_eq!(state["sitting_room.internal_state"], "off");
        assert_eq!(state["sitting_room.waiting"], "yes");
    }

    #[test]
    fn test_thermostat_keeps_state_in_the_comfort_range() {
        let initial = [
            ("sitting_room.temperature", "21"),
            ("sitting_room.internal_state", "on"),
        ];
        let state = thermostat(&initial, "daily");
        assert_eq!(state["sitting_room.internal_state"], "on");
        assert!(!state.contains_key("sitting_room.waiting"));
    }

    #[test]
    fn test_thermostat_does_not_turn_on_outside_its_hours() {
        let initial = [
            ("sitting_room.temperature", "19"),
            ("sitting_room.internal_state", "off"),
        ];
        let state = thermostat(&initial, "nonsense");
        assert_eq!(state["sitting_room.internal_state"], "off");
    }

    #[test]
    fn test_thermostat_turns_off_even_outside_its_hours() {
        let initial = [
            ("sitting_room.temperature", "23"),
            ("sitting_room.internal_state", "on"),
        ];
        let state = thermostat(&initial, "nonsense");
        assert_eq!(state["sitting_room.internal_state"], "off");
    }

    #[test]
    fn test_events_that_start_chains_are_not_dropped_for_unresolved_args() {
        // args of a time event can only be resolved when it fires, and those of a
        // subscription when a message arrives
        let yaml = r#"
t:
  time: now
  args: {room: segments.3}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "t", json!({}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].name, "t");
    }

    #[test]
    fn test_args_can_hand_on_the_result_of_a_command() {
        let yaml = r#"
a:
  execute:
    command: printf
    args: [hi]
  merge_data: overwrite
  args: {out: data}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].incoming_args, json!({"out": "hi"}));
    }

    #[test]
    fn test_forward_data_resolves_args_for_every_item() {
        let yaml = r#"
a:
  forward_data:
    - {room: one}
    - {room: two}
  args: {room: data.room}
  next_event: b
b:
  time: now
"#;
        let (reached, _) = run_chain(yaml, "a", json!({}), &[]);
        let mut rooms: Vec<_> = reached
            .iter()
            .map(|e| e.incoming_args["room"].as_str().unwrap().to_string())
            .collect();
        rooms.sort();
        assert_eq!(rooms, ["one", "two"]);
    }

    #[test]
    fn test_rules_first_match_hands_over() {
        let yaml = r#"
decide:
  rules:
    - when: data.x == 2
      next_event: never
    - when: data.x == 1
      next_event: first
      args: {why: one, room: data.room}
    - when: data.x == 1
      next_event: second
  args: {base: event, why: base}
first: {time: now}
second: {time: now}
never: {time: now}
"#;
        let (reached, _) = run_chain(yaml, "decide", json!({"x": 1, "room": "r"}), &[]);
        assert_eq!(reached.len(), 1);
        assert_eq!(reached[0].name, "first");
        // the args of the event are the base, the rule wins
        assert_eq!(
            reached[0].incoming_args,
            json!({"base": "event", "why": "one", "room": "r"})
        );
    }

    #[test]
    fn test_rules_hand_over_to_a_list() {
        let yaml = r#"
decide:
  rules:
    - when: data.x == 1
      next_events: [a, b]
a: {time: now}
b: {time: now}
"#;
        let (reached, _) = run_chain(yaml, "decide", json!({"x": 1}), &[]);
        let mut names: Vec<_> = reached.iter().map(|e| e.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn test_rules_without_a_match_stop_the_chain() {
        let yaml = r#"
decide:
  rules:
    scope: { state: data.room }
    cases:
      - when: temperature > 30
        next_event: a
a: {time: now}
"#;
        let (reached, _) = run_chain(
            yaml,
            "decide",
            json!({"room": "r"}),
            &[("r.temperature", "20")],
        );
        assert!(reached.is_empty());
        let (reached, _) = run_chain(
            yaml,
            "decide",
            json!({"room": "r"}),
            &[("r.temperature", "31")],
        );
        assert_eq!(reached.len(), 1);
    }

    const ROOMS: &str = r#"
rooms:
  forward_data: [{room: a}, {room: b}]
  next_event: timer
timer:
  time: {execute_time: in 1 hour, event_id: "change_{{ data.room }}"}
again:
  repeat: {execute_time: in 1 hour, event_id: "again_{{ args.room }}_{{ state.floor }}"}
plain:
  forward_data: [{room: a}, {room: b}]
  next_event: stacked
stacked:
  time: in 1 hour
"#;

    fn ids(events: &[ReferencingEvent]) -> Vec<&str> {
        events.iter().map(|e| e.event_id()).collect()
    }

    #[test]
    fn test_event_id_template_keeps_one_timer_per_value() {
        let (reached, _) = run_chain(ROOMS, "rooms", json!({}), &[]);
        assert_eq!(ids(&reached), ["change_a", "change_b"]);

        let events = events_from_yaml(ROOMS);
        let mut first = events.iter().find(|e| e.name == "again").unwrap().clone();
        first.incoming_args = json!({"room": "a"});
        let state = [("floor".to_string(), "1".to_string())];
        let dir = std::env::temp_dir().join(format!("hvents_test_ids_{}", std::process::id()));
        let mut store = crate::database::init(dir.to_str());
        crate::database::KeyValueStore::insert(&mut store, STATE_KEY, &QueueState::from(state))
            .unwrap();
        let (reached, _) = run_event(events, first, store);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(ids(&reached), ["again_a_1"]);
    }

    #[test]
    fn test_forward_data_does_not_number_events() {
        let (reached, _) = run_chain(ROOMS, "plain", json!({}), &[]);
        let ids = ids(&reached);
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        assert!(
            ids.iter().all(|id| id.len() > "stacked_1000".len()),
            "{ids:?}"
        );
    }

    #[test]
    fn test_event_id_with_a_missing_value_is_not_scheduled() {
        for data in [json!({}), json!({"room": null}), json!("text")] {
            let (reached, _) = run_chain(ROOMS, "timer", data.clone(), &[]);
            assert!(reached.is_empty(), "{data} {:?}", ids(&reached));
        }
        let yaml = "t:\n  time: {execute_time: in 1 hour, event_id: '{{ data.room }}'}\n";
        let (reached, _) = run_chain(yaml, "t", json!({"room": " "}), &[]);
        assert!(reached.is_empty(), "{:?}", ids(&reached));
    }

    #[test]
    fn test_event_id_is_rendered_once() {
        let data = json!({"room": "{{ state.secret }}"});
        let (reached, _) = run_chain(ROOMS, "timer", data, &[("secret", "hunter2")]);
        assert_eq!(ids(&reached), ["change_{{ state.secret }}"]);

        // saved and restored, then scheduled again as a repeat would be
        let saved = serde_json::to_string(&reached[0]).unwrap();
        let restored: ReferencingEvent = serde_json::from_str(&saved).unwrap();
        let dir = std::env::temp_dir().join(format!("hvents_test_once_{}", std::process::id()));
        let store = crate::database::init(dir.to_str());
        let (again, _) = run_event(events_from_yaml(ROOMS), restored, store);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(ids(&again), ["change_{{ state.secret }}"]);
    }

    #[test]
    fn test_executor() {
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();

        let events = [
            create_event(
                "test1".to_string(),
                Some("test2".to_string()),
                None,
                json!({ "test1": "text" }),
            ),
            create_event("test2".to_string(), None, None, Default::default()),
            create_event(
                "test3".to_string(),
                Some("test1".to_string()),
                ExecutionPeriod {
                    from: "1 second ago".parse().unwrap(),
                    to: "in 1 second".parse().unwrap(),
                }
                .into(),
                json!({ "test3": "text" }),
            ),
            create_event(
                "test4".to_string(),
                Some("test3".to_string()),
                ExecutionPeriod {
                    from: "tomorrow".parse().unwrap(),
                    to: "tomorrow".parse().unwrap(),
                }
                .into(),
                json!({ "test4": "text" }),
            ),
            ReferencingEvent {
                event_type: EventType::MqttPublish(MqttPublishEvent {
                    topic: "1".to_string(),
                    pool_id: Default::default(),
                    body: Default::default(),
                    retain: false,
                }),
                next_event: Some("test1".into()),
                data: Data::Json(json!({ "test1": "new_text", "test5": "text" })),
                name: "test5".to_string(),
                ..ReferencingEvent::default()
            },
        ];

        spawn(move || {
            for event in events.iter() {
                queue_tx.send(event.clone()).unwrap();
            }
            let events = Events::new(events.into_iter().collect());
            event_executor(
                &events,
                queue_rx,
                queue_tx.clone(),
                timer_tx,
                Store::in_memory(),
                None,
                MqttPool::default(),
                ClientPool::default(),
                HttpQueuePool::default(),
                &Handlebars::new(),
            )
            .unwrap();
        });

        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert!(
            event.event_id().starts_with("test1_"),
            "{}",
            event.event_id()
        );
        assert_eq!(event.name, "test1");
        assert_eq!(event.data, json!({ "test1": "text" }));
        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test2");
        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test1");
        assert_eq!(event.data, json!({ "test1": "text", "test3": "text" }));
        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert!(
            event.event_id().starts_with("test1_"),
            "{}",
            event.event_id()
        );
        assert_eq!(event.data, json!({ "test1": "new_text", "test5": "text" }));
        let result = timer_rx.recv_timeout(Duration::from_millis(200));
        assert!(result.is_err());
    }

    #[test]
    fn test_time_events_stack_but_repeat_events_do_not() {
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        let time_event = |name: &str, repeat: bool| {
            let t = TimeEvent {
                execute_time: "in 1 hour".parse().unwrap(),
                event_id: None,
            };
            ReferencingEvent {
                name: name.to_string(),
                event_type: if repeat {
                    EventType::Repeat(t)
                } else {
                    EventType::Time(t)
                },
                ..ReferencingEvent::default()
            }
        };
        let events = [time_event("once", false), time_event("again", true)];

        spawn(move || {
            for event in [&events[0], &events[0], &events[1], &events[1]] {
                queue_tx.send(event.clone()).unwrap();
            }
            let events = Events::new(events.into_iter().collect());
            event_executor(
                &events,
                queue_rx,
                queue_tx.clone(),
                timer_tx,
                Store::in_memory(),
                None,
                MqttPool::default(),
                ClientPool::default(),
                HttpQueuePool::default(),
                &Handlebars::new(),
            )
            .unwrap();
        });

        let mut ids = Vec::new();
        for _ in 0..4 {
            let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
            ids.push(event.event_id().to_string());
        }
        assert_ne!(ids[0], ids[1], "time events stack");
        assert!(ids[0].starts_with("once_") && ids[1].starts_with("once_"));
        assert_eq!(ids[2], "again", "repeat events keep one pending instance");
        assert_eq!(ids[3], "again");
    }

    #[test]
    fn test_next_event() {
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();

        let events = [
            ReferencingEvent {
                event_type: EventType::Time(TimeEvent {
                    execute_time: "now".parse().unwrap(),
                    event_id: None,
                }),
                name: "test1".to_string(),
                state: StateData {
                    replace: indexmap::indexmap! {
                    "next_event".to_string() => "test3".to_string(),
                    },
                    count: None,
                    values: Default::default(),
                }
                .into(),
                next_event: NextEvent::from("test2").into(),
                merge_data: crate::events::MergePolicy::Yes,
                ..ReferencingEvent::default()
            },
            ReferencingEvent {
                event_type: EventType::Time(TimeEvent {
                    execute_time: "now".parse().unwrap(),
                    event_id: None,
                }),
                name: "test2".to_string(),
                next_event: NextEvent::Template("{{state.next_event}}".to_string()).into(),
                merge_data: crate::events::MergePolicy::Yes,
                ..ReferencingEvent::default()
            },
            ReferencingEvent {
                event_type: EventType::Time(TimeEvent {
                    execute_time: "now".parse().unwrap(),
                    event_id: None,
                }),
                name: "test3".to_string(),
                merge_data: crate::events::MergePolicy::Yes,
                ..ReferencingEvent::default()
            },
        ];

        spawn(move || {
            for event in events.iter() {
                queue_tx.send(event.clone()).unwrap();
            }
            let events = Events::new(events.into_iter().collect());
            event_executor(
                &events,
                queue_rx,
                queue_tx.clone(),
                timer_tx,
                Store::in_memory(),
                None,
                MqttPool::default(),
                ClientPool::default(),
                HttpQueuePool::default(),
                &Handlebars::new(),
            )
            .unwrap();
        });

        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test1");
        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test2");
        let event = timer_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test3");
        let result = timer_rx.recv_timeout(Duration::from_millis(200));
        assert!(result.is_err());
    }

    fn create_event(
        name: String,
        next_event: Option<String>,
        execute_period: Option<ExecutionPeriod>,
        data: Value,
    ) -> ReferencingEvent {
        ReferencingEvent {
            event_type: match execute_period {
                Some(p) => EventType::Period(PeriodEvent::new(p)),
                None => EventType::Time(TimeEvent {
                    execute_time: "now".parse().unwrap(),
                    event_id: None,
                }),
            },
            next_event: next_event.map(NextEvent::Name),
            data: Data::Json(data),
            merge_data: crate::events::MergePolicy::Yes,
            name,
            ..ReferencingEvent::default()
        }
    }
}
