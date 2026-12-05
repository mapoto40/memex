//! Handing the brains of Local mode to an account on a server.
//!
//! The brains of Local mode exist nowhere else, so connecting must never
//! set them aside. Instead each one becomes the replica of a new brain the
//! account owns:
//!
//! 1. [`prepare`] checks that the account may hold them (the right to
//!    create brains, the quotas), then creates one empty brain per local
//!    brain on the server. A refusal deletes what was just created: the
//!    server and the device are as before.
//! 2. The list is written to the settings together with the connection.
//! 3. [`finish`] renames each folder after the brain created for it and
//!    registers it as that brain's replica. The sync engine then uploads
//!    the files like any local change.
//!
//! Stopping anywhere after step 2 is harmless: [`finish`] runs again at
//! the next start and only does what is left. No step deletes a file.

use crate::host::{has_files, move_dir, stamp, Host, QUARANTINE};
use crate::remote::{Failure, Onboarding};
use crate::settings::Adoption;
use crate::Core;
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

/// Creates on the server one brain per local brain, owned by the account
/// `token` belongs to. All or nothing.
pub(crate) async fn prepare(
    core: &Core,
    server: &Onboarding<'_>,
    token: &str,
) -> Result<Vec<Adoption>, Failure> {
    let svc = core.svc.clone();
    let (brains, bytes) = tokio::task::spawn_blocking(move || -> memex_core::Result<_> {
        let brains = svc.store.list_brains()?;
        let mut bytes = 0i64;
        for brain in &brains {
            bytes += svc.store.list_files(&brain.id)?.iter().map(|f| f.size).sum::<i64>();
        }
        Ok((brains, bytes))
    })
    .await
    .map_err(Failure::internal)??;
    if brains.is_empty() {
        return Ok(Vec::new());
    }

    let me = server.call(Method::GET, "/me", token, None).await?;
    if me["can_create_brain"].as_bool() != Some(true) {
        return Err(refusal(
            "error-adopt-not-allowed",
            "this account may not create brains on this server, so the brains of this device cannot be \
             moved to it; nothing was changed",
        ));
    }
    let usage = server.call(Method::GET, "/me/usage", token, None).await?;
    let number = |key: &str| usage["usage"][key].as_i64().unwrap_or(0);
    let wanted = i64::try_from(brains.len()).unwrap_or(i64::MAX);
    if number("max_brains") > 0 && number("brains").saturating_add(wanted) > number("max_brains") {
        return Err(refusal(
            "error-adopt-quota-brains",
            "this account may not own as many brains as this device holds; nothing was changed",
        ));
    }
    if number("max_storage_bytes") > 0
        && number("storage_bytes").saturating_add(bytes) > number("max_storage_bytes")
    {
        return Err(refusal(
            "error-adopt-quota-storage",
            "the notes of this device do not fit in the storage of this account; nothing was changed",
        ));
    }

    let mut plan: Vec<Adoption> = Vec::new();
    for brain in &brains {
        let created = server.call(Method::POST, "/brains", token, Some(&json!({ "name": brain.name }))).await;
        let adopted = created.and_then(|answer| {
            match (answer["brain"]["id"].as_str(), answer["brain"]["slug"].as_str()) {
                (Some(id), Some(slug)) if usable(id) && usable(slug) => Ok(Adoption {
                    local_id: brain.id.clone(),
                    local_slug: brain.slug.clone(),
                    remote_id: id.to_string(),
                    remote_slug: slug.to_string(),
                    name: brain.name.clone(),
                }),
                _ => Err(Failure::internal("the server did not describe the brain it created")),
            }
        });
        match adopted {
            Ok(item) => plan.push(item),
            Err(e) => {
                // The brains created so far are empty: take them back.
                for item in &plan {
                    let path = format!("/brains/{}", item.remote_id);
                    if let Err(e) = server.call(Method::DELETE, &path, token, None).await {
                        tracing::warn!("an empty brain was left on the server: {}", e.message);
                    }
                }
                return Err(match e.code.as_str() {
                    "error-quota-brains" => refusal("error-adopt-quota-brains", &e.message),
                    "error-brain-creation-disabled" => refusal("error-adopt-not-allowed", &e.message),
                    _ => e,
                });
            }
        }
    }
    Ok(plan)
}

/// A name the server gave that is safe as a folder or file name.
fn usable(name: &str) -> bool {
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
