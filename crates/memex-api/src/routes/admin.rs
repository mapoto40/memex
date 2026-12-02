//! Instance administration: settings, audit log, notification channels, updates.

use crate::error::{invalid, ApiError, ApiResult};
use crate::extract::Caller;
use crate::notifier::params;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use memex_core::{new_id, now, Error};
use memex_notify::Event;
use memex_store::NotifyChannel;
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/settings", get(get_settings).patch(patch_settings))
        .route("/admin/audit", get(audit))
        .route("/admin/notify/providers", get(providers))
        .route("/admin/notify/channels", get(list_channels).post(create_channel))
        .route("/admin/notify/channels/{id}", patch(update_channel).delete(delete_channel))
        .route("/admin/notify/channels/{id}/test", post(test_channel))
        .route("/admin/update", get(update_status))
        .route("/admin/update/check", post(update_check))
        .route("/admin/update/apply", post(update_apply))
}

const UPDATE_MODES: &[&str] = &["auto", "notify", "manual"];

fn settings_json(state: &AppState, headers: &HeaderMap) -> Value {
    let get = |k: &str| state.svc.store.get_setting(k).ok().flatten();
    json!({
        "instance_name": state.instance_name(),
        "allow_member_brains": state.svc.setting_bool("allow_member_brains", false),
        "update_mode": get("update_mode").unwrap_or_else(|| "notify".into()),
        "public_url": state.base_url(headers),
        "public_url_is_configured": !state.public_url().is_empty(),
    })
}

async fn get_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(settings_json(&state, &headers)))
}

#[derive(Deserialize)]
struct SettingsPatch {
    instance_name: Option<String>,
    allow_member_brains: Option<bool>,
    update_mode: Option<String>,
}

async fn patch_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<SettingsPatch>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    if let Some(mode) = &b.update_mode {
        if !UPDATE_MODES.contains(&mode.as_str()) {
            return Err(invalid("update_mode must be auto, notify or manual"));
        }
    }
    state
        .run(move |svc| {
            if let Some(name) = b.instance_name {
                let name: String = name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
                svc.store.set_setting("instance_name", &name)?;
            }
            if let Some(v) = b.allow_member_brains {
                svc.store.set_setting("allow_member_brains", if v { "true" } else { "false" })?;
            }
            if let Some(mode) = b.update_mode {
                svc.store.set_setting("update_mode", &mode)?;
            }
            svc.store.audit(&memex_store::AuditEntry {
                user_id: Some(caller.user.id.clone()),
                actor: caller.user.name.clone(),
                action: "settings.updated".into(),
                ..Default::default()
            })
        })
        .await?;
    Ok(Json(settings_json(&state, &headers)))
}

#[derive(Deserialize)]
struct AuditQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

async fn audit(
    State(state): State<AppState>,
    caller: Caller,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let entries =
        state.run(move |svc| svc.store.list_audit(q.before, q.limit.unwrap_or(100).clamp(1, 500))).await?;
    Ok(Json(json!({ "entries": entries })))
}

// ----- notification channels --------------------------------------------

async fn providers(caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(json!({ "providers": memex_notify::providers() })))
}

/// Channel as shown to admins: secrets are blanked.
fn channel_json(c: &NotifyChannel) -> Value {
    json!({
        "id": c.id,
        "kind": c.kind,
        "name": c.name,
        "enabled": c.enabled,
        "created_at": c.created_at,
        "config": memex_notify::redact_config(&c.kind, &c.config),
        "address_kind": memex_notify::provider(&c.kind).map(|p| p.address.as_str()).unwrap_or("none"),
    })
}

async fn list_channels(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let list = state.run(|svc| svc.store.list_notify_channels()).await?;
    Ok(Json(json!({ "channels": list.iter().map(channel_json).collect::<Vec<_>>() })))
}

#[derive(Deserialize)]
struct ChannelBody {
    kind: Option<String>,
    name: Option<String>,
    config: Option<Value>,
    enabled: Option<bool>,
}

fn check_config(kind: &str, config: &Value) -> Result<(), ApiError> {
    memex_notify::build(kind, config)
        .map(|_| ())
        .map_err(|e| ApiError(Error::invalid("error-invalid", e.to_string())))
}

fn clean_channel_name(name: Option<String>, fallback: &str) -> String {
    let name: String = name.unwrap_or_default().trim().chars().filter(|c| !c.is_control()).take(60).collect();
    if name.is_empty() {
        fallback.to_string()
    } else {
        name
    }
}

async fn create_channel(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<ChannelBody>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let kind = b.kind.ok_or_else(|| invalid("kind is required"))?;
    if memex_notify::provider(&kind).is_none() {
        return Err(invalid("unknown channel kind"));
    }
    let config = memex_notify::merge_config(&kind, &json!({}), &b.config.unwrap_or_else(|| json!({})));
    check_config(&kind, &config)?;
    let channel = NotifyChannel {
        id: new_id(),
        name: clean_channel_name(b.name, &kind),
        kind,
        config,
        enabled: b.enabled.unwrap_or(true),
        created_at: now(),
    };
    let c = channel.clone();
    state.run(move |svc| svc.store.upsert_notify_channel(&c)).await?;
    Ok(Json(json!({ "channel": channel_json(&channel) })))
}

async fn update_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<ChannelBody>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let channel = state
        .run(move |svc| {
            let mut c = svc.store.get_notify_channel(&id)?.ok_or_else(|| Error::not_found("channel"))?;
            if let Some(new) = &b.config {
                // Secrets left blank by the form keep their stored value.
                c.config = memex_notify::merge_config(&c.kind, &c.config, new);
                memex_notify::build(&c.kind, &c.config)
                    .map_err(|e| Error::invalid("error-invalid", e.to_string()))?;
            }
            if b.name.is_some() {
                c.name = clean_channel_name(b.name, &c.kind);
            }
            if let Some(enabled) = b.enabled {
                c.enabled = enabled;
            }
            svc.store.upsert_notify_channel(&c)?;
            Ok(c)
        })
        .await?;
    Ok(Json(json!({ "channel": channel_json(&channel) })))
}

async fn delete_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    caller.admin()?;
    state.run(move |svc| svc.store.delete_notify_channel(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct TestBody {
    /// Recipient address; defaults to the admin's own e-mail for e-mail channels.
    to: Option<String>,
}

async fn test_channel(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<TestBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let channel = state
        .run(move |svc| svc.store.get_notify_channel(&id)?.ok_or_else(|| Error::not_found("channel")))
        .await?;
    let to = b.to.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| caller.user.email.clone());
    let p = params(&[("recipient", &caller.user.name), ("instance", &state.instance_name())]);
    match state.send_on(&channel, to.trim(), Event::Test, &caller.user.locale, &p).await {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        // The provider's answer is exactly what the admin needs to fix the configuration.
        Err(e) => Ok(Json(json!({ "ok": false, "error": e.to_string() }))),
    }
}

// ----- updates -----------------------------------------------------------

async fn update_status(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    Ok(Json(json!(state.updater.status())))
}

async fn update_check(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.admin()?;
    match state.updater.check().await {
        Ok(status) => Ok(Json(json!(status))),
        Err(e) => {
            let mut status = state.updater.status();
            status.error = Some(e);
            Ok(Json(json!(status)))
        }
    }
}

async fn update_apply(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let _ = state.svc.store.audit(&memex_store::AuditEntry {
        user_id: Some(caller.user.id.clone()),
        actor: caller.user.name.clone(),
        action: "update.apply".into(),
        ..Default::default()
    });
    match state.updater.apply().await {
        Ok(()) => Ok(Json(json!({ "ok": true }))),
        Err(e) => Ok(Json(json!({ "ok": false, "error": e }))),
    }
}
