//! MCP server for Memex.
//!
//! Exposes the brains of a Memex instance to AI clients (Claude, Cursor, …)
//! over the Model Context Protocol, using the *streamable HTTP* transport of
//! the official `rmcp` SDK.
//!
//! Design points:
//!
//! * **Stateless, plain JSON.** Every `POST` is answered with a single
//!   `application/json` body and no session is kept. Instances often sit
//!   behind a Cloudflare Quick Tunnel, which buffers or breaks SSE streams;
//!   a `GET` (SSE stream request) is answered with `405`.
//! * **Bearer authentication.** The crate knows nothing about OAuth: it is
//!   given a callback that turns a bearer token into a
//!   [`memex_core::Principal`]. Requests without a valid token get a `401`
//!   whose `WWW-Authenticate` header points at the protected-resource
//!   metadata, which is how MCP clients discover the authorization server.
//! * **Same rights as the user, never more.** Every tool goes through
//!   [`memex_service::Service`] with the caller's principal, so the per-folder
//!   caps chosen on the consent screen are enforced by the same code as for
//!   the web UI and the sync protocol.

mod server;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use memex_core::Principal;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use std::sync::Arc;

/// Largest request body accepted by the endpoint (a whole note travels in
/// the JSON-RPC envelope of `write_note`).
const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Everything the MCP endpoint needs from its host application.
#[derive(Clone)]
pub struct McpConfig {
    /// The service layer every tool call goes through.
    pub service: Arc<memex_service::Service>,
    /// Resolves a bearer token to the caller, or `None`. Blocking (hits
    /// SQLite): it is always called inside `spawn_blocking`.
    // The exact type is part of the public contract with the host application.
    #[allow(clippy::type_complexity)]
    pub authenticate: Arc<dyn Fn(&str) -> Option<Principal> + Send + Sync>,
    /// Current public base URL of the instance, without trailing slash (can
    /// change at runtime).
    pub public_url: Arc<dyn Fn() -> String + Send + Sync>,
}

/// Router serving the MCP endpoint at its root path `/`.
///
/// The caller mounts it under `/mcp`:
///
/// * `Router::nest("/mcp", router(config))` serves `/mcp`. In axum 0.8 a
///   nested router is never reached for the trailing-slash form `/mcp/`
///   (`nest` only registers the exact paths of the inner routes), so that
///   request falls through to the outer router.
/// * `Router::nest_service("/mcp", router(config))` serves both `/mcp` and
///   `/mcp/` (and answers `404` for anything below). Prefer it when clients
///   may add a trailing slash.
pub fn router(config: McpConfig) -> Router {
    let handler = server::MemexServer::new(config.service.clone());
    let transport = StreamableHttpServerConfig::default()
        // No `Mcp-Session-Id`, no server-side session: each POST stands alone.
        .with_legacy_session_mode(false)
        // Answer with one `application/json` body instead of an SSE stream.
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_sse_retry(None)
        // The public host name is not known in advance (and changes at each
        // restart in quick-tunnel mode). DNS-rebinding protection is not
        // needed here: nothing is served without a bearer token.
        .disable_allowed_hosts()
        .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES);
    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        transport,
    );
    Router::new()
        .route_service("/", service)
        .layer(middleware::from_fn_with_state(Arc::new(config), authenticate))
}

/// Rejects requests without a valid bearer token and attaches the resolved
/// [`Principal`] to the request extensions, where tool handlers find it.
async fn authenticate(State(config): State<Arc<McpConfig>>, mut request: Request, next: Next) -> Response {
    let Some(token) = bearer_token(request.headers()) else {
        return unauthorized(&config, false);
    };
    let resolve = config.authenticate.clone();
    let principal = match tokio::task::spawn_blocking(move || resolve(&token)).await {
        Ok(Some(principal)) => principal,
        Ok(None) => return unauthorized(&config, true),
        Err(e) => {
            tracing::error!("token lookup failed: {e}");
            return plain(StatusCode::INTERNAL_SERVER_ERROR, "internal error");
        }
    };
    request.extensions_mut().insert(principal);
    if request.method() == Method::POST {
        // The transport insists on `Accept: application/json, text/event-stream`
        // as the MCP specification asks of clients. Simple clients send less;
        // since we only ever answer with JSON, do not turn them away.
        request.headers_mut().insert(ACCEPT, HeaderValue::from_static("application/json, text/event-stream"));
    }
    next.run(request).await
}

/// Extracts the token of an `Authorization: Bearer <token>` header.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.trim().split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then(|| token.to_string())
}

/// `401` with the challenge that lets MCP clients start the OAuth flow.
fn unauthorized(config: &McpConfig, token_rejected: bool) -> Response {
    let base = (config.public_url)();
    let metadata = format!("{}/.well-known/oauth-protected-resource", base.trim_end_matches('/'));
    let challenge = if token_rejected {
        format!("Bearer error=\"invalid_token\", resource_metadata=\"{metadata}\"")
    } else {
        format!("Bearer resource_metadata=\"{metadata}\"")
    };
    let mut response = Response::new(Body::from(
        serde_json::json!({
            "error": if token_rejected { "invalid_token" } else { "unauthorized" },
            "error_description": if token_rejected {
                "the access token is invalid, expired or revoked"
            } else {
                "a bearer access token is required"
            },
        })
        .to_string(),
    ));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        WWW_AUTHENTICATE,
        HeaderValue::from_str(&challenge).unwrap_or_else(|_| HeaderValue::from_static("Bearer")),
    );
    response
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response
}
