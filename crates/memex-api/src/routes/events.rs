//! Real-time event stream over WebSocket.

use crate::error::ApiError;
use crate::extract::{same_origin, Caller};
use crate::state::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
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
    let principal = caller.principal;
    Ok(ws.on_upgrade(move |socket| stream(state, principal, socket)))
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
        Event::ScopeChanged { user_id, .. } => user_id.as_ref().map(|u| *u == p.user_id).unwrap_or(true),
        Event::BrainsChanged | Event::PublicUrl { .. } => true,
    }
}

async fn stream(state: AppState, principal: Principal, mut socket: WebSocket) {
    let mut rx = state.svc.subscribe();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    loop {
        tokio::select! {
            event = rx.recv() => {
                let payload = match event {
                    Ok(event) => {
                        let (st, p, ev) = (state.clone(), principal.clone(), event.clone());
                        let ok = tokio::task::spawn_blocking(move || visible(&st, &p, &ev)).await.unwrap_or(false);
                        if !ok {
                            continue;
                        }
                        serde_json::to_string(&event).unwrap_or_default()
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
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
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
}
