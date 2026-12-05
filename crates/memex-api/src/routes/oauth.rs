//! OAuth 2.1 endpoints: discovery, registration, consent, token, revocation.

use crate::error::{rate_limited, ApiResult};
use crate::extract::{Caller, Peer};
use crate::notifier::params;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine;
use memex_auth::oauth::{self, AuthorizeError, AuthorizeParams, OAuthError, TokenForm};
use memex_core::{Level, Restriction};
use serde::Deserialize;
use serde_json::{json, Value};

/// Endpoints called by OAuth clients (no cookies involved, CORS-open).
pub fn protocol_routes() -> Router<AppState> {
    Router::new()
        .route("/.well-known/oauth-authorization-server", get(as_metadata))
        .route("/.well-known/oauth-authorization-server/{*rest}", get(as_metadata))
        .route("/.well-known/openid-configuration", get(as_metadata))
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/{*rest}", get(resource_metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
}

/// Endpoints used by our own consent screen (session cookie required).
pub fn consent_routes() -> Router<AppState> {
    Router::new().route("/oauth/consent", get(consent_info).post(consent_decide))
}

async fn as_metadata(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    Json(oauth::authorization_server_metadata(&state.base_url(&headers)))
}

async fn resource_metadata(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    Json(oauth::protected_resource_metadata(&state.base_url(&headers)))
}

fn oauth_error(e: OAuthError) -> Response {
    let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST);
    if e.status >= 500 {
        tracing::error!("oauth error: {}", e.description);
    }
    (status, no_store(), Json(e.to_json())).into_response()
}

fn no_store() -> [(header::HeaderName, HeaderValue); 2] {
    [
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::PRAGMA, HeaderValue::from_static("no-cache")),
    ]
}

async fn register(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !state.register_limiter.check(&state.client_ip(&headers, peer.0)) {
        return rate_limited().into_response();
    }
    let svc = state.svc.clone();
    match tokio::task::spawn_blocking(move || oauth::register_client(&svc.store, &body)).await {
        Ok(Ok(client)) => (StatusCode::CREATED, no_store(), Json(client)).into_response(),
        Ok(Err(e)) => oauth_error(e),
        Err(e) => oauth_error(OAuthError { error: "server_error", description: e.to_string(), status: 500 }),
    }
}

/// Public clients may still send their id with HTTP Basic.
fn basic_client_id(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = value.strip_prefix("Basic ").or_else(|| value.strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let id = text.split(':').next()?.to_string();
    (!id.is_empty()).then_some(id)
}

async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(mut form): Form<TokenForm>,
) -> Response {
    if form.client_id.is_none() {
        form.client_id = basic_client_id(&headers);
    }
    let issuer = state.base_url(&headers);
    let svc = state.svc.clone();
    match tokio::task::spawn_blocking(move || oauth::token(&svc.store, &form, &issuer)).await {
        Ok(Ok(body)) => (no_store(), Json(body)).into_response(),
        Ok(Err(e)) => oauth_error(e),
        Err(e) => oauth_error(OAuthError { error: "server_error", description: e.to_string(), status: 500 }),
    }
}

#[derive(Deserialize)]
struct RevokeForm {
    token: String,
}

async fn revoke(State(state): State<AppState>, Form(form): Form<RevokeForm>) -> Response {
    let svc = state.svc.clone();
    match tokio::task::spawn_blocking(move || oauth::revoke(&svc.store, &form.token)).await {
        Ok(Ok(())) => StatusCode::OK.into_response(),
        Ok(Err(e)) => oauth_error(e),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// An authorization request that failed validation, for the consent screen.
///
/// The page shows the message and never navigates on its own: anyone can
/// register a client, so following an error redirect automatically would
/// turn this endpoint into an open redirector. When the client is known and
/// its redirect URI checked, `return_url` lets the user go back to it
/// deliberately.
fn authorize_error(e: AuthorizeError) -> Json<Value> {
    match e {
        AuthorizeError::Page(e) => Json(json!({ "error": { "code": e.error, "message": e.description } })),
        AuthorizeError::Redirect(url) => {
            let param = |key: &str| {
                url::Url::parse(&url)
                    .ok()
                    .and_then(|u| u.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.to_string()))
            };
            Json(json!({
                "error": {
                    "code": param("error").unwrap_or_else(|| "invalid_request".into()),
                    "message": param("error_description").unwrap_or_default(),
                },
                "return_url": url,
            }))
        }
    }
}

/// What the consent screen needs: who is asking, for what, and which
/// folders the signed-in user could share.
async fn consent_info(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Query(p): Query<AuthorizeParams>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let issuer = state.base_url(&headers);
    let req = match oauth::validate_authorize(&state.svc.store, &p, &issuer, state.oauth_fetch_policy).await {
        Ok(r) => r,
        Err(e) => return Ok(authorize_error(e)),
    };
    let principal = caller.principal.clone();
    let (brains, may_create) = state
        .run(move |svc| {
            let mut out = Vec::new();
            for info in svc.list_brains(&principal)? {
                // An encrypted brain this session cannot open has no key to
                // hand to the client.
                if info.locked.is_some() {
                    continue;
                }
                let (brain, access) = svc.open_brain(&principal, &info.brain.id)?;
                let folders: Vec<Value> = svc
                    .tree(&principal, &brain.id)?
                    .into_iter()
                    .filter(|e| e.is_dir && !e.path.contains('/'))
                    .map(|e| json!({ "path": e.path, "level": access.level(&e.path).min(Level::Editor), "partial": !access.can_read(&e.path) }))
                    .collect();
                out.push(json!({
                    "id": brain.id,
                    "name": brain.name,
                    "slug": brain.slug,
                    "root_level": access.level("").min(Level::Editor),
                    "folders": folders,
                }));
            }
            Ok((out, svc.can_create_brain(&principal)))
        })
        .await?;
    let redirect_host = url::Url::parse(&req.redirect_uri).ok().and_then(|u| u.host_str().map(String::from));
    Ok(Json(json!({
        "client": {
            "id": req.client.client_id,
            "name": req.client.name,
            "kind": req.client.kind,
            "redirect_host": redirect_host,
        },
        "scope": req.scope,
        "can_write": req.scope.contains(oauth::SCOPE_WRITE),
        "can_create_brains": may_create && req.scope.contains(oauth::SCOPE_WRITE),
        "user": { "name": caller.user.name, "email": caller.user.email },
        "brains": brains,
    })))
}

#[derive(Deserialize)]
struct ConsentBody {
    params: AuthorizeParams,
    approve: bool,
    #[serde(default)]
    restrictions: Vec<Restriction>,
    /// The client may create brains of its own.
    #[serde(default)]
    create_brains: bool,
}

async fn consent_decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<ConsentBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let issuer = state.base_url(&headers);
    // Never trust what the page displayed: validate the request again.
    let req = match oauth::validate_authorize(&state.svc.store, &b.params, &issuer, state.oauth_fetch_policy)
        .await
    {
        Ok(r) => r,
        Err(e) => return Ok(authorize_error(e)),
    };
    if !b.approve {
        return Ok(Json(json!({ "redirect": oauth::deny(&req) })));
    }
    let (user, principal) = (caller.user.clone(), caller.principal.clone());
    let client_name = req.client.name.clone();
    let redirect = state
        .run(move |svc| {
            // Keep only folders the user can actually see; the level is
            // capped again at every request anyway.
            let mut kept = Vec::new();
            for r in b.restrictions {
                let path = memex_core::NotePath::parse(&r.path)?;
                let Ok((brain, access)) = svc.open_brain(&principal, &r.brain_id) else { continue };
                if access.can_see_dir(path.as_str()) {
                    kept.push(Restriction {
                        brain_id: brain.id,
                        path: path.as_str().to_string(),
                        level: r.level,
                    });
                }
            }
            let create_brains = b.create_brains && svc.can_create_brain(&principal);
            let (kept, keys) = svc.client_consent(&principal, kept)?;
            oauth::approve_with_keys(&svc.store, &user, &req, kept, create_brains, keys.as_ref())
                .map_err(|e| memex_core::Error::internal(e.description))
        })
        .await?;
    let user = caller.user.clone();
    let manage_url = format!("{issuer}/settings/connected");
    let st = state.clone();
    tokio::spawn(async move {
        let p = params(&[("client", &client_name), ("url", &manage_url)]);
        st.notify_user(&user, memex_notify::Event::AiConnected, p).await;
    });
    Ok(Json(json!({ "redirect": redirect })))
}
