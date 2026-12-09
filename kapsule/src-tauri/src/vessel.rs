use bollard::container::{
    Config, CreateContainerOptions, InspectContainerOptions, ListContainersOptions, LogsOptions,
    MemoryStatsStats, RemoveContainerOptions, Stats,
};
use bollard::image::{CreateImageOptions, ListImagesOptions};
use bollard::models::{HostConfig, PortBinding};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{ipc::Channel, State};
use ts_rs::TS;

use crate::error::{ErrorKind, KapsuleError, Result};
use crate::AppState;

// ---------------------------------------------------------------------------
// Payload types
// ---------------------------------------------------------------------------

#[derive(Deserialize, Debug, TS)]
#[ts(export)]
pub struct PortMapping {
    pub host: u16,
    pub container: u16,
    /// Bind on all interfaces instead of loopback only.
    #[serde(default)]
    pub expose_lan: bool,
}

#[derive(Deserialize, Debug, TS)]
#[ts(export)]
pub struct MountMapping {
    pub host_path: String,
    pub container_path: String,
    pub read_only: bool,
}

#[derive(Deserialize, Debug, TS)]
#[ts(export)]
pub struct EnvVar {
    pub key: String,
    pub value: String,
}

#[derive(Deserialize, Debug, TS)]
#[ts(export)]
pub struct CreateVesselPayload {
    pub name: String,
    pub image: String,
    pub isolated_home: bool,
    pub volatile: bool,
    pub disable_network: bool,
    pub env_vars: Vec<EnvVar>,
    pub ports: Vec<PortMapping>,
    pub mounts: Vec<MountMapping>,
}

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, TS)]
#[ts(export)]
pub struct VesselStats {
    pub cpu_percent: f64,
    pub mem_used_mb: f64,
    pub mem_limit_mb: f64,
}

#[derive(Serialize, Clone, PartialEq, TS)]
#[ts(export)]
pub struct PublishedPort {
    pub host_port: u16,
    pub container_port: u16,
    /// Bound on all interfaces (reachable from the LAN), not just loopback.
    pub exposed_lan: bool,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum VesselStatus {
    Running,
    Paused,
    Restarting,
    Stopped,
    /// "dead", "removing", or a state Kapsule doesn't know.
    Error,
}

impl VesselStatus {
    fn from_engine(state: Option<&str>) -> Self {
        match state {
            Some("running") => Self::Running,
            Some("paused") => Self::Paused,
            Some("restarting") => Self::Restarting,
            Some("exited") | Some("created") => Self::Stopped,
            _ => Self::Error,
        }
    }
}

#[derive(Serialize, Clone, TS)]
#[ts(export)]
pub struct VesselInfo {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: VesselStatus,
    pub cpu_percent: f64,
    pub mem_used_mb: f64,
    pub mem_limit_mb: f64,
    pub ports: Vec<PublishedPort>,
}

// ---------------------------------------------------------------------------
// Isolated home helpers
// ---------------------------------------------------------------------------

/// Where the isolated home is mounted inside the container.
const VESSEL_HOME: &str = "/home/kapsule";

/// Root directory holding one `<name>/home` directory per vessel.
fn vessels_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("kapsule").join("vessels"))
}

/// Whether the engine runs rootless. Both Docker and Podman report this as a
/// `name=rootless` security option; assume rootful if the query fails, since
/// that only skips keep-id rather than breaking container creation.
async fn is_rootless(docker: &bollard::Docker) -> bool {
    docker
        .info()
        .await
        .ok()
        .and_then(|info| info.security_options)
        .is_some_and(|opts| opts.iter().any(|o| o.contains("name=rootless")))
}

/// Append `:latest` when a reference has neither a tag nor a digest.
/// The tag is after the last `/`, so a registry port (`host:5000/img`) isn't mistaken for one.
fn with_default_tag(image: &str) -> String {
    let last = image.rsplit('/').next().unwrap_or(image);
    if last.contains(':') || image.contains('@') {
        image.to_string()
    } else {
        format!("{}:latest", image)
    }
}

/// Same rule the engines apply to container names (`[a-zA-Z0-9][a-zA-Z0-9_.-]*`).
/// This also rules out `/`, `.` and `..`, so the name is safe as a path component.
fn validate_vessel_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if valid {
        Ok(())
    } else {
        Err(KapsuleError::invalid(
            "Vessel name must start with a letter or digit and contain only letters, digits, '_', '.' or '-'",
        ))
    }
}

/// Find the Kapsule-managed vessel directory (`<vessels_root>/<name>`) behind a
/// container's isolated home bind. Anything outside the vessels root — e.g. a
/// user folder mounted at the same path — is never returned.
fn isolated_vessel_dir(binds: &[String]) -> Option<PathBuf> {
    isolated_vessel_dir_in(&vessels_root()?, binds)
}

fn isolated_vessel_dir_in(vessels_root: &Path, binds: &[String]) -> Option<PathBuf> {
    let root = vessels_root.canonicalize().ok()?;
    binds.iter().find_map(|bind| {
        let mut parts = bind.split(':');
        let home_dir = PathBuf::from(parts.next()?);
        if parts.next()? != VESSEL_HOME || home_dir.file_name()? != "home" {
            return None;
        }
        let vessel_dir = home_dir.parent()?.canonicalize().ok()?;
        (vessel_dir.parent()? == root).then_some(vessel_dir)
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn create_vessel(state: State<'_, AppState>, payload: CreateVesselPayload) -> Result<()> {
    // Validated before it is used as a path component for the isolated home
    validate_vessel_name(&payload.name)?;

    if payload.image.is_empty() {
        return Err(KapsuleError::invalid("Image cannot be empty"));
    }

    let docker = state.get_client().await?;

    let engine = (*state.active_engine.lock().await)
        .ok_or_else(|| KapsuleError::new(ErrorKind::NoEngine, "No container engine is selected"))?;

    let mut binds = vec![];
    for mount in payload.mounts {
        // A relative host path would silently become a named volume
        if !mount.host_path.starts_with('/') || !mount.container_path.starts_with('/') {
            return Err(KapsuleError::invalid(format!(
                "Mount paths must be absolute: '{}' -> '{}'",
                mount.host_path, mount.container_path
            )));
        }
        let mut bind = format!("{}:{}", mount.host_path, mount.container_path);
        if mount.read_only {
            bind.push_str(":ro");
        }
        if engine == crate::engine::Engine::Podman {
            bind.push_str(if mount.read_only { ",Z" } else { ":Z" });
        }
        binds.push(bind);
    }

    let mut port_bindings: HashMap<String, Option<Vec<PortBinding>>> = HashMap::new();
    for port in payload.ports {
        if port.host == 0 || port.container == 0 {
            return Err(KapsuleError::invalid("Ports must be between 1 and 65535"));
        }
        // Loopback by default so mapped services aren't reachable from the LAN
        let host_ip = if port.expose_lan {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        };
        // Append rather than overwrite so one container port can map to several host ports
        port_bindings
            .entry(format!("{}/tcp", port.container))
            .or_insert_with(|| Some(vec![]))
            .get_or_insert_with(Vec::new)
            .push(PortBinding {
                host_ip: Some(host_ip.to_string()),
                host_port: Some(port.host.to_string()),
            });
    }

    // An untagged reference would make the engine pull *every* tag, and would
    // never match the `repo:tag` entries we compare against below
    let image = with_default_tag(&payload.image);

    // Only pull if image doesn't exist locally
    let images = docker
        .list_images(Some(ListImagesOptions::<String> {
            all: false,
            ..Default::default()
        }))
        .await?;

    // Podman lists Docker Hub images fully qualified (docker.io/library/ubuntu:latest)
    let candidates = [
        image.clone(),
        format!("docker.io/{}", image),
        format!("docker.io/library/{}", image),
    ];
    let image_exists = images
        .iter()
        .any(|img| img.repo_tags.iter().any(|t| candidates.contains(t)));

    if !image_exists {
        let mut pull_stream = docker.create_image(
            Some(CreateImageOptions {
                from_image: image.clone(),
                ..Default::default()
            }),
            None,
            None,
        );
        while let Some(result) = pull_stream.next().await {
            if let Err(e) = result {
                return Err(KapsuleError::from(e).context("Failed to pull image"));
            }
        }
    }

    // Create and start container
    let mut env = vec![];
    for var in payload.env_vars {
        if !var.key.is_empty() {
            env.push(format!("{}={}", var.key, var.value));
        }
    }

    // Directory generation for isolated home. Done after the pull so a failed
    // pull doesn't leave an empty vessel directory behind.
    let mut created_vessel_dir = None;
    if payload.isolated_home {
        let vessel_dir = vessels_root()
            .ok_or_else(|| {
                KapsuleError::new(
                    ErrorKind::Io,
                    "Could not determine the local data directory for isolated homes",
                )
            })?
            .join(&payload.name);
        let home_dir = vessel_dir.join("home");

        if !vessel_dir.exists() {
            created_vessel_dir = Some(vessel_dir.clone());
        }
        std::fs::create_dir_all(&home_dir)
            .map_err(|e| KapsuleError::from(e).context("Failed to create isolated home"))?;

        let mut bind = format!("{}:{}", home_dir.display(), VESSEL_HOME);
        if engine == crate::engine::Engine::Podman {
            bind.push_str(":Z"); // SELinux relabeling
        }
        binds.push(bind);

        // Without this the image's default $HOME (usually /root) is used and the mount is ignored
        if !env.iter().any(|e| e.starts_with("HOME=")) {
            env.push(format!("HOME={}", VESSEL_HOME));
        }
    }

    let network_mode = if payload.disable_network {
        Some("none".to_string())
    } else {
        None
    };

    // keep-id maps the host user into the container, but rootful Podman rejects it
    let userns_mode = if engine == crate::engine::Engine::Podman && is_rootless(&docker).await {
        Some("keep-id".to_string())
    } else {
        None
    };

    let host_config = HostConfig {
        binds: Some(binds),
        port_bindings: Some(port_bindings),
        auto_remove: Some(payload.volatile),
        network_mode,
        userns_mode,
        ..Default::default()
    };

    let config = Config {
        image: Some(image),
        host_config: Some(host_config),
        env: Some(env),
        tty: Some(true),
        open_stdin: Some(true),
        ..Default::default()
    };

    let options = CreateContainerOptions {
        name: payload.name,
        platform: None,
    };

    let container = match docker.create_container(Some(options), config).await {
        Ok(c) => c,
        Err(e) => {
            // e.g. name already taken — don't leave an orphaned home behind
            if let Some(dir) = created_vessel_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            return Err(KapsuleError::from(e).context("Create container failed"));
        }
    };
    if let Err(e) = docker.start_container::<String>(&container.id, None).await {
        // e.g. the host port is taken. Remove the half-made vessel so a retry
        // with the same name doesn't hit "name already in use".
        let _ = docker
            .remove_container(
                &container.id,
                Some(RemoveContainerOptions {
                    force: true,
                    ..Default::default()
                }),
            )
            .await;
        if let Some(dir) = created_vessel_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        return Err(KapsuleError::from(e).context("Start container failed"));
    }

    Ok(())
}

/// Directory holding isolated vessel homes, for display in Settings.
#[tauri::command]
pub fn get_vessels_root() -> Option<String> {
    vessels_root().map(|p| p.display().to_string())
}

#[tauri::command]
pub async fn list_vessels(state: State<'_, AppState>) -> Result<Vec<VesselInfo>> {
    // Propagate connection errors — an unreachable engine must not look like "no vessels"
    let docker = state.get_client().await?;

    let containers = docker
        .list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        }))
        .await?;

    let vessels: Vec<VesselInfo> = containers
        .iter()
        .map(|c| {
            let name = c
                .names
                .clone()
                .unwrap_or_default()
                .first()
                .cloned()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_string();
            let status = VesselStatus::from_engine(c.state.as_deref());
            // Engines list a binding once per address family (0.0.0.0 and ::), so dedupe
            let mut ports: Vec<PublishedPort> = Vec::new();
            for p in c.ports.iter().flatten() {
                let Some(host_port) = p.public_port else {
                    continue;
                };
                let ip = p.ip.as_deref().unwrap_or("");
                let port = PublishedPort {
                    host_port,
                    container_port: p.private_port,
                    exposed_lan: ip == "0.0.0.0" || ip == "::" || ip.is_empty(),
                };
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
            ports.sort_by_key(|p| p.host_port);

            VesselInfo {
                id: c.id.clone().unwrap_or_default(),
                name,
                image: c.image.clone().unwrap_or_default(),
                status,
                cpu_percent: 0.0,
                mem_used_mb: 0.0,
                mem_limit_mb: 0.0,
                ports,
            }
        })
        .collect();

    Ok(vessels)
}

/// Convert one engine stats sample into the figures shown on a vessel card.
pub fn vessel_stats(stats: &Stats) -> VesselStats {
    // Exclude reclaimable page cache, as `docker stats` does
    let inactive_file = match stats.memory_stats.stats {
        Some(MemoryStatsStats::V1(s)) => s.total_inactive_file,
        Some(MemoryStatsStats::V2(s)) => s.inactive_file,
        None => 0,
    };
    let mem_usage = stats
        .memory_stats
        .usage
        .unwrap_or(0)
        .saturating_sub(inactive_file) as f64;
    let mem_limit = stats.memory_stats.limit.unwrap_or(0) as f64;
    let mem_used_mb = (mem_usage / 1024.0 / 1024.0 * 10.0).round() / 10.0;
    let mem_limit_mb = (mem_limit / 1024.0 / 1024.0).round();

    let cpu_delta = stats.cpu_stats.cpu_usage.total_usage as f64
        - stats.precpu_stats.cpu_usage.total_usage as f64;
    let system_delta = stats.cpu_stats.system_cpu_usage.unwrap_or(0) as f64
        - stats.precpu_stats.system_cpu_usage.unwrap_or(0) as f64;
    // Share of the whole machine (0-100), not `docker stats`' per-core
    // figure that exceeds 100% on multi-core hosts. Keeps the card's arc,
    // its label, and the dashboard total consistent. The first sample of a
    // stream has no previous reading, so it reports 0 rather than an average
    // since the container started.
    let mut cpu_percent = 0.0;
    let has_previous = stats.precpu_stats.system_cpu_usage.is_some_and(|u| u > 0);
    if has_previous && system_delta > 0.0 && cpu_delta > 0.0 {
        cpu_percent = ((cpu_delta / system_delta) * 100.0 * 10.0).round() / 10.0;
    }
    VesselStats {
        cpu_percent,
        mem_used_mb,
        mem_limit_mb,
    }
}

#[tauri::command]
pub async fn start_vessel(state: State<'_, AppState>, id: String) -> Result<()> {
    let docker = state.get_client().await?;
    docker.start_container::<String>(&id, None).await?;
    Ok(())
}

#[tauri::command]
pub async fn resume_vessel(state: State<'_, AppState>, id: String) -> Result<()> {
    let docker = state.get_client().await?;
    docker.unpause_container(&id).await?;
    Ok(())
}

#[tauri::command]
pub async fn stop_vessel(state: State<'_, AppState>, id: String) -> Result<()> {
    let docker = state.get_client().await?;
    docker.stop_container(&id, None).await?;
    Ok(())
}

/// Force-removes the container and its isolated home directory.
/// Returns a warning if the container was removed but its home could not be.
#[tauri::command]
pub async fn delete_vessel(state: State<'_, AppState>, id: String) -> Result<Option<String>> {
    let docker = state.get_client().await?;

    // Look up the home before removal — the binds are gone once the container is
    let vessel_dir = docker
        .inspect_container(&id, None::<InspectContainerOptions>)
        .await
        .ok()
        .and_then(|info| info.host_config?.binds)
        .and_then(|binds| isolated_vessel_dir(&binds));

    docker
        .remove_container(
            &id,
            Some(RemoveContainerOptions {
                force: true,
                ..Default::default()
            }),
        )
        .await?;

    if let Some(dir) = vessel_dir {
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            // Typically root-owned files written by a rootful Docker container
            return Ok(Some(format!(
                "Vessel removed, but its home directory {} could not be deleted: {}",
                dir.display(),
                e
            )));
        }
    }
    Ok(None)
}

#[tauri::command]
pub async fn stream_vessel_logs(
    state: State<'_, AppState>,
    id: String,
    on_message: Channel<String>,
) -> Result<()> {
    let docker = state.get_client().await?;

    let handle = tauri::async_runtime::spawn(async move {
        let mut stream = docker.logs(
            &id,
            Some(LogsOptions::<String> {
                follow: true,
                stdout: true,
                stderr: true,
                tail: "100".to_string(),
                ..Default::default()
            }),
        );

        while let Some(log_result) = stream.next().await {
            match log_result {
                Ok(log_output) => {
                    let text = log_output.to_string();
                    if on_message.send(text).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        // Reached when the container isn't (or stops) running; aborts skip this
        let _ = on_message
            .send("\n\x1b[90m— end of logs: container is not running —\x1b[0m\n".to_string());
    });

    // The webview keeps the channel alive, so `send` rarely fails on its own —
    // abort any previous follower explicitly instead of leaking it.
    if let Some(prev) = state.log_stream.lock().await.replace(handle) {
        prev.abort();
    }

    Ok(())
}

#[tauri::command]
pub async fn stop_vessel_logs(state: State<'_, AppState>) -> Result<()> {
    if let Some(handle) = state.log_stream.lock().await.take() {
        handle.abort();
    }
    Ok(())
}

#[tauri::command]
pub async fn list_local_images(state: State<'_, AppState>) -> Result<Vec<String>> {
    let docker = state.get_client().await?;

    let images = docker
        .list_images(Some(ListImagesOptions::<String> {
            all: false,
            ..Default::default()
        }))
        .await?;

    let mut result = Vec::new();
    for img in images {
        for tag in img.repo_tags {
            if tag != "<none>:<none>" {
                result.push(tag);
            }
        }
    }
    result.sort();
    result.dedup();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tag_is_added_only_when_missing() {
        assert_eq!(with_default_tag("ubuntu"), "ubuntu:latest");
        assert_eq!(with_default_tag("ubuntu:24.04"), "ubuntu:24.04");
        assert_eq!(
            with_default_tag("ghcr.io/org/app"),
            "ghcr.io/org/app:latest"
        );
        // A registry port is not a tag
        assert_eq!(
            with_default_tag("localhost:5000/app"),
            "localhost:5000/app:latest"
        );
        assert_eq!(
            with_default_tag("localhost:5000/app:v1"),
            "localhost:5000/app:v1"
        );
        assert_eq!(with_default_tag("alpine@sha256:abc"), "alpine@sha256:abc");
    }

    #[test]
    fn vessel_names_follow_engine_rules() {
        for ok in ["web", "my-app_2", "a.b", "9lives"] {
            assert!(validate_vessel_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-dash", ".hidden", "..", "a/b", "has space", "ünï"] {
            let err = validate_vessel_name(bad).unwrap_err();
            assert_eq!(err.kind, ErrorKind::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn engine_states_map_to_vessel_status() {
        assert_eq!(
            VesselStatus::from_engine(Some("running")),
            VesselStatus::Running
        );
        assert_eq!(
            VesselStatus::from_engine(Some("created")),
            VesselStatus::Stopped
        );
        assert_eq!(
            VesselStatus::from_engine(Some("exited")),
            VesselStatus::Stopped
        );
        assert_eq!(VesselStatus::from_engine(Some("dead")), VesselStatus::Error);
        assert_eq!(VesselStatus::from_engine(None), VesselStatus::Error);
    }

    /// A unique, empty directory under the system temp dir.
    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kapsule-test-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn isolated_home_is_found_only_inside_the_vessels_root() {
        let root = scratch_dir("vessels");
        std::fs::create_dir_all(root.join("web/home")).unwrap();
        let outside = scratch_dir("outside");
        std::fs::create_dir_all(outside.join("web/home")).unwrap();

        let home = format!("{}:{}:Z", root.join("web/home").display(), VESSEL_HOME);
        let found = isolated_vessel_dir_in(&root, &[home]).unwrap();
        assert_eq!(found, root.join("web").canonicalize().unwrap());

        // Same shape, but a user folder outside the root: must never be deleted
        let user_folder = format!("{}:{}", outside.join("web/home").display(), VESSEL_HOME);
        assert_eq!(isolated_vessel_dir_in(&root, &[user_folder]), None);

        // Mounted somewhere other than the isolated home path
        let elsewhere = format!("{}:/data", root.join("web/home").display());
        assert_eq!(isolated_vessel_dir_in(&root, &[elsewhere]), None);

        // `..` can't climb out of the root
        let sneaky = format!(
            "{}/web/../../outside-x/home:{}",
            root.display(),
            VESSEL_HOME
        );
        assert_eq!(isolated_vessel_dir_in(&root, &[sneaky]), None);

        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    fn stats_sample(cpu: (u64, u64), precpu: (u64, Option<u64>), mem: (u64, u64)) -> Stats {
        let cpu_stats = |total: u64, system: Option<u64>| {
            serde_json::json!({
                "cpu_usage": { "total_usage": total, "usage_in_usermode": 0, "usage_in_kernelmode": 0 },
                "system_cpu_usage": system,
                "online_cpus": 4,
                "throttling_data": { "periods": 0, "throttled_periods": 0, "throttled_time": 0 }
            })
        };
        serde_json::from_value(serde_json::json!({
            "read": "", "preread": "", "num_procs": 0, "name": "/web", "id": "1a2b",
            "pids_stats": {}, "blkio_stats": {}, "storage_stats": {},
            "memory_stats": { "usage": mem.0, "limit": mem.1 },
            "cpu_stats": cpu_stats(cpu.0, Some(cpu.1)),
            "precpu_stats": cpu_stats(precpu.0, precpu.1),
        }))
        .expect("stats fixture should deserialise")
    }

    #[test]
    fn cpu_is_a_share_of_the_whole_machine() {
        // 50 of 1000 ticks elapsed across all cores were this container's
        let s = vessel_stats(&stats_sample((150, 2000), (100, Some(1000)), (0, 0)));
        assert_eq!(s.cpu_percent, 5.0);
    }

    #[test]
    fn first_sample_of_a_stream_reports_zero_cpu() {
        // No previous reading: the delta would be the average since start
        let s = vessel_stats(&stats_sample((150, 2000), (0, None), (0, 0)));
        assert_eq!(s.cpu_percent, 0.0);
    }

    #[test]
    fn memory_is_reported_in_mebibytes() {
        let s = vessel_stats(&stats_sample(
            (0, 0),
            (0, None),
            (256 * 1024 * 1024, 2048 * 1024 * 1024),
        ));
        assert_eq!(s.mem_used_mb, 256.0);
        assert_eq!(s.mem_limit_mb, 2048.0);
    }
}
