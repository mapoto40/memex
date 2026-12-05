//! AI access in Local mode: the MCP endpoint of this device.
//!
//! A second listener, apart from the app's private API, serves what an AI
//! client needs and nothing else: OAuth discovery, client registration,
//! the token and revocation endpoints, the MCP endpoint and the page that
//! tells the user to approve in the app. It listens on the loopback
//! interface only, on a port kept from one launch to the next, and only
//! while the user keeps AI access on.
//!
//! Nothing on this listener can approve a request: the browser of the AI
//! client holds no session. The decision comes from the app window,
//! through the private API (see [`private`]).
//!
//! Every request goes through, in order:
//!
//! 1. the `Host` check: the address must be literally this listener's
//!    (which stops DNS rebinding), or the tunnel's while one is on;
//! 2. for requests addressed to the loopback address, the origin check: a
//!    web page of another origin may open the authorization page, like any
//!    AI client does, and nothing else;
//! 3. routing: the two pages here, the protocol endpoints to the local
//!    instance.

use crate::approvals::{Approvals, Poll, Refusal, Request as Pending, Summary};
use crate::remote::Failure;
use crate::secrets::{FileStore, SecretStore};
use crate::space::Space;
use crate::tunnel::{self, Tunnel};
use crate::Core;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN,
    REFERRER_POLICY, WWW_AUTHENTICATE, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use memex_api::extract::APP_TOKEN_PREFIX;
use memex_auth::oauth::{self, AuthorizeError, AuthorizeParams, FetchPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch, Notify};
use tower::ServiceExt;

/// The port tried first. Any other free one does when it is taken.
pub(crate) const DEFAULT_PORT: u16 = 47821;
/// Ports tried after the wanted one before taking whichever is free.
const PORT_ATTEMPTS: u16 = 20;
/// How long the browser page is kept waiting before it asks again.
const WAIT: Duration = Duration::from_secs(20);
/// Largest MCP request read to find the brain it writes to (a whole note
/// travels in it).
const MCP_LIMIT: usize = 17 * 1024 * 1024;

/// Phones run no AI client next to the app and suspend it in the
/// background: AI access is for computers.
const SUPPORTED: bool = !cfg!(any(target_os = "android", target_os = "ios"));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
enum TunnelMode {
    #[default]
    Off,
    Quick,
    Named,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
enum TunnelStatus {
    #[default]
    Off,
    Starting,
    On,
}

/// The tunnel as it is right now.
#[derive(Debug, Clone, Default)]
struct TunnelView {
    mode: TunnelMode,
    status: TunnelStatus,
    /// Host name of a named tunnel, accepted once it is connected.
    named_host: Option<String>,
    /// The public host requests may be addressed to, while the tunnel is up.
    host: Option<String>,
    /// `cloudflared` stopped and is being started again.
    retrying: bool,
}

struct Runtime {
    stops: Vec<oneshot::Sender<()>>,
    servers: Vec<tokio::task::JoinHandle<()>>,
    tunnel: Option<Tunnel>,
}

/// The AI access of the app, for its whole life; listening or not.
pub(crate) struct Ai {
    approvals: Mutex<Approvals>,
    /// Wakes the browser pages that wait for a decision.
    decided: Notify,
    /// The port being listened on; 0 when AI access is off.
    port: AtomicU16,
    tunnel: RwLock<TunnelView>,
    /// Why the endpoint could not be opened, if it could not.
    error: Mutex<Option<&'static str>>,
    /// Bumped whenever what the app shows about AI access changes.
    changed: watch::Sender<u64>,
    runtime: tokio::sync::Mutex<Option<Runtime>>,
    /// Token of the user's named tunnel.
    token: FileStore,
    backoff: tunnel::Backoff,
}

impl Ai {
    pub fn new(app_data_dir: &std::path::Path) -> Ai {
        Ai {
            approvals: Mutex::default(),
            decided: Notify::new(),
            port: AtomicU16::new(0),
            tunnel: RwLock::default(),
            error: Mutex::new(None),
            changed: watch::channel(0).0,
            runtime: tokio::sync::Mutex::new(None),
            token: FileStore::named(app_data_dir, "tunnel-token"),
            backoff: tunnel::Backoff::default(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    fn approvals(&self) -> std::sync::MutexGuard<'_, Approvals> {
        self.approvals.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn tunnel_view(&self) -> TunnelView {
        self.tunnel.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_tunnel_view(&self, change: impl FnOnce(&mut TunnelView)) {
        change(&mut self.tunnel.write().unwrap_or_else(|p| p.into_inner()));
        self.bump();
    }

    fn on_tunnel(&self, event: tunnel::Event) {
        self.set_tunnel_view(|view| match event {
            tunnel::Event::Url(url) => {
                view.host = url::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_string));
                view.status = TunnelStatus::On;
                view.retrying = false;
            }
            tunnel::Event::Up => {
                if view.mode == TunnelMode::Named {
                    view.host = view.named_host.clone();
                    view.status = TunnelStatus::On;
                }
                view.retrying = false;
            }
            // The address is no longer served: it is refused until
            // cloudflared is back (a quick tunnel then gets another one).
            tunnel::Event::Down => {
                view.host = None;
                view.status = TunnelStatus::Starting;
                view.retrying = true;
            }
        });
    }
}

/// Where a request was addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    /// The loopback address: a program of this device.
    Device,
    /// The public address of the tunnel.
    Tunnel,
}

/// Which of this listener's addresses a `Host` header names, with the
/// base address ("issuer") the client therefore knows the instance by.
/// `None` for any other name: the request is not for us.
fn arrival(host: &str, port: u16, tunnel_host: Option<&str>) -> Option<(Arrival, String)> {
    if port == 0 {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let loopback = [format!("127.0.0.1:{port}"), format!("localhost:{port}"), format!("[::1]:{port}")];
    if loopback.contains(&host) {
        return Some((Arrival::Device, format!("http://{host}")));
    }
    let public = tunnel_host.filter(|name| !name.is_empty())?;
    (host == public || host == format!("{public}:443"))
        .then(|| (Arrival::Tunnel, format!("https://{public}")))
}

/// Whether a request addressed to the loopback address may be answered,
/// given what a browser says about where it comes from. Programs that are
/// not browsers send none of these headers.
///
/// A page of another origin can do one thing: send the browser to the
/// authorization page, as an AI client does to start the flow. It cannot
/// register a client, exchange a code, call the MCP endpoint or follow a
/// request it did not start.
fn from_this_origin(headers: &HeaderMap, issuer: &str, opens_authorization: bool) -> bool {
    let text = |name: &str| headers.get(name).map(|v| v.to_str().unwrap_or("?").to_ascii_lowercase());
    if let Some(origin) = text(ORIGIN.as_str()) {
        if origin != issuer {
            return false;
        }
    }
    match text("sec-fetch-site").as_deref() {
        None | Some("same-origin") | Some("none") => true,
        Some(_) => opens_authorization && text("sec-fetch-mode").as_deref() == Some("navigate"),
    }
}

/// The endpoints AI clients call, answered by the local instance.
fn is_protocol(path: &str) -> bool {
    const DISCOVERY: [&str; 3] = [
        "/.well-known/oauth-authorization-server",
        "/.well-known/oauth-protected-resource",
        "/.well-known/openid-configuration",
    ];
    matches!(path, "/mcp" | "/mcp/" | "/oauth/register" | "/oauth/token" | "/oauth/revoke")
        || DISCOVERY.iter().any(|known| {
            path.strip_prefix(known).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// The ports to try, in order: the one wanted, the usual ones, any.
fn candidates(wanted: Option<u16>) -> Vec<u16> {
    let mut list: Vec<u16> = wanted.into_iter().filter(|port| *port != 0).collect();
    for port in (0..PORT_ATTEMPTS).map(|n| DEFAULT_PORT + n) {
        if !list.contains(&port) {
            list.push(port);
        }
    }
    list.push(0);
    list
}

/// Listens on the loopback interface, IPv4 and (where there is one) IPv6,
/// on the wanted port or the next free one.
async fn bind(wanted: Option<u16>) -> std::io::Result<(u16, Vec<TcpListener>)> {
    let mut last = None;
    for port in candidates(wanted) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(v4) => {
                let port = v4.local_addr()?.port();
                let mut listeners = vec![v4];
                // `localhost` may resolve to ::1 first.
                if let Ok(v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await {
                    listeners.push(v6);
                }
                return Ok((port, listeners));
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no port to listen on")))
}

/// What the app shows about AI access. Same shape as
/// `GET /api/v1/desktop/ai`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AiState {
    /// AI access exists here: Local mode, on a computer.
    available: bool,
    enabled: bool,
    listening: bool,
    port: Option<u16>,
    /// The address to give to an AI assistant running on this device.
    url: Option<String>,
    error: Option<&'static str>,
    tunnel: TunnelState,
    /// Requests waiting for the user's decision.
    requests: Vec<Summary>,
}

#[derive(Debug, Clone, Serialize)]
struct TunnelState {
    /// Tunnels exist on this kind of device.
    available: bool,
    /// `cloudflared` is installed.
    cloudflared: bool,
    mode: TunnelMode,
    status: TunnelStatus,
    /// The address to give to an AI assistant elsewhere, once known.
    url: Option<String>,
    /// Host name of the user's own tunnel, as last given.
    hostname: Option<String>,
    has_token: bool,
    retrying: bool,
}

#[derive(Deserialize)]
struct EnableBody {
    enabled: bool,
    port: Option<u16>,
}

#[derive(Deserialize)]
struct TunnelBody {
    mode: String,
    token: Option<String>,
    hostname: Option<String>,
}

#[derive(Deserialize)]
struct DecisionBody {
    approve: bool,
    #[serde(default)]
    restrictions: Value,
    #[serde(default)]
    create_brains: bool,
}

fn conflict(code: &str, message: &str) -> Failure {
    Failure::new(StatusCode::CONFLICT, code, message)
}

fn unavailable() -> Failure {
    conflict("error-ai-unavailable", "AI access is for Local mode on a computer")
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Failure {
        match refusal {
            Refusal::Unknown => Failure::new(StatusCode::NOT_FOUND, "error-not-found", "request not found"),
            Refusal::Expired => {
                Failure::new(StatusCode::GONE, "error-ai-request-expired", "this request has expired")
            }
            Refusal::Decided => conflict("error-ai-request-decided", "this request was already answered"),
        }
    }
}

impl Core {
    /// The Local space as AI clients and the consent see it, while it
    /// runs: AI access concerns that space and no other.
    fn ai_surface(&self) -> Option<(Arc<Space>, Router)> {
        let space = self.local_space()?;
        let surface = space.surface.clone()?;
        Some((space, surface))
    }

    pub(crate) fn ai_state(&self) -> AiState {
        let settings = self.settings().ai;
        let port = self.ai.port.load(Ordering::Relaxed);
        let view = self.ai.tunnel_view();
        let listening = port != 0;
        AiState {
            available: SUPPORTED && self.local_space().is_some(),
            enabled: settings.enabled,
            listening,
            port: if listening { Some(port) } else { settings.port },
            url: listening.then(|| format!("http://127.0.0.1:{port}/mcp")),
            error: *self.ai.error.lock().unwrap_or_else(|p| p.into_inner()),
            tunnel: TunnelState {
                available: SUPPORTED,
                cloudflared: tunnel::find_program(self.config.cloudflared.as_deref()).is_some(),
                mode: view.mode,
                status: view.status,
                url: view.host.as_ref().map(|host| format!("https://{host}/mcp")),
                hostname: settings.tunnel_hostname,
                has_token: matches!(self.ai.token.get(), Ok(Some(_))),
                retrying: view.retrying,
            },
            requests: self.ai.approvals().pending(memex_core::now()),
        }
    }

    /// Opens the endpoint if the user left AI access on. Called when
    /// Local mode starts; the tunnel never starts here.
    pub(crate) async fn ai_start(self: &Arc<Self>) {
        let settings = self.settings().ai;
        if !SUPPORTED || !settings.enabled {
            return;
        }
        let mut runtime = self.ai.runtime.lock().await;
        if runtime.is_some() {
            return;
        }
        let set_error = |error| *self.ai.error.lock().unwrap_or_else(|p| p.into_inner()) = error;
        let (port, listeners) = match bind(settings.port).await {
            Ok(bound) => bound,
            Err(e) => {
                tracing::error!("cannot open the endpoint for AI clients: {e}");
                set_error(Some("error-ai-port"));
                self.ai.bump();
                return;
            }
        };
        set_error(None);
        if settings.port != Some(port) {
            if let Some(wanted) = settings.port {
                tracing::warn!("port {wanted} is taken: AI clients are now served on {port}");
            }
            if let Err(e) = self.update_settings(|s| s.ai.port = Some(port)) {
                tracing::warn!("cannot save settings: {e}");
            }
        }
        let router = Router::new().fallback(handle).with_state(self.clone());
        let (mut stops, mut servers) = (Vec::new(), Vec::new());
        for listener in listeners {
            let (stop, stopped) = oneshot::channel::<()>();
            let app = router.clone();
            stops.push(stop);
            servers.push(tokio::spawn(async move {
                let serving = axum::serve(listener, app).with_graceful_shutdown(async {
                    let _ = stopped.await;
                });
                if let Err(e) = serving.await {
                    tracing::error!("the endpoint for AI clients stopped: {e}");
                }
            }));
        }
        self.ai.port.store(port, Ordering::Relaxed);
        *runtime = Some(Runtime { stops, servers, tunnel: None });
        tracing::info!("AI clients of this device are served on 127.0.0.1:{port}");
        self.ai.bump();
    }

    /// Closes the endpoint and the tunnel. The choice in the settings is
    /// untouched.
    pub(crate) async fn ai_stop(&self) {
        let Some(mut runtime) = self.ai.runtime.lock().await.take() else { return };
        if let Some(tunnel) = runtime.tunnel.take() {
            tunnel.stop().await;
        }
        self.ai.port.store(0, Ordering::Relaxed);
        *self.ai.tunnel.write().unwrap_or_else(|p| p.into_inner()) = TunnelView::default();
        self.ai.approvals().clear();
        self.ai.decided.notify_waiters();
        for stop in runtime.stops.drain(..) {
            let _ = stop.send(());
        }
        for mut server in runtime.servers.drain(..) {
            // A browser page may still be waiting on its connection.
            if tokio::time::timeout(Duration::from_millis(500), &mut server).await.is_err() {
                server.abort();
            }
        }
        self.ai.bump();
    }

    /// The Local space goes: nothing an AI client was given stays valid.
    pub(crate) async fn ai_forget(&self, space: &Arc<Space>) -> anyhow::Result<()> {
        self.ai_stop().await;
        let _ = self.ai.token.clear();
        let Some(user) = self.space_settings(&space.id).and_then(|s| s.user) else { return Ok(()) };
        let svc = space.svc.clone();
        tokio::task::spawn_blocking(move || -> memex_core::Result<()> {
            for authorization in svc.store.list_oauth_authorizations(&user.id)? {
                svc.store.revoke_oauth_authorization(&authorization.id)?;
            }
            Ok(())
        })
        .await??;
        self.update_settings(|s| s.ai = Default::default())
    }

    async fn ai_set_enabled(self: &Arc<Self>, body: EnableBody) -> Result<AiState, Failure> {
        let _op = self.ops.lock().await;
        if !SUPPORTED || self.local_space().is_none() {
            return Err(unavailable());
        }
        if body.port.is_some_and(|port| port < 1024) {
            return Err(Failure::invalid("the port must be between 1024 and 65535"));
        }
        let moved = body.port.is_some_and(|port| self.settings().ai.port != Some(port));
        self.update_settings(|s| {
            s.ai.enabled = body.enabled;
            if let Some(port) = body.port {
                s.ai.port = Some(port);
            }
        })
        .map_err(Failure::internal)?;
        if !body.enabled || moved {
            self.ai_stop().await;
        }
        self.ai_start().await;
        self.ai.bump();
        Ok(self.ai_state())
    }

    async fn ai_set_tunnel(self: &Arc<Self>, body: TunnelBody) -> Result<AiState, Failure> {
        let _op = self.ops.lock().await;
        let mode = match body.mode.as_str() {
            "off" => TunnelMode::Off,
            "quick" => TunnelMode::Quick,
            "named" => TunnelMode::Named,
            _ => return Err(Failure::invalid("unknown tunnel mode")),
        };
        let mut runtime = self.ai.runtime.lock().await;
        let Some(running) = runtime.as_mut() else {
            if mode == TunnelMode::Off {
                return Ok(self.ai_state());
            }
            return Err(conflict("error-ai-off", "turn AI access on before opening a tunnel"));
        };
        // Whatever ran is stopped first: one tunnel at most.
        if let Some(tunnel) = running.tunnel.take() {
            tunnel.stop().await;
        }
        self.ai.set_tunnel_view(|view| *view = TunnelView::default());
        if mode == TunnelMode::Off {
            return Ok(self.ai_state());
        }
        if !SUPPORTED {
            return Err(unavailable());
        }
        let program = tunnel::find_program(self.config.cloudflared.as_deref()).ok_or_else(|| {
            conflict("error-cloudflared-missing", "cloudflared is not installed on this device")
        })?;
        let mut named_host = None;
        let kind = if mode == TunnelMode::Quick {
            tunnel::Kind::Quick
        } else {
            let stored = self.settings().ai.tunnel_hostname;
            let hostname = body
                .hostname
                .as_deref()
                .filter(|h| !h.trim().is_empty())
                .or(stored.as_deref())
                .and_then(tunnel::normalize_hostname)
                .ok_or_else(|| {
                    Failure::new(
                        StatusCode::BAD_REQUEST,
                        "error-tunnel-hostname",
                        "the public host name of the tunnel is required",
                    )
                })?;
            let given = body.token.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
            let token = match given {
                Some(token) => {
                    self.ai.token.set(&token).map_err(Failure::internal)?;
                    token
                }
                None => self.ai.token.get().ok().flatten().ok_or_else(|| {
                    Failure::new(
                        StatusCode::BAD_REQUEST,
                        "error-tunnel-token",
                        "the token of the tunnel is required",
                    )
                })?,
            };
            self.update_settings(|s| s.ai.tunnel_hostname = Some(hostname.clone()))
                .map_err(Failure::internal)?;
            named_host = Some(hostname);
            tunnel::Kind::Named { token }
        };
        self.ai.set_tunnel_view(|view| {
            *view = TunnelView { mode, status: TunnelStatus::Starting, named_host, ..Default::default() }
        });
        let ai = Arc::downgrade(&self.ai);
        let on_event: tunnel::OnEvent = Arc::new(move |event| {
            if let Some(ai) = ai.upgrade() {
                ai.on_tunnel(event);
            }
        });
        let port = self.ai.port.load(Ordering::Relaxed);
        running.tunnel = Some(tunnel::start(&program, kind, port, on_event, self.ai.backoff));
        tracing::warn!("a tunnel is open: AI clients can reach this device from the internet");
        Ok(self.ai_state())
    }

    /// Asks the local instance's consent endpoint, as the local user and
    /// under the address the AI client used.
    async fn consent(
        &self,
        issuer: &str,
        query: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Response, Failure> {
        let issuer = url::Url::parse(issuer).map_err(Failure::internal)?;
        let mut authority = issuer.host_str().unwrap_or_default().to_string();
        if let Some(port) = issuer.port() {
            authority = format!("{authority}:{port}");
        }
        let _shared = self.layout.read().await;
        let Some((space, surface)) = self.ai_surface() else { return Err(unavailable()) };
        for attempt in 0..2 {
            let Some(session) = space.session() else { return Err(unavailable()) };
            let uri = match query {
                Some(query) => format!("/api/v1/oauth/consent?{query}"),
                None => "/api/v1/oauth/consent".to_string(),
            };
            let request = axum::http::Request::builder()
                .method(if body.is_some() { Method::POST } else { Method::GET })
                .uri(uri)
                .header(HOST, &authority)
                .header("x-forwarded-proto", issuer.scheme())
                .header(AUTHORIZATION, format!("Bearer {APP_TOKEN_PREFIX}{session}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.map(Value::to_string).unwrap_or_default()))
                .map_err(Failure::internal)?;
            let response = match surface.clone().oneshot(request).await {
                Ok(response) => response,
                Err(never) => match never {},
            };
            if response.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                // The local session ran out.
                self.renew_local_session(&space).await;
                continue;
            }
            return Ok(response);
        }
        Err(Failure::internal("the local session cannot be renewed"))
    }

    /// What the consent screen of the app shows for a waiting request.
    async fn ai_request_info(&self, id: &str) -> Result<Response, Failure> {
        let request = self.ai.approvals().get(memex_core::now(), id)?;
        let query = query_of(&request.params);
        let response = self.consent(&request.issuer, Some(&query), None).await?;
        let status = response.status();
        let bytes =
            axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await.map_err(Failure::internal)?;
        let mut info: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if let Some(fields) = info.as_object_mut() {
            fields.insert("request".into(), json!(request.summary()));
        }
        Ok((status, Json(info)).into_response())
    }

    /// The user's decision, from the app window.
    async fn ai_decide(&self, id: &str, decision: DecisionBody) -> Result<Response, Failure> {
        let request = self.ai.approvals().begin(memex_core::now(), id)?;
        let body = json!({
            "params": request.params,
            "approve": decision.approve,
            "restrictions": if decision.restrictions.is_array() { decision.restrictions } else { json!([]) },
            "create_brains": decision.create_brains,
        });
        let answered = async {
            let response = self.consent(&request.issuer, None, Some(&body)).await?;
            let status = response.status();
            let bytes =
                axum::body::to_bytes(response.into_body(), 1024 * 1024).await.map_err(Failure::internal)?;
            Ok::<_, Failure>((status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)))
        };
        match answered.await {
            Ok((status, answer)) => match answer.get("redirect").and_then(Value::as_str) {
                Some(redirect) if status.is_success() => {
                    self.ai.approvals().finish(memex_core::now(), id, redirect.to_string());
                    self.ai.decided.notify_waiters();
                    self.ai.bump();
                    let decision = if decision.approve { "approved" } else { "refused" };
                    Ok(Json(json!({ "decision": decision })).into_response())
                }
                // The request no longer stands (its client is gone, say):
                // the screen shows why, and nothing was granted.
                _ => {
                    self.ai.approvals().abort(id);
                    Ok((status, Json(answer)).into_response())
                }
            },
            Err(failure) => {
                self.ai.approvals().abort(id);
                Err(failure)
            }
        }
    }
}

/// The parameters of an authorization request, as a query string again.
fn query_of(params: &AuthorizeParams) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in [
        ("response_type", &params.response_type),
        ("client_id", &params.client_id),
        ("redirect_uri", &params.redirect_uri),
        ("code_challenge", &params.code_challenge),
        ("code_challenge_method", &params.code_challenge_method),
        ("state", &params.state),
        ("scope", &params.scope),
        ("resource", &params.resource),
    ] {
        if let Some(value) = value {
            query.append_pair(name, value);
        }
    }
    query.finish()
}

/// `/api/v1/desktop/ai…`: the app window's side of AI access, behind the
/// secret of the private API like every other `desktop` endpoint.
pub(crate) async fn private(core: Arc<Core>, req: Request, rest: &[&str]) -> Result<Response, Failure> {
    let method = req.method().clone();
    match (method, rest) {
        (Method::GET, []) => Ok(Json(core.ai_state()).into_response()),
        (Method::POST, []) => {
            let body: EnableBody = crate::front::read_json(req).await?;
            Ok(Json(core.ai_set_enabled(body).await?).into_response())
        }
        (Method::POST, ["tunnel"]) => {
            let body: TunnelBody = crate::front::read_json(req).await?;
            Ok(Json(core.ai_set_tunnel(body).await?).into_response())
        }
        (Method::GET, ["requests", id]) => core.ai_request_info(id).await,
        (Method::POST, ["requests", id]) => {
            let body: DecisionBody = crate::front::read_json(req).await?;
            core.ai_decide(id, body).await
        }
        _ => Err(Failure::new(StatusCode::NOT_FOUND, "error-not-found", "endpoint not found")),
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    (status, [(CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

async fn handle(State(core): State<Arc<Core>>, req: Request) -> Response {
    let port = core.ai.port.load(Ordering::Relaxed);
    let host = req.headers().get(HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let tunnel_host = core.ai.tunnel_view().host;
    let Some((arrival, issuer)) = arrival(host, port, tunnel_host.as_deref()) else {
        return plain(StatusCode::FORBIDDEN, "this address is not served");
    };
    let path = req.uri().path().to_string();
    let reading = matches!(*req.method(), Method::GET | Method::HEAD);
    let opens_authorization = reading && path == "/oauth/authorize";
    if arrival == Arrival::Device && !from_this_origin(req.headers(), &issuer, opens_authorization) {
        return plain(StatusCode::FORBIDDEN, "cross-origin requests are refused");
    }
    let query = req.uri().query().unwrap_or_default().to_string();
    let mut response = match path.as_str() {
        "/oauth/authorize" if reading => authorize(&core, &query, arrival, &issuer).await,
        "/oauth/authorize/wait" if reading => wait(&core, &query).await,
        "/" if reading => {
            let text = texts(&core);
            page(text, StatusCode::OK, text.about_title, &format!("<p>{}</p>", text.about), None)
        }
        path if is_protocol(path) => forward(&core, req, arrival, &issuer).await,
        _ => plain(StatusCode::NOT_FOUND, "not found"),
    };
    let headers = response.headers_mut();
    headers.entry(X_CONTENT_TYPE_OPTIONS).or_insert(HeaderValue::from_static("nosniff"));
    headers.entry(X_FRAME_OPTIONS).or_insert(HeaderValue::from_static("DENY"));
    headers.entry(REFERRER_POLICY).or_insert(HeaderValue::from_static("no-referrer"));
    response
}

/// The brains (ids) the tool calls of an MCP request name.
async fn brains_called(core: &Core, body: &[u8]) -> BTreeSet<String> {
    let Ok(message) = serde_json::from_slice::<Value>(body) else { return BTreeSet::new() };
    let calls = match &message {
        Value::Array(batch) => batch.iter().collect::<Vec<_>>(),
        single => vec![single],
    };
    let names: BTreeSet<String> = calls
        .into_iter()
        .filter(|call| call["method"] == "tools/call")
        .filter_map(|call| call["params"]["arguments"]["brain"].as_str().map(str::to_string))
        .collect();
    if names.is_empty() {
        return names;
    }
    let Some(space) = core.local_space() else { return BTreeSet::new() };
    let svc = space.svc.clone();
    let found = tokio::task::spawn_blocking(move || {
        names.iter().filter_map(|name| svc.store.get_brain(name).ok().flatten()).map(|b| b.id).collect()
    });
    found.await.unwrap_or_default()
}

/// Hands a protocol request to the local instance.
async fn forward(core: &Arc<Core>, mut req: Request, arrival: Arrival, issuer: &str) -> Response {
    let _shared = core.layout.read().await;
    let Some((space, surface)) = core.ai_surface() else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let is_mcp = req.uri().path().starts_with("/mcp");
    let headers = req.headers_mut();
    // What the client says about proxies in front of us is not for it to
    // say; cookies have no meaning here.
    for name in ["cookie", "forwarded", "x-forwarded-proto", "x-forwarded-host", "x-real-ip"] {
        headers.remove(name);
    }
    match arrival {
        Arrival::Device => {
            headers.remove("x-forwarded-for");
        }
        Arrival::Tunnel => {
            // The local instance reads its public address from these.
            let public = issuer.trim_start_matches("https://");
            headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
            if let Ok(value) = HeaderValue::from_str(public) {
                headers.insert(HOST, value);
            }
        }
    }
    // A write and a reading of the folder never touch the same brain at
    // the same time (see `local.rs`).
    let mut guards = Vec::new();
    if is_mcp && req.method() == Method::POST {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, MCP_LIMIT).await else {
            return plain(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
        };
        for id in brains_called(core, &bytes).await {
            guards.push(space.host.lock_of(&id).lock_owned().await);
        }
        req = Request::from_parts(parts, Body::from(bytes));
    }
    let mut response = match surface.oneshot(req).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    drop(guards);
    if is_mcp && response.status() == StatusCode::UNAUTHORIZED {
        // The challenge must name the metadata under the address the
        // client used, which the local instance does not know.
        let metadata = format!("resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\"");
        let rejected = response
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("invalid_token"));
        let challenge = if rejected {
            format!("Bearer error=\"invalid_token\", {metadata}")
        } else {
            format!("Bearer {metadata}")
        };
        if let Ok(value) = HeaderValue::from_str(&challenge) {
            response.headers_mut().insert(WWW_AUTHENTICATE, value);
        }
    }
    response
}

fn query_param(query: &str, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
}

/// Six characters that are easy to compare by eye.
fn new_code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    let letter = || LETTERS[rand::random::<u8>() as usize % LETTERS.len()] as char;
    format!("{}{}{}-{:03}", letter(), letter(), letter(), rand::random::<u16>() % 1000)
}

/// `GET /oauth/authorize`: where an AI client sends the user's browser.
/// The request is checked, kept, and the browser is told to wait for the
/// decision made in the app.
async fn authorize(core: &Arc<Core>, query: &str, arrival: Arrival, issuer: &str) -> Response {
    let text = texts(core);
    let params: AuthorizeParams = match serde_json::to_value(
        url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>(),
    )
    .and_then(serde_json::from_value)
    {
        Ok(params) => params,
        Err(_) => return page(text, StatusCode::BAD_REQUEST, text.error_title, "", None),
    };
    let Some(space) = core.local_space() else {
        return page(text, StatusCode::NOT_FOUND, text.error_title, "", None);
    };
    let valid =
        match oauth::validate_authorize(&space.svc.store, &params, issuer, FetchPolicy::default()).await {
            Ok(valid) => valid,
            // Shown, never followed on our own: anyone can register a client,
            // and an automatic redirect would make this an open redirector.
            Err(AuthorizeError::Page(e)) => {
                let body = format!("<p class=\"error\">{}</p>", escape(&e.description));
                return page(text, StatusCode::BAD_REQUEST, text.error_title, &body, None);
            }
            Err(AuthorizeError::Redirect(back)) => {
                let reason = url::Url::parse(&back)
                    .ok()
                    .and_then(|u| {
                        u.query_pairs().find(|(k, _)| k == "error_description").map(|(_, v)| v.into_owned())
                    })
                    .unwrap_or_default();
                let body = format!(
                    "<p class=\"error\">{}</p><p><a href=\"{}\" rel=\"noreferrer\">{}</a></p>",
                    escape(&reason),
                    escape(&back),
                    text.back
                );
                return page(text, StatusCode::BAD_REQUEST, text.error_title, &body, None);
            }
        };
    let redirect_host = url::Url::parse(&valid.redirect_uri)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let request = Pending {
        id: hex::encode(rand::random::<[u8; 32]>()),
        code: new_code(),
        params,
        issuer: issuer.to_string(),
        client_name: valid.client.name.clone(),
        redirect_host,
        remote: arrival == Arrival::Tunnel,
        created_at: 0,
        expires_at: 0,
    };
    let id = request.id.clone();
    if core.ai.approvals().create(memex_core::now(), request).is_none() {
        let body = format!("<p>{}</p>", text.busy);
        return page(text, StatusCode::TOO_MANY_REQUESTS, text.busy_title, &body, None);
    }
    core.ai.bump();
    // The parameters leave the address bar; a reload asks nothing twice.
    let location = format!("/oauth/authorize/wait?request={id}");
    (StatusCode::SEE_OTHER, [(LOCATION, location), (CACHE_CONTROL, "no-store".to_string())]).into_response()
}

/// `GET /oauth/authorize/wait`: the page the browser stays on until the
/// user has decided in the app, then the way back to the AI client.
async fn wait(core: &Arc<Core>, query: &str) -> Response {
    let text = texts(core);
    let id = query_param(query, "request").unwrap_or_default();
    let patient = query_param(query, "held").is_some();
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let decided = core.ai.decided.notified();
        tokio::pin!(decided);
        // Registered before looking, so no decision slips in between.
        decided.as_mut().enable();
        let state = core.ai.approvals().poll(memex_core::now(), &id);
        match state {
            Poll::Done { redirect } => {
                return match HeaderValue::from_str(&redirect) {
                    Ok(location) => {
                        let mut response = StatusCode::SEE_OTHER.into_response();
                        response.headers_mut().insert(LOCATION, location);
                        response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                        response
                    }
                    Err(_) => page(text, StatusCode::OK, text.gone_title, "", None),
                };
            }
            Poll::Gone => {
                let body = format!("<p>{}</p>", text.gone);
                return page(text, StatusCode::GONE, text.gone_title, &body, None);
            }
            Poll::Pending { code } => {
                let held = !patient || tokio::time::timeout_at(deadline, decided).await.is_err();
                if held {
                    let request = core.ai.approvals().get(memex_core::now(), &id).ok();
                    let (client, remote) =
                        request.map(|r| (r.client_name, r.remote)).unwrap_or((String::new(), false));
                    let body = format!(
                        "<p>{}</p><p>{}</p><p class=\"code\" data-code=\"{code}\">{} <strong>{code}</strong></p>\
                         <p class=\"muted\">{}</p>",
                        text.ask.replace("{client}", &format!("<strong>{}</strong>", escape(&client))),
                        if remote { text.where_remote } else { text.where_device },
                        text.code,
                        text.auto,
                    );
                    let next = format!("/oauth/authorize/wait?request={id}&held=1");
                    return page(text, StatusCode::OK, text.wait_title, &body, Some(&next));
                }
            }
        }
    }
}

/// The few sentences of the browser pages, in the language of the app.
struct Texts {
    lang: &'static str,
    wait_title: &'static str,
    ask: &'static str,
    where_device: &'static str,
    where_remote: &'static str,
    code: &'static str,
    auto: &'static str,
    gone_title: &'static str,
    gone: &'static str,
    error_title: &'static str,
    back: &'static str,
    busy_title: &'static str,
    busy: &'static str,
    about_title: &'static str,
    about: &'static str,
}

const EN: Texts = Texts {
    lang: "en",
    wait_title: "Approve in the Memex app",
    ask: "{client} asks to use your notes.",
    where_device: "Open the Memex app on this device: it shows the request, and you approve or refuse it there.",
    where_remote: "Open the Memex app on the device that holds the notes: it shows the request, and you approve or refuse it there.",
    code: "Check that the app shows this code:",
    auto: "This page continues on its own once you have answered. Nothing can be approved from this page.",
    gone_title: "This request is no longer waiting",
    gone: "It expired or was already answered. Start again from your AI assistant.",
    error_title: "This request cannot be accepted",
    back: "Go back to the application",
    busy_title: "Too many requests are waiting",
    busy: "Answer the requests shown in the Memex app, then start again from your AI assistant.",
    about_title: "Memex",
    about: "This address serves AI assistants (MCP). Add it to your assistant with /mcp at the end; access is approved in the Memex app.",
};

const FR: Texts = Texts {
    lang: "fr",
    wait_title: "Approuve dans l’application Memex",
    ask: "{client} demande à utiliser tes notes.",
    where_device: "Ouvre l’application Memex sur cet appareil : elle affiche la demande, et c’est là que tu l’approuves ou la refuses.",
    where_remote: "Ouvre l’application Memex sur l’appareil qui contient les notes : elle affiche la demande, et c’est là que tu l’approuves ou la refuses.",
    code: "Vérifie que l’application affiche ce code :",
    auto: "Cette page continue toute seule dès que tu as répondu. Rien ne peut être approuvé depuis cette page.",
    gone_title: "Cette demande n’attend plus",
    gone: "Elle a expiré ou a déjà reçu une réponse. Recommence depuis ton assistant IA.",
    error_title: "Cette demande ne peut pas être acceptée",
    back: "Revenir à l’application",
    busy_title: "Trop de demandes en attente",
    busy: "Réponds aux demandes affichées dans l’application Memex, puis recommence depuis ton assistant IA.",
    about_title: "Memex",
    about: "Cette adresse sert les assistants IA (MCP). Ajoute-la à ton assistant avec /mcp à la fin ; l’accès s’approuve dans l’application Memex.",
};

fn texts(core: &Core) -> &'static Texts {
    let locale = core.settings().local_space().and_then(|s| s.user.as_ref().map(|u| u.locale.clone()));
    match locale.as_deref() {
        Some("fr") => &FR,
        _ => &EN,
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A page without script: it only ever reloads itself.
fn page(text: &Texts, status: StatusCode, title: &str, body: &str, refresh: Option<&str>) -> Response {
    let refresh = refresh
        .map(|next| format!("<meta http-equiv=\"refresh\" content=\"2;url={}\">", escape(next)))
        .unwrap_or_default();
    let html = format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">{refresh}\
         <title>{title}</title><style>\
         body{{font:16px/1.5 system-ui,sans-serif;margin:0;background:#f4f4f1;color:#1c1c1c}}\
         main{{max-width:34rem;margin:12vh auto;padding:2rem;background:#fff;border-radius:12px}}\
         h1{{font-size:1.3rem;margin-top:0}}.muted{{color:#666;font-size:.9rem}}.error{{color:#b3261e}}\
         .code strong{{font:1.3rem ui-monospace,monospace;letter-spacing:.08em}}\
         @media(prefers-color-scheme:dark){{body{{background:#0f0f10;color:#eee}}main{{background:#1a1a1b}}\
         .muted{{color:#aaa}}a{{color:#6cb6ff}}}}\
         </style></head><body><main><h1>{title}</h1>{body}</main></body></html>",
        lang = text.lang,
        title = escape(title),
    );
    let mut response = (status, [(CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"),
    );
    headers.remove(COOKIE);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| (axum::http::HeaderName::from_static(k), HeaderValue::from_static(v)))
            .collect()
    }

    #[test]
    fn only_this_listeners_own_names_are_served() {
        let device = |host: &str| arrival(host, 47821, None);
        for (host, issuer) in [
            ("127.0.0.1:47821", "http://127.0.0.1:47821"),
            ("localhost:47821", "http://localhost:47821"),
            ("LOCALHOST:47821", "http://localhost:47821"),
            ("[::1]:47821", "http://[::1]:47821"),
        ] {
            assert_eq!(device(host), Some((Arrival::Device, issuer.to_string())), "{host}");
        }
        // Another name pointed at this machine (DNS rebinding), another
        // port, no port, no header at all.
        for host in [
            "evil.example:47821",
            "127.0.0.1.evil.example:47821",
            "127.0.0.1:47822",
            "127.0.0.1",
            "localhost",
            "0.0.0.0:47821",
            "192.168.1.10:47821",
            "",
        ] {
            assert_eq!(device(host), None, "{host:?}");
        }
        // Not listening: nothing is ours.
        assert_eq!(arrival("127.0.0.1:0", 0, None), None);
    }

    #[test]
    fn the_tunnels_name_is_served_only_while_it_is_up() {
        let name = "calm-river.trycloudflare.com";
        assert_eq!(arrival(name, 47821, None), None);
        assert_eq!(
            arrival(name, 47821, Some(name)),
            Some((Arrival::Tunnel, "https://calm-river.trycloudflare.com".to_string()))
        );
        assert_eq!(arrival(&format!("{name}:443"), 47821, Some(name)).map(|a| a.0), Some(Arrival::Tunnel));
        for other in [
            "other.trycloudflare.com",
            "calm-river.trycloudflare.com.evil.example",
            "calm-river.trycloudflare.com:8080",
        ] {
            assert_eq!(arrival(other, 47821, Some(name)), None, "{other}");
        }
        assert_eq!(arrival("", 47821, Some("")), None);
        // The loopback names keep working next to it.
        assert_eq!(arrival("127.0.0.1:47821", 47821, Some(name)).map(|a| a.0), Some(Arrival::Device));
    }

    #[test]
    fn a_web_page_of_another_origin_is_refused() {
        let me = "http://127.0.0.1:47821";
        let ok = |pairs: &[(&'static str, &'static str)]| from_this_origin(&headers(pairs), me, false);
        // Programs send none of these headers; our own page is same-origin.
        assert!(ok(&[]));
        assert!(ok(&[("origin", "http://127.0.0.1:47821")]));
        assert!(ok(&[("sec-fetch-site", "same-origin")]));
        assert!(ok(&[("sec-fetch-site", "none"), ("sec-fetch-mode", "navigate")]));
        for refused in [
            &[("origin", "https://evil.example")][..],
            &[("origin", "null")],
            &[("origin", "http://localhost:47821")],
            &[("origin", "http://127.0.0.1:3000")],
            &[("origin", "https://127.0.0.1:47821")],
            &[("sec-fetch-site", "cross-site")],
            &[("sec-fetch-site", "same-site")],
            &[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")],
            &[("origin", "http://127.0.0.1:47821"), ("sec-fetch-site", "cross-site")],
        ] {
            assert!(!ok(refused), "{refused:?}");
        }
    }

    #[test]
    fn another_site_may_only_open_the_authorization_page() {
        let me = "http://127.0.0.1:47821";
        let opening = |pairs: &[(&'static str, &'static str)]| from_this_origin(&headers(pairs), me, true);
        assert!(opening(&[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")]));
        assert!(opening(&[("sec-fetch-site", "same-site"), ("sec-fetch-mode", "navigate")]));
        // A script of that site reading the page is not a navigation.
        assert!(!opening(&[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "cors")]));
        assert!(!opening(&[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "no-cors")]));
        assert!(!opening(&[("origin", "https://evil.example"), ("sec-fetch-mode", "navigate")]));
    }

    #[test]
    fn only_the_protocol_endpoints_reach_the_local_instance() {
        for path in [
            "/mcp",
            "/mcp/",
            "/oauth/register",
            "/oauth/token",
            "/oauth/revoke",
            "/.well-known/oauth-authorization-server",
            "/.well-known/oauth-authorization-server/mcp",
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-protected-resource/mcp",
            "/.well-known/openid-configuration",
        ] {
            assert!(is_protocol(path), "{path}");
        }
        for path in [
            "/",
            "/api/v1/me",
            "/api/v1/brains",
            "/api/v1/oauth/consent",
            "/api/v1/desktop/state",
            "/desktop/enter",
            "/health",
            "/mcp/../api/v1/me",
            "/mcpx",
            "/oauth/consent",
            "/.well-known/oauth-authorization-serverx",
            "/.well-known/other",
            "/settings",
        ] {
            assert!(!is_protocol(path), "{path}");
        }
    }

    #[test]
    fn the_wanted_port_comes_first_and_any_port_last() {
        let usual = candidates(None);
        assert_eq!(usual[0], DEFAULT_PORT);
        assert_eq!(usual.last(), Some(&0));
        let chosen = candidates(Some(51000));
        assert_eq!(&chosen[..2], [51000, DEFAULT_PORT]);
        // Never twice the same, and 0 is not a port to want.
        assert_eq!(candidates(Some(DEFAULT_PORT + 1)).iter().filter(|p| **p == DEFAULT_PORT + 1).count(), 1);
        assert_eq!(candidates(Some(0)), usual);
    }

    #[tokio::test]
    async fn a_taken_port_gives_way_to_another_on_loopback_only() {
        let (first, listeners) = bind(None).await.unwrap();
        assert!(listeners.iter().all(|l| l.local_addr().unwrap().ip().is_loopback()));
        // The same port is wanted again while it is in use.
        let (second, others) = bind(Some(first)).await.unwrap();
        assert_ne!(first, second);
        assert!(others.iter().all(|l| l.local_addr().unwrap().ip().is_loopback()));
        drop(listeners);
        // Free again: the wanted port is the one that is used.
        let (third, _kept) = bind(Some(first)).await.unwrap();
        assert_eq!(third, first);
    }

    #[test]
    fn codes_are_short_and_pages_escape_what_clients_send() {
        let code = new_code();
        assert_eq!(code.len(), 7, "{code}");
        assert_eq!(escape("<b a=\"x\">&"), "&lt;b a=&quot;x&quot;&gt;&amp;");
        let params = AuthorizeParams {
            client_id: Some("mcp_1".into()),
            state: Some("a b&c".into()),
            ..Default::default()
        };
        assert_eq!(query_of(&params), "client_id=mcp_1&state=a+b%26c");
    }
}
