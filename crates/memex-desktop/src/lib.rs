//! Headless core of the Memex desktop app.
//!
//! The desktop app is a local, single-user Memex instance plus a sync
//! engine:
//!
//! - the real stack (`memex-service` + `memex-api`) runs over a local data
//!   folder, with the brain folders in a place the user can see, so the web
//!   interface works unchanged and offline;
//! - `memex-sync` keeps a replica of every brain the account can see on the
//!   remote server in step with it;
//! - a thin front on `127.0.0.1` guards the local API, signs the single
//!   local user in implicitly, relays account and administration requests
//!   to the remote server and exposes the `desktop` endpoints.
//!
//! In Local mode there is no server and no sync engine: the brains of the
//! local instance are the only copy, and a watcher records what other
//! programs change in their folders. Connecting to a server later hands
//! those brains to it (see [`adopt`]). AI assistants reach them through a
//! separate loopback endpoint, off until the user turns it on (see [`ai`]).
//!
//! The shell (window, tray icon) only uses [`Desktop`]. See
//! `docs/desktop.md`.

mod adopt;
mod ai;
mod approvals;
mod front;
mod host;
mod local;
mod remote;
pub mod secrets;
mod settings;
mod tunnel;

pub use memex_core::OFFICIAL_INSTANCE_URL;
pub use memex_sync::manager::{BrainSync, SyncOverview, SyncStatus, Tuning};
pub use secrets::SecretStoreKind;

use anyhow::{Context, Result};
use host::Host;
use memex_api::state::DesktopMode;
use memex_api::{ApiOptions, AppState};
use memex_auth::accounts;
use memex_core::User;
use memex_service::{Service, ServiceOptions};
use memex_sync::manager::{ManagerConfig, SyncManager};
use remote::{Failure, Onboarding};
use secrets::SecretStore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use settings::Settings;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::watch;

/// How to start the core.
#[derive(Debug, Clone)]
pub struct DesktopConfig {
    /// Folder for the app's internals: database, histories, search indexes,
    /// sync state, settings (the OS application data folder).
    pub app_data_dir: PathBuf,
    /// Where replicas go unless the user chose another folder (`~/Memex`).
    pub default_brains_dir: PathBuf,
    /// Accept plain `http://` servers that are not on the local network.
    pub allow_insecure: bool,
    pub secret_store: SecretStoreKind,
    /// Version of the app, as shown in the interface.
    pub app_version: String,
    /// The instance offered as "Hosted by OpenMemex":
    /// [`OFFICIAL_INSTANCE_URL`], except in tests.
    pub hosted_url: String,
    /// The `cloudflared` to run for a tunnel, and no other. `None`: the
    /// one installed on the device (`PATH` and the usual places).
    pub cloudflared: Option<PathBuf>,
}

/// What the app works with: the official instance, a server whose address
/// the user typed, or nothing but this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMode {
    Hosted,
    SelfHosted,
    /// No server and no account: the notes exist on this device only.
    Local,
}

impl ServerMode {
    /// The mode a server address stands for (never `Local`). The address
    /// alone decides, so that typing the official address by hand is the
    /// hosted mode too.
    pub fn of(server_url: &str, hosted_url: &str) -> ServerMode {
        if same_server(server_url, hosted_url) {
            ServerMode::Hosted
        } else {
            ServerMode::SelfHosted
        }
    }
}

/// Whether two addresses name the same server: scheme, host and port,
/// whatever the case of the host or a trailing slash.
fn same_server(a: &str, b: &str) -> bool {
    let origin = |text: &str| {
        url::Url::parse(text.trim())
            .ok()
            .filter(|u| u.host().is_some())
            .map(|u| (u.origin().ascii_serialization(), u.path().trim_end_matches('/').to_string()))
    };
    match (origin(a), origin(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// The connected account, as shown in the interface.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DesktopUser {
    pub name: String,
    pub email: String,
}

/// Everything the interface and the shell need to know about the app.
/// Same shape as `GET /api/v1/desktop/state`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DesktopState {
    /// Always true: tells the interface it runs in the desktop app.
    pub desktop: bool,
    /// Linked to an account on a server. False in Local mode.
    pub connected: bool,
    pub server_url: Option<String>,
    /// What `server_url` is: the official instance or a self-hosted server;
    /// `local` when the app works without a server.
    pub mode: Option<ServerMode>,
    /// Address of the official instance, for the connection screen.
    pub hosted_url: String,
    /// The connected account; in Local mode, the name this device signs
    /// its changes with (no e-mail address).
    pub user: Option<DesktopUser>,
    /// The folder holding one sub-folder per brain.
    pub local_folder: String,
    pub version: String,
    /// Language of the account (`en`, `fr`), for the shell's own texts
    /// (tray menu, dialogs). `en` until an account is connected.
    pub language: String,
    pub sync: SyncOverview,
}

/// A connection to an account on a server.
struct Active {
    server_url: String,
    token: String,
    manager: SyncManager,
    /// Forwards the engine's state to [`DesktopState`].
    forwarder: tokio::task::JoinHandle<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

pub(crate) struct Core {
    config: DesktopConfig,
    tuning: Tuning,
    svc: Arc<Service>,
    host: Arc<Host>,
    /// The local Memex API, behind the front.
    inner: axum::Router,
    settings: Arc<Mutex<Settings>>,
    secrets: Box<dyn SecretStore>,
    http: reqwest::Client,
    active: RwLock<Option<Arc<Active>>>,
    /// The loop of Local mode, while the app runs in it.
    local: tokio::sync::Mutex<Option<local::LocalWatch>>,
    /// Session of the local account, injected into local API requests.
    /// Present while the app is connected or in Local mode.
    session: RwLock<Option<String>>,
    /// Read by the local `/api/v1/status`.
    connected: Arc<AtomicBool>,
    in_local_mode: Arc<AtomicBool>,
    state: watch::Sender<DesktopState>,
    /// Serializes connect, disconnect and settings changes.
    ops: tokio::sync::Mutex<()>,
    /// Held shared by every local request and exclusively while replicas
    /// are moved or removed, so that nothing reads or writes a folder that
    /// is changing place.
    layout: tokio::sync::RwLock<()>,
    /// Per-launch secret every request to the local API must carry.
    secret: String,
    addr: SocketAddr,
    /// Local mode: the endpoint for AI clients.
    ai: Arc<ai::Ai>,
}

/// Body of `POST /api/v1/desktop/connect`.
#[derive(Debug, Deserialize)]
pub(crate) struct ConnectRequest {
    /// `hosted`: the official instance, whatever `server_url` says.
    /// `self_hosted` or absent: the address in `server_url`.
    /// `local`: no server; only `name` and `locale` are read.
    mode: Option<ServerMode>,
    #[serde(default)]
    server_url: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    name: Option<String>,
    /// Language of the interface, for Local mode (`en`, `fr`).
    locale: Option<String>,
    /// Invitation token, or the whole invitation link.
    invitation: Option<String>,
    setup_key: Option<String>,
}

fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let host = host.trim();
    if host.is_empty() {
        "Memex Desktop".to_string()
    } else {
        format!("Memex Desktop ({host})")
    }
}

impl Core {
    fn settings(&self) -> Settings {
        self.settings.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        let mut settings = self.settings.lock().unwrap_or_else(|p| p.into_inner());
        change(&mut settings);
        settings.save(&self.config.app_data_dir.join("desktop.json"))
    }

    fn active(&self) -> Option<Arc<Active>> {
        self.active.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn session(&self) -> Option<String> {
        self.session.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn is_local(&self) -> bool {
        self.in_local_mode.load(Ordering::Relaxed)
    }

    fn sync_state_dir(&self) -> PathBuf {
        self.config.app_data_dir.join("sync")
    }

    fn compute_state(&self) -> DesktopState {
        let settings = self.settings();
        let active = self.active();
        let local = self.is_local();
        let mode = match &active {
            Some(a) => Some(ServerMode::of(&a.server_url, &self.config.hosted_url)),
            None => local.then_some(ServerMode::Local),
        };
        DesktopState {
            desktop: true,
            connected: active.is_some(),
            mode,
            server_url: active.as_ref().map(|a| a.server_url.clone()),
            hosted_url: self.config.hosted_url.clone(),
            language: settings.user.as_ref().map(|u| u.locale.clone()).unwrap_or_else(|| "en".into()),
            user: mode.and(settings.user).map(|u| DesktopUser { name: u.name, email: u.email }),
            local_folder: self.svc.brains_dir().display().to_string(),
            version: self.config.app_version.clone(),
            sync: active.as_ref().map(|a| a.manager.state()).unwrap_or_default(),
        }
    }

    fn publish(&self) {
        let state = self.compute_state();
        self.state.send_if_modified(|current| {
            let changed = *current != state;
            if changed {
                *current = state;
            }
            changed
        });
    }

    /// Starts syncing for the account in the settings, with `token`.
    async fn activate(self: &Arc<Self>, token: String) -> Result<()> {
        let settings = self.settings();
        let (Some(server_url), Some(user)) = (settings.server_url, settings.user) else {
            anyhow::bail!("no account to activate");
        };
        let host = self.host.clone();
        let local_user = user.clone();
        let local_session = tokio::task::spawn_blocking(move || {
            host.set_user(&local_user, false)?;
            // Sessions of earlier launches are of no use any more.
            host.svc.store.delete_user_sessions(&local_user.id)?;
            accounts::open_session(&host.svc.store, &local_user, "desktop")
        })
        .await??;
        let manager = SyncManager::start(
            ManagerConfig {
                server_url: server_url.clone(),
                token: token.clone(),
                device_id: settings.device_id,
                device_name: device_name(),
                state_dir: self.sync_state_dir(),
                tuning: self.tuning.clone(),
            },
            self.host.clone(),
        )?;
        let mut overview = manager.subscribe();
        let core = Arc::downgrade(self);
        let forwarder = tokio::spawn(async move {
            while overview.changed().await.is_ok() {
                match core.upgrade() {
                    Some(core) => core.publish(),
                    None => return,
                }
            }
        });
        let active = Active { server_url, token, manager, forwarder };
        *self.session.write().unwrap_or_else(|p| p.into_inner()) = Some(local_session);
        *self.active.write().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(active));
        self.connected.store(true, Ordering::Relaxed);
        self.publish();
        Ok(())
    }

    /// Opens a new session for the local account. Sessions expire after a
    /// month; an app left running longer simply gets another one.
    async fn renew_local_session(&self) {
        let Some(user) = self.settings().user else { return };
        let svc = self.svc.clone();
        let opened =
            tokio::task::spawn_blocking(move || accounts::open_session(&svc.store, &user, "desktop")).await;
        if let Ok(Ok(session)) = opened {
            let mut current = self.session.write().unwrap_or_else(|p| p.into_inner());
            if current.is_some() {
                *current = Some(session);
            }
        }
    }

    /// Starts Local mode for the identity in the settings.
    async fn activate_local(self: &Arc<Self>) -> Result<()> {
        let Some(user) = self.settings().user else {
            anyhow::bail!("no local identity to start with");
        };
        let host = self.host.clone();
        let session = tokio::task::spawn_blocking(move || {
            // Nothing limits the only person there is.
            host.set_user(&user, true)?;
            host.svc.store.delete_user_sessions(&user.id)?;
            accounts::open_session(&host.svc.store, &user, "desktop")
        })
        .await??;
        let watch = local::start(self.host.clone(), &self.tuning);
        *self.local.lock().await = Some(watch);
        *self.session.write().unwrap_or_else(|p| p.into_inner()) = Some(session);
        self.in_local_mode.store(true, Ordering::Relaxed);
        // AI access comes back as the user left it; a tunnel never does.
        self.ai_start().await;
        self.publish();
        Ok(())
    }

    /// Stops the loop of Local mode. Settings and brains are untouched.
    async fn deactivate_local(&self) -> bool {
        let Some(watch) = self.local.lock().await.take() else { return false };
        self.ai_stop().await;
        self.in_local_mode.store(false, Ordering::Relaxed);
        *self.session.write().unwrap_or_else(|p| p.into_inner()) = None;
        watch.shutdown().await;
        true
    }

    /// Enters Local mode: creates the identity of this device the first
    /// time, and resumes with the same brains afterwards.
    async fn enter_local(
        self: &Arc<Self>,
        name: Option<&str>,
        locale: Option<&str>,
    ) -> Result<DesktopState, Failure> {
        if self.is_local() {
            return Ok(self.compute_state());
        }
        let previous = self.settings();
        if !previous.adopting.is_empty() {
            return Err(Failure::new(
                axum::http::StatusCode::CONFLICT,
                "error-adopt-unfinished",
                "the brains of this device are being moved to a server; connect to it to finish",
            ));
        }
        if !previous.local {
            // Replicas left by an account are not this device's own notes:
            // their files are kept aside, as for any other account.
            self.retire_replicas(true).await.map_err(Failure::internal)?;
            self.secrets.clear().map_err(Failure::internal)?;
            let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Local");
            let locale = match locale.map(str::trim) {
                Some(code @ ("en" | "fr")) => code.to_string(),
                _ => previous.user.as_ref().map(|u| u.locale.clone()).unwrap_or_else(|| "en".into()),
            };
            let user = User {
                id: memex_core::new_id(),
                email: String::new(),
                name: name.chars().take(100).collect(),
                // Owner of what it creates, administrator of nothing.
                role: memex_core::Role::Member,
                locale,
                disabled: false,
                created_at: memex_core::now(),
            };
            self.update_settings(|s| {
                s.server_url = None;
                s.user = Some(user);
                s.connected = false;
                s.local = true;
            })
            .map_err(Failure::internal)?;
        }
        self.activate_local().await.map_err(Failure::internal)?;
        Ok(self.compute_state())
    }

    /// Local mode: changes the name or the language of this device's
    /// identity. There is no address and no password to change.
    async fn update_local_profile(&self, name: Option<&str>, locale: Option<&str>) -> Result<User, Failure> {
        let Some(mut user) = self.settings().user else {
            return Err(Failure::internal("no local identity"));
        };
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 100 {
                return Err(Failure::invalid("the name must have 1 to 100 characters"));
            }
            user.name = name.to_string();
        }
        if let Some(code @ ("en" | "fr")) = locale.map(str::trim) {
            user.locale = code.to_string();
        }
        let (svc, wanted) = (self.svc.clone(), user.clone());
        tokio::task::spawn_blocking(move || svc.store.update_user(&wanted))
            .await
            .map_err(Failure::internal)??;
        self.update_settings(|s| s.user = Some(user.clone())).map_err(Failure::internal)?;
        self.publish();
        Ok(user)
    }

    /// Local mode: deletes a brain. Its folder is the only copy, so it is
    /// moved to the quarantine folder rather than destroyed.
    async fn delete_local_brain(&self, name: &str) -> Result<(), Failure> {
        let _shared = self.layout.read().await;
        let (host, name) = (self.host.clone(), name.to_string());
        tokio::task::spawn_blocking(move || -> memex_core::Result<()> {
            let brain =
                host.svc.store.get_brain(&name)?.ok_or_else(|| memex_core::Error::not_found("brain"))?;
            host.retire(&brain, true)
        })
        .await
        .map_err(Failure::internal)??;
        Ok(())
    }

    /// Stops syncing and forgets the connection in memory. The token and
    /// the replicas are untouched.
    async fn deactivate(&self) -> Option<Arc<Active>> {
        let active = self.active.write().unwrap_or_else(|p| p.into_inner()).take()?;
        self.connected.store(false, Ordering::Relaxed);
        *self.session.write().unwrap_or_else(|p| p.into_inner()) = None;
        active.manager.shutdown().await;
        Some(active)
    }

    /// Removes every replica from the local instance. With `keep`, folders
    /// that hold files are moved to the quarantine instead of being deleted.
    async fn retire_replicas(&self, keep: bool) -> Result<()> {
        let _exclusive = self.layout.write().await;
        let (host, sync_dir) = (self.host.clone(), self.sync_state_dir());
        tokio::task::spawn_blocking(move || -> Result<()> {
            for brain in host.svc.store.list_brains()? {
                host.retire(&brain, keep)?;
            }
            // Sync state describes replicas that no longer exist.
            let _ = std::fs::remove_dir_all(&sync_dir);
            Ok(())
        })
        .await?
    }

    async fn connect(self: &Arc<Self>, req: ConnectRequest) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        if self.active().is_some() {
            return Err(Failure::new(
                axum::http::StatusCode::CONFLICT,
                "error-already-connected",
                "already connected; disconnect first",
            ));
        }
        if req.mode == Some(ServerMode::Local) {
            return self.enter_local(req.name.as_deref(), req.locale.as_deref()).await;
        }
        let name = || match req.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => Ok(name.to_string()),
            _ => Err(Failure::invalid("a name is required to create the account")),
        };
        // Find the address that answers like a Memex server.
        let address = match req.mode {
            Some(ServerMode::Hosted) => self.config.hosted_url.as_str(),
            Some(ServerMode::SelfHosted) | Some(ServerMode::Local) | None => req.server_url.as_str(),
        };
        let mut server = None;
        let mut last = Failure::offline();
        for base in remote::candidate_urls(address, self.config.allow_insecure)? {
            let candidate = Onboarding { http: &self.http, base, patience: self.tuning.connect_timeout * 2 };
            match candidate.check().await {
                Ok(()) => {
                    server = Some(candidate);
                    break;
                }
                Err(e) => last = e,
            }
        }
        let Some(server) = server else { return Err(last) };

        match req.method.as_str() {
            "password" => {}
            "invitation" => {
                let token = remote::invitation_token(req.invitation.as_deref().unwrap_or_default());
                if token.is_empty() {
                    return Err(Failure::invalid("an invitation link or token is required"));
                }
                let body = json!({ "email": req.email, "name": name()?, "password": req.password });
                server.post(&format!("/invite/{token}"), &body).await?;
            }
            "setup_key" => {
                let key = req.setup_key.as_deref().map(str::trim).unwrap_or_default();
                if key.is_empty() {
                    return Err(Failure::invalid("the setup key is required"));
                }
                let body =
                    json!({ "key": key, "email": req.email, "name": name()?, "password": req.password });
                server.post("/auth/bootstrap", &body).await?;
            }
            _ => return Err(Failure::invalid("unknown connection method")),
        }
        let (user, token) = server.login(&req.email, &req.password, &device_name()).await?;

        let previous = self.settings();
        let resuming = previous.server_url.as_deref() == Some(server.base.as_str())
            && previous.user.as_ref().map(|u| u.id.as_str()) == Some(user.id.as_str());
        if !previous.adopting.is_empty() && !resuming {
            // Folders are half-way to another account: only that account
            // can finish. Nothing is touched for this one.
            server.logout(&token).await;
            return Err(Failure::new(
                axum::http::StatusCode::CONFLICT,
                "error-adopt-unfinished",
                "the brains of this device are being moved to another account; connect to that one",
            ));
        }
        let mut adopting = previous.adopting.clone();
        if previous.local {
            // The brains of Local mode are the only copy: they are handed
            // to the account, never set aside. A refusal leaves both sides
            // as they were.
            match adopt::prepare(self, &server, &token).await {
                Ok(plan) => adopting = plan,
                Err(refusal) => {
                    server.logout(&token).await;
                    return Err(refusal);
                }
            }
            // What AI clients were given concerned this device alone.
            self.ai_forget().await.map_err(Failure::internal)?;
            self.deactivate_local().await;
        } else if !resuming {
            // Replicas left by another account or another server are not
            // this account's to sync: keep their files aside rather than
            // mix them up.
            self.retire_replicas(true).await.map_err(Failure::internal)?;
        }
        self.secrets.set(&token).map_err(Failure::internal)?;
        self.update_settings(|s| {
            s.server_url = Some(server.base.clone());
            s.user = Some(user);
            s.connected = true;
            s.local = false;
            s.adopting = adopting;
        })
        .map_err(Failure::internal)?;
        self.finish_adoption().await.map_err(Failure::internal)?;
        self.activate(token).await.map_err(Failure::internal)?;
        // Give the first pass a moment, so the answer already lists the
        // brains; a large first sync simply continues in the background.
        if let Some(active) = self.active() {
            let _ = tokio::time::timeout(Duration::from_secs(5), active.manager.sync_now()).await;
        }
        Ok(self.compute_state())
    }

    /// Turns the local brains listed in the settings into replicas of the
    /// brains created for them. Safe to repeat: each step looks at what is
    /// already done.
    async fn finish_adoption(&self) -> Result<()> {
        let settings = self.settings();
        let (Some(user), false) = (settings.user, settings.adopting.is_empty()) else { return Ok(()) };
        {
            let _exclusive = self.layout.write().await;
            let (host, items) = (self.host.clone(), settings.adopting);
            tokio::task::spawn_blocking(move || adopt::finish(&host, &user, &items)).await??;
        }
        self.update_settings(|s| s.adopting.clear())
    }

    async fn disconnect(self: &Arc<Self>, remove_local_data: bool) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        if self.is_local() || (self.active().is_none() && self.settings().local) {
            // There is no server to leave, and the brains are the only
            // copy: nothing here may remove them in one click.
            return Err(Failure::new(
                axum::http::StatusCode::CONFLICT,
                "error-local-mode",
                "there is no server to disconnect from in Local mode",
            ));
        }
        if let Some(active) = self.deactivate().await {
            // Closing the session on the server is a courtesy: offline, the
            // token is forgotten here all the same.
            let logout = self
                .http
                .post(format!("{}/api/v1/auth/logout", active.server_url))
                .bearer_auth(&active.token)
                .timeout(Duration::from_secs(5))
                .send();
            let _ = logout.await;
        }
        self.secrets.clear().map_err(Failure::internal)?;
        let svc = self.svc.clone();
        tokio::task::spawn_blocking(move || -> memex_core::Result<()> {
            for user in svc.store.list_users()? {
                svc.store.delete_user_sessions(&user.id)?;
            }
            Ok(())
        })
        .await
        .map_err(Failure::internal)??;
        if remove_local_data {
            self.retire_replicas(false).await.map_err(Failure::internal)?;
        }
        self.update_settings(|s| {
            s.connected = false;
            if remove_local_data {
                s.server_url = None;
                s.user = None;
            }
        })
        .map_err(Failure::internal)?;
        self.publish();
        Ok(self.compute_state())
    }

    /// Moves every replica to another folder.
    async fn move_local_folder(self: &Arc<Self>, wanted: &str) -> Result<DesktopState, Failure> {
        let _op = self.ops.lock().await;
        let conflict =
            |code: &str, message: &str| Failure::new(axum::http::StatusCode::CONFLICT, code, message);
        let target = PathBuf::from(wanted.trim());
        if !target.is_absolute() {
            return Err(Failure::invalid("the folder must be an absolute path"));
        }
        let current = self.svc.brains_dir();
        if target == current {
            return Ok(self.compute_state());
        }
        if target.starts_with(&current) {
            return Err(Failure::invalid("the new folder cannot be inside the current one"));
        }
        if target.is_file() {
            return Err(conflict("error-exists", "a file with this name already exists"));
        }
        // Syncing stops while folders change place, and resumes after.
        let token = self.deactivate().await.map(|active| active.token.clone());
        let was_local = self.deactivate_local().await;
        let moved = {
            let _exclusive = self.layout.write().await;
            let (svc, target) = (self.svc.clone(), target.clone());
            tokio::task::spawn_blocking(move || -> Result<(), Failure> {
                std::fs::create_dir_all(&target)
                    .map_err(|e| Failure::invalid(format!("cannot use this folder: {e}")))?;
                let mut names: Vec<String> = svc.store.list_brains()?.into_iter().map(|b| b.slug).collect();
                names.push(host::QUARANTINE.to_string());
                names.retain(|name| current.join(name).exists());
                if let Some(taken) = names.iter().find(|name| target.join(name).exists()) {
                    return Err(Failure::new(
                        axum::http::StatusCode::CONFLICT,
                        "error-exists",
                        format!("the new folder already contains {taken:?}"),
                    ));
                }
                let mut done: Vec<&String> = Vec::new();
                for name in &names {
                    if let Err(e) = host::move_dir(&current.join(name), &target.join(name)) {
                        // Put back what already moved: all or nothing.
                        for name in done {
                            let _ = host::move_dir(&target.join(name), &current.join(name));
                        }
                        return Err(Failure::invalid(format!("cannot move {name:?}: {e}")));
                    }
                    done.push(name);
                }
                svc.set_brains_dir(&target)?;
                Ok(())
            })
            .await
            .map_err(Failure::internal)?
        };
        if moved.is_ok() {
            self.update_settings(|s| s.local_folder = Some(target)).map_err(Failure::internal)?;
        }
        if let Some(token) = token {
            self.activate(token).await.map_err(Failure::internal)?;
        }
        if was_local {
            self.activate_local().await.map_err(Failure::internal)?;
        }
        self.publish();
        moved.map(|_| self.compute_state())
    }

    /// The server issued a new session for this device (password change):
    /// it replaces the app token everywhere.
    async fn adopt_token(self: &Arc<Self>, token: String) -> Result<()> {
        let _op = self.ops.lock().await;
        self.secrets.set(&token)?;
        if self.deactivate().await.is_some() {
            self.activate(token).await?;
        }
        Ok(())
    }
}

/// The running core of the desktop app.
pub struct Desktop {
    core: Arc<Core>,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Desktop {
    /// Starts the local instance, the local API front and the sync engine
    /// (if connected). Must be called inside a Tokio runtime.
    pub async fn start(config: DesktopConfig) -> Result<Desktop> {
        Self::start_with(config, Tuning::default()).await
    }

    /// Like [`Desktop::start`], with other timings for the sync engine.
    #[doc(hidden)]
    pub async fn start_with(config: DesktopConfig, tuning: Tuning) -> Result<Desktop> {
        std::fs::create_dir_all(&config.app_data_dir)
            .with_context(|| format!("cannot create {}", config.app_data_dir.display()))?;
        let settings_path = config.app_data_dir.join("desktop.json");
        let mut settings = Settings::load(&settings_path);
        if settings.device_id.is_empty() {
            settings.device_id = memex_core::new_id();
            settings.save(&settings_path)?;
        }
        let brains_dir = settings.local_folder.clone().unwrap_or_else(|| config.default_brains_dir.clone());
        let svc = Arc::new(
            Service::open_with(ServiceOptions {
                data_dir: config.app_data_dir.join("data"),
                brains_dir: Some(brains_dir.clone()),
            })
            .with_context(|| format!("cannot open the local data in {}", config.app_data_dir.display()))?,
        );
        let connected = Arc::new(AtomicBool::new(false));
        let in_local_mode = Arc::new(AtomicBool::new(false));
        let api_state = AppState::new(
            svc.clone(),
            ApiOptions {
                desktop: Some(DesktopMode { connected: connected.clone(), local: in_local_mode.clone() }),
                ..Default::default()
            },
        );
        let inner = memex_api::app(api_state);
        // The same instance as AI clients see it: its public address is
        // the one each request was addressed to, which the endpoint for
        // AI clients states in the forwarding headers it sets itself.
        let surface = memex_api::app(AppState::new(
            svc.clone(),
            ApiOptions {
                trusted_proxy: true,
                desktop: Some(DesktopMode { connected: connected.clone(), local: in_local_mode.clone() }),
                ..Default::default()
            },
        ));
        let ai = Arc::new(ai::Ai::new(surface, &config.app_data_dir));

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let secrets = secrets::open(config.secret_store, &config.app_data_dir);
        let settings = Arc::new(Mutex::new(settings));
        // The engine reports account changes from its own threads; the
        // state is refreshed through this slot once the core exists.
        let core_slot: Arc<std::sync::OnceLock<std::sync::Weak<Core>>> = Arc::default();
        let on_identity = {
            let (settings, slot, path) = (settings.clone(), core_slot.clone(), settings_path.clone());
            Box::new(move |user: &User| {
                let mut settings = settings.lock().unwrap_or_else(|p| p.into_inner());
                settings.user = Some(user.clone());
                if let Err(e) = settings.save(&path) {
                    tracing::warn!("cannot save settings: {e}");
                }
                drop(settings);
                if let Some(core) = slot.get().and_then(|weak| weak.upgrade()) {
                    core.publish();
                }
            })
        };
        let host = Arc::new(Host::new(svc.clone(), on_identity));
        let http = tuning
            .http_client()?
            .timeout(Duration::from_secs(120))
            // Tokens travel in headers: never follow a redirect with them.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let (state, _) = watch::channel(DesktopState {
            desktop: true,
            connected: false,
            server_url: None,
            mode: None,
            hosted_url: config.hosted_url.clone(),
            user: None,
            local_folder: brains_dir.display().to_string(),
            version: config.app_version.clone(),
            language: "en".into(),
            sync: SyncOverview::default(),
        });
        let core = Arc::new(Core {
            config,
            tuning,
            svc,
            host,
            inner,
            settings,
            secrets,
            http,
            active: RwLock::new(None),
            local: tokio::sync::Mutex::new(None),
            session: RwLock::new(None),
            connected,
            in_local_mode,
            state,
            ops: tokio::sync::Mutex::new(()),
            layout: tokio::sync::RwLock::new(()),
            secret: hex::encode(rand::random::<[u8; 32]>()),
            addr,
            ai,
        });
        let _ = core_slot.set(Arc::downgrade(&core));

        // Resume the previous connection; offline, the replicas are usable
        // and syncing starts when the server answers.
        let resumed = core.settings();
        if resumed.connected {
            // A hand-over of local brains that was cut short is finished
            // before anything syncs.
            match core.finish_adoption().await {
                Err(e) => tracing::error!("cannot finish moving the local brains to the server: {e}"),
                Ok(()) => match core.secrets.get() {
                    Ok(Some(token)) => core.activate(token).await?,
                    Ok(None) => tracing::warn!("no stored token: the app starts disconnected"),
                    Err(e) => {
                        tracing::warn!("cannot read the stored token ({e}): the app starts disconnected")
                    }
                },
            }
        } else if resumed.local {
            core.activate_local().await?;
        }

        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let router = front::router(core.clone());
        let server = tokio::spawn(async move {
            let serving = axum::serve(listener, router).with_graceful_shutdown(async {
                let _ = stopped.await;
            });
            if let Err(e) = serving.await {
                tracing::error!("the local API stopped: {e}");
            }
        });
        Ok(Desktop { core, stop, server })
    }

    /// URL the shell must open: `http://127.0.0.1:<port>/desktop/enter?secret=…`.
    pub fn entry_url(&self) -> String {
        format!("http://{}/desktop/enter?secret={}", self.core.addr, self.core.secret)
    }

    /// Address of the local API.
    pub fn local_addr(&self) -> SocketAddr {
        self.core.addr
    }

    /// The current state, as `GET /api/v1/desktop/state` reports it.
    pub fn state(&self) -> DesktopState {
        self.core.compute_state()
    }

    /// Follows state changes (tray icon, badges).
    pub fn subscribe(&self) -> watch::Receiver<DesktopState> {
        self.core.state.subscribe()
    }

    /// Runs a sync pass now and waits for it to end.
    pub async fn sync_now(&self) {
        if let Some(active) = self.core.active() {
            active.manager.sync_now().await;
        }
    }

    /// Lets the passes in flight finish and save their state, then stops
    /// the sync engine and the local API.
    pub async fn shutdown(self) {
        let _op = self.core.ops.lock().await;
        self.core.deactivate().await;
        self.core.deactivate_local().await;
        let _ = self.stop.send(());
        // Open connections (the interface's event stream) would keep a
        // graceful stop waiting for ever.
        let mut server = self.server;
        if tokio::time::timeout(Duration::from_secs(2), &mut server).await.is_err() {
            server.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_decides_the_mode() {
        let official = OFFICIAL_INSTANCE_URL;
        assert_eq!(official, "https://app.openmemex.dev");
        for same in [
            official,
            "https://app.openmemex.dev/",
            "HTTPS://App.OpenMemex.dev",
            "https://app.openmemex.dev:443",
        ] {
            assert_eq!(ServerMode::of(same, official), ServerMode::Hosted, "{same}");
        }
        for other in [
            "https://memex.example.org",
            "http://app.openmemex.dev",
            "https://app.openmemex.dev:8443",
            "https://app.openmemex.dev.example.org",
            "https://app.openmemex.dev/other",
            "app.openmemex.dev",
            "",
        ] {
            assert_eq!(ServerMode::of(other, official), ServerMode::SelfHosted, "{other:?}");
        }
        // A test instance under a path, as a self-hosted server can be.
        assert_eq!(
            ServerMode::of("http://127.0.0.1:8080/memex/", "http://127.0.0.1:8080/memex"),
            ServerMode::Hosted
        );
    }

    #[test]
    fn modes_travel_as_snake_case() {
        assert_eq!(serde_json::to_string(&ServerMode::SelfHosted).unwrap(), "\"self_hosted\"");
        assert_eq!(serde_json::from_str::<ServerMode>("\"hosted\"").unwrap(), ServerMode::Hosted);
        assert_eq!(serde_json::from_str::<ServerMode>("\"local\"").unwrap(), ServerMode::Local);
        assert!(serde_json::from_str::<ServerMode>("\"cloud\"").is_err());
        // An address never stands for Local mode.
        assert_ne!(ServerMode::of("", OFFICIAL_INSTANCE_URL), ServerMode::Local);
    }
}
