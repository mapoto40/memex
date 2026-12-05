//! A space at run time: the local instance of one account on one server,
//! or of this device alone, with what keeps it in step.

use crate::host::Host;
use crate::local::{self, LocalWatch};
use crate::secrets::{self, SecretStore};
use crate::settings::SpaceSettings;
use crate::Core;
use anyhow::{Context, Result};
use memex_api::state::DesktopMode;
use memex_api::{ApiOptions, AppState};
use memex_auth::accounts;
use memex_core::User;
use memex_service::{Service, ServiceOptions};
use memex_sync::manager::{ManagerConfig, SyncManager};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// A session on the server of a space. The address and the token are
/// kept together: a token is only ever sent to the server it came from.
pub(crate) struct Active {
    pub server_url: String,
    pub token: String,
    pub manager: SyncManager,
    /// Forwards the engine's state to [`crate::DesktopState`].
    forwarder: tokio::task::JoinHandle<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

pub(crate) struct Space {
    pub id: String,
    /// The Local space: no server, no account.
    pub local: bool,
    pub svc: Arc<Service>,
    pub host: Arc<Host>,
    /// The local Memex API of the space, behind the front.
    pub inner: axum::Router,
    /// The Local space as AI clients see it: its public address is the
    /// one each request was addressed to, which the endpoint for AI
    /// clients states in the forwarding headers it sets itself.
    pub surface: Option<axum::Router>,
    /// Holds the token of this space and of no other.
    pub secrets: Box<dyn SecretStore>,
    sync_dir: PathBuf,
    active: RwLock<Option<Arc<Active>>>,
    /// The loop of the Local space, while it runs.
    watch: tokio::sync::Mutex<Option<LocalWatch>>,
    /// Session of the local account, injected into local API requests.
    /// Present while the space is signed in, or is the running Local one.
    session: RwLock<Option<String>>,
    /// Read by the local `/api/v1/status`.
    connected: Arc<AtomicBool>,
    running_local: Arc<AtomicBool>,
}

impl Space {
    pub fn active(&self) -> Option<Arc<Active>> {
        self.active.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn session(&self) -> Option<String> {
        self.session.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn is_running_local(&self) -> bool {
        self.running_local.load(Ordering::Relaxed)
    }
}

impl Core {
    /// Opens the local instance of a space. Nothing syncs yet.
    pub(crate) fn open_space(self: &Arc<Self>, described: &SpaceSettings) -> Result<Arc<Space>> {
        let app = &self.config.app_data_dir;
        let svc = Arc::new(
            Service::open_with(ServiceOptions {
                data_dir: described.data_dir(app),
                brains_dir: Some(described.brains_dir(&self.notes_dir())),
            })
            .with_context(|| {
                format!("cannot open the local data in {}", described.data_dir(app).display())
            })?,
        );
        let connected = Arc::new(AtomicBool::new(false));
        let running_local = Arc::new(AtomicBool::new(false));
        let mode = || Some(DesktopMode { connected: connected.clone(), local: running_local.clone() });
        let inner =
            memex_api::app(AppState::new(svc.clone(), ApiOptions { desktop: mode(), ..Default::default() }));
        let surface = described.is_local().then(|| {
            memex_api::app(AppState::new(
                svc.clone(),
                ApiOptions { trusted_proxy: true, desktop: mode(), ..Default::default() },
            ))
        });
        // The engine reports account changes from its own threads.
        let on_identity = {
            let (core, id) = (Arc::downgrade(self), described.id.clone());
            Box::new(move |user: &User| {
                let Some(core) = core.upgrade() else { return };
                if let Err(e) = core.update_space(&id, |s| s.user = Some(user.clone())) {
                    tracing::warn!("cannot save settings: {e}");
                }
                core.publish();
            })
        };
        Ok(Arc::new(Space {
            id: described.id.clone(),
            local: described.is_local(),
            host: Arc::new(Host::new(svc.clone(), on_identity)),
            svc,
            inner,
            surface,
            secrets: secrets::open(self.config.secret_store, &described.secrets_dir(app)),
            sync_dir: described.sync_dir(app),
            active: RwLock::new(None),
            watch: tokio::sync::Mutex::new(None),
            session: RwLock::new(None),
            connected,
            running_local,
        }))
    }

    /// Starts syncing a space for the account in its settings, with
    /// `token`.
    pub(crate) async fn activate(self: &Arc<Self>, space: &Arc<Space>, token: String) -> Result<()> {
        let described = self.space_settings(&space.id).context("no such space")?;
        let (Some(server_url), Some(user)) = (described.server_url, described.user) else {
            anyhow::bail!("no account to activate");
        };
        let host = space.host.clone();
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
                device_id: self.settings().device_id,
                device_name: crate::device_name(),
                state_dir: space.sync_dir.clone(),
                tuning: self.tuning.clone(),
            },
            space.host.clone(),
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
        *space.session.write().unwrap_or_else(|p| p.into_inner()) = Some(local_session);
        *space.active.write().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(active));
        space.connected.store(true, Ordering::Relaxed);
        self.publish();
        Ok(())
    }

    /// Opens a new session for the local account of a space. Sessions
    /// expire after a month; an app left running longer simply gets
    /// another one.
    pub(crate) async fn renew_local_session(&self, space: &Arc<Space>) {
        let Some(user) = self.space_settings(&space.id).and_then(|s| s.user) else { return };
        let svc = space.svc.clone();
        let opened =
            tokio::task::spawn_blocking(move || accounts::open_session(&svc.store, &user, "desktop")).await;
        if let Ok(Ok(session)) = opened {
            let mut current = space.session.write().unwrap_or_else(|p| p.into_inner());
            if current.is_some() {
                *current = Some(session);
            }
        }
    }

    /// Starts the Local space for the identity in its settings.
    pub(crate) async fn activate_local(self: &Arc<Self>, space: &Arc<Space>) -> Result<()> {
        let Some(user) = self.space_settings(&space.id).and_then(|s| s.user) else {
            anyhow::bail!("no local identity to start with");
        };
        let host = space.host.clone();
        let session = tokio::task::spawn_blocking(move || {
            // Nothing limits the only person there is.
            host.set_user(&user, true)?;
            host.svc.store.delete_user_sessions(&user.id)?;
            accounts::open_session(&host.svc.store, &user, "desktop")
        })
        .await??;
        let watch = local::start(space.host.clone(), &self.tuning);
        *space.watch.lock().await = Some(watch);
        *space.session.write().unwrap_or_else(|p| p.into_inner()) = Some(session);
        space.running_local.store(true, Ordering::Relaxed);
        // AI access comes back as the user left it; a tunnel never does.
        self.ai_start().await;
        self.publish();
        Ok(())
    }

    /// Stops the loop of the Local space. Settings and brains are
    /// untouched.
    pub(crate) async fn deactivate_local(&self, space: &Arc<Space>) -> bool {
        let Some(watch) = space.watch.lock().await.take() else { return false };
        self.ai_stop().await;
        space.running_local.store(false, Ordering::Relaxed);
        *space.session.write().unwrap_or_else(|p| p.into_inner()) = None;
        watch.shutdown().await;
        true
    }

    /// Stops syncing a space and forgets its session in memory. The
    /// stored token and the replicas are untouched.
    pub(crate) async fn deactivate(&self, space: &Arc<Space>) -> Option<Arc<Active>> {
        let active = space.active.write().unwrap_or_else(|p| p.into_inner()).take()?;
        space.connected.store(false, Ordering::Relaxed);
        *space.session.write().unwrap_or_else(|p| p.into_inner()) = None;
        active.manager.shutdown().await;
        Some(active)
    }
}
