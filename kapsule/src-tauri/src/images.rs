/// images.rs — Managing images already on this machine
///
/// Listing (with which vessels use each image), removal, pruning and disk
/// usage. Searching and pulling from registries lives in library.rs.

use std::collections::{HashMap, HashSet};

use bollard::container::ListContainersOptions;
use bollard::errors::Error as BollardError;
use bollard::image::{ListImagesOptions, PruneImagesOptions, RemoveImageOptions};
use bollard::Docker;
use serde::Serialize;
use tauri::State;

use crate::AppState;

#[derive(Serialize)]
pub struct LocalImage {
    /// Full image ID (`sha256:…`).
    pub id: String,
    /// `repo:tag` references. Empty for a dangling image.
    pub tags: Vec<String>,
    /// Bytes on disk, including layers shared with other images.
    pub size: i64,
    /// Unix seconds.
    pub created: i64,
    /// Names of containers (running or not) created from this image.
    pub used_by: Vec<String>,
}

#[derive(Serialize)]
pub struct PruneReport {
    pub images_removed: usize,
    pub space_reclaimed: i64,
}

/// Engines disagree on whether IDs carry the `sha256:` prefix.
fn bare_id(id: &str) -> &str {
    id.strip_prefix("sha256:").unwrap_or(id)
}

async fn image_ids(docker: &Docker) -> Result<HashSet<String>, String> {
    let images = docker
        .list_images(Some(ListImagesOptions::<String>::default()))
        .await
        .map_err(|e| e.to_string())?;
    Ok(images.into_iter().map(|i| bare_id(&i.id).to_string()).collect())
}

#[tauri::command]
pub async fn list_images(state: State<'_, AppState>) -> Result<Vec<LocalImage>, String> {
    let docker = state.get_client().await?;
    let (images, containers) = tokio::try_join!(
        docker.list_images(Some(ListImagesOptions::<String>::default())),
        docker.list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        })),
    )
    .map_err(|e| e.to_string())?;

    let mut users: HashMap<String, Vec<String>> = HashMap::new();
    for c in containers {
        let Some(image_id) = c.image_id else { continue };
        let name = c
            .names
            .and_then(|n| n.into_iter().next())
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_string();
        users.entry(bare_id(&image_id).to_string()).or_default().push(name);
    }

    let mut result: Vec<LocalImage> = images
        .into_iter()
        .map(|i| {
            let mut used_by = users.remove(bare_id(&i.id)).unwrap_or_default();
            used_by.sort();
            LocalImage {
                tags: i.repo_tags.into_iter().filter(|t| t != "<none>:<none>").collect(),
                used_by,
                id: i.id,
                size: i.size,
                created: i.created,
            }
        })
        .collect();
    result.sort_by(|a, b| b.created.cmp(&a.created));
    Ok(result)
}

/// Explain the usual removal failures in the UI's terms.
fn removal_error(e: BollardError) -> String {
    match e {
        BollardError::DockerResponseServerError { status_code: 409, message }
            if message.contains("container") =>
        {
            "A vessel still uses this image. Delete the vessel first.".into()
        }
        BollardError::DockerResponseServerError { status_code: 409, message }
            if message.contains("child") =>
        {
            "Other images are built on top of this one. Remove them first.".into()
        }
        BollardError::DockerResponseServerError { status_code: 404, .. } => {
            "The image no longer exists".into()
        }
        BollardError::DockerResponseServerError { message, .. } => message,
        e => e.to_string(),
    }
}

/// Remove an image with all of its tags. Never forced: an image a vessel
/// still uses is refused rather than pulled out from under it.
#[tauri::command]
pub async fn remove_image(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let docker = state.get_client().await?;
    let tags: Vec<String> = docker
        .inspect_image(&id)
        .await
        .map_err(removal_error)?
        .repo_tags
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t != "<none>:<none>")
        .collect();

    // Removing by ID fails while several tags point at the image, so untag
    // each one; the engine deletes the image along with its last tag.
    let targets = if tags.is_empty() { vec![id] } else { tags };
    for target in targets {
        docker
            .remove_image(&target, Some(RemoveImageOptions { force: false, noprune: false }), None)
            .await
            .map_err(removal_error)?;
    }
    Ok(())
}

/// Remove unused images: only dangling (untagged) ones, or with `all`,
/// every image no container uses.
#[tauri::command]
pub async fn prune_images(state: State<'_, AppState>, all: bool) -> Result<PruneReport, String> {
    let docker = state.get_client().await?;
    let before = image_ids(&docker).await?;

    let mut filters = HashMap::new();
    filters.insert("dangling", vec![if all { "false" } else { "true" }]);
    let response = docker
        .prune_images(Some(PruneImagesOptions { filters }))
        .await
        .map_err(|e| e.to_string())?;

    // The response lists every deleted layer as well, so count images by
    // comparing listings instead
    let after = image_ids(&docker).await?;
    Ok(PruneReport {
        images_removed: before.difference(&after).count(),
        space_reclaimed: response.space_reclaimed.unwrap_or(0),
    })
}

/// Total disk space used by images, counting shared layers once (unlike
/// summing each image's size). `None` if the engine doesn't report it.
#[tauri::command]
pub async fn images_disk_usage(state: State<'_, AppState>) -> Result<Option<i64>, String> {
    let docker = state.get_client().await?;
    let usage = docker.df().await.map_err(|e| e.to_string())?;
    Ok(usage.layers_size.filter(|&s| s > 0))
}
