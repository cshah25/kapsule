//! images.rs — Managing images already on this machine
//!
//! Listing (with which vessels use each image), removal, pruning and disk
//! usage. Searching and pulling from registries lives in library.rs.

use std::collections::{HashMap, HashSet};

use bollard::container::ListContainersOptions;
use bollard::image::{ListImagesOptions, PruneImagesOptions, RemoveImageOptions};
use bollard::Docker;
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

use crate::error::{ErrorKind, KapsuleError, Result};
use crate::AppState;

#[derive(Serialize, TS)]
#[ts(export)]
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

#[derive(Serialize, TS)]
#[ts(export)]
pub struct PruneReport {
    pub images_removed: usize,
    pub space_reclaimed: i64,
}

/// Engines disagree on whether IDs carry the `sha256:` prefix.
fn bare_id(id: &str) -> &str {
    id.strip_prefix("sha256:").unwrap_or(id)
}

async fn image_ids(docker: &Docker) -> Result<HashSet<String>> {
    let images = docker
        .list_images(Some(ListImagesOptions::<String>::default()))
        .await?;
    Ok(images
        .into_iter()
        .map(|i| bare_id(&i.id).to_string())
        .collect())
}

#[tauri::command]
pub async fn list_images(state: State<'_, AppState>) -> Result<Vec<LocalImage>> {
    let docker = state.get_client().await?;
    let (images, containers) = tokio::try_join!(
        docker.list_images(Some(ListImagesOptions::<String>::default())),
        docker.list_containers(Some(ListContainersOptions::<String> {
            all: true,
            ..Default::default()
        })),
    )?;

    let mut users: HashMap<String, Vec<String>> = HashMap::new();
    for c in containers {
        let Some(image_id) = c.image_id else { continue };
        let name = c
            .names
            .and_then(|n| n.into_iter().next())
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_string();
        users
            .entry(bare_id(&image_id).to_string())
            .or_default()
            .push(name);
    }

    let mut result: Vec<LocalImage> = images
        .into_iter()
        .map(|i| {
            let mut used_by = users.remove(bare_id(&i.id)).unwrap_or_default();
            used_by.sort();
            LocalImage {
                tags: i
                    .repo_tags
                    .into_iter()
                    .filter(|t| t != "<none>:<none>")
                    .collect(),
                used_by,
                id: i.id,
                size: i.size,
                created: i.created,
            }
        })
        .collect();
    result.sort_by_key(|i| std::cmp::Reverse(i.created));
    Ok(result)
}

/// Explain the usual removal failures in the UI's terms.
fn removal_error(e: bollard::errors::Error) -> KapsuleError {
    let e = KapsuleError::from(e);
    let message = match e.kind {
        ErrorKind::InUse if e.message.contains("child") => {
            "Other images are built on top of this one. Remove them first."
        }
        ErrorKind::InUse => "A vessel still uses this image. Delete the vessel first.",
        ErrorKind::NotFound => "The image no longer exists",
        _ => return e,
    };
    KapsuleError::new(e.kind, message)
}

/// Remove an image with all of its tags. Never forced: an image a vessel
/// still uses is refused rather than pulled out from under it.
#[tauri::command]
pub async fn remove_image(state: State<'_, AppState>, id: String) -> Result<()> {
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
            .remove_image(
                &target,
                Some(RemoveImageOptions {
                    force: false,
                    noprune: false,
                }),
                None,
            )
            .await
            .map_err(removal_error)?;
    }
    Ok(())
}

/// Remove unused images: only dangling (untagged) ones, or with `all`,
/// every image no container uses.
#[tauri::command]
pub async fn prune_images(state: State<'_, AppState>, all: bool) -> Result<PruneReport> {
    let docker = state.get_client().await?;
    let before = image_ids(&docker).await?;

    let mut filters = HashMap::new();
    filters.insert("dangling", vec![if all { "false" } else { "true" }]);
    let response = docker
        .prune_images(Some(PruneImagesOptions { filters }))
        .await?;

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
pub async fn images_disk_usage(state: State<'_, AppState>) -> Result<Option<i64>> {
    let docker = state.get_client().await?;
    let usage = docker.df().await?;
    Ok(usage.layers_size.filter(|&s| s > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_compare_with_or_without_prefix() {
        assert_eq!(bare_id("sha256:6944791"), "6944791");
        assert_eq!(bare_id("6944791"), "6944791");
    }

    #[test]
    fn removal_errors_are_explained() {
        let e = removal_error(bollard::errors::Error::DockerResponseServerError {
            status_code: 409,
            message: "conflict: unable to delete alpine:latest (must be forced) - container a170 is using its referenced image 6944".into(),
        });
        assert_eq!(e.kind, ErrorKind::InUse);
        assert!(e.message.contains("Delete the vessel first"));

        let e = removal_error(bollard::errors::Error::DockerResponseServerError {
            status_code: 409,
            message: "conflict: unable to delete 1a2b (cannot be forced) - image has dependent child images".into(),
        });
        assert!(e.message.contains("built on top of this one"));
    }
}
