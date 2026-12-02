//! Brains, files, grants, search and graph.

use crate::error::{invalid, ApiResult};
use crate::extract::Caller;
use crate::notifier::params;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use memex_core::{Error, FileMeta, Level};
use memex_service::{WriteMode, WriteOutcome};
use serde::Deserialize;
use serde_json::{json, Value};

/// Uploads may be a little larger than the 50 MB file limit (the service
/// enforces the exact limit and reports a proper error).
const BODY_LIMIT: usize = 52 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/brains", get(list).post(create))
        .route("/brains/{brain}", get(show).patch(rename).delete(remove))
        .route("/brains/{brain}/tree", get(tree))
        .route(
            "/brains/{brain}/files/{*path}",
            get(read).put(write).delete(delete_path).layer(DefaultBodyLimit::max(BODY_LIMIT)),
        )
        .route("/brains/{brain}/move", post(move_path))
        .route("/brains/{brain}/folders", post(mkdir))
        .route("/brains/{brain}/history/{*path}", get(history))
        .route("/brains/{brain}/links/{*path}", get(links))
        .route("/brains/{brain}/search", get(search))
        .route("/brains/{brain}/graph", get(graph))
        .route("/brains/{brain}/changes", get(changes))
        .route("/brains/{brain}/grants", get(list_grants).put(set_grant).delete(remove_grant))
}

async fn list(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let brains = state.run(move |svc| svc.list_brains(&caller.principal)).await?;
    Ok(Json(json!({ "brains": brains })))
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<NameBody>,
) -> ApiResult<Json<Value>> {
    let brain = state.run(move |svc| svc.create_brain(&caller.principal, &b.name)).await?;
    Ok(Json(json!({ "brain": brain })))
}

async fn show(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let info = state
        .run(move |svc| {
            let (b, _) = svc.open_brain(&caller.principal, &brain)?;
            svc.list_brains(&caller.principal)?
                .into_iter()
                .find(|i| i.brain.id == b.id)
                .ok_or_else(|| Error::not_found("brain"))
        })
        .await?;
    Ok(Json(json!({ "brain": info })))
}

async fn rename(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<NameBody>,
) -> ApiResult<Json<Value>> {
    let brain = state.run(move |svc| svc.rename_brain(&caller.principal, &brain, &b.name)).await?;
    Ok(Json(json!({ "brain": brain })))
}

async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.delete_brain(&caller.principal, &brain)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn tree(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let (entries, seq) = state
        .run(move |svc| {
            let (b, _) = svc.open_brain(&caller.principal, &brain)?;
            Ok((svc.tree(&caller.principal, &b.id)?, b.seq))
        })
        .await?;
    Ok(Json(json!({ "entries": entries, "seq": seq })))
}

#[derive(Deserialize)]
struct ReadQuery {
    /// Read the version recorded at this change number instead of the current one.
    seq: Option<i64>,
    /// Force a download (`Content-Disposition: attachment`).
    download: Option<String>,
}

/// Content types that are safe to display inline from our own origin.
/// Everything else is sent as a download. HTML and SVG are never rendered
/// as documents: a note attachment must not be able to run script here.
fn inline_type(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "md" | "markdown" | "txt" | "canvas" | "json" | "csv" | "yml" | "yaml" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn header_value(s: &str) -> HeaderValue {
    HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<ReadQuery>,
) -> ApiResult<Response> {
    let p = path.clone();
    let (bytes, meta) = state
        .run(move |svc| match q.seq {
            Some(seq) => Ok((svc.read_version(&caller.principal, &brain, &p, seq)?, None)),
            None => {
                let f = svc.read(&caller.principal, &brain, &p)?;
                Ok((f.bytes, Some(f.meta)))
            }
        })
        .await?;
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    let inline = inline_type(&path).filter(|_| q.download.is_none());
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(inline.unwrap_or("application/octet-stream")));
    if inline.is_none() {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    }
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Even if a browser decided to render it, it would be inert.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; style-src 'unsafe-inline'"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    if let Some(meta) = meta {
        h.insert(header::ETAG, header_value(&format!("\"{}\"", meta.hash)));
        h.insert("x-memex-hash", header_value(&meta.hash));
        h.insert("x-memex-seq", header_value(&meta.seq.to_string()));
        h.insert("x-memex-updated-at", header_value(&meta.updated_at.to_string()));
    }
    Ok(res)
}

#[derive(Deserialize)]
struct WriteQuery {
    /// `overwrite` (default), `create` or `merge`.
    mode: Option<String>,
    /// Hash of the version the edit started from (`merge`).
    base: Option<String>,
    /// Only write if the current hash is this one.
    if_match: Option<String>,
}

fn outcome_json(outcome: WriteOutcome) -> Value {
    let meta_json = |m: &FileMeta| json!(m);
    match outcome {
        WriteOutcome::Written { meta } => json!({ "outcome": "written", "meta": meta_json(&meta) }),
        WriteOutcome::Unchanged { meta } => json!({ "outcome": "unchanged", "meta": meta_json(&meta) }),
        WriteOutcome::Merged { meta, content } => json!({
            "outcome": "merged",
            "meta": meta_json(&meta),
            "content": String::from_utf8_lossy(&content),
        }),
        WriteOutcome::Conflict { meta, conflict_path, conflict_meta } => json!({
            "outcome": "conflict",
            "meta": meta_json(&meta),
            "conflict_path": conflict_path,
            "conflict_meta": meta_json(&conflict_meta),
        }),
    }
}

async fn write(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<WriteQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let if_match = q.if_match.or_else(|| {
        headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()).map(|v| v.trim_matches('"').to_string())
    });
    let mode = match (q.mode.as_deref(), if_match) {
        (Some("merge"), _) => WriteMode::Merge { base: q.base.filter(|b| !b.is_empty()) },
        (Some("create"), _) => WriteMode::Create,
        (None | Some("overwrite"), Some(hash)) => WriteMode::IfMatch(hash),
        (None | Some("overwrite"), None) => WriteMode::Overwrite,
        _ => return Err(invalid("unknown write mode")),
    };
    let outcome =
        state.run(move |svc| svc.write(&caller.principal, &brain, &path, body.to_vec(), mode)).await?;
    Ok(Json(outcome_json(outcome)))
}

#[derive(Deserialize)]
struct DeleteQuery {
    if_match: Option<String>,
}

async fn delete_path(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<Json<Value>> {
    let n = state.run(move |svc| svc.delete(&caller.principal, &brain, &path, q.if_match.as_deref())).await?;
    Ok(Json(json!({ "deleted": n })))
}

#[derive(Deserialize)]
struct MoveBody {
    from: String,
    to: String,
}

async fn move_path(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<MoveBody>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.rename(&caller.principal, &brain, &b.from, &b.to)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FolderBody {
    path: String,
}

async fn mkdir(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<FolderBody>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.mkdir(&caller.principal, &brain, &b.path)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

async fn history(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
    Query(q): Query<LimitQuery>,
) -> ApiResult<Json<Value>> {
    let list = state
        .run(move |svc| svc.history(&caller.principal, &brain, &path, q.limit.unwrap_or(50) as i64))
        .await?;
    Ok(Json(json!({ "changes": list })))
}

async fn links(
    State(state): State<AppState>,
    caller: Caller,
    Path((brain, path)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let info = state.run(move |svc| svc.links(&caller.principal, &brain, &path)).await?;
    Ok(Json(json!(info)))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    limit: Option<usize>,
}

async fn search(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<Json<Value>> {
    let hits =
        state.run(move |svc| svc.search(&caller.principal, &brain, &q.q, q.limit.unwrap_or(20))).await?;
    Ok(Json(json!({ "hits": hits })))
}

async fn graph(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let g = state.run(move |svc| svc.graph(&caller.principal, &brain)).await?;
    Ok(Json(json!(g)))
}

async fn changes(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<LimitQuery>,
) -> ApiResult<Json<Value>> {
    let list =
        state.run(move |svc| svc.recent_changes(&caller.principal, &brain, q.limit.unwrap_or(50))).await?;
    Ok(Json(json!({ "changes": list, "now": memex_core::now() })))
}

async fn list_grants(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
) -> ApiResult<Json<Value>> {
    let grants = state.run(move |svc| svc.list_grants(&caller.principal, &brain)).await?;
    Ok(Json(json!({ "grants": grants })))
}

#[derive(Deserialize)]
struct GrantBody {
    #[serde(default)]
    path: String,
    user_id: String,
    level: Level,
}

async fn set_grant(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Path(brain): Path<String>,
    Json(b): Json<GrantBody>,
) -> ApiResult<StatusCode> {
    let actor = caller.user.name.clone();
    let (path, level, user_id) = (b.path.clone(), b.level, b.user_id.clone());
    let (brain_name, target) = state
        .run(move |svc| {
            svc.set_grant(&caller.principal, &brain, &b.path, &b.user_id, b.level)?;
            let (brain, _) = svc.open_brain(&caller.principal, &brain)?;
            Ok((brain.name, svc.store.get_user(&user_id)?))
        })
        .await?;
    if let (Some(target), true) = (target, level >= Level::Read) {
        let url = state.base_url(&headers);
        let state = state.clone();
        tokio::spawn(async move {
            let p = params(&[
                ("actor", &actor),
                ("brain", &brain_name),
                ("path", &path),
                ("level", level.as_str()),
                ("url", &url),
            ]);
            state.notify_user(&target, memex_notify::Event::AccessGranted, p).await;
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct GrantQuery {
    #[serde(default)]
    path: String,
    user_id: String,
}

async fn remove_grant(
    State(state): State<AppState>,
    caller: Caller,
    Path(brain): Path<String>,
    Query(q): Query<GrantQuery>,
) -> ApiResult<StatusCode> {
    state.run(move |svc| svc.remove_grant(&caller.principal, &brain, &q.path, &q.user_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}
