//! Real-time event stream over WebSocket.

use crate::error::ApiError;
use crate::extract::{authenticate, same_origin, Caller};
use crate::state::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use memex_core::{Error, Principal};
use memex_service::Event;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

pub async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
    caller: Caller,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    // A WebSocket handshake is a GET that carries cookies: without this
    // check any website could open the stream as the visitor.
    if !same_origin(&state, &headers) {
        return Err(ApiError(Error::forbidden()));
    }
    caller.first_party()?;
    Ok(ws.on_upgrade(move |socket| stream(state, headers, socket)))
}

/// Who is listening *now*. The credentials presented at the handshake are
/// checked again for every event, so a stream ends with its session (logout,
/// disabled account, password change) and follows role changes.
fn listener(state: &AppState, headers: &HeaderMap) -> Option<Principal> {
    authenticate(state, &Method::GET, headers).ok().map(|c| c.principal)
}

/// Should this listener receive this event?
fn visible(state: &AppState, p: &Principal, event: &Event) -> bool {
    match event {
        Event::Changed { brain_id, change } => state
            .svc
            .store
            .get_brain(brain_id)
            .ok()
            .flatten()
            .and_then(|b| state.svc.access(p, &b).ok())
            .map(|a| a.can_read(&change.path))
            .unwrap_or(false),
        // Only for people who can open the brain at all.
        Event::ScopeChanged { brain_id, user_id } => match user_id {
            Some(u) => *u == p.user_id,
            None => state.svc.open_brain(p, brain_id).is_ok(),
        },
        Event::BrainsChanged | Event::PublicUrl { .. } => true,
    }
}

enum Verdict {
    Send,
    Skip,
    /// The session is gone: close the stream.
    Close,
}

async fn stream(state: AppState, headers: HeaderMap, mut socket: WebSocket) {
    let mut rx = state.svc.subscribe();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            event = rx.recv() => {
                let payload = match event {
                    Ok(event) => {
                        let (st, h, ev) = (state.clone(), headers.clone(), event.clone());
                        let verdict = tokio::task::spawn_blocking(move || match listener(&st, &h) {
                            None => Verdict::Close,
                            Some(p) if visible(&st, &p, &ev) => Verdict::Send,
                            Some(_) => Verdict::Skip,
                        })
                        .await
                        .unwrap_or(Verdict::Close);
                        match verdict {
                            Verdict::Send => serde_json::to_string(&event).unwrap_or_default(),
                            Verdict::Skip => continue,
                            Verdict::Close => break,
                        }
                    }
                    // Too slow to keep up: tell the client to refetch everything.
                    Err(RecvError::Lagged(_)) => r#"{"type":"resync"}"#.to_string(),
                    Err(RecvError::Closed) => break,
                };
                if socket.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                // Also the moment to notice a session that ended quietly.
                let (st, h) = (state.clone(), headers.clone());
                let alive = tokio::task::spawn_blocking(move || listener(&st, &h).is_some()).await.unwrap_or(false);
                if !alive || socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
