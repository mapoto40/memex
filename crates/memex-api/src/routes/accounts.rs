//! Status, sign-in, profile, invitations, password resets and user administration.

use crate::error::{rate_limited, ApiError, ApiResult};
use crate::extract::{session_cookie, Caller, MaybeCaller, Peer, APP_TOKEN_PREFIX};
use crate::notifier::params;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::{header::SET_COOKIE, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use memex_auth::accounts::{self, NewInvitation};
use memex_core::{Error, Level, NotePath, Role, User};
use memex_notify::{AddressKind, Event};
use memex_store::InvitationGrant;
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/auth/bootstrap", post(bootstrap))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/me", get(me).patch(update_me).delete(delete_me))
        .route("/me/password", post(change_password))
        .route("/me/authorizations", get(list_authorizations))
        .route("/me/authorizations/{id}", delete(revoke_authorization))
        .route("/me/notifications", get(get_notifications).put(put_notifications))
        .route("/invite/{token}", get(peek_invitation).post(accept_invitation))
        .route("/password-reset", post(request_reset))
        .route("/password-reset/{token}", get(peek_reset).post(do_reset))
        .route("/users", get(list_users))
        .route("/users/{id}", patch(update_user).delete(delete_user))
        .route("/users/{id}/reset-link", post(reset_link))
        .route("/invitations", get(list_invitations).post(create_invitation))
        .route("/invitations/{id}", delete(revoke_invitation))
}

fn ip(state: &AppState, headers: &HeaderMap, peer: &Peer) -> String {
    state.client_ip(headers, peer.0)
}

fn is_secure(state: &AppState, headers: &HeaderMap) -> bool {
    state.is_https(headers)
}

fn locale_of(headers: &HeaderMap, requested: Option<&str>) -> String {
    match requested {
        Some(l) if !l.is_empty() => memex_i18n::normalize(l).to_string(),
        _ => {
            memex_i18n::negotiate(headers.get("accept-language").and_then(|v| v.to_str().ok()).unwrap_or(""))
                .to_string()
        }
    }
}

async fn status(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let setup_required = state.run(|svc| accounts::setup_required(&svc.store)).await?;
    let mut status = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "setup_required": setup_required,
        "instance_name": state.instance_name(),
        "public_url": state.base_url(&headers),
        "languages": memex_i18n::LANGS.iter().map(|(code, name)| json!({"code": code, "name": name})).collect::<Vec<_>>(),
    });
    if let Some(desktop) = &state.desktop {
        status["desktop"] = json!(true);
        status["connected"] = json!(desktop.connected.load(std::sync::atomic::Ordering::Relaxed));
        // The local instance is never set up with an admin key: its only
        // account mirrors the one on the server the app connects to.
        status["setup_required"] = json!(false);
    }
    Ok(Json(status))
}

/// Opens a session and returns the user, setting the cookie. Non-browser
/// clients pass `device_name` and get the token in the body instead.
fn signed_in(state: &AppState, headers: &HeaderMap, user: &User, token: &str, as_app: bool) -> Response {
    let mut body = json!({ "user": user });
    if as_app {
        body["token"] = json!(format!("{APP_TOKEN_PREFIX}{token}"));
        return Json(body).into_response();
    }
    ([(SET_COOKIE, session_cookie(token, is_secure(state, headers)))], Json(body)).into_response()
}

#[derive(Deserialize)]
struct BootstrapBody {
    key: String,
    email: String,
    name: String,
    password: String,
    locale: Option<String>,
}

async fn bootstrap(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<BootstrapBody>,
) -> ApiResult<Response> {
    if !state.login_limiter.check(&format!("bootstrap:{}", ip(&state, &headers, &peer))) {
        return Err(rate_limited());
    }
    let locale = locale_of(&headers, b.locale.as_deref());
    let ua = user_agent(&headers);
    let (user, token) = state
        .run(move |svc| {
            let user = accounts::bootstrap(&svc.store, &b.key, &b.email, &b.name, &b.password, &locale)?;
            let token = accounts::open_session(&svc.store, &user, &ua)?;
            Ok((user, token))
        })
        .await?;
    Ok(signed_in(&state, &headers, &user, &token, false))
}

fn user_agent(headers: &HeaderMap) -> String {
    headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

#[derive(Deserialize)]
struct LoginBody {
    email: String,
    password: String,
    /// Set by non-browser first-party clients (desktop app, sync).
    device_name: Option<String>,
}

async fn login(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> ApiResult<Response> {
    // Per address: every attempt counts. Per account: only failures count,
    // so the owner's own successful logins never lock the account.
    let ip_key = format!("ip:{}", ip(&state, &headers, &peer));
    let email_key = format!("email:{}", b.email.trim().to_lowercase());
    if !state.login_limiter.check(&ip_key) || state.login_limiter.blocked(&email_key) {
        return Err(rate_limited());
    }
    let as_app = b.device_name.is_some();
    let ua = b.device_name.clone().unwrap_or_else(|| user_agent(&headers));
    let result = state.run(move |svc| accounts::login(&svc.store, &b.email, &b.password, &ua)).await;
    let (user, token) = match result {
        Ok(ok) => ok,
        Err(e) => {
            state.login_limiter.check(&email_key);
            return Err(e);
        }
    };
    state.login_limiter.reset(&email_key);
    Ok(signed_in(&state, &headers, &user, &token, as_app))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: MaybeCaller,
) -> ApiResult<Response> {
    if let Some(session) = caller.0.and_then(|c| c.session) {
        state.run(move |svc| accounts::logout(&svc.store, &session)).await?;
    }
    Ok(([(SET_COOKIE, session_cookie("", is_secure(&state, &headers)))], StatusCode::NO_CONTENT)
        .into_response())
}

async fn me(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let can_create_brain = state.svc.can_create_brain(&caller.principal);
    Ok(Json(json!({
        "user": caller.user,
        "can_create_brain": can_create_brain,
        "delegated": !caller.principal.is_first_party(),
    })))
}

#[derive(Deserialize)]
struct ProfileBody {
    name: Option<String>,
    email: Option<String>,
    locale: Option<String>,
    /// Required to change the e-mail address.
    current_password: Option<String>,
}

async fn update_me(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<ProfileBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let user = state
        .run(move |svc| {
            let u = &caller.user;
            let locale = b.locale.as_deref().map(memex_i18n::normalize).unwrap_or(&u.locale).to_string();
            accounts::update_profile(
                &svc.store,
                u,
                b.name.as_deref().unwrap_or(&u.name),
                b.email.as_deref().unwrap_or(&u.email),
                &locale,
                b.current_password.as_deref(),
            )
        })
        .await?;
    Ok(Json(json!({ "user": user })))
}

#[derive(Deserialize)]
struct DeleteAccountBody {
    /// The current password: deleting an account cannot be done with a
    /// session alone (a borrowed, unlocked computer).
    password: String,
}

async fn delete_me(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<DeleteAccountBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    state.run(move |svc| accounts::delete_own_account(&svc.store, &caller.user, &b.password)).await?;
    // Other people's lists of members and rights changed.
    state.svc.emit(memex_service::Event::BrainsChanged);
    Ok(([(SET_COOKIE, session_cookie("", is_secure(&state, &headers)))], StatusCode::NO_CONTENT)
        .into_response())
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<PasswordBody>,
) -> ApiResult<Response> {
    let caller = caller.first_party()?;
    let ua = user_agent(&headers);
    let user = caller.user.clone();
    let token = state
        .run(move |svc| {
            accounts::change_password(&svc.store, &caller.user, &b.current, &b.new)?;
            // Every session was closed; keep this device signed in.
            accounts::open_session(&svc.store, &caller.user, &ua)
        })
        .await?;
    Ok(signed_in(&state, &headers, &user, &token, false))
}

async fn list_authorizations(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let list = state.run(move |svc| svc.store.list_oauth_authorizations(&caller.user.id)).await?;
    Ok(Json(json!({ "authorizations": list })))
}

async fn revoke_authorization(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state
        .run(move |svc| {
            let a =
                svc.store.get_oauth_authorization(&id)?.ok_or_else(|| Error::not_found("authorization"))?;
            if a.user_id != caller.user.id {
                return Err(Error::not_found("authorization"));
            }
            svc.store.revoke_oauth_authorization(&id)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- notification preferences ------------------------------------------

async fn get_notifications(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let (channels, contacts, prefs) = state
        .run(move |svc| {
            let id = &caller.user.id;
            Ok((svc.store.list_notify_channels()?, svc.store.user_contacts(id)?, svc.store.notify_prefs(id)?))
        })
        .await?;
    let channels: Vec<Value> = channels
        .iter()
        .filter(|c| c.enabled)
        .map(|c| {
            let spec = memex_notify::provider(&c.kind);
            json!({
                "id": c.id,
                "name": c.name,
                "kind": c.kind,
                "address_kind": spec.as_ref().map(|s| s.address.as_str()).unwrap_or("none"),
            })
        })
        .collect();
    let events: Vec<Value> = Event::all()
        .iter()
        .filter(|e| e.user_configurable())
        .map(|e| json!({ "event": e.as_str(), "label_key": e.label_key() }))
        .collect();
    Ok(Json(json!({
        "events": events,
        "channels": channels,
        "contacts": contacts.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "prefs": prefs.iter().map(|(e, c)| json!({"event": e, "channel_id": c})).collect::<Vec<_>>(),
        "customized": !prefs.is_empty(),
    })))
}

#[derive(Deserialize)]
struct PrefEntry {
    event: String,
    channel_id: String,
}

#[derive(Deserialize)]
struct NotificationsBody {
    #[serde(default)]
    contacts: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    prefs: Vec<PrefEntry>,
}

async fn put_notifications(
    State(state): State<AppState>,
    caller: Caller,
    Json(b): Json<NotificationsBody>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    let mut contacts = Vec::new();
    for (kind, address) in &b.contacts {
        let k = match kind.as_str() {
            "email" => AddressKind::Email,
            "phone" => AddressKind::Phone,
            "telegram" => AddressKind::Telegram,
            _ => return Err(crate::error::invalid("unknown contact kind")),
        };
        let address = if address.trim().is_empty() {
            String::new()
        } else {
            memex_notify::validate_address(k, address)
                .map_err(|e| ApiError(Error::invalid("error-invalid", e.to_string())))?
        };
        contacts.push((kind.clone(), address));
    }
    let prefs: Vec<(String, String)> = b
        .prefs
        .into_iter()
        .filter(|p| Event::parse(&p.event).map(|e| e.user_configurable()).unwrap_or(false))
        .map(|p| (p.event, p.channel_id))
        .collect();
    state
        .run(move |svc| {
            for (kind, address) in &contacts {
                svc.store.set_user_contact(&caller.user.id, kind, address)?;
            }
            svc.store.set_notify_prefs(&caller.user.id, &prefs)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- invitations -------------------------------------------------------

async fn peek_invitation(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let (inv, inviter) = state
        .run(move |svc| {
            let inv = accounts::peek_invitation(&svc.store, &token)?;
            let inviter = svc.store.get_user(&inv.created_by)?.map(|u| u.name).unwrap_or_default();
            Ok((inv, inviter))
        })
        .await?;
    Ok(Json(json!({
        "role": inv.role,
        "email": inv.email,
        "inviter": inviter,
        "instance_name": state.instance_name(),
    })))
}

#[derive(Deserialize)]
struct AcceptBody {
    email: String,
    name: String,
    password: String,
    locale: Option<String>,
}

async fn accept_invitation(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Path(token): Path<String>,
    Json(b): Json<AcceptBody>,
) -> ApiResult<Response> {
    if !state.signup_limiter.check(&ip(&state, &headers, &peer)) {
        return Err(rate_limited());
    }
    let locale = locale_of(&headers, b.locale.as_deref());
    let ua = user_agent(&headers);
    let (user, session) = state
        .run(move |svc| {
            let user =
                accounts::accept_invitation(&svc.store, &token, &b.email, &b.name, &b.password, &locale)?;
            let session = accounts::open_session(&svc.store, &user, &ua)?;
            Ok((user, session))
        })
        .await?;
    state.svc.emit(memex_service::Event::BrainsChanged);
    Ok(signed_in(&state, &headers, &user, &session, false))
}

async fn list_invitations(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let list = state
        .run(move |svc| {
            let all = svc.store.list_invitations()?;
            Ok(if caller.user.role == Role::Admin {
                all
            } else {
                all.into_iter().filter(|i| i.created_by == caller.user.id).collect()
            })
        })
        .await?;
    Ok(Json(json!({ "invitations": list, "now": memex_core::now() })))
}

#[derive(Deserialize)]
struct InvitationBody {
    role: Role,
    #[serde(default)]
    grants: Vec<InvitationGrant>,
    email: Option<String>,
    ttl_hours: Option<i64>,
    max_uses: Option<i64>,
    /// Send the link to `email` through a configured channel.
    #[serde(default)]
    send: bool,
}

async fn create_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Json(b): Json<InvitationBody>,
) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let inviter = caller.user.clone();
    let (email, send, role) = (b.email.clone(), b.send, b.role);
    let (inv, token) = state
        .run(move |svc| {
            // Nobody can hand out rights they do not hold as owner.
            let mut grants = Vec::new();
            for g in b.grants {
                let path = NotePath::parse(&g.path)?;
                let (brain, access) = svc.open_brain(&caller.principal, &g.brain_id)?;
                if access.level(path.as_str()) < Level::Owner {
                    return Err(Error::forbidden());
                }
                grants.push(InvitationGrant {
                    brain_id: brain.id,
                    path: path.as_str().to_string(),
                    level: g.level,
                });
            }
            accounts::create_invitation(
                &svc.store,
                &caller.user,
                NewInvitation {
                    role: b.role,
                    grants,
                    email: b.email,
                    ttl: b.ttl_hours.unwrap_or(7 * 24) * 3600,
                    max_uses: b.max_uses.unwrap_or(1),
                },
            )
        })
        .await?;
    let url = format!("{}/invite/{token}", state.base_url(&headers));
    let mut sent = false;
    if let (true, Some(email)) = (send, email.filter(|e| !e.trim().is_empty())) {
        let p = params(&[("inviter", &inviter.name), ("role", role.as_str()), ("url", &url)]);
        sent = state.notify_email(email.trim(), Event::Invitation, &inviter.locale, p).await;
    }
    Ok(Json(json!({ "invitation": inv, "url": url, "sent": sent })))
}

async fn revoke_invitation(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.first_party()?;
    state
        .run(move |svc| {
            let mine = svc
                .store
                .list_invitations()?
                .into_iter()
                .any(|i| i.id == id && i.created_by == caller.user.id);
            if caller.user.role != Role::Admin && !mine {
                return Err(Error::not_found("invitation"));
            }
            svc.store.revoke_invitation(&id)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- password resets ---------------------------------------------------

#[derive(Deserialize)]
struct ResetRequestBody {
    email: String,
}

/// Always answers 204, whether or not the account exists.
async fn request_reset(
    State(state): State<AppState>,
    peer: Peer,
    headers: HeaderMap,
    Json(b): Json<ResetRequestBody>,
) -> ApiResult<StatusCode> {
    if !state.signup_limiter.check(&format!("reset:{}", ip(&state, &headers, &peer))) {
        return Err(rate_limited());
    }
    let found = state
        .run(move |svc| match svc.store.get_user_by_email(&b.email)? {
            Some((user, _)) if !user.disabled => {
                let token = accounts::create_password_reset(&svc.store, &user.id)?;
                Ok(Some((user, token)))
            }
            _ => Ok(None),
        })
        .await?;
    if let Some((user, token)) = found {
        let url = format!("{}/reset-password/{token}", state.base_url(&headers));
        let state = state.clone();
        // Sent in the background so timing does not reveal whether the account exists.
        tokio::spawn(async move {
            state.notify_user(&user, Event::PasswordReset, params(&[("url", &url)])).await;
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn peek_reset(State(state): State<AppState>, Path(token): Path<String>) -> ApiResult<Json<Value>> {
    let user = state.run(move |svc| accounts::peek_password_reset(&svc.store, &token)).await?;
    Ok(Json(json!({ "email": user.email, "name": user.name })))
}

#[derive(Deserialize)]
struct ResetBody {
    password: String,
}

async fn do_reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
    Json(b): Json<ResetBody>,
) -> ApiResult<Response> {
    let ua = user_agent(&headers);
    let (user, session) = state
        .run(move |svc| {
            let user = accounts::reset_password(&svc.store, &token, &b.password)?;
            let session = accounts::open_session(&svc.store, &user, &ua)?;
            Ok((user, session))
        })
        .await?;
    Ok(signed_in(&state, &headers, &user, &session, false))
}

// ----- users -------------------------------------------------------------

/// Admins get everything; members get a directory (to share folders with);
/// guests only see themselves.
async fn list_users(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    let caller = caller.first_party()?;
    let role = caller.user.role;
    let me = caller.user.id.clone();
    let users = state.run(|svc| svc.store.list_users()).await?;
    let users: Vec<Value> = match role {
        Role::Admin => users.iter().map(|u| json!(u)).collect(),
        Role::Member => users
            .iter()
            .filter(|u| !u.disabled)
            .map(|u| json!({"id": u.id, "name": u.name, "email": u.email, "role": u.role}))
            .collect(),
        Role::Guest => users
            .iter()
            .filter(|u| u.id == me)
            .map(|u| json!({"id": u.id, "name": u.name, "email": u.email, "role": u.role}))
            .collect(),
    };
    Ok(Json(json!({ "users": users })))
}

#[derive(Deserialize)]
struct UserPatch {
    role: Option<Role>,
    disabled: Option<bool>,
}

async fn update_user(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<UserPatch>,
) -> ApiResult<Json<Value>> {
    let caller = caller.admin()?;
    let user = state
        .run(move |svc| {
            let target = svc.store.get_user(&id)?.ok_or_else(|| Error::not_found("user"))?;
            accounts::admin_update_user(
                &svc.store,
                &caller.user,
                &id,
                b.role.unwrap_or(target.role),
                b.disabled.unwrap_or(target.disabled),
            )
        })
        .await?;
    state.svc.emit(memex_service::Event::BrainsChanged);
    Ok(Json(json!({ "user": user })))
}

async fn delete_user(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let caller = caller.admin()?;
    state.run(move |svc| accounts::admin_delete_user(&svc.store, &caller.user, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The fallback when no notification channel is configured: an admin
/// generates the reset link and passes it on by hand.
async fn reset_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    caller.admin()?;
    let token = state.run(move |svc| accounts::create_password_reset(&svc.store, &id)).await?;
    Ok(Json(json!({ "url": format!("{}/reset-password/{token}", state.base_url(&headers)) })))
}
