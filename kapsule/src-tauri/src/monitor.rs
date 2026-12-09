//! monitor.rs — Push container changes and live stats to the UI
//!
//! Instead of the dashboard polling `list_vessels` and one-shot stats every
//! few seconds, one background task follows the engine's event stream and
//! keeps a streaming stats subscription open for each running container.
//!
//! The UI receives:
//!  - `connected`: (re)subscribed. Anything may have changed meanwhile, so refetch.
//!  - `changed`: a container was created, started, stopped, removed, …
//!  - `images_changed`: an image was pulled, tagged, removed, …
//!  - `stats`: the latest sample per running container, batched once a second.
//!  - `disconnected`: the engine went away. The task keeps retrying with backoff.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bollard::container::{ListContainersOptions, StatsOptions};
use bollard::models::EventMessageTypeEnum;
use bollard::system::EventsOptions;
use bollard::Docker;
use futures_util::StreamExt;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tokio::task::{AbortHandle, JoinSet};

use crate::vessel::{vessel_stats, VesselStats};
use crate::AppState;

/// How often batched stats are sent to the UI.
const STATS_FLUSH: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Serialize, Clone, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum MonitorEvent {
    Connected,
    Disconnected {
        reason: String,
    },
    Changed {
        id: String,
        /// The engine's action, e.g. "start", "die", "destroy".
        action: String,
        name: Option<String>,
        /// Unix seconds, as reported by the engine.
        time: Option<i64>,
    },
    ImagesChanged {
        /// The engine's action, e.g. "pull", "tag", "delete".
        action: String,
    },
    Stats {
        stats: HashMap<String, VesselStats>,
    },
}

/// Start (or restart) monitoring the active engine. Replaces any previous
/// monitor, so the UI calls this again after switching engines.
#[tauri::command]
pub async fn watch_engine(
    app: AppHandle,
    state: State<'_, AppState>,
    on_event: Channel<MonitorEvent>,
) -> crate::error::Result<()> {
    let handle = tauri::async_runtime::spawn(supervise(app, on_event));
    if let Some(prev) = state.monitor.lock().await.replace(handle) {
        prev.abort();
    }
    Ok(())
}

/// Follow the engine for as long as the app runs, reconnecting with
/// exponential backoff whenever the connection drops.
async fn supervise(app: AppHandle, events: Channel<MonitorEvent>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let state = app.state::<AppState>();
        let reason = match state.get_client().await {
            Ok(docker) => {
                if events.send(MonitorEvent::Connected).is_err() {
                    return;
                }
                let started = Instant::now();
                let reason = follow(&docker, &events).await;
                // The connection was healthy for a while, so retry promptly
                if started.elapsed() > MAX_BACKOFF {
                    backoff = Duration::from_secs(1);
                }
                // The cached client may point at a dead daemon; re-probe next time
                *state.docker_client.lock().await = None;
                reason
            }
            Err(e) => e.message,
        };
        eprintln!("[kapsule] Monitor disconnected: {}", reason);
        if events.send(MonitorEvent::Disconnected { reason }).is_err() {
            return;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// Engine actions that don't change anything the dashboard shows. Our own
/// shells generate exec_* events, so these would otherwise cause refetches.
fn is_noise(action: &str) -> bool {
    const PREFIXES: [&str; 10] = [
        "exec_",
        "attach",
        "detach",
        "resize",
        "top",
        "archive-path",
        "extract-to-dir",
        "export",
        "copy",
        "health_status",
    ];
    PREFIXES.iter().any(|p| action.starts_with(p))
}

/// Follow events until the stream ends. Returns why it ended.
async fn follow(docker: &Docker, events: &Channel<MonitorEvent>) -> String {
    // The request is only sent when the stream is first polled, i.e. after
    // the listing below. Replaying from a moment before the listing makes
    // sure a container that starts in between still gets a stats stream;
    // a replayed event is harmless (watching twice is a no-op).
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(1).to_string())
        .ok();
    let mut filters = HashMap::new();
    filters.insert("type", vec!["container", "image"]);
    let mut stream = docker.events(Some(EventsOptions {
        since,
        filters,
        ..Default::default()
    }));

    let mut stats = StatsStreams::new(docker.clone(), events.clone());
    match docker
        .list_containers(Some(ListContainersOptions::<String> {
            all: false,
            ..Default::default()
        }))
        .await
    {
        Ok(running) => running
            .into_iter()
            .filter_map(|c| c.id)
            .for_each(|id| stats.watch(id)),
        Err(e) => return e.to_string(),
    }

    while let Some(item) = stream.next().await {
        let msg = match item {
            Ok(msg) => msg,
            Err(e) => return e.to_string(),
        };
        let (Some(action), Some(actor)) = (msg.action, msg.actor) else {
            continue;
        };

        if msg.typ == Some(EventMessageTypeEnum::IMAGE) {
            // Saving or pushing doesn't change what's on disk
            if matches!(action.as_str(), "save" | "push") {
                continue;
            }
            if events.send(MonitorEvent::ImagesChanged { action }).is_err() {
                return "The window closed".into();
            }
            continue;
        }

        let Some(id) = actor.id else { continue };
        if is_noise(&action) {
            continue;
        }

        match action.as_str() {
            "start" | "restart" | "unpause" => stats.watch(id.clone()),
            // Podman reports "died" and "remove" where Docker says "die" and
            // "destroy". Not "kill": a signal like HUP leaves it running.
            "die" | "died" | "destroy" | "remove" => stats.unwatch(&id),
            _ => {}
        }

        let name = actor.attributes.and_then(|mut a| a.remove("name"));
        let changed = MonitorEvent::Changed {
            id,
            action,
            name,
            time: msg.time,
        };
        if events.send(changed).is_err() {
            return "The window closed".into();
        }
    }
    "The engine closed the event stream".into()
}

/// One streaming stats subscription per running container, plus a ticker
/// that sends the latest samples as a single batch. Dropping this aborts
/// every task, so a reconnect or engine switch can't leak streams.
struct StatsStreams {
    docker: Docker,
    tasks: JoinSet<()>,
    streams: HashMap<String, AbortHandle>,
    latest: Arc<StdMutex<HashMap<String, VesselStats>>>,
}

impl StatsStreams {
    fn new(docker: Docker, events: Channel<MonitorEvent>) -> Self {
        let latest: Arc<StdMutex<HashMap<String, VesselStats>>> = Default::default();
        let mut tasks = JoinSet::new();
        {
            let latest = latest.clone();
            tasks.spawn(async move {
                let mut tick = tokio::time::interval(STATS_FLUSH);
                loop {
                    tick.tick().await;
                    let batch = std::mem::take(&mut *latest.lock().unwrap());
                    if !batch.is_empty()
                        && events.send(MonitorEvent::Stats { stats: batch }).is_err()
                    {
                        return;
                    }
                }
            });
        }
        Self {
            docker,
            tasks,
            streams: HashMap::new(),
            latest,
        }
    }

    fn watch(&mut self, id: String) {
        // Reap finished tasks so the set doesn't grow over a long session
        while self.tasks.try_join_next().is_some() {}
        if self.streams.get(&id).is_some_and(|h| !h.is_finished()) {
            return;
        }
        let docker = self.docker.clone();
        let latest = self.latest.clone();
        let key = id.clone();
        let handle = self.tasks.spawn(async move {
            let mut samples = docker.stats(
                &key,
                Some(StatsOptions {
                    stream: true,
                    one_shot: false,
                }),
            );
            while let Some(Ok(sample)) = samples.next().await {
                latest
                    .lock()
                    .unwrap()
                    .insert(key.clone(), vessel_stats(&sample));
            }
        });
        self.streams.insert(id, handle);
    }

    fn unwatch(&mut self, id: &str) {
        if let Some(handle) = self.streams.remove(id) {
            handle.abort();
        }
        self.latest.lock().unwrap().remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_own_shells_dont_trigger_refetches() {
        // Docker appends the command to exec actions
        assert!(is_noise("exec_create: /bin/sh -c bash"));
        assert!(is_noise("exec_start: /bin/sh"));
        assert!(is_noise("exec_die"));
        assert!(is_noise("health_status: healthy"));
        assert!(is_noise("resize"));
    }

    #[test]
    fn lifecycle_events_get_through() {
        for action in [
            "create", "start", "die", "died", "stop", "destroy", "remove", "pause", "rename",
            "kill",
        ] {
            assert!(!is_noise(action), "{action}");
        }
    }

    #[test]
    fn events_serialise_with_a_kind_tag() {
        let e = MonitorEvent::Changed {
            id: "1a2b".into(),
            action: "start".into(),
            name: Some("web".into()),
            time: Some(1),
        };
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["kind"], "changed");
        assert_eq!(json["action"], "start");
        let json = serde_json::to_value(MonitorEvent::Connected).unwrap();
        assert_eq!(json, serde_json::json!({ "kind": "connected" }));
    }
}
