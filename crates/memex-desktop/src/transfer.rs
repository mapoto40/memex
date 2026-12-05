//! Copying a brain from one space to another.
//!
//! A brain never changes server by having its replica pointed elsewhere:
//! a new brain is created in the target space and the files are copied
//! into its folder, where the target space treats them like any local
//! addition.
//!
//! 1. [`Core::start_transfer`] checks both sides, with nothing changed on
//!    a refusal: the source must be whole on this device (a brain of the
//!    Local space, or a brain the account owns, in step with its server
//!    and not encrypted there); a target server must let the account
//!    create a brain and have room for it. Then it creates the empty
//!    brain in the target and writes the transfer to the settings.
//! 2. The files are copied, each under a temporary name first, never over
//!    a file that is already there, and compared with their source.
//! 3. For a target on a server, the transfer waits until the server
//!    lists every file with the content of the copy.
//! 4. Only then, and only if asked, the brain leaves the source space: a
//!    brain of the Local space goes to its quarantine folder, whole.
//!
//! Every step looks at what is already done, so a transfer cut short is
//! taken up again at the next start. The history of the brain is not
//! carried over; neither are empty folders, nor the files the app never
//! syncs.

use crate::host::Host;
use crate::remote::{Failure, Onboarding};
use crate::settings::{Stage, Transfer};
use crate::space::Space;
use crate::{adopt, conflict, Core, DesktopState, MoveState};
use axum::http::StatusCode;
use memex_auth::accounts;
use memex_core::{content_hash, Level, Via};
use memex_sync::ignore::{is_ignored, TEMP_PREFIX};
use memex_sync::manager::SyncStatus;
use memex_sync::manager::{RemoteBrain, ReplicaHost};
use memex_sync::protocol::Snapshot;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Body of `POST /api/v1/desktop/moves`.
#[derive(Debug, Deserialize)]
pub(crate) struct MoveRequest {
    /// Id or slug of the brain in the source space.
    brain: String,
    /// The source space; the current one when absent.
    from: Option<String>,
    /// The target space.
    to: String,
    /// `copy` (the default) keeps the brain in the source space; `move`
    /// takes it out once the copy is verified.
    #[serde(default)]
    mode: String,
}

/// Checks in a row that may find the server short of the copy, or the
/// brain in error, before the transfer gives up (about ten seconds).
const PATIENCE: u32 = 20;

pub(crate) fn describe(transfer: &Transfer) -> MoveState {
    MoveState {
        id: transfer.id.clone(),
        name: transfer.name.clone(),
        from_space: transfer.from_space.clone(),
        to_space: transfer.to_space.clone(),
        to_slug: transfer.to_slug.clone(),
        remove_source: transfer.remove_source,
        stage: transfer.stage,
        error: transfer.error.clone(),
    }
}

pub(crate) fn involves(transfer: &Transfer, space: &str) -> bool {
    transfer.from_space == space || transfer.to_space == space
}

pub(crate) fn is_running(transfer: &Transfer) -> bool {
    matches!(transfer.stage, Stage::Copying | Stage::Uploading)
}

/// `path → content hash` of what a brain folder holds, as the app sees
/// it: no temporary file, nothing that never syncs, no symbolic link.
fn tree_of(root: &Path) -> std::io::Result<BTreeMap<String, String>> {
    fn walk(dir: &Path, rel: &str, out: &mut BTreeMap<String, String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                // Folders the server refuses as a path hold nothing to copy.
                if !is_ignored(&format!("{path}/x")) {
                    walk(&entry.path(), &path, out)?;
                }
            } else if kind.is_file() && !is_ignored(&path) {
                out.insert(path, content_hash(&std::fs::read(entry.path())?));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    if root.is_dir() {
        walk(root, "", &mut out)?;
    }
    Ok(out)
}

/// Copies one file to a place where nothing is yet. A file already there
/// is left alone: `Ok(false)` unless it holds the same content.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<bool> {
    let bytes = std::fs::read(from)?;
    let same = |path: &Path| std::fs::read(path).map(|there| there == bytes);
    if to.exists() {
        return same(to);
    }
    let dir = to.parent().unwrap_or(to);
    std::fs::create_dir_all(dir)?;
    // Under a name the app ignores until the file is whole.
    let mut tmp = tempfile::Builder::new().prefix(TEMP_PREFIX).tempfile_in(dir)?;
    std::io::Write::write_all(&mut tmp, &bytes)?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(to) {
        Ok(_) => Ok(true),
        // Somebody put a file there meanwhile: theirs stays.
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => same(to),
        // A file system without the means to refuse an overwrite.
        Err(e) if !to.exists() => e.file.persist(to).map(|_| true).map_err(|e| e.error),
        Err(e) => Err(e.error),
    }
}

/// What one look at a transfer decided.
enum Step {
    /// Nothing to do for now (a pass is running, a server is away).
    Wait,
    /// The condition for giving up was met once more.
    Strike(String),
    Reached(Stage),
}

/// Step 2: the files of the source, in the folder of the brain made for
/// them. Runs on a blocking thread.
fn copy(from: &Host, to: &Host, to_local: bool, transfer: &Transfer) -> Result<(), String> {
    let internal = |e: &dyn std::fmt::Display| {
        tracing::error!("cannot copy the brain {}: {e}", transfer.name);
        "error-internal".to_string()
    };
    let source = from
        .svc
        .store
        .get_brain(&transfer.from_brain)
        .map_err(|e| internal(&e))?
        .filter(|b| b.id == transfer.from_brain)
        .ok_or("error-move-source-gone")?;
    let source_root = from.svc.brains_dir().join(&source.slug);
    if !to_local {
        // Shown at once, with its notes, even if the server stops
        // answering before the first sync.
        let brain = RemoteBrain {
            id: transfer.to_brain.clone(),
            slug: transfer.to_slug.clone(),
            name: transfer.name.clone(),
            level: Level::Owner,
        };
        to.attach(&brain).map_err(|e| internal(&e))?;
    }
    let target_root = to.svc.brains_dir().join(&transfer.to_slug);
    std::fs::create_dir_all(&target_root).map_err(|e| internal(&e))?;
    {
        // Nothing the app does changes the source while it is read.
        let lock = from.lock_of(&source.id);
        let _guard = lock.blocking_lock();
        for path in tree_of(&source_root).map_err(|e| internal(&e))?.keys() {
            match copy_file(&source_root.join(path), &target_root.join(path)) {
                Ok(true) => {}
                Ok(false) => {
                    tracing::error!("{path} already exists in the copy with another content");
                    return Err("error-move-verify".into());
                }
                Err(e) => return Err(internal(&e)),
            }
        }
        let copied = tree_of(&target_root).map_err(|e| internal(&e))?;
        let wanted = tree_of(&source_root).map_err(|e| internal(&e))?;
        if wanted.iter().any(|(path, hash)| copied.get(path) != Some(hash)) {
            // An editor saved a file of the source in the meantime.
            return Err("error-move-verify".into());
        }
    }
    let lock = to.lock_of(&transfer.to_brain);
    let _guard = lock.blocking_lock();
    to.svc.reconcile(&transfer.to_brain).map_err(|e| internal(&e))?;
    Ok(())
}

impl Core {
    fn onboarding<'a>(&'a self, server_url: &str) -> Onboarding<'a> {
        Onboarding {
            http: &self.http,
            base: server_url.to_string(),
            patience: self.tuning.connect_timeout * 2,
        }
    }

    /// Starts copying a brain to another space. Every refusal comes
    /// before anything is created or touched.
    pub(crate) async fn start_transfer(self: &Arc<Self>, req: MoveRequest) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        let remove_source = match req.mode.as_str() {
            "" | "copy" => false,
            "move" => true,
            _ => return Err(Failure::invalid("the mode is copy or move")),
        };
        let missing = || Failure::new(StatusCode::NOT_FOUND, "error-not-found", "space not found");
        let from = match req.from.as_deref() {
            Some(id) => self.space(id),
            None => self.current(),
        }
        .ok_or_else(missing)?;
        let to = self.space(&req.to).ok_or_else(missing)?;
        if from.id == to.id {
            return Err(Failure::invalid("the brain is already in this space"));
        }
        let (svc, name) = (from.svc.clone(), req.brain.clone());
        let (brain, bytes) = tokio::task::spawn_blocking(move || -> memex_core::Result<_> {
            let brain = svc.store.get_brain(&name)?.ok_or_else(|| memex_core::Error::not_found("brain"))?;
            let bytes = svc.store.list_files(&brain.id)?.iter().map(|f| f.size).sum::<i64>();
            Ok((brain, bytes))
        })
        .await
        .map_err(Failure::internal)??;
        let underway = self
            .settings()
            .transfers
            .iter()
            .any(|t| is_running(t) && t.from_brain == brain.id && t.to_space == to.id);
        if underway {
            return Err(conflict(
                "error-move-unfinished",
                "this brain is already being copied to this space",
            ));
        }

        if from.local {
            if !from.is_running_local() {
                return Err(conflict("error-not-connected", "the Local space is not running"));
            }
        } else {
            // Deleting a brain on its server concerns everyone it is
            // shared with: that is done there, by its owner, not here.
            if remove_source {
                return Err(conflict(
                    "error-move-source-server",
                    "a brain that lives on a server can be copied, not moved: delete it on its server afterwards",
                ));
            }
            let not_synced = || {
                conflict(
                    "error-move-not-synced",
                    "this brain is not in step with its server yet; try again once it is",
                )
            };
            let active = from
                .active()
                .ok_or_else(|| conflict("error-not-connected", "sign in to the space of this brain first"))?;
            let state = active.manager.state();
            let synced = state.brains.iter().find(|b| b.id == brain.id).ok_or_else(not_synced)?;
            // Only its owner is sure to hold the whole brain on this device.
            if synced.level != Level::Owner {
                return Err(Failure::new(
                    StatusCode::FORBIDDEN,
                    "error-move-not-owner",
                    "only the owner of a brain can copy it to another space",
                ));
            }
            let server = self.onboarding(&active.server_url);
            let listed = server.call(reqwest::Method::GET, "/brains", &active.token, None).await?;
            let there = listed["brains"]
                .as_array()
                .and_then(|list| list.iter().find(|b| b["id"] == brain.id.as_str()))
                .ok_or_else(not_synced)?;
            if there["encrypted"].as_bool() == Some(true) {
                // Its owner chose that it is stored encrypted: a copy made
                // here would not be.
                return Err(conflict(
                    "error-move-encrypted",
                    "an encrypted brain cannot be copied to another space",
                ));
            }
            if synced.status != SyncStatus::Idle || synced.pending > 0 {
                return Err(not_synced());
            }
        }

        let (to_brain, to_slug) = if to.local {
            if !to.is_running_local() {
                return Err(conflict("error-not-connected", "the Local space is not running"));
            }
            let user = self
                .space_settings(&to.id)
                .and_then(|s| s.user)
                .ok_or_else(|| Failure::internal("no local identity"))?;
            let (svc, name) = (to.svc.clone(), brain.name.clone());
            let created = tokio::task::spawn_blocking(move || {
                svc.create_brain(&accounts::first_party(&user, Via::Web), &name)
            })
            .await
            .map_err(Failure::internal)??;
            (created.id, created.slug)
        } else {
            let active = to
                .active()
                .ok_or_else(|| conflict("error-not-connected", "sign in to the target space first"))?;
            // The token of the target space, on the server of the target
            // space: the two come from the same session.
            let server = self.onboarding(&active.server_url);
            adopt::check_room(&server, &active.token, 1, bytes).await?;
            adopt::create(&server, &active.token, &brain.name).await?
        };
        let transfer = Transfer {
            id: memex_core::new_id(),
            name: brain.name.clone(),
            from_space: from.id.clone(),
            from_brain: brain.id.clone(),
            to_space: to.id.clone(),
            to_brain,
            to_slug,
            remove_source,
            stage: Stage::Copying,
            error: None,
        };
        self.update_settings(|s| s.transfers.push(transfer)).map_err(Failure::internal)?;
        resume(self);
        self.publish();
        Ok(self.compute_state())
    }

    /// Forgets a transfer: one that ended, or one under way, which then
    /// stops where it is. What was copied stays in the target space; the
    /// source is untouched.
    pub(crate) async fn dismiss_transfer(&self, id: &str) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        self.update_settings(|s| s.transfers.retain(|t| t.id != id)).map_err(Failure::internal)?;
        self.publish();
        Ok(self.compute_state())
    }

    fn transfer(&self, id: &str) -> Option<Transfer> {
        self.settings.lock().unwrap_or_else(|p| p.into_inner()).transfers.iter().find(|t| t.id == id).cloned()
    }

    /// Records where a transfer stands. `false` if it was dismissed.
    fn set_stage(&self, id: &str, stage: Stage, error: Option<String>) -> bool {
        let mut found = false;
        let saved = self.update_settings(|s| {
            if let Some(transfer) = s.transfers.iter_mut().find(|t| t.id == id) {
                transfer.stage = stage;
                transfer.error = error;
                found = true;
            }
        });
        if let Err(e) = saved {
            tracing::error!("cannot save settings: {e}");
        }
        self.publish();
        found
    }

    /// What the server of the target holds for the copy.
    async fn remote_tree(&self, space: &Space, brain: &str) -> Option<BTreeMap<String, String>> {
        let active = space.active()?;
        let server = self.onboarding(&active.server_url);
        let path = format!("/sync/{brain}/snapshot");
        let answer = server.call(reqwest::Method::GET, &path, &active.token, None).await.ok()?;
        let snapshot: Snapshot = serde_json::from_value(answer).ok()?;
        Some(snapshot.files.into_iter().map(|f| (f.path, f.hash)).collect())
    }

    /// Step 4: the brain leaves the Local space, if that was asked and
    /// `held` (what the target holds) has every one of its files as it is
    /// now. Its folder goes to the quarantine, whole.
    async fn release_source(
        &self,
        transfer: &Transfer,
        from: &Arc<Space>,
        held: BTreeMap<String, String>,
    ) -> Result<(), String> {
        if !transfer.remove_source || !from.local {
            return Ok(());
        }
        let _shared = self.layout.read().await;
        let (host, id) = (from.host.clone(), transfer.from_brain.clone());
        let released = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let internal = |e: &dyn std::fmt::Display| {
                tracing::error!("cannot take the brain out of its space: {e}");
                "error-internal".to_string()
            };
            let Some(brain) = host.svc.store.get_brain(&id).map_err(|e| internal(&e))?.filter(|b| b.id == id)
            else {
                return Ok(());
            };
            let now = tree_of(&host.svc.brains_dir().join(&brain.slug)).map_err(|e| internal(&e))?;
            if now.iter().any(|(path, hash)| held.get(path) != Some(hash)) {
                // Edited since it was copied: it stays, with the copy.
                return Err("error-move-source-changed".into());
            }
            host.retire(&brain, true).map_err(|e| internal(&e))
        })
        .await;
        released.unwrap_or_else(|_| Err("error-internal".into()))
    }

    async fn advance(self: &Arc<Self>, transfer: &Transfer, nudged: &mut bool) -> Result<Step, String> {
        let (Some(from), Some(to)) = (self.space(&transfer.from_space), self.space(&transfer.to_space))
        else {
            return Ok(Step::Wait);
        };
        match transfer.stage {
            Stage::Copying => {
                // The local instance of the target needs its account.
                if !to.is_running_local() && to.active().is_none() {
                    return Ok(Step::Wait);
                }
                let _shared = self.layout.read().await;
                let (source, target, plan) = (from.host.clone(), to.host.clone(), transfer.clone());
                let to_local = to.local;
                tokio::task::spawn_blocking(move || copy(&source, &target, to_local, &plan))
                    .await
                    .unwrap_or_else(|_| Err("error-internal".into()))?;
                drop(_shared);
                if !to.local {
                    return Ok(Step::Reached(Stage::Uploading));
                }
                // On this device the copy is all there is to verify.
                let root = to.svc.brains_dir().join(&transfer.to_slug);
                let held = tokio::task::spawn_blocking(move || tree_of(&root))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or("error-internal")?;
                self.release_source(transfer, &from, held).await?;
                Ok(Step::Reached(Stage::Done))
            }
            Stage::Uploading => {
                let Some(active) = to.active() else { return Ok(Step::Wait) };
                if !*nudged {
                    active.manager.nudge(Some(&transfer.to_brain));
                    *nudged = true;
                }
                let state = active.manager.state();
                let Some(brain) = state.brains.iter().find(|b| b.id == transfer.to_brain) else {
                    return Ok(Step::Wait);
                };
                match brain.status {
                    SyncStatus::Idle if brain.pending == 0 => {}
                    SyncStatus::Error => {
                        return Ok(Step::Strike(
                            brain.error.clone().unwrap_or_else(|| "error-move-verify".into()),
                        ))
                    }
                    _ => return Ok(Step::Wait),
                }
                let Some(held) = self.remote_tree(&to, &transfer.to_brain).await else {
                    return Ok(Step::Wait);
                };
                let root = to.svc.brains_dir().join(&transfer.to_slug);
                // A folder read while the engine or another transfer is at
                // work can fail for a moment: looked at again, a few times.
                let copied =
                    tokio::task::spawn_blocking(move || tree_of(&root)).await.ok().and_then(Result::ok);
                let Some(copied) = copied else { return Ok(Step::Strike("error-internal".into())) };
                if copied.iter().any(|(path, hash)| held.get(path) != Some(hash)) {
                    return Ok(Step::Strike("error-move-verify".into()));
                }
                match self.release_source(transfer, &from, held).await {
                    Ok(()) => Ok(Step::Reached(Stage::Done)),
                    // Taking the brain out is safe to try again: what is
                    // already aside stays there.
                    Err(code) if code == "error-internal" => Ok(Step::Strike(code)),
                    Err(code) => Err(code),
                }
            }
            Stage::Done | Stage::Failed => Ok(Step::Wait),
        }
    }
}

/// Carries a transfer to its end, however long a server stays away.
async fn run(core: Arc<Core>, id: String) {
    let pause = core.tuning.debounce.max(Duration::from_millis(100)).min(Duration::from_millis(500));
    let (mut strikes, mut nudged) = (0, false);
    while !core.stopping.load(Ordering::Relaxed) {
        let Some(transfer) = core.transfer(&id).filter(is_running) else { break };
        match core.advance(&transfer, &mut nudged).await {
            Ok(Step::Reached(stage)) => {
                strikes = 0;
                if !core.set_stage(&id, stage, None) {
                    break;
                }
                continue;
            }
            Ok(Step::Wait) => strikes = 0,
            Ok(Step::Strike(code)) => {
                strikes += 1;
                if strikes >= PATIENCE {
                    core.set_stage(&id, Stage::Failed, Some(code));
                    break;
                }
            }
            Err(code) => {
                core.set_stage(&id, Stage::Failed, Some(code));
                break;
            }
        }
        tokio::time::sleep(pause).await;
    }
    core.transfers.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
}

/// Takes up every transfer that is not finished and that no task carries.
pub(crate) fn resume(core: &Arc<Core>) {
    for transfer in core.settings().transfers.iter().filter(|t| is_running(t)) {
        let fresh = core.transfers.lock().unwrap_or_else(|p| p.into_inner()).insert(transfer.id.clone());
        if fresh {
            tokio::spawn(run(core.clone(), transfer.id.clone()));
        }
    }
}
