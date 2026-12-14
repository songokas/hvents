use clap::{Parser, ValueHint};
use env_logger::Env;
use hvents::config::{QueueState, now};
use hvents::database::{self, KeyValueStore};
#[cfg(feature = "tiny_http")]
use hvents::events::api_listen::HttpQueue;
#[allow(unused_imports)]
#[cfg(feature = "notify")]
use hvents::executors::file::file_changed_executor;
#[cfg(feature = "tiny_http")]
use hvents::executors::http::http_executor;
#[cfg(feature = "rumqttc")]
use hvents::executors::mqtt::mqtt_executor;
use hvents::executors::queue::{STATE_KEY, event_executor};
use hvents::executors::time::{is_restored, restore_time_events, timed_executor};
use hvents::load::{Disk, Loaded, load};
#[cfg(feature = "reqwest")]
use hvents::pools::api::ClientPool;
#[cfg(feature = "tiny_http")]
use hvents::pools::http::HttpQueuePool;
#[cfg(feature = "rumqttc")]
use hvents::pools::mqtt::MqttPool;
#[cfg(feature = "handlebars")]
use hvents::renderer::load_handlebars;
use log::{debug, error, info, warn};
use metrics::gauge;
#[cfg(feature = "notify")]
use notify::{RecommendedWatcher, Watcher};
use std::path::PathBuf;
use std::{sync::mpsc, thread};

#[cfg(all(unix, feature = "evdev"))]
use hvents::executors::evdev::evdev_executor;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct CliArguments {
    #[arg(required = true, help = "Path to a configuration file", value_hint = ValueHint::FilePath)]
    config: PathBuf,
    #[arg(short, long, default_value = "info")]
    verbosity: String,
    #[cfg(feature = "setup")]
    #[arg(long, help = "Edit the configuration in a browser, no events are run")]
    setup: bool,
    #[cfg(feature = "setup")]
    #[arg(
        long,
        requires = "setup",
        help = "Address of the setup mode editor [default: 127.0.0.1:8992]"
    )]
    listen: Option<String>,
    #[cfg(feature = "setup")]
    #[arg(
        long,
        requires = "setup",
        value_hint = ValueHint::FilePath,
        help = "Page of the setup mode editor [default: index.html]"
    )]
    page: Option<PathBuf>,
}

fn main() -> Result<(), anyhow::Error> {
    let args = CliArguments::parse();
    env_logger::try_init_from_env(Env::default().default_filter_or(args.verbosity))?;
    #[cfg(feature = "setup")]
    if args.setup {
        return hvents::setup::run(
            &args.config,
            args.listen.as_deref().unwrap_or("127.0.0.1:8992"),
            &args.page.unwrap_or_else(|| "index.html".into()),
        );
    }
    let Loaded { config, events } = load(&args.config, &Disk)?;
    #[cfg(all(feature = "metrics", feature = "handlebars"))]
    let recorder = if let Some(m) = config.metrics {
        otlp_metrics_exporter::install_recorder(m.service_name, m.service_version, m.instance_id)
            .into()
    } else {
        None
    };
    info!("Loaded {} events", events.len());
    gauge!("hvents.queue.loaded_events").set(events.len() as f64);

    #[cfg(feature = "handlebars")]
    #[allow(unused_mut)]
    let mut handlebars = load_handlebars();
    #[cfg(all(feature = "metrics", feature = "handlebars"))]
    if let Some(r) = recorder {
        hvents::renderer::add_metrics(&mut handlebars, r);
    }

    let (queue_tx, queue_rx) = mpsc::channel();
    let (timer_tx, timer_rx) = mpsc::channel();
    #[cfg(feature = "notify")]
    let (file_tx, file_rx) = mpsc::channel();
    let mut database = database::init(config.restore.as_deref());
    #[cfg(feature = "tiny_http")]
    let mut http_queue_pool = HttpQueuePool::default();
    #[cfg(feature = "rumqttc")]
    let mut mqtt_client_pool = MqttPool::default();
    #[cfg(feature = "reqwest")]
    let mut request_client_pool = ClientPool::default();

    #[cfg(feature = "notify")]
    let watcher = if events
        .iter()
        .any(|e| matches!(e.event_type, hvents::events::EventType::Watch(_)))
    {
        RecommendedWatcher::new(
            file_tx,
            notify::Config::default().with_poll_interval(core::time::Duration::from_millis(1000)),
        )?
        .into()
    } else {
        None
    };

    #[cfg(feature = "reqwest")]
    if config.api.is_empty() {
        request_client_pool.configure(
            "default".to_string(),
            &hvents::config::ClientConfiguration {
                default_headers: Default::default(),
            },
        )?;
    } else {
        for (pool_id, config) in &config.api {
            request_client_pool.configure(pool_id.clone(), config)?;
        }
    }

    thread::scope(|s| -> Result<(), anyhow::Error> {
        let mut handle_count = 0;
        #[cfg(feature = "rumqttc")]
        let mut mqtt_handles = Vec::new();
        #[cfg(feature = "rumqttc")]
        for (pool_id, mqtt_client) in config.mqtt {
            let connection = mqtt_client_pool.configure(pool_id, mqtt_client);
            let queue_tx = queue_tx.clone();
            let h = s.spawn(|| mqtt_executor(connection, &events, queue_tx));
            mqtt_handles.push(h);
            handle_count += 1;
        }

        #[cfg(all(unix, feature = "evdev"))]
        let mut device_handles = Vec::new();
        #[cfg(all(unix, feature = "evdev"))]
        for (_, device_path) in config.devices {
            let queue_tx = queue_tx.clone();
            let h = s.spawn(|| {
                let path = device_path;
                if let Err(e) = evdev_executor(&events, queue_tx, &path) {
                    error!(
                        "Reading input events from device={} failed: {e}",
                        path.to_string_lossy()
                    );
                }
            });
            device_handles.push(h);
            handle_count += 1;
        }

        #[cfg(feature = "notify")]
        let _files_changed_handle = if watcher.is_some() {
            handle_count += 1;
            s.spawn(|| file_changed_executor(&events, queue_tx.clone(), file_rx))
                .into()
        } else {
            None
        };
        #[cfg(feature = "tiny_http")]
        let mut http_handles = Vec::new();
        #[cfg(feature = "tiny_http")]
        for (pool_id, listen) in &config.http {
            let http_queue = HttpQueue::default();
            let pool_queue = http_queue.clone();
            http_queue_pool.configure(pool_id.clone(), pool_queue)?;
            let h = s.spawn(|| {
                http_executor(
                    http_queue,
                    listen,
                    &events,
                    queue_tx.clone(),
                    #[cfg(feature = "handlebars")]
                    &handlebars,
                )
            });
            http_handles.push(h);
            handle_count += 1;
        }

        handle_count += 1;

        match database.get::<QueueState>(STATE_KEY) {
            Some(saved_state) if !saved_state.is_empty() => {
                let mut state = config.initial_state;
                state.extend(saved_state);
                if let Err(e) = database.insert(STATE_KEY, &state) {
                    warn!("Unable to save state {e}");
                }
            }
            Some(_) => (),
            None => {
                if let Err(e) = database.insert(STATE_KEY, &config.initial_state) {
                    warn!("Unable to save state {e}");
                }
            }
        }
        let queue_db = database.clone();
        let _queue_handle = s.spawn(|| {
            event_executor(
                &events,
                queue_rx,
                queue_tx.clone(),
                timer_tx,
                queue_db,
                #[cfg(feature = "notify")]
                watcher,
                #[cfg(feature = "rumqttc")]
                mqtt_client_pool,
                #[cfg(feature = "reqwest")]
                request_client_pool,
                #[cfg(feature = "tiny_http")]
                http_queue_pool,
                #[cfg(feature = "handlebars")]
                &handlebars,
            )
        });

        let time_events = restore_time_events(&mut database, &events, now());
        for name in config.start_with.iter() {
            if is_restored(&time_events, name) {
                continue;
            }
            let event = events
                .get_event_by_name(name)
                .unwrap_or_else(|| panic!("Event {name} must exit"));
            info!("Start event {}", event.name);
            queue_tx.send(event)?;
        }
        let _timer_handle = s.spawn(|| {
            if let Err(e) =
                timed_executor(&events, time_events, timer_rx, queue_tx.clone(), database)
            {
                error!("Timer executor failed: {e:#}");
            }
        });
        handle_count += 1;
        debug!("Executor count {handle_count}");
        Ok(())
    })
}
