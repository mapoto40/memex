//! Brains that change hands: what a server must accept before a brain is
//! created on it for the notes of this device, and the end of a hand-over
//! of Local mode started by a version of the app without spaces.
//!
//! Since spaces exist, a brain goes to another space by being copied
//! there (`transfer.rs`). Before that, connecting from Local mode handed
//! every local brain to the account in one go, renaming each folder into
//! the replica of a brain created for it. [`finish`] is the second half
//! of that hand-over: an install updated in the middle of it has a
//! journal in its settings, and the folders it names are brought to
//! their place at the next start. No step deletes a file.

use crate::host::{has_files, move_dir, stamp, Host, QUARANTINE};
use crate::remote::{Failure, Onboarding};
use crate::settings::Adoption;
use axum::http::StatusCode;
use memex_core::{Level, User};
use memex_sync::manager::{RemoteBrain, ReplicaHost};
use reqwest::Method;
use serde_json::json;

/// Prefix of the name a folder bears between its local name and the name
/// of the brain it becomes: two brains may be swapping names.
const IN_TRANSIT: &str = ".memex-adopt-";

fn refusal(code: &str, message: &str) -> Failure {
    Failure::new(StatusCode::CONFLICT, code, message)
}

/// Checks that the account `token` belongs to may create `brains` more
/// brains holding `bytes` in all: the right to create brains, then the
/// quotas. A refusal says why; nothing was changed.
pub(crate) async fn check_room(
    server: &Onboarding<'_>,
    token: &str,
    brains: usize,
    bytes: i64,
) -> Result<(), Failure> {
    let me = server.call(Method::GET, "/me", token, None).await?;
    if me["can_create_brain"].as_bool() != Some(true) {
        return Err(refusal(
            "error-adopt-not-allowed",
            "this account may not create brains on this server; nothing was changed",
        ));
    }
    let usage = server.call(Method::GET, "/me/usage", token, None).await?;
    let number = |key: &str| usage["usage"][key].as_i64().unwrap_or(0);
    let wanted = i64::try_from(brains).unwrap_or(i64::MAX);
    if number("max_brains") > 0 && number("brains").saturating_add(wanted) > number("max_brains") {
        return Err(refusal(
            "error-adopt-quota-brains",
            "this account may not own one more brain; nothing was changed",
        ));
    }
    if number("max_storage_bytes") > 0
        && number("storage_bytes").saturating_add(bytes) > number("max_storage_bytes")
    {
        return Err(refusal(
            "error-adopt-quota-storage",
            "the notes of this brain do not fit in the storage of this account; nothing was changed",
        ));
    }
    Ok(())
}

/// Creates an empty brain called `name`, owned by the account `token`
/// belongs to. Returns its id and its slug.
pub(crate) async fn create(
    server: &Onboarding<'_>,
    token: &str,
    name: &str,
) -> Result<(String, String), Failure> {
    let created = server.call(Method::POST, "/brains", token, Some(&json!({ "name": name }))).await;
    let described =
        created.and_then(|answer| match (answer["brain"]["id"].as_str(), answer["brain"]["slug"].as_str()) {
            (Some(id), Some(slug)) if usable(id) && usable(slug) => Ok((id.to_string(), slug.to_string())),
            _ => Err(Failure::internal("the server did not describe the brain it created")),
        });
    described.map_err(|e| match e.code.as_str() {
        "error-quota-brains" => refusal("error-adopt-quota-brains", &e.message),
        "error-brain-creation-disabled" => refusal("error-adopt-not-allowed", &e.message),
        _ => e,
    })
}

/// A name the server gave that is safe as a folder or file name.
pub(crate) fn usable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Turns each local brain of `items` into the replica of its new brain,
/// for the account `user`. Runs on a blocking thread, with nothing else
/// touching the brain folders.
pub(crate) fn finish(host: &Host, user: &User, items: &[Adoption]) -> anyhow::Result<()> {
    let store = &host.svc.store;
    let dir = host.svc.brains_dir();
    // First every folder leaves its local name, so that no new name can
    // meet a brain that has not moved yet.
    for item in items {
        let Some(brain) = store.get_brain(&item.local_id)?.filter(|b| b.id == item.local_id) else {
            continue;
        };
        let lock = host.lock_of(&brain.id);
        let _guard = lock.blocking_lock();
        let (from, transit) = (dir.join(&brain.slug), dir.join(format!("{IN_TRANSIT}{}", item.remote_id)));
        if from.exists() && !transit.exists() {
            move_dir(&from, &transit)?;
        }
        // Only once its folder is safe under the other name: a brain that
        // is still listed has not moved.
        host.svc.detach_brain(&brain.id)?;
    }
    // The local identity and its rights go; the account takes its place.
    host.set_user(user, false)?;

    for item in items {
        let (transit, root) =
            (dir.join(format!("{IN_TRANSIT}{}", item.remote_id)), dir.join(&item.remote_slug));
        if transit.exists() {
            if root.exists() {
                // Something else bears that name: it steps aside, whole.
                if has_files(&root) {
                    let aside = dir.join(QUARANTINE);
                    std::fs::create_dir_all(&aside)?;
                    move_dir(&root, &aside.join(format!("{}-{}", item.remote_slug, stamp())))?;
                } else {
                    std::fs::remove_dir_all(&root)?;
                }
            }
            move_dir(&transit, &root)?;
        }
        let brain = RemoteBrain {
            id: item.remote_id.clone(),
            slug: item.remote_slug.clone(),
            name: item.name.clone(),
            level: Level::Owner,
        };
        // Shown at once, with its notes, even if the server stops
        // answering before the first sync.
        host.attach(&brain)?;
        host.svc.reconcile(&brain.id)?;
    }
    Ok(())
}
