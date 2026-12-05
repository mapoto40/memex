//! The local instance as the sync engine sees it: where replicas live and
//! how the embedded Memex stack follows what happens to them.

use memex_core::{now, Brain, Grant, Level, Result, Role, User};
use memex_service::{Event, Service, SyncedChange};
use memex_sync::client::{AppliedChange, Gate, Quarantine};
use memex_sync::manager::{RemoteBrain, RemoteUser, Replica, ReplicaHost};
use memex_sync::protocol::AccessEntry;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Name of the folder, next to the replicas, where files that had to leave
/// a replica are kept. It is never synced.
pub(crate) const QUARANTINE: &str = ".memex-orphaned";

/// Password hash of the local account. It matches no password: the only
/// way in is the session the app opens for itself.
const NO_PASSWORD: &str = "!";

/// One lock per brain, shared by the sync engine (around each file it
/// replaces, moves or deletes) and by the local API (around each write), so
/// that neither acts on a file the other is changing.
pub(crate) type BrainLock = Arc<tokio::sync::Mutex<()>>;

pub(crate) struct Host {
    pub svc: Arc<Service>,
    locks: Mutex<HashMap<String, BrainLock>>,
    /// Called when the account's name, e-mail, role or language changed.
    on_identity: Box<dyn Fn(&User) + Send + Sync>,
}

pub(crate) fn stamp() -> String {
    let fmt = time::macros::format_description!("[year][month][day]-[hour][minute][second]");
    time::OffsetDateTime::now_utc().format(&fmt).unwrap_or_else(|_| now().to_string())
}

pub(crate) fn has_files(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| match e.file_type() {
        Ok(ft) if ft.is_dir() => has_files(&e.path()),
        Ok(_) => true,
        Err(_) => true,
    })
}

impl Host {
    pub fn new(svc: Arc<Service>, on_identity: Box<dyn Fn(&User) + Send + Sync>) -> Host {
        // What never syncs is not shown either: one rule set for both.
        svc.set_ignore(Arc::new(memex_sync::ignore::is_ignored));
        // The local account holds the levels the server computed, which
        // already say what its role gives there.
        svc.scope_admins();
        Host { svc, locks: Mutex::default(), on_identity }
    }

    pub fn lock_of(&self, brain_id: &str) -> BrainLock {
        self.locks.lock().unwrap_or_else(|p| p.into_inner()).entry(brain_id.to_string()).or_default().clone()
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.svc.brains_dir().join(QUARANTINE)
    }

    /// Creates or updates the single local account so that it mirrors the
    /// remote one. Any other account is a leftover of a previous connection
    /// and is removed.
    pub fn set_user(&self, user: &User, can_create_brain: bool) -> Result<()> {
        let store = &self.svc.store;
        for other in store.list_users()?.into_iter().filter(|u| u.id != user.id) {
            store.delete_user(&other.id)?;
        }
        match store.get_user(&user.id)? {
            Some(existing) => {
                let wanted = User { created_at: existing.created_at, ..user.clone() };
                if existing != wanted {
                    store.update_user(&wanted)?;
                    (self.on_identity)(&wanted);
                }
            }
            None => {
                store.create_user(user, NO_PASSWORD)?;
                (self.on_identity)(user);
            }
        }
        // The interface asks the local instance whether to offer "new
        // brain"; the answer is the server's.
        let members_create = user.role == Role::Member && can_create_brain;
        store.set_setting("allow_member_brains", if members_create { "true" } else { "false" })?;
        Ok(())
    }

    /// Takes a replica out of the local instance. Its folder is deleted,
    /// or moved to the quarantine when `keep` is set and it holds files.
    pub fn retire(&self, brain: &Brain, keep: bool) -> Result<()> {
        let lock = self.lock_of(&brain.id);
        let _guard = lock.blocking_lock();
        let root = self.svc.brains_dir().join(&brain.slug);
        if root.exists() {
            if keep && has_files(&root) {
                let quarantine = self.quarantine_dir();
                std::fs::create_dir_all(&quarantine)?;
                let dest = quarantine.join(format!("{}-{}", brain.slug, stamp()));
                move_dir(&root, &dest)?;
                tracing::warn!(
                    "replica {} had unsynced changes and was kept in {}",
                    brain.slug,
                    dest.display()
                );
            } else {
                std::fs::remove_dir_all(&root)?;
            }
        }
        self.svc.detach_brain(&brain.id)
    }
}

/// Moves a folder, copying when a plain rename is not possible (another
/// volume). The source is only removed once the copy is complete.
pub(crate) fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let dest = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &dest)?;
            } else {
                std::fs::copy(entry.path(), &dest)?;
            }
        }
        Ok(())
    }
    if let Err(e) = copy(from, to) {
        let _ = std::fs::remove_dir_all(to);
        return Err(e.into());
    }
    std::fs::remove_dir_all(from)?;
    Ok(())
}

impl ReplicaHost for Host {
    fn identity(&self, user: &RemoteUser) -> Result<()> {
        let local = User {
            id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            role: user.role,
            locale: user.locale.clone(),
            disabled: false,
            created_at: now(),
        };
        self.set_user(&local, user.can_create_brain)
    }

    fn attach(&self, brain: &RemoteBrain) -> Result<Replica> {
        // One at a time: the sync engine and a copy between spaces may
        // both be about to attach the brain that was just created.
        static ATTACHING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ATTACHING.lock().unwrap_or_else(|p| p.into_inner());
        let store = &self.svc.store;
        match store.get_brain(&brain.id)? {
            Some(local) if local.id == brain.id => {
                if local.name != brain.name {
                    store.rename_brain(&local.id, &brain.name)?;
                    self.svc.emit(Event::brains_changed());
                }
            }
            other => {
                // The folder name is taken by a replica of something else
                // (another account, an earlier server): keep its files aside.
                for stale in other.into_iter().chain(store.get_brain(&brain.slug)?) {
                    if stale.id != brain.id {
                        self.retire(&stale, true)?;
                    }
                }
                let owner = store.list_users()?.into_iter().next();
                store.create_brain(&Brain {
                    id: brain.id.clone(),
                    slug: brain.slug.clone(),
                    name: brain.name.clone(),
                    created_by: owner.as_ref().map(|u| u.id.clone()).unwrap_or_default(),
                    created_at: now(),
                    seq: 0,
                })?;
                // Visible right away; the first snapshot brings the exact
                // levels, folder by folder.
                if let Some(user) = owner.filter(|_| brain.level > Level::None) {
                    store.set_grant(&Grant {
                        brain_id: brain.id.clone(),
                        path: String::new(),
                        user_id: user.id,
                        level: brain.level,
                    })?;
                }
                self.svc.emit(Event::brains_changed());
            }
        }
        let brains_dir = self.svc.brains_dir();
        let root = brains_dir.join(&brain.slug);
        std::fs::create_dir_all(&root)?;
        let lock = self.lock_of(&brain.id);
        let gate: Gate =
            Arc::new(move || Box::new(lock.clone().blocking_lock_owned()) as Box<dyn std::any::Any>);
        Ok(Replica {
            root,
            quarantine: Quarantine {
                dir: brains_dir.join(QUARANTINE).join(&brain.slug),
                label: format!("{QUARANTINE}/{}", brain.slug),
            },
            gate: Some(gate),
        })
    }

    fn detach(&self, brain: &RemoteBrain, unsynced: bool) -> Result<()> {
        match self.svc.store.get_brain(&brain.id)? {
            Some(local) => self.retire(&local, unsynced),
            None => Ok(()),
        }
    }

    fn access_changed(&self, brain: &RemoteBrain, access: &[AccessEntry]) -> Result<()> {
        let store = &self.svc.store;
        let Some(user) = store.list_users()?.into_iter().next() else { return Ok(()) };
        // The local account gets exactly the server's levels, so the local
        // API refuses what the server would refuse.
        let wanted: BTreeMap<&str, Level> = access.iter().map(|e| (e.path.as_str(), e.level)).collect();
        let current: BTreeMap<String, Level> = store.user_grants(&brain.id, &user.id)?.into_iter().collect();
        if current.iter().map(|(p, l)| (p.as_str(), *l)).eq(wanted.iter().map(|(p, l)| (*p, *l))) {
            return Ok(());
        }
        for path in current.keys().filter(|p| !wanted.contains_key(p.as_str())) {
            store.remove_grant(&brain.id, path, &user.id)?;
        }
        for (path, level) in wanted {
            store.set_grant(&Grant {
                brain_id: brain.id.clone(),
                path: path.to_string(),
                user_id: user.id.clone(),
                level,
            })?;
        }
        self.svc.emit(Event::ScopeChanged { brain_id: brain.id.clone(), user_id: Some(user.id) });
        Ok(())
    }

    fn changes_applied(&self, brain: &RemoteBrain, changes: &[AppliedChange]) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let synced: Vec<SyncedChange> = changes
            .iter()
            .map(|c| SyncedChange {
                path: c.path.clone(),
                hash: c.hash.clone(),
                author_name: c.author_name.clone(),
                via: c.via.clone(),
                client: c.client.clone(),
                at: c.at,
                moved_from: c.moved_from.clone(),
                moved_to: c.moved_to.clone(),
            })
            .collect();
        self.svc.record_synced(&brain.id, &synced).map(|_| ())
    }

    fn tree_scanned(&self, brain: &RemoteBrain, tree: &BTreeMap<String, String>) -> Result<()> {
        // Whatever is still unexplained is the user's own work on disk.
        // Reconciling reads every file: only do it when the index really
        // disagrees with the folder.
        let indexed = self.svc.store.list_files(&brain.id)?;
        if indexed.len() == tree.len() && indexed.iter().all(|f| tree.get(&f.path) == Some(&f.hash)) {
            return Ok(());
        }
        self.svc.reconcile(&brain.id).map(|_| ())
    }
}
