//! Real-time events: one WebSocket with automatic reconnection, and a
//! polling fallback while it is down.

use crate::i18n;
use crate::logic::types::{Me, ServerEvent};
use crate::state::{app, AppState, Presence, Session, ToastKind};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use std::cell::{Cell, RefCell};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{MessageEvent, WebSocket};

thread_local! {
    static SOCKET: RefCell<Option<WebSocket>> = const { RefCell::new(None) };
    static WANTED: Cell<bool> = const { Cell::new(false) };
    static ATTEMPT: Cell<u32> = const { Cell::new(0) };
    static EVER_CONNECTED: Cell<bool> = const { Cell::new(false) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
}

/// How long a "someone is editing" badge stays after their last change.
pub const PRESENCE_SECS: i64 = 60;

pub fn presence_key(brain_id: &str, path: &str) -> String {
    format!("{brain_id}:{path}")
}

/// Starts the background timers (once): clock tick and polling fallback.
pub fn start_timers() {
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let mut ticks = 0u32;
    util::set_interval_forever(
        move || {
            let state = app();
            ticks += 1;
            // Relative times and presence badges age.
            if ticks.is_multiple_of(2) {
                state.now.set(util::now());
                let cutoff = util::now() - PRESENCE_SECS;
                if state.presence.with_untracked(|p| p.values().any(|v| v.at < cutoff)) {
                    state.presence.update(|p| p.retain(|_, v| v.at >= cutoff));
                }
            }
            // Local mode: a request of an AI client must not be missed, and
            // goes away when its time is up.
            if state.ai.with_untracked(|ai| ai.as_ref().map(|ai| ai.enabled).unwrap_or(false)) {
                spawn_local(async move {
                    state.load_ai().await;
                });
            }
            // Polling fallback: every ~15 s while the socket is down.
            let signed_in = matches!(state.session.get_untracked(), Session::SignedIn(_));
            if ticks.is_multiple_of(3) && signed_in && !state.online.get_untracked() {
                spawn_local(async move {
                    state.load_tree().await;
                });
            }
        },
        5_000,
    );
}

pub fn connect() {
    WANTED.with(|w| w.set(true));
    open();
}

pub fn disconnect() {
    WANTED.with(|w| w.set(false));
    if let Some(ws) = SOCKET.with(|s| s.borrow_mut().take()) {
        let _ = ws.close();
    }
    app().online.set(false);
}

fn open() {
    if SOCKET.with(|s| s.borrow().is_some()) || !WANTED.with(|w| w.get()) {
        return;
    }
    let Some(location) = util::window().map(|w| w.location()) else { return };
    let scheme = if location.protocol().ok().as_deref() == Some("https:") { "wss" } else { "ws" };
    let host = location.host().unwrap_or_default();
    let Ok(ws) = WebSocket::new(&format!("{scheme}://{host}/api/v1/events")) else {
        retry_later();
        return;
    };
    let state = app();

    let on_open = Closure::<dyn FnMut()>::new(move || {
        ATTEMPT.with(|a| a.set(0));
        state.online.set(true);
        // Anything may have happened while we were away.
        if EVER_CONNECTED.with(|e| e.replace(true)) {
            resync(state);
        }
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    on_open.forget();

    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
        let Some(text) = ev.data().as_string() else { return };
        if let Ok(event) = serde_json::from_str::<ServerEvent>(&text) {
            handle(state, event);
        }
    });
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();

    let this = ws.clone();
    let on_close = Closure::<dyn FnMut()>::new(move || {
        let current = SOCKET.with(|s| s.borrow().as_ref().map(|w| w == &this).unwrap_or(false));
        if current {
            SOCKET.with(|s| s.borrow_mut().take());
        } else {
            return;
        }
        state.online.set(false);
        if !WANTED.with(|w| w.get()) {
            return;
        }
        // The server closes the socket when the session ends: only keep
        // trying while we are still signed in (a 401 shows the login screen).
        spawn_local(async move {
            match crate::api::get::<Me>("/me").await {
                Err(e) if e.is_unauthorized() => {}
                _ => retry_later(),
            }
        });
    });
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    on_close.forget();

    SOCKET.with(|s| *s.borrow_mut() = Some(ws));
}

fn retry_later() {
    if !WANTED.with(|w| w.get()) {
        return;
    }
    let attempt = ATTEMPT.with(|a| {
        a.set(a.get() + 1);
        a.get()
    });
    // 1 s, 2 s, 4 s … capped at 30 s.
    let delay = (1000u32.saturating_mul(1 << attempt.min(5).saturating_sub(1))).min(30_000);
    util::set_timeout(open, delay as i32);
}

fn resync(state: AppState) {
    spawn_local(async move {
        state.load_brains().await;
        state.load_tree().await;
    });
}

fn handle(state: AppState, event: ServerEvent) {
    match event {
        ServerEvent::Changed { brain_id, change } => {
            state.brains.update(|list| {
                if let Some(b) = list.iter_mut().find(|b| b.id == brain_id) {
                    b.seq = b.seq.max(change.seq);
                }
            });
            let me = state.me_untracked().map(|m| m.user.id);
            let by_other = change.ai().is_some() || change.author_id != me;
            if by_other {
                let presence =
                    Presence { name: change.actor().to_string(), ai: change.ai().is_some(), at: util::now() };
                state.presence.update(|p| {
                    p.insert(presence_key(&brain_id, &change.path), presence);
                });
            }
            if state.brain_untracked().map(|b| b.id == brain_id).unwrap_or(false) {
                if change.seq > state.seq.get_untracked() {
                    state.seq.set(change.seq);
                }
                state.refresh_tree_soon();
            }
        }
        ServerEvent::ScopeChanged { .. } | ServerEvent::Resync => resync(state),
        ServerEvent::BrainsChanged => spawn_local(async move { state.load_brains().await }),
        ServerEvent::PublicUrl { url } => {
            if state.public_url.get_untracked() != url {
                state.public_url.set(url.clone());
                state.push_toast(
                    ToastKind::Info,
                    i18n::tua("ui-toast-public-url", &[("url", &url)]),
                    None,
                    Some(url),
                );
            }
        }
        ServerEvent::SyncState { sync } => {
            let was_syncing = state
                .desktop
                .with_untracked(|d| d.as_ref().map(|d| d.sync.status == "syncing").unwrap_or(false));
            let finished = was_syncing && sync.status != "syncing";
            let offline = sync.is_offline();
            state.desktop.update(|d| {
                if let Some(d) = d {
                    d.sync.apply(sync);
                }
            });
            if !offline && state.needs_connection.get_untracked() {
                state.needs_connection.set(false);
            }
            // A finished sync may have brought brains or files we have not been told about.
            if finished {
                resync(state);
            }
        }
        ServerEvent::Ai { ai } => state.ai.set(Some(ai)),
        ServerEvent::Spaces { space, spaces, moves } => {
            // The app left the space this window shows.
            let here = crate::api::space();
            let moved = !here.is_empty() && space.as_deref() != Some(here.as_str());
            if moved && !state.route.with_untracked(|r| r.0.starts_with("/connect")) {
                crate::state::on_space_gone();
                return;
            }
            // A copy that just ended may have added a brain here.
            let finished = state.desktop.with_untracked(|d| {
                d.as_ref().is_some_and(|d| {
                    d.moves.iter().any(|old| {
                        old.is_running() && moves.iter().any(|new| new.id == old.id && !new.is_running())
                    })
                })
            });
            state.desktop.update(|d| {
                if let Some(d) = d {
                    d.spaces = spaces;
                    d.moves = moves;
                }
            });
            if finished {
                spawn_local(async move { state.load_brains().await });
            }
        }
        ServerEvent::Unknown => {}
    }
}
