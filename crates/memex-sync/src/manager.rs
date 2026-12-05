//! The always-on sync engine: one replica per brain the user can see.
//!
//! A [`SyncManager`] discovers the brains of an account, keeps a
//! [`SyncClient`] replica of each, and runs passes when something may have
//! changed: at startup, on the server's real-time events, when files change
//! on disk, on a periodic safety poll and on demand. Triggers are coalesced
//! and a brain never runs two passes at once.
//!
//! Network failures are a state (`offline`), never an error about the data:
//! the engine retries with exponential backoff and syncs as soon as the
//! event stream reconnects.
//!
//! The application embedding the engine implements [`ReplicaHost`] to decide
//! where replicas live and to follow what happens to them.

use crate::client::{
    error_from_status, is_network_error, AppliedChange, ConflictNote, Gate, Quarantine, SyncClient,
    Transport, NETWORK_ERROR,
};
use crate::ignore::is_ignored;
use crate::protocol::*;
use futures_util::StreamExt;
use memex_core::{Error, ErrorKind, Level, Result, Role};
use notify::Watcher;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

/// A brain as the server lists it for the account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteBrain {
    pub id: String,
    pub slug: String,
    pub name: String,
    /// The account's level on the root of the brain.
    pub level: Level,
}

/// The account the engine syncs for, as the server knows it.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RemoteUser {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub locale: String,
    /// The server lets this account create brains.
    #[serde(default)]
    pub can_create_brain: bool,
}

/// Where the replica of one brain lives.
pub struct Replica {
    /// The folder kept in step with the brain.
    pub root: PathBuf,
    /// Where files that must leave the replica without being lost go.
    pub quarantine: Quarantine,
    /// Guard taken around each local replacement, move or delete.
    pub gate: Option<Gate>,
}

/// The application side of the engine. Every method runs on a blocking
/// thread and may touch the disk or a database.
pub trait ReplicaHost: Send + Sync + 'static {
    /// The account as the server reports it now.
    fn identity(&self, user: &RemoteUser) -> Result<()>;
    /// Makes sure a replica exists for `brain` and says where. Called for
    /// every visible brain at each discovery, so it also carries renames
    /// and level changes.
    fn attach(&self, brain: &RemoteBrain) -> Result<Replica>;
    /// The brain is no longer visible. `unsynced` is true when the replica
    /// holds changes the server never received: its files must then be kept
    /// somewhere rather than deleted.
    fn detach(&self, brain: &RemoteBrain, unsynced: bool) -> Result<()>;
    /// The account's levels on the brain, from a snapshot that is about to
    /// be applied to the replica.
    fn access_changed(&self, brain: &RemoteBrain, access: &[AccessEntry]) -> Result<()>;
    /// Remote changes that the replica now reflects, with their author,
    /// interface and time on the server. Called before
    /// [`ReplicaHost::tree_scanned`], so that the application can record
    /// them as such rather than discover them as unexplained edits.
    fn changes_applied(&self, brain: &RemoteBrain, changes: &[AppliedChange]) -> Result<()>;
    /// The replica as found on disk (`path → hash`) after a pass or, when
    /// the server could not be reached, after a scan.
    fn tree_scanned(&self, brain: &RemoteBrain, tree: &BTreeMap<String, String>) -> Result<()>;
}

/// Timings of the engine.
#[derive(Debug, Clone)]
pub struct Tuning {
    /// Quiet time after a file system change before a pass starts.
    pub debounce: Duration,
    /// Interval of the safety poll, should an event have been missed.
    pub poll: Duration,
    /// First delay before retrying after a network failure; doubles up to
    /// `backoff_max`.
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// How long to wait for the server to accept a connection.
    pub connect_timeout: Duration,
    /// Extra certificate authorities to trust (DER), on top of the bundled
    /// public roots. For tests against a server with a self-signed
    /// certificate; a shipped app leaves it empty.
    pub extra_roots: Vec<Vec<u8>>,
}

impl Tuning {
    /// An HTTP client builder that trusts the extra roots.
    pub fn http_client(&self) -> Result<reqwest::ClientBuilder> {
        let mut builder = reqwest::Client::builder().connect_timeout(self.connect_timeout);
        for der in &self.extra_roots {
            builder =
                builder.add_root_certificate(reqwest::Certificate::from_der(der).map_err(Error::internal)?);
        }
        Ok(builder)
    }
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            debounce: Duration::from_secs(1),
            poll: Duration::from_secs(60),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(10),
            extra_roots: Vec::new(),
        }
    }
}

/// What the engine needs to start.
#[derive(Clone)]
pub struct ManagerConfig {
    /// Base URL of the server, without a trailing slash.
    pub server_url: String,
    /// App token (`mxs_…`). Never logged.
    pub token: String,
    pub device_id: String,
    pub device_name: String,
    /// Folder for the engine's own files: one state file per brain and the
    /// list of known brains (so replicas are usable before the server
    /// answers).
    pub state_dir: PathBuf,
    pub tuning: Tuning,
}

/// Overall or per-brain condition.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyncStatus {
    #[default]
    Idle,
    Syncing,
    Offline,
    Error,
}

/// Sync state of one brain.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BrainSync {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub level: Level,
    pub status: SyncStatus,
    /// Local changes not yet on the server.
    pub pending: usize,
    /// UNIX time of the last successful pass.
    pub last_sync: Option<i64>,
    pub error: Option<String>,
    /// Copies awaiting the user's attention.
    pub conflicts: Vec<ConflictNote>,
}

/// Sync state of the whole account.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SyncOverview {
    pub status: SyncStatus,
    pub last_sync: Option<i64>,
    pub error: Option<String>,
    pub brains: Vec<BrainSync>,
}

fn network(e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string())
}

/// The server's REST API, authenticated with the app token.
#[derive(Clone)]
struct Api {
    http: reqwest::Client,
    server: String,
    token: String,
}

impl Api {
    async fn send(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let res =
            req.bearer_auth(&self.token).header("x-memex-client", "sync").send().await.map_err(network)?;
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status().as_u16();
        let body: serde_json::Value = res.json().await.unwrap_or_default();
        Err(error_from_status(status, &body))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let res = self.send(self.http.get(format!("{}{path}", self.server)).query(query)).await?;
        res.json().await.map_err(network)
    }
}

/// [`Transport`] for a blocking pass, driven by the async client of the
/// runtime it was created on. Must only be used from a blocking thread.
struct Bridge {
    api: Api,
    brain: String,
    rt: tokio::runtime::Handle,
}

impl Bridge {
    fn sync_path(&self, what: &str) -> String {
        format!("/api/v1/sync/{}/{what}", self.brain)
    }
}

impl Transport for Bridge {
    fn snapshot(&self) -> Result<Snapshot> {
        self.rt.block_on(self.api.get(&self.sync_path("snapshot"), &[]))
    }

    fn changes(&self, since: i64) -> Result<ChangesPage> {
        self.rt.block_on(self.api.get(&self.sync_path("changes"), &[("since", since.to_string())]))
    }

    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        self.rt.block_on(async {
            let url = format!("{}{}", self.api.server, self.sync_path("blob"));
            let res = self.api.send(self.api.http.get(url).query(&[("path", path), ("hash", hash)])).await?;
            Ok(res.bytes().await.map_err(network)?.to_vec())
        })
    }

    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        self.rt.block_on(async {
            let url = format!("{}{}", self.api.server, self.sync_path("push"));
            let res = self.api.send(self.api.http.post(url).json(req)).await?;
            res.json().await.map_err(network)
        })
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.rt.block_on(async {
            let url = format!("{}/api/v1/brains/{}/move", self.api.server, self.brain);
            self.api.send(self.api.http.post(url).json(&json!({ "from": from, "to": to }))).await?;
            Ok(())
        })
    }
}

/// What a pass (or its failure) says about a replica.
struct PassOutcome {
    error: Option<Error>,
    /// The pass reached the server and completed.
    synced: bool,
    pending: usize,
    notes: Vec<ConflictNote>,
    /// Codes of the changes that could not be synced, with their count.
    problems: BTreeMap<String, usize>,
}

enum Cmd {
    Discover,
    Brain(String),
    All,
    Fs(String),
    WsUp,
    WsDown,
    Now(oneshot::Sender<()>),
    Discovered(Result<Vec<(RemoteBrain, Replica)>>),
    Passed { id: String, outcome: PassOutcome },
    Detached,
    Shutdown(oneshot::Sender<()>),
}

struct Rep {
    brain: RemoteBrain,
    replica: Arc<Replica>,
    dirty: bool,
    running: bool,
    /// No longer visible on the server: detach once no pass is running.
    gone: bool,
    offline: bool,
    error: Option<String>,
    pending: usize,
    last_sync: Option<i64>,
    notes: Vec<ConflictNote>,
}

/// Replica roots, as the watcher sees them, with the brain they belong to.
type Roots = Arc<Mutex<Vec<(PathBuf, String)>>>;

struct Engine {
    cfg: ManagerConfig,
    host: Arc<dyn ReplicaHost>,
    api: Api,
    tx: mpsc::UnboundedSender<Cmd>,
    reps: BTreeMap<String, Rep>,
    discover_dirty: bool,
    discover_running: bool,
    detaching: usize,
    offline: bool,
    error: Option<String>,
    /// The token was refused: nothing more can be done until the user
    /// connects again.
    unauthorized: bool,
    backoff: Duration,
    retry_at: Option<Instant>,
    waiters: Vec<oneshot::Sender<()>>,
    state: watch::Sender<SyncOverview>,
    watcher: Option<notify::RecommendedWatcher>,
    roots: Roots,
}

fn state_path(dir: &Path, brain_id: &str) -> PathBuf {
    dir.join(format!("{brain_id}.json"))
}

fn client_for(
    cfg: &ManagerConfig,
    api: &Api,
    rt: &tokio::runtime::Handle,
    brain: &RemoteBrain,
    replica: &Replica,
) -> Result<SyncClient<Bridge>> {
    let bridge = Bridge { api: api.clone(), brain: brain.id.clone(), rt: rt.clone() };
    let mut client = SyncClient::new(bridge, &replica.root, &state_path(&cfg.state_dir, &brain.id))?
        .with_quarantine(replica.quarantine.clone());
    if let Some(gate) = &replica.gate {
        client = client.with_gate(gate.clone());
    }
    client.device_id = cfg.device_id.clone();
    client.device_name = cfg.device_name.clone();
    Ok(client)
}

/// One pass on a blocking thread, then the host's follow-up.
fn run_pass(
    cfg: &ManagerConfig,
    api: &Api,
    rt: &tokio::runtime::Handle,
    host: &Arc<dyn ReplicaHost>,
    brain: &RemoteBrain,
    replica: &Replica,
) -> PassOutcome {
    let mut outcome =
        PassOutcome { error: None, synced: false, pending: 0, notes: Vec::new(), problems: BTreeMap::new() };
    let client = match client_for(cfg, api, rt, brain, replica) {
        Ok(client) => {
            let (observer, observed) = (host.clone(), brain.clone());
            client.with_access_observer(Box::new(move |access| observer.access_changed(&observed, access)))
        }
        Err(e) => {
            outcome.error = Some(e);
            return outcome;
        }
    };
    let (report, result) = client.sync_pass();
    if !report.is_noop() {
        tracing::debug!(
            brain = %brain.slug,
            full = report.full,
            downloaded = ?report.downloaded,
            uploaded = ?report.uploaded,
            deleted_locally = ?report.deleted_locally,
            deleted_remotely = ?report.deleted_remotely,
            merged = ?report.merged,
            conflicts = ?report.conflicts,
            moved = ?report.moved,
            renamed = ?report.renamed,
            orphaned = ?report.orphaned,
            errors = ?report.errors,
            "sync pass"
        );
    }
    for (_, code) in &report.errors {
        *outcome.problems.entry(code.clone()).or_default() += 1;
    }
    outcome.pending = report.pending;
    outcome.notes = client.notes(&report.tree);
    // Whether the pass succeeded or not, the application hears what reached
    // the replica (edits made offline must show, and count as pending).
    let follow_up =
        host.changes_applied(brain, &report.applied).and_then(|_| host.tree_scanned(brain, &report.tree));
    match result {
        Ok(()) => outcome.synced = true,
        Err(e) => {
            if is_network_error(&e) {
                tracing::debug!(brain = %brain.slug, "sync pass failed: server unreachable");
            } else {
                tracing::warn!(brain = %brain.slug, code = %e.code, "sync pass failed: {}", e.message);
            }
            outcome.error = Some(e);
        }
    }
    if let Err(e) = follow_up {
        tracing::warn!(brain = %brain.slug, code = %e.code, "cannot record the pass locally: {}", e.message);
        outcome.error.get_or_insert(e);
    }
    outcome
}

impl Engine {
    fn overview(&self) -> SyncOverview {
        let brains: Vec<BrainSync> = self
            .reps
            .values()
            .filter(|r| !r.gone)
            .map(|r| BrainSync {
                id: r.brain.id.clone(),
                slug: r.brain.slug.clone(),
                name: r.brain.name.clone(),
                level: r.brain.level,
                status: if self.unauthorized {
                    SyncStatus::Error
                } else if r.offline || self.offline {
                    SyncStatus::Offline
                } else if r.running || r.dirty {
                    SyncStatus::Syncing
                } else if r.error.is_some() {
                    SyncStatus::Error
                } else {
                    SyncStatus::Idle
                },
                pending: r.pending,
                last_sync: r.last_sync,
                error: r.error.clone(),
                conflicts: r.notes.clone(),
            })
            .collect();
        let status = if self.unauthorized {
            SyncStatus::Error
        } else if self.offline {
            SyncStatus::Offline
        } else if brains.iter().any(|b| b.status == SyncStatus::Syncing) {
            SyncStatus::Syncing
        } else if self.error.is_some() || brains.iter().any(|b| b.status == SyncStatus::Error) {
            SyncStatus::Error
        } else {
            SyncStatus::Idle
        };
        SyncOverview {
            status,
            last_sync: brains.iter().filter_map(|b| b.last_sync).max(),
            error: self.error.clone().or_else(|| brains.iter().find_map(|b| b.error.clone())),
            brains,
        }
    }

    fn publish(&self) {
        let overview = self.overview();
        self.state.send_if_modified(|current| {
            let changed = *current != overview;
            if changed {
                *current = overview;
            }
            changed
        });
    }

    fn save_brains(&self) {
        let list: Vec<&RemoteBrain> = self.reps.values().filter(|r| !r.gone).map(|r| &r.brain).collect();
        let path = self.cfg.state_dir.join("brains.json");
        let saved = serde_json::to_vec(&list).map_err(Error::internal).and_then(|bytes| {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.cfg.state_dir)?;
            std::io::Write::write_all(&mut tmp, &bytes)?;
            tmp.persist(&path).map_err(|e| Error::internal(e.error))?;
            Ok(())
        });
        if let Err(e) = saved {
            tracing::warn!("cannot save the list of brains: {e}");
        }
    }

    fn watch(&mut self, id: &str, root: &Path) {
        // Events carry the path as the system resolves it.
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let mut roots = self.roots.lock().unwrap_or_else(|p| p.into_inner());
        if roots.iter().any(|(r, _)| *r == root) {
            return;
        }
        roots.retain(|(_, known)| known != id);
        roots.push((root.clone(), id.to_string()));
        drop(roots);
        if let Some(watcher) = &mut self.watcher {
            // Without a watcher the periodic poll still picks changes up.
            if let Err(e) = watcher.watch(&root, notify::RecursiveMode::Recursive) {
                tracing::warn!("cannot watch {}: {e}", root.display());
            }
        }
    }

    fn unwatch(&mut self, id: &str) {
        let mut roots = self.roots.lock().unwrap_or_else(|p| p.into_inner());
        let gone: Vec<PathBuf> =
            roots.iter().filter(|(_, known)| known == id).map(|(r, _)| r.clone()).collect();
        roots.retain(|(_, known)| known != id);
        drop(roots);
        if let Some(watcher) = &mut self.watcher {
            for root in gone {
                let _ = watcher.unwatch(&root);
            }
        }
    }

    fn adopt(&mut self, brain: RemoteBrain, replica: Replica) {
        self.watch(&brain.id, &replica.root);
        match self.reps.get_mut(&brain.id) {
            Some(rep) => {
                rep.brain = brain;
                rep.replica = Arc::new(replica);
                rep.gone = false;
            }
            None => {
                self.reps.insert(
                    brain.id.clone(),
                    Rep {
                        brain,
                        replica: Arc::new(replica),
                        dirty: true,
                        running: false,
                        gone: false,
                        offline: false,
                        error: None,
                        pending: 0,
                        last_sync: None,
                        notes: Vec::new(),
                    },
                );
            }
        }
    }

    fn all_dirty(&mut self) {
        self.discover_dirty = true;
        for rep in self.reps.values_mut() {
            rep.dirty = true;
        }
    }

    fn schedule_retry(&mut self) {
        if self.retry_at.is_none() {
            self.retry_at = Some(Instant::now() + self.backoff);
            self.backoff = (self.backoff * 2).min(self.cfg.tuning.backoff_max);
        }
    }

    fn back_online(&mut self) {
        self.offline = false;
        self.backoff = self.cfg.tuning.backoff_min;
        self.retry_at = None;
    }

    fn start_discovery(&mut self) {
        self.discover_dirty = false;
        self.discover_running = true;
        tracing::debug!("asking the server for the brains");
        let (api, host, tx) = (self.api.clone(), self.host.clone(), self.tx.clone());
        // Both answers are small. A connection that died without a word
        // (a laptop waking up, a router dropping its table) would
        // otherwise hold this check, and the "offline" state with it, for
        // as long as a large download is allowed to take.
        let patience = self.cfg.tuning.connect_timeout * 2;
        tokio::spawn(async move {
            let answers = async {
                #[derive(Deserialize)]
                struct Me {
                    user: RemoteUser,
                    #[serde(default)]
                    can_create_brain: bool,
                }
                #[derive(Deserialize)]
                struct Brains {
                    brains: Vec<RemoteBrain>,
                }
                let me: Me = api.get("/api/v1/me", &[]).await?;
                let brains: Brains = api.get("/api/v1/brains", &[]).await?;
                Ok::<_, Error>((me, brains))
            };
            let result = async {
                let (me, brains) = tokio::time::timeout(patience, answers)
                    .await
                    .unwrap_or_else(|_| Err(network("the server did not answer in time")))?;
                let user = RemoteUser { can_create_brain: me.can_create_brain, ..me.user };
                // Ids and slugs become file and folder names.
                if let Some(bad) =
                    brains.brains.iter().find(|b| !is_plain_name(&b.id) || !is_plain_name(&b.slug))
                {
                    return Err(Error::invalid(
                        "error-invalid",
                        format!("the server sent an unusable brain identifier: {:?}", bad.slug),
                    ));
                }
                tokio::task::spawn_blocking(move || {
                    host.identity(&user)?;
                    brains.brains.into_iter().map(|b| host.attach(&b).map(|replica| (b, replica))).collect()
                })
                .await
                .map_err(Error::internal)?
            }
            .await;
            let _ = tx.send(Cmd::Discovered(result));
        });
    }

    fn start_pass(&mut self, id: &str) {
        let Some(rep) = self.reps.get_mut(id) else { return };
        rep.dirty = false;
        rep.running = true;
        let (cfg, api, host, tx) = (self.cfg.clone(), self.api.clone(), self.host.clone(), self.tx.clone());
        let (brain, replica, rt) =
            (rep.brain.clone(), rep.replica.clone(), tokio::runtime::Handle::current());
        tokio::task::spawn_blocking(move || {
            let outcome = run_pass(&cfg, &api, &rt, &host, &brain, &replica);
            let _ = tx.send(Cmd::Passed { id: brain.id, outcome });
        });
    }

    fn start_detach(&mut self, id: &str) {
        let Some(rep) = self.reps.remove(id) else { return };
        self.unwatch(id);
        self.detaching += 1;
        let (cfg, api, host, tx) = (self.cfg.clone(), self.api.clone(), self.host.clone(), self.tx.clone());
        let rt = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            // Any doubt counts as unsynced: the files are then kept.
            let unsynced = client_for(&cfg, &api, &rt, &rep.brain, &rep.replica)
                .and_then(|client| client.local_status())
                .map(|status| status.pending > 0)
                .unwrap_or(true);
            if let Err(e) = host.detach(&rep.brain, unsynced) {
                tracing::warn!("cannot remove the replica of {}: {e}", rep.brain.slug);
            }
            let _ = std::fs::remove_file(state_path(&cfg.state_dir, &rep.brain.id));
            let _ = tx.send(Cmd::Detached);
        });
    }

    fn discovered(&mut self, result: Result<Vec<(RemoteBrain, Replica)>>) {
        self.discover_running = false;
        match result {
            Ok(list) => {
                tracing::debug!("the server answered: {} brains", list.len());
                self.back_online();
                self.error = None;
                let visible: HashSet<String> = list.iter().map(|(b, _)| b.id.clone()).collect();
                for (brain, replica) in list {
                    self.adopt(brain, replica);
                }
                let gone: Vec<String> =
                    self.reps.keys().filter(|id| !visible.contains(*id)).cloned().collect();
                for id in gone {
                    match self.reps.get_mut(&id) {
                        Some(rep) if rep.running => rep.gone = true,
                        _ => self.start_detach(&id),
                    }
                }
                self.save_brains();
            }
            Err(e) if is_network_error(&e) => {
                tracing::debug!("the server cannot be reached: {}", e.message);
                self.offline = true;
                self.schedule_retry();
            }
            Err(e) if e.kind == ErrorKind::Unauthorized => {
                // The session was closed on the server (password changed,
                // device revoked). Local data stays; syncing stops.
                self.unauthorized = true;
                self.error = Some("error-unauthorized".into());
            }
            Err(e) => {
                tracing::debug!("listing the brains failed: {} ({})", e.message, e.code);
                self.error = Some(e.code);
                self.schedule_retry();
            }
        }
    }

    fn passed(&mut self, id: &str, outcome: PassOutcome) {
        let Some(rep) = self.reps.get_mut(id) else { return };
        rep.running = false;
        rep.pending = outcome.pending;
        rep.notes = outcome.notes;
        let mut retry = false;
        let mut online = false;
        match outcome.error {
            Some(e) if is_network_error(&e) => {
                tracing::debug!(brain = %rep.brain.slug, "sync pass stopped, server unreachable: {}", e.message);
                rep.offline = true;
                retry = true;
            }
            Some(e) => {
                tracing::debug!(brain = %rep.brain.slug, "sync pass failed: {} ({})", e.message, e.code);
                rep.offline = false;
                online = outcome.synced;
                // The brain may be gone or the token refused: the discovery
                // tells which, and what to do about it.
                if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Forbidden | ErrorKind::Unauthorized) {
                    self.discover_dirty = true;
                }
                retry = true;
                rep.error = Some(e.code);
            }
            None => {
                rep.offline = false;
                online = true;
                rep.last_sync = Some(memex_core::now());
                rep.error = outcome.problems.keys().next().cloned();
            }
        }
        let gone = rep.gone;
        if online {
            self.back_online();
        } else if retry {
            if self.reps.get(id).is_some_and(|r| r.offline) {
                self.offline = true;
            }
            self.schedule_retry();
        }
        if gone {
            self.start_detach(id);
        }
    }

    /// Starts whatever is due and not already running.
    fn pump(&mut self) {
        if self.unauthorized {
            return;
        }
        if self.discover_dirty && !self.discover_running {
            self.start_discovery();
        }
        let due: Vec<String> = self
            .reps
            .iter()
            .filter(|(_, r)| r.dirty && !r.running && !r.gone)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.start_pass(&id);
        }
    }

    fn quiescent(&self) -> bool {
        let busy = self.discover_running || self.detaching > 0 || self.reps.values().any(|r| r.running);
        let due = self.discover_dirty || self.reps.values().any(|r| r.dirty && !r.gone);
        !busy && (!due || self.unauthorized)
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        // Replicas known from the last run are usable before the server
        // answers, and stay so offline.
        let known: Vec<RemoteBrain> = std::fs::read(self.cfg.state_dir.join("brains.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let host = self.host.clone();
        let attached = tokio::task::spawn_blocking(move || {
            known
                .into_iter()
                .filter_map(|b| host.attach(&b).ok().map(|replica| (b, replica)))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for (brain, replica) in attached {
            self.adopt(brain, replica);
        }
        self.discover_dirty = true;

        let mut poll = tokio::time::interval(self.cfg.tuning.poll);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        poll.tick().await;
        let mut stopping: Option<oneshot::Sender<()>> = None;
        loop {
            if stopping.is_none() {
                self.pump();
            }
            self.publish();
            if self.quiescent() {
                for waiter in self.waiters.drain(..) {
                    let _ = waiter.send(());
                }
            }
            let busy = self.discover_running || self.detaching > 0 || self.reps.values().any(|r| r.running);
            // The request to stop is kept until the passes in flight have
            // ended: whoever asked may move or remove the folders next.
            if !busy {
                if let Some(done) = stopping.take() {
                    let _ = done.send(());
                    return;
                }
            }
            let retry_at = self.retry_at;
            let retry = async {
                match retry_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(Cmd::Discover) => self.discover_dirty = true,
                    Some(Cmd::Brain(id)) | Some(Cmd::Fs(id)) => match self.reps.get_mut(&id) {
                        Some(rep) => rep.dirty = true,
                        // A brain the engine has not heard of yet.
                        None => self.discover_dirty = true,
                    },
                    Some(Cmd::All) => self.all_dirty(),
                    Some(Cmd::WsUp) => {
                        tracing::debug!("event stream connected");
                        // Back in touch: catch up now rather than at the
                        // next retry.
                        self.back_online();
                        self.all_dirty();
                    }
                    // Find out quickly whether the server is really gone.
                    Some(Cmd::WsDown) => {
                        tracing::debug!("event stream lost");
                        self.discover_dirty = true;
                    }
                    Some(Cmd::Now(waiter)) => {
                        self.all_dirty();
                        self.waiters.push(waiter);
                    }
                    Some(Cmd::Discovered(result)) => self.discovered(result),
                    Some(Cmd::Passed { id, outcome }) => self.passed(&id, outcome),
                    Some(Cmd::Detached) => {
                        self.detaching = self.detaching.saturating_sub(1);
                        self.save_brains();
                    }
                    Some(Cmd::Shutdown(done)) => stopping = Some(done),
                },
                _ = poll.tick() => self.all_dirty(),
                _ = retry => {
                    self.retry_at = None;
                    self.all_dirty();
                }
            }
        }
    }
}

/// True for names that are safe as a single path component whatever the
/// platform: the server chooses brain ids and slugs, and a replica must not
/// end up outside its folder because of them.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !name.starts_with('-')
}

/// TLS settings of the event stream: the bundled public roots, with an
/// explicitly chosen crypto provider so that the choice does not depend on
/// which other crates happen to be linked in.
fn tls_config(extra_roots: &[Vec<u8>]) -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for der in extra_roots {
        roots.add(rustls::pki_types::CertificateDer::from(der.clone())).map_err(Error::internal)?;
    }
    let config =
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(Error::internal)?
            .with_root_certificates(roots)
            .with_no_client_auth();
    Ok(Arc::new(config))
}

/// `ws://…/api/v1/events` for an `http://` server, `wss://` for `https://`.
fn events_url(server: &str) -> String {
    let base = match server.strip_prefix("https://") {
        Some(rest) => format!("wss://{rest}"),
        None => format!("ws://{}", server.strip_prefix("http://").unwrap_or(server)),
    };
    format!("{base}/api/v1/events")
}

/// Follows the server's event stream, reconnecting for ever.
async fn listen(cfg: ManagerConfig, tx: mpsc::UnboundedSender<Cmd>) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message;
    // The server pings every 25 s: a longer silence means a dead connection.
    const SILENCE: Duration = Duration::from_secs(70);
    let mut delay = cfg.tuning.backoff_min;
    loop {
        let connected = async {
            let mut request = events_url(&cfg.server_url).into_client_request().map_err(network)?;
            let bearer = format!("Bearer {}", cfg.token).parse().map_err(network)?;
            request.headers_mut().insert("authorization", bearer);
            let connector = tokio_tungstenite::Connector::Rustls(tls_config(&cfg.tuning.extra_roots)?);
            let connecting =
                tokio_tungstenite::connect_async_tls_with_config(request, None, false, Some(connector));
            match tokio::time::timeout(cfg.tuning.connect_timeout, connecting).await {
                Ok(Ok((stream, _))) => Ok(stream),
                Ok(Err(e)) => Err(network(e)),
                Err(_) => Err(network("timed out")),
            }
        }
        .await;
        if let Ok(mut stream) = connected {
            delay = cfg.tuning.backoff_min;
            if tx.send(Cmd::WsUp).is_err() {
                return;
            }
            while let Ok(Some(Ok(message))) = tokio::time::timeout(SILENCE, stream.next()).await {
                let Message::Text(text) = message else { continue };
                let Ok(event) = serde_json::from_str::<serde_json::Value>(text.as_str()) else { continue };
                let brain = event["brain_id"].as_str().map(str::to_string);
                let triggers = match (event["type"].as_str(), brain) {
                    (Some("changed"), Some(id)) => vec![Cmd::Brain(id)],
                    (Some("scope_changed"), Some(id)) => vec![Cmd::Brain(id), Cmd::Discover],
                    (Some("brains_changed"), _) => vec![Cmd::Discover],
                    (Some("resync"), _) => vec![Cmd::All],
                    _ => Vec::new(),
                };
                if triggers.into_iter().any(|cmd| tx.send(cmd).is_err()) {
                    return;
                }
            }
            if tx.send(Cmd::WsDown).is_err() {
                return;
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(cfg.tuning.backoff_max);
    }
}

/// Turns raw file system events into one trigger per brain and quiet period.
async fn debounce(
    mut events: mpsc::UnboundedReceiver<String>,
    tx: mpsc::UnboundedSender<Cmd>,
    quiet: Duration,
) {
    let waiting: Arc<Mutex<HashSet<String>>> = Arc::default();
    while let Some(id) = events.recv().await {
        if !waiting.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone()) {
            continue;
        }
        let (waiting, tx) = (waiting.clone(), tx.clone());
        tokio::spawn(async move {
            tokio::time::sleep(quiet).await;
            waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            let _ = tx.send(Cmd::Fs(id));
        });
    }
}

/// Watches replica folders. Changes to files that are never synced (our own
/// temporary files, editor swap files) are dropped here, so that a pass
/// writing to a replica does not wake itself up for ever.
fn watcher(roots: Roots, events: mpsc::UnboundedSender<String>) -> Option<notify::RecommendedWatcher> {
    let handler = move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        let roots = roots.lock().unwrap_or_else(|p| p.into_inner());
        for path in &event.paths {
            let Some((root, id)) = roots.iter().find(|(root, _)| path.starts_with(root)) else { continue };
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel: Vec<String> =
                rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            if rel.is_empty() || !is_ignored(&rel.join("/")) {
                let _ = events.send(id.clone());
            }
        }
    };
    match notify::recommended_watcher(handler) {
        Ok(watcher) => Some(watcher),
        Err(e) => {
            tracing::warn!("file watching is unavailable, falling back to polling: {e}");
            None
        }
    }
}

/// A folder watched outside of any sync: dropping it stops the watch.
pub struct FolderWatch(#[allow(dead_code)] notify::RecommendedWatcher);

/// Watches `root` and everything under it. `on_change` receives the path,
/// relative to `root`, of each file or folder that was created, changed,
/// renamed or removed. `None` when the system offers no file watching:
/// the caller then relies on polling.
pub fn watch_folder(root: &Path, on_change: impl Fn(&Path) + Send + 'static) -> Option<FolderWatch> {
    let base = root.to_path_buf();
    let handler = move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        for path in &event.paths {
            if let Ok(rel) = path.strip_prefix(&base) {
                on_change(rel);
            }
        }
    };
    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!("file watching is unavailable, falling back to polling: {e}");
            return None;
        }
    };
    if let Err(e) = watcher.watch(root, notify::RecursiveMode::Recursive) {
        tracing::warn!("cannot watch {}: {e}", root.display());
        return None;
    }
    Some(FolderWatch(watcher))
}

/// Handle on a running engine.
pub struct SyncManager {
    tx: mpsc::UnboundedSender<Cmd>,
    state: watch::Receiver<SyncOverview>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for SyncManager {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl SyncManager {
    /// Starts the engine. Must be called inside a Tokio runtime.
    pub fn start(config: ManagerConfig, host: Arc<dyn ReplicaHost>) -> Result<SyncManager> {
        std::fs::create_dir_all(&config.state_dir)?;
        let http = config
            .tuning
            .http_client()?
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(Error::internal)?;
        let api = Api {
            http,
            server: config.server_url.trim_end_matches('/').to_string(),
            token: config.token.clone(),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let (state_tx, state) = watch::channel(SyncOverview::default());
        let (fs_tx, fs_rx) = mpsc::unbounded_channel();
        let roots: Roots = Arc::default();
        let engine = Engine {
            host,
            api,
            tx: tx.clone(),
            reps: BTreeMap::new(),
            discover_dirty: false,
            discover_running: false,
            detaching: 0,
            offline: false,
            error: None,
            unauthorized: false,
            backoff: config.tuning.backoff_min,
            retry_at: None,
            waiters: Vec::new(),
            state: state_tx,
            watcher: watcher(roots.clone(), fs_tx),
            roots,
            cfg: config.clone(),
        };
        let tasks = vec![
            tokio::spawn(debounce(fs_rx, tx.clone(), config.tuning.debounce)),
            tokio::spawn(listen(config, tx.clone())),
            tokio::spawn(engine.run(rx)),
        ];
        Ok(SyncManager { tx, state, tasks })
    }

    /// The current sync state.
    pub fn state(&self) -> SyncOverview {
        self.state.borrow().clone()
    }

    /// Follows the sync state.
    pub fn subscribe(&self) -> watch::Receiver<SyncOverview> {
        self.state.clone()
    }

    /// Asks for a pass on one brain (id), or on everything, without waiting.
    pub fn nudge(&self, brain: Option<&str>) {
        let _ = self.tx.send(match brain {
            Some(id) => Cmd::Brain(id.to_string()),
            None => Cmd::All,
        });
    }

    /// Refreshes the list of brains and syncs all of them, returning when
    /// the engine has nothing left to do (or cannot reach the server).
    pub async fn sync_now(&self) {
        let (done, wait) = oneshot::channel();
        if self.tx.send(Cmd::Now(done)).is_ok() {
            let _ = wait.await;
        }
    }

    /// Stops the engine once the passes in flight have ended; each of them
    /// saves its own state.
    pub async fn shutdown(&self) {
        let (done, wait) = oneshot::channel();
        if self.tx.send(Cmd::Shutdown(done)).is_ok() {
            // A pass stuck on a dead connection ends with its HTTP timeout
            // at the latest; do not hold the application that long.
            let _ = tokio::time::timeout(Duration::from_secs(30), wait).await;
        }
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_stream_address() {
        assert_eq!(events_url("https://memex.example"), "wss://memex.example/api/v1/events");
        assert_eq!(events_url("http://127.0.0.1:8080"), "ws://127.0.0.1:8080/api/v1/events");
    }

    #[test]
    fn brain_identifiers_must_be_plain_names() {
        for good in ["agency", "mon-agence-2", "0198a1b2c3d4"] {
            assert!(is_plain_name(good));
        }
        for bad in ["", "..", "../x", "a/b", "a\\b", ".hidden", "-rf", "nul:", "a b"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn tls_settings_build_without_a_process_wide_provider() {
        assert!(tls_config(&[]).is_ok());
        assert!(tls_config(&[b"not a certificate".to_vec()]).is_err());
    }
}
