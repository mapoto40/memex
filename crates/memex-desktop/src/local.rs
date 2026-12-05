//! Local mode: the brains of the local instance belong to no server.
//!
//! Without a sync engine, nothing else would notice what other programs do
//! in the brain folders. This loop does: it records what changed on disk
//! in the local instance (history, index, events), shortly after a change,
//! at startup and on a periodic check.

use crate::host::Host;
use memex_sync::ignore::is_ignored;
use memex_sync::manager::{watch_folder, Tuning};
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

/// The running loop. It must be stopped with [`LocalWatch::shutdown`]
/// before brain folders are moved, adopted or removed.
pub(crate) struct LocalWatch {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl LocalWatch {
    /// Lets the reconciliation in flight finish, then stops.
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// What a brain folder looks like without reading its files: names, sizes
/// and dates. Two equal values mean nothing needs to be read again.
fn signature(root: &Path) -> u64 {
    fn walk(dir: &Path, rel: &str, hasher: &mut std::collections::hash_map::DefaultHasher) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(&entry.path(), &path, hasher);
            } else if !is_ignored(&path) {
                path.hash(hasher);
                meta.len().hash(hasher);
                meta.modified().ok().hash(hasher);
            }
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    walk(root, "", &mut hasher);
    hasher.finish()
}

/// Records what changed on disk in the brains named by `only` (folder
/// names), or in every brain whose folder no longer looks as it did.
fn reconcile(host: &Host, only: Option<&BTreeSet<String>>, seen: &mut HashMap<String, u64>) {
    let Ok(brains) = host.svc.store.list_brains() else { return };
    seen.retain(|id, _| brains.iter().any(|b| b.id == *id));
    for brain in brains {
        if only.is_some_and(|names| !names.contains(&brain.slug)) {
            continue;
        }
        let root = host.svc.brains_dir().join(&brain.slug);
        let before = signature(&root);
        if only.is_none() && seen.get(&brain.id) == Some(&before) {
            continue;
        }
        // Never while the interface writes to the same brain.
        let lock = host.lock_of(&brain.id);
        let _guard = lock.blocking_lock();
        match host.svc.reconcile(&brain.id) {
            // A file saved during the reading is seen by the next check.
            Ok(_) if signature(&root) == before => {
                seen.insert(brain.id, before);
            }
            Ok(_) => {
                seen.remove(&brain.id);
            }
            Err(e) => tracing::warn!("cannot read the changes made in {}: {e}", brain.slug),
        }
    }
}

pub(crate) fn start(host: Arc<Host>, tuning: &Tuning) -> LocalWatch {
    let (stop, mut stopped) = oneshot::channel::<()>();
    let (debounce, poll) = (tuning.debounce, tuning.poll);
    let task = tokio::spawn(async move {
        let root = host.svc.brains_dir();
        let _ = std::fs::create_dir_all(&root);
        let (tx, mut changed) = mpsc::unbounded_channel::<String>();
        // The first folder of the path is the brain; what never counts as
        // content (temporary files, the quarantine) wakes nobody up.
        let _watch = watch_folder(&root, move |rel| {
            let mut parts = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned());
            let Some(brain) = parts.next() else { return };
            let inside: Vec<String> = parts.collect();
            if !brain.starts_with('.') && (inside.is_empty() || !is_ignored(&inside.join("/"))) {
                let _ = tx.send(brain);
            }
        });
        let mut seen: HashMap<String, u64> = HashMap::new();
        let mut dirty: BTreeSet<String> = BTreeSet::new();
        let mut quiet_at = Instant::now();
        // The first tick is immediate: what changed while the app was
        // closed is recorded at startup.
        let mut tick = tokio::time::interval(poll);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let only = tokio::select! {
                _ = &mut stopped => break,
                name = changed.recv() => {
                    if let Some(name) = name {
                        dirty.insert(name);
                        quiet_at = Instant::now() + debounce;
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(quiet_at), if !dirty.is_empty() => Some(std::mem::take(&mut dirty)),
                _ = tick.tick() => None,
            };
            let host = host.clone();
            let work = tokio::task::spawn_blocking(move || {
                reconcile(&host, only.as_ref(), &mut seen);
                seen
            });
            match work.await {
                Ok(back) => seen = back,
                Err(_) => seen = HashMap::new(),
            }
        }
    });
    LocalWatch { stop, task }
}
