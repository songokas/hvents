use std::{
    collections::HashMap,
    sync::mpsc::{Receiver, Sender},
    thread::sleep,
    time::{Duration, Instant},
};

use chrono::NaiveDateTime;
use indexmap::IndexMap;
use log::{debug, info, warn};
use metrics::{counter, gauge};

use crate::{
    config::now,
    database::KeyValueStore,
    events::{EventType, Events, ReferencingEvent, time::COOL_DOWN_DURATION},
    resolve::ResolveContext,
};

/// Gap between executor ticks that is reported as a stall
const STALL_WARNING: Duration = Duration::from_millis(500);

/// All pending time events are persisted under this key prefix
pub const TIMER_KEY_PREFIX: &str = "timers/";

pub fn timer_key(event_id: &str) -> String {
    format!("{TIMER_KEY_PREFIX}{event_id}")
}

/// An expired repeat is not dropped, it is scheduled again from its original
/// time definition so it keeps repeating after a missed execution or a restart
fn rearm_repeat(event: &ReferencingEvent) -> Option<ReferencingEvent> {
    let EventType::Repeat(t) = &event.event_type else {
        return None;
    };
    let mut rearmed = event.clone();
    rearmed.event_type = EventType::Repeat(t.clone().reset());
    Some(rearmed)
}

/// Loads every pending time event saved by a previous run, keyed by instance id.
/// Records that are expired, unreadable or belong to an event that is no longer
/// in the configuration are removed from the database.
pub fn restore_time_events(
    database: &mut impl KeyValueStore,
    events: &Events,
    now: NaiveDateTime,
) -> IndexMap<String, ReferencingEvent> {
    let mut restored = IndexMap::new();
    for key in database.list(TIMER_KEY_PREFIX) {
        let Some(event) = database.get::<ReferencingEvent>(&key) else {
            warn!("Removed unreadable time event record {key}");
            database.remove(&key);
            continue;
        };
        if events.get_event_by_name(&event.name).is_none() {
            info!("Removed time event={} missing in configuration", event.name);
            database.remove(&key);
            continue;
        }
        let mut event = event;
        if event.time_event().is_none_or(|t| t.expired(now)) {
            let Some(rearmed) = rearm_repeat(&event) else {
                info!("Removed expired event={}", event.event_id());
                database.remove(&key);
                continue;
            };
            info!("Rescheduled expired repeat event={}", event.event_id());
            if let Err(e) = database.insert(&key, &rearmed) {
                warn!("Unable to persist time event {key}: {e:#}");
            }
            event = rearmed;
        }
        debug!("Restore event {}", event.event_id());
        let event_id = key
            .strip_prefix(TIMER_KEY_PREFIX)
            .unwrap_or(&key)
            .to_string();
        restored.insert(event_id, event);
    }
    restored
}

/// True when a restored time event with this name is already pending
pub fn is_restored(time_events: &IndexMap<String, ReferencingEvent>, name: &str) -> bool {
    time_events.values().any(|e| e.name == name)
}

pub fn timed_executor(
    events: &Events,
    mut events_to_execute: IndexMap<String, ReferencingEvent>,
    timer_rx: Receiver<ReferencingEvent>,
    queue_tx: Sender<ReferencingEvent>,
    mut database: impl KeyValueStore,
) -> Result<(), anyhow::Error> {
    let mut delay_events: HashMap<String, Instant> = HashMap::new();
    // event names that fired recently, used to stop an event that chains back
    // into itself from firing again inside its own execution period
    let mut fired_names: HashMap<String, Instant> = HashMap::new();
    let mut last_tick = Instant::now();
    loop {
        // the loop normally ticks every 100ms, a long gap means the process was
        // stalled and events may have passed their execution period meanwhile
        let lag = last_tick.elapsed();
        if lag > STALL_WARNING {
            warn!("Time executor stalled for {}ms", lag.as_millis());
        }
        last_tick = Instant::now();
        delay_events.retain(|_, d| d.elapsed() <= COOL_DOWN_DURATION);
        fired_names.retain(|_, d| d.elapsed() <= COOL_DOWN_DURATION);
        for time_event in timer_rx.try_iter() {
            counter!("hvents.scheduler.incoming_events", "event_type" => time_event.event_type.to_string())
                .increment(1);

            let event_id = time_event.event_id().to_string();

            if let EventType::Time(t) = &time_event.event_type
                && fired_names.contains_key(&time_event.name)
                && t.matches(now())
            {
                debug!(
                    "Ignoring due event={} id={event_id}, same event fired less than {}ms ago",
                    time_event.name,
                    COOL_DOWN_DURATION.as_millis()
                );
                continue;
            }

            debug!(
                "Schedule time event with id={event_id} event={} next_event={} execute_time={}",
                time_event.name,
                time_event.next_event.as_deref().unwrap_or("unknown"),
                time_event
                    .time_event()
                    .map(|t| t.execute_time.to_string())
                    .unwrap_or_else(|| "instant".to_string())
            );
            if let Err(e) = database.insert(&timer_key(&event_id), &time_event) {
                warn!("Unable to persist time event id={event_id}: {e:#}");
            }
            if let Some(previous) = events_to_execute.get(&event_id)
                && drops_data(previous, &time_event)
            {
                warn!(
                    "Replaced pending repeat event={} which had other data, \
                    give it an event_id such as \"{}_{{{{ data.room }}}}\" to keep both",
                    time_event.name, time_event.name
                );
            }
            if let Some(e) = events_to_execute.insert(event_id, time_event) {
                debug!("Previous event {} with the same id removed", e.name);
            }
        }

        gauge!("hvents.scheduler.queue").set(events_to_execute.len() as f64);

        let now = now();
        let next_events_to_execute: Vec<(String, ReferencingEvent)> = events_to_execute
            .iter()
            .filter_map(|(event_id, event)| {
                if !delay_events.contains_key(event.event_id()) && event.time_event()?.matches(now)
                {
                    Some((event_id.clone(), events.get_next_event(event)?))
                } else {
                    None
                }
            })
            .collect();

        let timeout = next_events_to_execute.is_empty();
        for (event_id, mut next_event) in next_events_to_execute {
            let current_event = events_to_execute
                .shift_remove(&event_id)
                .expect("event must exist");

            fired_names.insert(current_event.name.clone(), Instant::now());
            let ctx = ResolveContext {
                data: &current_event.data,
                args: &current_event.incoming_args,
                state: &IndexMap::new(),
                metadata: &current_event.metadata,
                segments: &[],
            };
            match current_event.deliver_plain(&mut next_event, &ctx) {
                Ok(()) => {
                    next_event.metadata = current_event.metadata.clone();
                    debug!("Queue next event={}", next_event.event_id());
                    queue_tx.send(next_event)?;
                }
                Err(e) => warn!("Unable to deliver event={} {e}", current_event.name),
            }

            if let EventType::Repeat(_) = &current_event.event_type {
                debug!("Requeue same event={}", current_event.event_id());
                queue_tx.send(current_event)?;
            }

            database.remove(&timer_key(&event_id));
            delay_events.insert(event_id, Instant::now());
        }
        if timeout {
            // cleanup old events, repeats are scheduled again instead
            let expired: Vec<String> = events_to_execute
                .iter()
                .filter(|(_, e)| e.time_event().is_some_and(|t| t.expired(now)))
                .map(|(id, _)| id.clone())
                .collect();
            for event_id in expired {
                let rearmed = events_to_execute.get(&event_id).and_then(rearm_repeat);
                if let Some(rearmed) = rearmed {
                    info!("Rescheduled expired repeat event={event_id}");
                    if let Err(e) = database.insert(&timer_key(&event_id), &rearmed) {
                        warn!("Unable to persist time event id={event_id}: {e:#}");
                    }
                    events_to_execute.insert(event_id, rearmed);
                } else {
                    info!("Removed expired event={event_id}");
                    database.remove(&timer_key(&event_id));
                    events_to_execute.shift_remove(&event_id);
                }
            }
            sleep(Duration::from_millis(100));
        }
    }
}

/// A repeat without an `event_id` is pending once per name, a push with other
/// data silently stops the schedule which was there
fn drops_data(previous: &ReferencingEvent, new: &ReferencingEvent) -> bool {
    matches!(&new.event_type, EventType::Repeat(t) if t.event_id.is_none())
        && previous.data != new.data
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc::channel, thread::spawn};

    use chrono::NaiveDateTime;
    use serde_json::{Value, json};

    use crate::{
        config::now,
        database::Store,
        events::{
            EventType, NextEvent,
            time::{ExecuteTime, TimeEvent},
        },
    };

    use super::*;

    #[test]
    fn test_executor() {
        let events = [
            create_time_event(
                now(),
                "test1",
                None,
                Some("test2".to_string()),
                json!({ "test1": "text" }),
            ),
            create_time_event(
                now(),
                "test2",
                None,
                Some("test3".to_string()),
                json!({ "test2": "text" }),
            ),
            create_time_event(
                now(),
                "test3",
                None,
                Some("test4".to_string()),
                json!({ "test3": "test3_text" }),
            ),
            create_time_event(now(), "test4", None, None, json!({ "test3": "test4_text" })),
        ];
        let tevents = Events::new(events.clone().into_iter().collect());
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        spawn(move || {
            timed_executor(
                &tevents,
                Default::default(),
                timer_rx,
                queue_tx,
                Store::in_memory(),
            )
            .unwrap();
        });
        timer_tx.send(events[0].clone()).unwrap();

        sleep(Duration::from_millis(110));

        timer_tx.send(events[1].clone()).unwrap();
        sleep(Duration::from_millis(110));

        timer_tx.send(events[2].clone()).unwrap();
        timer_tx.send(events[3].clone()).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test2");
        assert_eq!(event.data, json!({ "test1": "text", "test2": "text" }));

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test3");
        assert_eq!(
            event.data,
            json!({ "test2": "text", "test3": "test3_text" })
        );

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test4");
        // data overwritten from test3 to test4
        assert_eq!(event.data, json!({ "test3": "test3_text" }));
        assert!(queue_rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn test_executor_overwrite_by_event_id() {
        let events = [
            create_time_event(
                now() + chrono::Duration::seconds(5),
                "test1",
                Some("abc".to_string()),
                Some("test2".to_string()),
                json!({ "test1": "text" }),
            ),
            create_time_event(
                now(),
                "test2",
                Some("abc".to_string()),
                Some("test3".to_string()),
                json!({ "test2": "text" }),
            ),
            create_time_event(now(), "test3", None, None, json!({ "test3": "text" })),
        ];
        let tevents = Events::new(events.clone().into_iter().collect());
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        spawn(move || {
            timed_executor(
                &tevents,
                Default::default(),
                timer_rx,
                queue_tx,
                Store::in_memory(),
            )
            .unwrap();
        });
        timer_tx.send(events[0].clone()).unwrap();
        timer_tx.send(events[1].clone()).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test3");
        assert_eq!(event.data, json!({ "test2": "text", "test3": "text" }));
        let result = queue_rx.recv_timeout(Duration::from_millis(200));
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn test_executor_repeat_event() {
        let mut events = [
            create_time_event(
                now() + chrono::Duration::seconds(5),
                "test1",
                Some("abc".to_string()),
                Some("test2".to_string()),
                json!({ "test1": "text" }),
            ),
            create_repeat_event(
                now(),
                "test2",
                Some("abc".to_string()),
                Some("test3".to_string()),
                json!({ "test2": "text" }),
            ),
            create_time_event(now(), "test3", None, None, json!({ "test3": "text" })),
        ];
        events[1].metadata = json!({"meta": "yes"}).into();
        let tevents = Events::new(events.clone().into_iter().collect());
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        spawn(move || {
            timed_executor(
                &tevents,
                Default::default(),
                timer_rx,
                queue_tx,
                Store::in_memory(),
            )
            .unwrap();
        });
        timer_tx.send(events[0].clone()).unwrap();
        timer_tx.send(events[1].clone()).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test3");
        assert_eq!(event.data, json!({ "test2": "text", "test3": "text" }));
        assert_eq!(event.metadata.get("meta"), Some("yes"));

        // event repeated
        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test2");
        assert_eq!(event.data, json!({ "test2": "text" }));
        let result = queue_rx.recv_timeout(Duration::from_millis(200));
        assert!(result.is_err(), "{result:?}");
    }

    fn temp_store(name: &str) -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("hvents_test_time_{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        (crate::database::init(dir.to_str()), dir)
    }

    fn spawn_executor(
        events: &[ReferencingEvent],
        store: Store,
    ) -> (Sender<ReferencingEvent>, Receiver<ReferencingEvent>) {
        let tevents = Events::new(events.iter().cloned().collect());
        let (timer_tx, timer_rx) = channel();
        let (queue_tx, queue_rx) = channel();
        spawn(move || {
            timed_executor(&tevents, Default::default(), timer_rx, queue_tx, store).unwrap();
        });
        (timer_tx, queue_rx)
    }

    #[test]
    fn test_executor_does_not_rewrite_payload_that_looks_like_a_path() {
        let target = create_time_event(now(), "test2", None, None, json!({ "test2": "text" }));
        let source = create_time_event(
            now(),
            "test1",
            None,
            Some("test2".to_string()),
            json!({ "type": "data", "scope": "metadata" }),
        );
        let (timer_tx, queue_rx) = spawn_executor(&[source.clone(), target], Store::in_memory());
        timer_tx.send(source).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(
            event.data,
            json!({ "type": "data", "scope": "metadata", "test2": "text" })
        );
    }

    #[test]
    fn test_executor_stacks_events_with_distinct_ids() {
        let target = create_time_event(now(), "test2", None, None, json!({ "test2": "text" }));
        let first = create_time_event(
            now(),
            "test1",
            Some("test1_1".to_string()),
            Some("test2".to_string()),
            json!({ "a": 1 }),
        );
        let second = create_time_event(
            now(),
            "test1",
            Some("test1_2".to_string()),
            Some("test2".to_string()),
            json!({ "b": 2 }),
        );
        let (timer_tx, queue_rx) = spawn_executor(&[first.clone(), target], Store::in_memory());

        // both pushes are scheduled before either has fired
        timer_tx.send(first).unwrap();
        timer_tx.send(second).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(event.data, json!({ "a": 1, "test2": "text" }));
        let event = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(event.data, json!({ "b": 2, "test2": "text" }));
    }

    #[test]
    fn test_only_a_repeat_without_id_losing_data_is_reported() {
        let timer = |repeat: bool, event_id: Option<&str>, data: Value| {
            let mut event =
                create_time_event(now(), "test1", event_id.map(str::to_string), None, data);
            if repeat && let EventType::Time(t) = event.event_type.clone() {
                event.event_type = EventType::Repeat(t);
            }
            event
        };
        let a = || json!({"room": "a"});
        let b = || json!({"room": "b"});

        assert!(drops_data(&timer(true, None, a()), &timer(true, None, b())));
        assert!(!drops_data(
            &timer(true, None, a()),
            &timer(true, None, a())
        ));
        assert!(!drops_data(
            &timer(true, Some("x"), a()),
            &timer(true, Some("x"), b())
        ));
        assert!(!drops_data(
            &timer(false, None, a()),
            &timer(false, None, b())
        ));
    }

    #[test]
    fn test_executor_drops_due_push_of_event_that_just_fired() {
        // an event chaining back into itself must not fire again in its window
        let target = create_time_event(now(), "test2", None, None, json!({}));
        let first = create_time_event(
            now(),
            "test1",
            Some("test1_1".to_string()),
            Some("test2".to_string()),
            json!({}),
        );
        let mut again = first.clone();
        again.event_type = EventType::Time(TimeEvent {
            event_id: Some("test1_2".to_string()),
            ..again.time_event().expect("time event").clone()
        });
        let (timer_tx, queue_rx) = spawn_executor(&[first.clone(), target], Store::in_memory());

        timer_tx.send(first).unwrap();
        queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        sleep(Duration::from_millis(150));
        timer_tx.send(again).unwrap();

        let result = queue_rx.recv_timeout(Duration::from_millis(500));
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn test_executor_keeps_future_push_of_event_that_just_fired() {
        let (store, dir) = temp_store("future_push");
        let target = create_time_event(now(), "test2", None, None, json!({}));
        let first = create_time_event(
            now(),
            "test1",
            Some("test1_1".to_string()),
            Some("test2".to_string()),
            json!({}),
        );
        let mut later = first.clone();
        later.event_type = EventType::Time(TimeEvent {
            execute_time: ExecuteTime::Time((
                (now() + chrono::Duration::seconds(5)).time(),
                "5 seconds".to_string(),
            )),
            event_id: Some("test1_2".to_string()),
        });
        let (timer_tx, queue_rx) = spawn_executor(&[first.clone(), target], store.clone());

        timer_tx.send(first).unwrap();
        queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        timer_tx.send(later).unwrap();
        sleep(Duration::from_millis(250));

        assert_eq!(store.list("timers/"), vec!["timers/test1_2"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_executor_schedules_event_not_in_config() {
        // events pushed at runtime can carry an id and a name unknown to the config
        let target = create_time_event(now(), "test2", None, None, json!({}));
        let dynamic = create_time_event(
            now(),
            "dynamic",
            None,
            Some("test2".to_string()),
            json!({ "d": 1 }),
        );
        let (timer_tx, queue_rx) = spawn_executor(&[target], Store::in_memory());

        timer_tx.send(dynamic).unwrap();

        let event = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(event.name, "test2");
    }

    #[test]
    fn test_executor_persists_under_timer_prefix() {
        let (store, dir) = temp_store("persists");
        let future = create_time_event(
            now() + chrono::Duration::seconds(5),
            "test1",
            Some("abc".to_string()),
            None,
            json!({}),
        );
        let (timer_tx, _queue_rx) = spawn_executor(std::slice::from_ref(&future), store.clone());

        timer_tx.send(future).unwrap();
        sleep(Duration::from_millis(250));

        assert_eq!(store.list("timers/"), vec!["timers/abc"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_executor_removes_record_after_firing() {
        let (store, dir) = temp_store("removes");
        let target = create_time_event(now(), "test2", None, None, json!({}));
        let due = create_time_event(
            now(),
            "test1",
            Some("abc".to_string()),
            Some("test2".to_string()),
            json!({}),
        );
        let (timer_tx, queue_rx) = spawn_executor(&[due.clone(), target], store.clone());

        timer_tx.send(due).unwrap();
        queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        sleep(Duration::from_millis(150));

        assert!(store.list("timers/").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_executor_repeat_keeps_single_record_and_cools_down() {
        let (store, dir) = temp_store("repeat");
        let target = create_time_event(now(), "test3", None, None, json!({}));
        let repeat = create_repeat_event(
            now(),
            "test2",
            Some("abc".to_string()),
            Some("test3".to_string()),
            json!({}),
        );
        let (timer_tx, queue_rx) = spawn_executor(&[repeat.clone(), target], store.clone());

        timer_tx.send(repeat).unwrap();
        let event = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(event.name, "test3");

        // the queue sends a repeated event back to the timer with the same id
        let repeated = queue_rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(repeated.event_id(), "abc");
        timer_tx.send(repeated).unwrap();

        // cool down prevents it from firing again right away
        assert!(queue_rx.recv_timeout(Duration::from_millis(400)).is_err());
        assert_eq!(store.list("timers/"), vec!["timers/abc"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn datetime_event(at: NaiveDateTime, name: &str, event_id: &str) -> ReferencingEvent {
        ReferencingEvent {
            name: name.to_string(),
            event_type: EventType::Time(TimeEvent {
                execute_time: ExecuteTime::DateTime((at, "now".to_string())),
                event_id: Some(event_id.to_string()),
            }),
            ..ReferencingEvent::default()
        }
    }

    fn save(store: &mut Store, event: &ReferencingEvent) {
        store.insert(&timer_key(event.event_id()), event).unwrap();
    }

    #[test]
    fn test_restore_returns_all_pending_instances() {
        let mut store = Store::in_memory();
        let later = now() + chrono::Duration::hours(1);
        save(&mut store, &datetime_event(later, "test1", "test1_1"));
        save(&mut store, &datetime_event(later, "test1", "test1_2"));
        save(
            &mut store,
            &create_time_event(now(), "daily", Some("daily_1".to_string()), None, json!({})),
        );

        let restored = restore_time_events(&mut store, &config_events(), now());

        let mut ids: Vec<&str> = restored.keys().map(String::as_str).collect();
        ids.sort();
        assert_eq!(ids, vec!["daily_1", "test1_1", "test1_2"]);
        assert_eq!(restored["test1_2"].name, "test1");
    }

    #[test]
    fn test_restore_drops_expired_and_cleans_db() {
        let mut store = Store::in_memory();
        let past = now() - chrono::Duration::seconds(5);
        save(&mut store, &datetime_event(past, "test1", "old"));

        let restored = restore_time_events(&mut store, &config_events(), now());

        assert!(restored.is_empty());
        assert!(store.list("timers/").is_empty());
    }

    fn expired_repeat(name: &str, event_id: &str) -> ReferencingEvent {
        let mut event = datetime_event(now() - chrono::Duration::hours(1), name, event_id);
        // the supplied string is what gets parsed again when the repeat is re-armed
        event.event_type = EventType::Repeat(TimeEvent {
            execute_time: ExecuteTime::DateTime((
                now() - chrono::Duration::hours(1),
                "in 1 hour".to_string(),
            )),
            event_id: Some(event_id.to_string()),
        });
        event
    }

    #[test]
    fn test_restore_reschedules_expired_repeat() {
        let mut store = Store::in_memory();
        save(&mut store, &expired_repeat("test1", "test1"));

        let restored = restore_time_events(&mut store, &config_events(), now());

        let event = restored.get("test1").expect("repeat must be kept");
        assert!(!event.time_event().unwrap().expired(now()));
        assert_eq!(store.list("timers/"), vec!["timers/test1"]);
    }

    #[test]
    fn test_executor_reschedules_expired_repeat() {
        let (store, dir) = temp_store("expired_repeat");
        let repeat = expired_repeat("test1", "test1");
        let (timer_tx, _queue_rx) = spawn_executor(std::slice::from_ref(&repeat), store.clone());

        timer_tx.send(repeat).unwrap();
        sleep(Duration::from_millis(400));

        assert_eq!(store.list("timers/"), vec!["timers/test1"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_restore_ignores_non_timer_keys() {
        let mut store = Store::in_memory();
        store.insert("state", &json!({ "a": "b" })).unwrap();

        let restored = restore_time_events(&mut store, &config_events(), now());

        assert!(restored.is_empty());
        assert_eq!(store.list("state"), vec!["state"]);
    }

    #[test]
    fn test_is_restored_matches_by_name() {
        let mut restored = IndexMap::new();
        let event = datetime_event(now(), "test1", "test1_1");
        restored.insert("test1_1".to_string(), event);

        assert!(is_restored(&restored, "test1"));
        assert!(!is_restored(&restored, "test2"));
    }

    fn config_events() -> Events {
        Events::new(
            ["test1", "daily"]
                .map(|name| create_time_event(now(), name, None, None, json!({})))
                .into_iter()
                .collect(),
        )
    }

    #[test]
    fn test_restore_drops_events_removed_from_config() {
        let mut store = Store::in_memory();
        let later = now() + chrono::Duration::hours(1);
        save(&mut store, &datetime_event(later, "deleted", "deleted_1"));

        let restored = restore_time_events(&mut store, &config_events(), now());

        assert!(restored.is_empty());
        assert!(store.list("timers/").is_empty());
    }

    #[test]
    fn test_restore_keeps_explicit_id_starting_with_prefix() {
        let mut store = Store::in_memory();
        let later = now() + chrono::Duration::hours(1);
        save(&mut store, &datetime_event(later, "test1", "timers/x"));

        let restored = restore_time_events(&mut store, &config_events(), now());

        assert_eq!(restored.keys().collect::<Vec<_>>(), vec!["timers/x"]);
    }

    #[test]
    fn test_restore_removes_unreadable_records() {
        let mut store = Store::in_memory();
        store.insert("timers/bad", &"not an event").unwrap();

        let restored = restore_time_events(&mut store, &config_events(), now());

        assert!(restored.is_empty());
        assert!(store.list("timers/").is_empty());
    }

    fn create_time_event(
        now: NaiveDateTime,
        name: &str,
        event_id: Option<String>,
        next_event: Option<String>,
        data: Value,
    ) -> ReferencingEvent {
        ReferencingEvent {
            name: name.to_string(),
            event_type: EventType::Time(TimeEvent {
                execute_time: ExecuteTime::Time((now.time(), now.time().to_string())),
                event_id,
            }),
            next_event: next_event.map(NextEvent::Name),
            data: crate::events::data::Data::Json(data),
            merge_data: crate::events::MergePolicy::Yes,
            ..ReferencingEvent::default()
        }
    }

    fn create_repeat_event(
        now: NaiveDateTime,
        name: &str,
        event_id: Option<String>,
        next_event: Option<String>,
        data: Value,
    ) -> ReferencingEvent {
        ReferencingEvent {
            name: name.to_string(),
            event_type: EventType::Repeat(TimeEvent {
                execute_time: ExecuteTime::Time((now.time(), now.time().to_string())),
                event_id,
            }),
            next_event: next_event.map(NextEvent::Name),
            data: crate::events::data::Data::Json(data),
            merge_data: crate::events::MergePolicy::Yes,
            ..ReferencingEvent::default()
        }
    }
}
