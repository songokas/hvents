use std::sync::mpsc::Sender;

use anyhow::anyhow;
use indexmap::{IndexMap, IndexSet};
use log::{debug, error, warn};
use metrics::counter;
use serde::Serialize;
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::{
    config::Headers,
    events::{EventType, Events, ReferencingEvent, api_listen::HttpQueue, data::Data},
    request_reponse::{RequestContent, ResponseContent},
    resolve::ResolveContext,
};

pub fn http_executor(
    http_queue: HttpQueue,
    listen: &str,
    events: &Events,
    queue_tx: Sender<ReferencingEvent>,
    #[cfg(feature = "handlebars")] handlebars: &handlebars::Handlebars,
) -> anyhow::Result<()> {
    let server = Server::http(listen)
        .map_err(|e| anyhow!("Http server failed to listen to {listen} {e}"))?;

    for mut request in server.incoming_requests() {
        debug!(
            "Incoming request method={} url={} headers={:?}",
            request.method(),
            request.url(),
            request.headers()
        );

        counter!("hvents.http.server.incoming_requests", "method" => request.method().to_string())
            .increment(1);

        let response = match handle_incoming(
            events,
            &http_queue.lock().expect("http queue locked"),
            #[cfg(feature = "handlebars")]
            handlebars,
            &mut request,
        ) {
            Some(output) => {
                if let Some(e) = output.event {
                    queue_tx.send(e)?;
                }
                let mut response = Response::from_data(output.data);
                for (k, v) in output.headers {
                    match Header::from_bytes(k.as_bytes(), v.as_bytes()) {
                        Ok(h) => response.add_header(h),
                        Err(_) => warn!("Failed to add header {k} {v}"),
                    };
                }
                response
            }
            None => Response::from_string("Not Found").with_status_code(404),
        };

        match request.respond(response) {
            Ok(_) => debug!("Http response sent"),
            Err(e) => warn!("Http response failed {e}"),
        };
    }
    Ok(())
}

fn handle_incoming(
    events: &Events,
    http_events: &IndexSet<ReferencingEvent>,
    #[cfg(feature = "handlebars")] handlebars: &handlebars::Handlebars,
    request: &mut Request,
) -> Option<ResponseData> {
    let (ref_event, listen_event) =
        http_events
            .iter()
            .find_map(|ref_event| match &ref_event.event_type {
                EventType::ApiListen(e)
                    if e.matches(request.url(), request.method().as_str(), request.headers()) =>
                {
                    Some((ref_event, e))
                }
                _ => None,
            })?;

    debug!(
        "Http found event={} next event={} request_content={} response_content={}",
        ref_event.name,
        ref_event.next_event.as_deref().unwrap_or("none"),
        listen_event.request_content,
        listen_event.response_content
    );

    let request_content: Option<Data> = match (request.method(), &listen_event.request_content) {
        (Method::Post | Method::Put, RequestContent::Json) => {
            match serde_json::from_reader::<_, Value>(request.as_reader()) {
                Ok(v) => Data::Json(v).into(),
                Err(e) => {
                    error!("Failed to read request payload {e}");
                    return None;
                }
            }
        }
        (Method::Post | Method::Put, RequestContent::Text) => {
            let mut content = String::new();
            if let Err(e) = request.as_reader().read_to_string(&mut content) {
                error!("Failed to read request payload {e}");
                return None;
            }
            Data::String(content).into()
        }
        (Method::Post | Method::Put, RequestContent::Bytes) => {
            let mut content = Vec::default();
            if let Err(e) = request.as_reader().read_to_end(&mut content) {
                error!("Failed to read request payload {e}");
                return None;
            }
            Data::Bytes(content).into()
        }
        _ => None,
    };

    let mut headers = listen_event.response_headers.clone();
    let segments: Vec<&str> = request.url().split('/').filter(|s| !s.is_empty()).collect();

    let template_response = if let Some(t) = &listen_event.response_body {
        #[cfg(feature = "handlebars")]
        let template_data = TemplateData {
            request: match &request_content {
                Some(Data::Json(v)) => v.into(),
                _ => None,
            },
            url: request.url(),
            segments: segments.clone(),
            data: &ref_event.data,
        };
        let mut content = Vec::default();
        #[cfg(feature = "handlebars")]
        if let Err(e) = handlebars.render_template_to_write(t, &template_data, &mut content) {
            error!("Failed to render template {e} event={}", ref_event.name);
            return None;
        }
        #[cfg(not(feature = "handlebars"))]
        content.extend(t.as_bytes());
        content.into()
    } else {
        None
    };

    let response_content = match (&listen_event.response_content, template_response) {
        (ResponseContent::Json, None) => match serde_json::to_vec(&ref_event.data) {
            Ok(s) => {
                headers.insert("Content-Type".to_string(), "application/json".to_string());
                s
            }
            Err(e) => {
                error!("Failed to serialize json {e}");
                return None;
            }
        },
        (ResponseContent::Json, Some(t)) => {
            headers.insert("Content-Type".to_string(), "application/json".to_string());
            t
        }

        (ResponseContent::Text, None) => match &ref_event.data {
            Data::String(s) => s.as_bytes().to_vec(),
            _ => "OK".as_bytes().to_vec(),
        },
        (ResponseContent::Text, Some(t)) if !t.is_empty() => t,
        (ResponseContent::Text, Some(_)) => return None,
        (ResponseContent::Bytes, _) => match ref_event.data.to_bytes() {
            Ok(b) => b,
            Err(e) => {
                warn!("Unable to convert data to bytes {e}");
                "OK".as_bytes().to_vec()
            }
        },
    };

    if let Some(mut event) = events.get_next_event(ref_event) {
        if let Some(c) = request_content.clone() {
            event.merge(c);
        }
        let segments: Vec<String> = segments.iter().map(|s| s.to_string()).collect();
        let request_data = request_content.clone().unwrap_or(Data::Empty);
        let ctx = ResolveContext {
            data: &request_data,
            args: &ref_event.incoming_args,
            state: &IndexMap::new(),
            metadata: &ref_event.metadata,
            segments: &segments,
        };
        if let Err(e) = ref_event.deliver_to(&mut event, &ctx) {
            warn!("Unable to deliver event={} {e}", ref_event.name);
            return ResponseData {
                event: None,
                data: response_content,
                headers,
            }
            .into();
        }
        let mut metadata = ref_event.metadata.clone();
        let mut meta = json!({"url": request.url(), "segments": segments, "remote_address": request.remote_addr()});
        meta[ref_event.name.as_str()] = meta.clone();
        metadata.merge(meta.into());
        event.metadata.merge(metadata);

        ResponseData {
            event: event.into(),
            data: response_content,
            headers,
        }
        .into()
    } else {
        debug!("Received event {} without further handler", ref_event.name);
        ResponseData {
            event: None,
            data: response_content,
            headers,
        }
        .into()
    }
}

#[derive(Serialize)]
struct TemplateData<'a> {
    request: Option<&'a Value>,
    url: &'a str,
    segments: Vec<&'a str>,
    data: &'a Data,
}

#[derive(Debug)]
struct ResponseData {
    event: Option<ReferencingEvent>,
    data: Vec<u8>,
    headers: Headers,
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc::channel, thread::spawn, time::Duration};

    use handlebars::Handlebars;
    use serde_json::json;

    use crate::{
        events::{
            NextEvent,
            api_listen::{ApiListenEvent, HttpQueue},
            time::TimeEvent,
        },
        request_reponse::RequestMethod,
    };

    use super::*;

    #[test]
    fn test_executor() {
        let (queue_tx, queue_rx) = channel();

        let events = [
            create_time_event("test1", json!({ "test1": "text" })),
            create_time_event("test2", Default::default()),
            create_time_event("test3", json!({ "test3": "text" })),
            create_time_event("test4", json!({ "test4": "text" })),
        ];

        spawn(move || {
            let queue = HttpQueue::default();
            queue.lock().unwrap().insert(create_listen_event(
                "listen1",
                Some("test1".to_string()),
                json!({ "listen1": "text" }),
                "/clients/listen1",
                RequestMethod::Get,
                None,
            ));
            queue.lock().unwrap().insert(create_listen_event(
                "listen2",
                Some("test1".to_string()),
                json!({ "listen2": "currently" }),
                "/clients",
                RequestMethod::Post,
                r#"{{data.listen2}} {{request.time}}"#.to_string().into(),
            ));
            let events = Events::new(events.into_iter().collect());
            http_executor(
                queue,
                "127.0.0.1:13333",
                &events,
                queue_tx.clone(),
                &Handlebars::new(),
            )
            .unwrap();
        });

        let body = reqwest::blocking::get("http://127.0.0.1:13333/clients/listen1")
            .unwrap()
            .text()
            .unwrap();

        assert_eq!(body, r#"{"listen1":"text"}"#);

        let body = reqwest::blocking::Client::new()
            .post("http://127.0.0.1:13333/clients/listen1")
            .body(r#"{"time":"2024-01-01"}"#)
            .send()
            .unwrap()
            .text()
            .unwrap();

        assert_eq!(body, r#"currently 2024-01-01"#);

        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test1");
        assert_eq!(event.data, json!({ "test1": "text", "listen1": "text" }));
        let event = queue_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        assert_eq!(event.name, "test1");
        assert_eq!(
            event.data,
            json!({ "test1": "text", "listen2": "currently", "time":"2024-01-01" })
        );
    }

    fn create_time_event(name: &str, data: Value) -> ReferencingEvent {
        ReferencingEvent {
            event_type: EventType::Time(TimeEvent {
                execute_time: "now".parse().unwrap(),
                event_id: None,
            }),
            data: Data::Json(data),
            merge_data: crate::events::MergePolicy::Yes,
            name: name.to_string(),
            ..Default::default()
        }
    }

    fn create_listen_event(
        name: &str,
        next_event: Option<String>,
        data: Value,
        uri: &str,
        request_method: RequestMethod,
        template: Option<String>,
    ) -> ReferencingEvent {
        ReferencingEvent {
            event_type: EventType::ApiListen(ApiListenEvent {
                path: uri.to_string(),
                response_headers: Default::default(),
                response_body: template,
                method: request_method,
                request_content: RequestContent::Json,
                request_headers: Default::default(),
                response_content: ResponseContent::Json,
                action: Default::default(),
                pool_id: Default::default(),
            }),
            next_event: next_event.map(NextEvent::Name),
            data: Data::Json(data),
            merge_data: crate::events::MergePolicy::Yes,
            name: name.to_string(),
            ..Default::default()
        }
    }
}
