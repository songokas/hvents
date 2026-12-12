use core::time::Duration;
use std::{sync::mpsc::Sender, thread::sleep};

use indexmap::IndexMap;
use log::{debug, error, warn};
use metrics::counter;
use rumqttc::{Connection, Event, Incoming};
use serde_json::json;

use crate::{
    events::{EventType, Events, ReferencingEvent, data::Data},
    resolve::ResolveContext,
};

pub fn mqtt_executor(
    mut connection: Connection,
    events: &Events,
    queue_tx: Sender<ReferencingEvent>,
) -> anyhow::Result<()> {
    let mut show_error = true;
    for notification in connection.iter() {
        match notification {
            Ok(Event::Incoming(Incoming::Publish(packet))) => {
                counter!("hvents.mqtt.client.consumed.messages").increment(1);
                debug!("Incoming mqtt event {} {:?}", packet.topic, packet.payload);
                show_error = true;

                if let Some(e) = handle_incoming(events, &packet.topic, &packet.payload) {
                    queue_tx.send(e)?;
                }
            }
            // resubscribe all events on reconnect
            // TODO handle unsubscribes
            Ok(Event::Incoming(Incoming::ConnAck(_))) if !show_error => {
                for event in events
                    .iter()
                    .filter(|r| matches!(&r.event_type, EventType::MqttSubscribe(_)))
                {
                    queue_tx.send(event.clone())?;
                }
            }
            Ok(_e) => {
                continue;
            }
            Err(e) => {
                counter!("hvents.mqtt.client.errors").increment(1);
                if show_error {
                    error!("Received mqtt error {e}. Suppressing further messages until success");
                }
                sleep(Duration::from_millis(200));
                show_error = false;
            }
        };
    }
    Ok(())
}

fn handle_incoming(events: &Events, topic: &str, payload: &[u8]) -> Option<ReferencingEvent> {
    let event_associated = events
        .iter()
        .find_map(|ref_event| match &ref_event.event_type {
            EventType::MqttSubscribe(e) if e.matches(topic, payload) => {
                debug!(
                    "Event found event {} next event {:?}",
                    ref_event.name, ref_event.next_event
                );
                ref_event.into()
            }
            _ => None,
        })?;

    if let Some(mut event) = events.get_next_event(event_associated) {
        let mut payload_data = Data::Empty;
        payload_data.try_merge_bytes(payload);
        let segments: Vec<String> = topic.split('/').map(str::to_string).collect();
        let ctx = ResolveContext {
            data: &payload_data,
            args: &event_associated.incoming_args,
            state: &IndexMap::new(),
            metadata: &event_associated.metadata,
            segments: &segments,
        };
        if let Err(e) = event_associated.deliver_to(&mut event, &ctx) {
            warn!("Unable to deliver event={} {e}", event_associated.name);
            return None;
        }
        event.try_merge_bytes(payload);
        let mut metadata = event_associated.metadata.clone();
        metadata.merge(json!({"topic": topic, "topic_segments": topic.split('/').collect::<Vec<&str>>(), event_associated.name.as_str(): {"topic": topic, "segments": topic.split('/').collect::<Vec<&str>>() }}).into());
        event.metadata.merge(metadata);
        Some(event)
    } else {
        debug!(
            "Received event without further handler {}",
            event_associated.name
        );
        None
    }
}

#[cfg(test)]
mod tests {

    use crate::events::{
        EventName, NextEvent,
        data::Data,
        mqtt_subscribe::{MqttBodyMatch, MqttSubscribeEvent},
    };

    use super::*;

    #[test]
    fn test_handle_incoming() {
        let events = Events::new(
            [
                create_mqtt_event(
                    "test1".to_string(),
                    Some("test2".to_string()),
                    "topic1",
                    MqttBodyMatch::Body("content1".to_string()),
                ),
                create_mqtt_event(
                    "test2".to_string(),
                    Some("expected".to_string()),
                    "topic2",
                    MqttBodyMatch::Body("content2".to_string()),
                ),
                create_mqtt_event(
                    "test3".to_string(),
                    Some("test2".to_string()),
                    "topic3",
                    MqttBodyMatch::BodyContains("content3".to_string()),
                ),
                create_mqtt_event(
                    "test4".to_string(),
                    Some("test2".to_string()),
                    "topic1",
                    MqttBodyMatch::BodyContains("content4".to_string()),
                ),
            ]
            .into_iter()
            .collect(),
        );
        let event = handle_incoming(&events, "topic1", b"content1");
        assert_eq!(event.unwrap().next_event.as_deref().unwrap(), "expected");
        let event = handle_incoming(&events, "topic2", b"content2");
        // no referencing event
        assert!(event.is_none());
        let event = handle_incoming(&events, "topic3", b"content3");
        assert_eq!(event.unwrap().next_event.as_deref().unwrap(), "expected");

        let event = handle_incoming(&events, "topic1", b"content4");
        assert_eq!(event.unwrap().next_event.as_deref().unwrap(), "expected");
    }

    #[test]
    fn test_handle_incoming_delivers_args() {
        let mut source = create_mqtt_event(
            "source".to_string(),
            Some("target".to_string()),
            "a/b/+",
            MqttBodyMatch::BodyContains("".to_string()),
        );
        source.args = [("room".to_string(), serde_json::json!("segments.2"))]
            .into_iter()
            .collect();
        source.data = Data::Json(serde_json::json!({"room": "segments.2", "power": "data"}));
        let target = create_mqtt_event(
            "target".to_string(),
            None,
            "unused",
            MqttBodyMatch::Body("x".to_string()),
        );
        let events = Events::new([source, target].into_iter().collect());

        let event = handle_incoming(&events, "a/b/living", b"on").unwrap();

        assert_eq!(event.incoming_args, serde_json::json!({"room": "living"}));
        assert_eq!(
            event.data,
            serde_json::json!({"room": "living", "power": "on"})
        );
    }

    fn create_mqtt_event(
        name: String,
        event: Option<EventName>,
        topic: &str,
        body: MqttBodyMatch,
    ) -> ReferencingEvent {
        ReferencingEvent {
            name,
            event_type: EventType::MqttSubscribe(MqttSubscribeEvent {
                topic: topic.to_string(),
                body: body.into(),
                pool_id: Default::default(),
                fuzzy_threshold: 0f32,
            }),
            next_event: event.map(NextEvent::Name),
            ..Default::default()
        }
    }
}
