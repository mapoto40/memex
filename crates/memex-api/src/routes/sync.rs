//! Sync protocol endpoints. See `docs/sync-protocol.md`.

use crate::error::ApiResult;
use crate::extract::Caller;
use crate::state::AppState;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use memex_core::{Principal, Via};
use memex_sync::protocol::{ChangesPage, PushRequest, PushResponse, Snapshot};
use memex_sync::server;
use serde::Deserialize;

/// Base64 inflates content by a third: room for one 50 MB file per request.
const PUSH_LIMIT: usize = 72 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/sync/{brain}/snapshot", get(snapshot))
        .route("/sync/{brain}/changes", get(changes))
        .route("/sync/{brain}/blob", get(blob))
        .route("/sync/{brain}/push", post(push).layer(DefaultBodyLimit::max(PUSH_LIMIT)))
}

/// Changes made through these endpoints are attributed to the sync interface.
fn as_sync(caller: Caller) -> Principal {
    let mut p = caller.principal;
    if p.is_first_party() {
        p.via = Via::Sync;
    }
    p
}

async fn snapshot(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Snapshot>> {
    let p = as_sync(caller);
    Ok(Json(state.run(move |svc| server::snapshot(svc, &p, &brain)).await?))
}

#[derive(Deserialize)]
struct ChangesQuery {
    #[serde(default)]
    since: i64,
    limit: Option<i64>,
}

async fn changes(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<ChangesQuery>,
) -> ApiResult<Json<ChangesPage>> {
    let p = as_sync(caller);
    Ok(Json(state.run(move |svc| server::changes(svc, &p, &brain, q.since, q.limit.unwrap_or(1000))).await?))
}

#[derive(Deserialize)]
struct BlobQuery {
    path: String,
    hash: String,
}

async fn blob(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<BlobQuery>,
) -> ApiResult<Response> {
    let p = as_sync(caller);
    let bytes = state.run(move |svc| server::blob(svc, &p, &brain, &q.path, &q.hash)).await?;
    let mut res = bytes.into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    res.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    Ok(res)
}

async fn push(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(req): Json<PushRequest>,
) -> ApiResult<Json<PushResponse>> {
    let p = as_sync(caller);
    Ok(Json(state.run(move |svc| server::push(svc, &p, &brain, &req)).await?))
}
