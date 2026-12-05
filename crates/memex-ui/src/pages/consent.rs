//! The OAuth consent screen (`/oauth/authorize?…`): which folders an AI
//! client may touch, and at which level.
//!
//! In the desktop app in Local mode the same screen answers a request the
//! app holds (`/ai/request/<id>`): the AI client's browser waits on a page
//! of its own, and the decision made here never leaves the app.

use crate::api;
use crate::components::ui::{FormError, Skeleton};
use crate::i18n::{t, ta, tr};
use crate::logic::paths::host_of;
use crate::logic::types::*;
use crate::pages::auth::AuthLayout;
use crate::state::{self, app, Session};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Map, Value};

/// One tickable row: a whole brain (`path` empty) or a top-level folder.
#[derive(Clone, Copy)]
struct Row {
    ticked: RwSignal<bool>,
    level: RwSignal<Level>,
}

#[derive(Clone)]
struct RowSpec {
    brain_id: String,
    path: String,
    /// Highest level that can be given (the user's own, capped by the scope).
    max: Level,
    row: Row,
}

fn params() -> Map<String, Value> {
    util::query_pairs(&util::location_search()).into_iter().map(|(k, v)| (k, Value::String(v))).collect()
}

#[component]
pub fn Consent() -> impl IntoView {
    view! { <ConsentScreen request=None /> }
}

/// Desktop app, Local mode: the consent for a request waiting in the app.
#[component]
pub fn LocalConsent(id: String) -> impl IntoView {
    view! { <ConsentScreen request=Some(id) /> }
}

#[component]
fn ConsentScreen(
    /// Local mode: the request held by the app. `None`: the request is in
    /// the address of the page.
    request: Option<String>,
) -> impl IntoView {
    let state = app();
    let local = request.is_some();
    let request = StoredValue::new(request);
    // Local mode: the answer given (`approved`, `refused`).
    let done = RwSignal::new(None::<String>);
    let info = RwSignal::new(None::<Result<ConsentInfo, String>>);
    let rows = StoredValue::new(Vec::<RowSpec>::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let create_brains = RwSignal::new(false);

    spawn_local(async move {
        let source = match request.get_value() {
            Some(id) => format!("/desktop/ai/requests/{}", util::encode_query(&id)),
            None => format!("/oauth/consent?{}", util::location_search()),
        };
        match api::get::<ConsentInfo>(&source).await {
            Ok(c) => {
                if c.error.is_none() && c.client.is_some() {
                    let single_small = c.brains.len() == 1 && c.brains[0].folders.len() <= 8;
                    let mut specs = Vec::new();
                    for b in &c.brains {
                        let cap = |level: Level| {
                            if c.can_write {
                                level.min(Level::Editor)
                            } else {
                                level.min(Level::Read)
                            }
                        };
                        if b.root_level >= Level::Read {
                            let max = cap(b.root_level);
                            specs.push(RowSpec {
                                brain_id: b.id.clone(),
                                path: String::new(),
                                max,
                                row: Row { ticked: RwSignal::new(false), level: RwSignal::new(max) },
                            });
                        }
                        for f in &b.folders {
                            let max = cap(f.level).max(Level::Read);
                            // A single small brain comes pre-ticked: one click approves the common case.
                            let pre = single_small && f.level >= Level::Read && !f.partial;
                            specs.push(RowSpec {
                                brain_id: b.id.clone(),
                                path: f.path.clone(),
                                max,
                                row: Row { ticked: RwSignal::new(pre), level: RwSignal::new(max) },
                            });
                        }
                    }
                    rows.try_set_value(specs);
                }
                info.set(Some(Ok(c)));
            }
            Err(e) if e.is_unauthorized() => {}
            Err(e) => info.set(Some(Err(e.text()))),
        }
    });

    let any_ticked = move || create_brains.get() || rows.with_value(|r| r.iter().any(|s| s.row.ticked.get()));

    let decide = move |approve: bool| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let restrictions: Vec<Restriction> = if approve {
            rows.with_value(|r| {
                r.iter()
                    .filter(|s| s.row.ticked.get_untracked())
                    .map(|s| Restriction {
                        brain_id: s.brain_id.clone(),
                        path: s.path.clone(),
                        level: s.row.level.get_untracked().min(s.max).max(Level::Read),
                    })
                    .collect()
            })
        } else {
            Vec::new()
        };
        let create = approve && create_brains.get_untracked();
        let (target, body) = match request.get_value() {
            Some(id) => (
                format!("/desktop/ai/requests/{}", util::encode_query(&id)),
                json!({ "approve": approve, "restrictions": restrictions, "create_brains": create }),
            ),
            None => (
                "/oauth/consent".to_string(),
                json!({ "params": params(), "approve": approve, "restrictions": restrictions, "create_brains": create }),
            ),
        };
        spawn_local(async move {
            match api::send::<_, ConsentInfo>("POST", &target, &body).await {
                Ok(res) => {
                    if let Some(url) = res.redirect {
                        // The decision is made: go back to the client.
                        util::assign(&url);
                        return;
                    }
                    if let Some(decision) = res.decision {
                        // The browser of the client carries on by itself.
                        done.set(Some(decision));
                        state.auth_rev.update(|r| *r += 1);
                        state.load_ai().await;
                        busy.set(false);
                        return;
                    }
                    // A protocol error: show it, never leave on our own.
                    info.set(Some(Ok(res)));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    // "Signed in as … · change": sign out and come back to this exact request.
    let switch_account = move |_| {
        spawn_local(async move {
            let _ = api::exec::<()>("POST", "/auth/logout", None).await;
            crate::realtime::disconnect();
            let here = format!("{}?{}", util::location_path(), util::location_search());
            state.session.set(Session::SignedOut);
            state::nav_replace(&format!("/login?next={}", util::encode_query(&here)));
        });
    };

    let row_view = move |spec: RowSpec, label: String| {
        let row = spec.row;
        let options: Vec<Level> =
            if spec.max >= Level::Editor { vec![Level::Editor, Level::Read] } else { vec![Level::Read] };
        let name = label.clone();
        view! {
            <div class="consent-row" class:off=move || !row.ticked.get() data-path=spec.path.clone()>
                <label>
                    <input type="checkbox" bind:checked=row.ticked />
                    <span>{label}</span>
                </label>
                <Show when=move || row.ticked.get() fallback=|| view! { <span class="faint" style="font-size:12.5px">{tr("ui-consent-not-shared")}</span> }>
                    <select
                        class="select"
                        aria-label=ta("ui-level-for", &[("name", &name)])
                        on:change=move |e| row.level.set(Level::parse(&event_target_value(&e)))
                    >
                        {options.clone().into_iter().map(|l| {
                            let key = if l == Level::Editor { "ui-consent-read-write" } else { "ui-consent-read" };
                            view! { <option value=l.as_str() selected=row.level.get_untracked() == l>{tr(key)}</option> }
                        }).collect_view()}
                    </select>
                </Show>
            </div>
        }
    };

    view! {
        <AuthLayout wide=true>
            {move || match info.get() {
                None => view! { <Skeleton lines=5 /> }.into_any(),
                Some(Err(message)) => view! {
                    <div class="form consent" data-consent="error">
                        <h1>{tr("ui-consent-error-title")}</h1>
                        <p class="form-error" role="alert">{message}</p>
                        {local.then(|| view! { <a class="btn block" href="/">{tr("ui-ai-back")}</a> })}
                    </div>
                }
                    .into_any(),
                Some(Ok(c)) if done.get().is_some() => {
                    let approved = done.get().as_deref() == Some("approved");
                    let name = c.client.map(|client| client.name).filter(|n| !n.is_empty()).unwrap_or_else(|| t("ui-consent-unknown-client"));
                    view! {
                        <div class="form consent" data-consent="done" data-decision=done.get().unwrap_or_default()>
                            <h1>{tr(if approved { "ui-ai-approved-title" } else { "ui-ai-refused-title" })}</h1>
                            <p>{move || ta(if approved { "ui-ai-approved" } else { "ui-ai-refused" }, &[("client", &name)])}</p>
                            <a class="btn block primary" data-action="back" href="/">{tr("ui-ai-back")}</a>
                        </div>
                    }
                        .into_any()
                }
                Some(Ok(c)) if c.error.is_some() || c.client.is_none() => {
                    let err = c.error.clone().unwrap_or_default();
                    let back = c.return_url.clone().filter(|u| !u.is_empty());
                    view! {
                        <div class="form consent" data-consent="error">
                            <h1>{tr("ui-consent-error-title")}</h1>
                            <p class="form-error" role="alert">{err.message.clone()} {(!err.code.is_empty()).then(|| view! { " " <span class="mono">"(" {err.code.clone()} ")"</span> })}</p>
                            <p class="muted">{tr("ui-consent-error-hint")}</p>
                            // Never automatic: the user chooses to go back to the client.
                            {local.then(|| view! { <a class="btn block" href="/">{tr("ui-ai-back")}</a> })}
                            {back.filter(|_| !local).map(|url| {
                                let host = host_of(&url).to_string();
                                view! {
                                    <button class="btn block" type="button" on:click=move |_| util::assign(&url)>
                                        {ta("ui-consent-return", &[("host", &host)])}
                                    </button>
                                }
                            })}
                        </div>
                    }
                        .into_any()
                }
                Some(Ok(c)) => {
                    let client = c.client.clone().unwrap_or_default();
                    let client_name = if client.name.is_empty() { t("ui-consent-unknown-client") } else { client.name.clone() };
                    let user = c.user.clone().unwrap_or_default();
                    let host = client.redirect_host.clone().unwrap_or_default();
                    let host_attr = host.clone();
                    let multiple = c.brains.len() != 1;
                    let brain_title = c.brains.first().map(|b| b.name.clone()).unwrap_or_default();
                    let specs = rows.get_value();
                    let (n1, n2, n3) = (client_name.clone(), client_name.clone(), client_name.clone());
                    let empty = specs.is_empty();
                    let read_only_scope = !c.can_write;
                    view! {
                        <div class="form consent" data-consent="form">
                            <h1>
                                {move || if multiple {
                                    ta("ui-consent-title-many", &[("client", &n1)])
                                } else {
                                    ta("ui-consent-title", &[("client", &n1), ("brain", &brain_title)])
                                }}
                            </h1>
                            {match c.request.clone() {
                                // Local mode: no account to change; where the
                                // request comes from, and the code to compare.
                                Some(asked) => view! {
                                    <p class="muted" style="margin-top:-8px" data-field="request-origin" data-code=asked.code.clone() data-remote=asked.remote.to_string()>
                                        {crate::components::ai::request_origin(&asked)}
                                    </p>
                                }
                                    .into_any(),
                                None => view! {
                                    <p class="muted" style="margin-top:-8px">
                                        {move || ta("ui-consent-signed-in", &[("name", &user.name)])} " · "
                                        <button class="link-btn" type="button" on:click=switch_account>{tr("ui-consent-change")}</button>
                                    </p>
                                }
                                    .into_any(),
                            }}
                            {empty.then(|| view! { <p class="notice">{tr("ui-consent-nothing")}</p> })}
                            {c.brains.iter().map(|b| {
                                let mine: Vec<RowSpec> = specs.iter().filter(|s| s.brain_id == b.id).cloned().collect();
                                if mine.is_empty() {
                                    return ().into_any();
                                }
                                let name = b.name.clone();
                                view! {
                                    {multiple.then(|| view! { <h2 class="consent-brain">{name.clone()}</h2> })}
                                    <div class="consent-list" role="group" aria-label=b.name.clone()>
                                        {mine.into_iter().map(|s| {
                                            let label = if s.path.is_empty() { t("ui-whole-brain") } else { s.path.clone() };
                                            row_view(s, label)
                                        }).collect_view()}
                                    </div>
                                }
                                    .into_any()
                            }).collect_view()}
                            {c.can_create_brains.then(|| view! {
                                <div class="consent-list">
                                    <div class="consent-row" class:off=move || !create_brains.get() data-option="create-brains">
                                        <label>
                                            <input type="checkbox" bind:checked=create_brains />
                                            <span>{tr("ui-consent-create-brains")}</span>
                                        </label>
                                    </div>
                                </div>
                            })}
                            <p class="muted">
                                {move || ta("ui-consent-explain", &[("client", &n2)])} " "
                                {read_only_scope.then(|| tr("ui-consent-read-only-scope"))}
                            </p>
                            <p class="muted" data-redirect-host=host_attr style="margin-top:-8px">
                                {move || ta("ui-consent-redirect", &[("client", &n3), ("host", &host)])}
                            </p>
                            <FormError error=error />
                            <div class="consent-actions">
                                <button class="btn" type="button" data-action="deny" disabled=move || busy.get() on:click=move |_| decide(false)>{tr("ui-cancel")}</button>
                                <button class="btn primary" type="button" data-action="approve" disabled=move || busy.get() || !any_ticked() on:click=move |_| decide(true)>
                                    {tr("ui-consent-authorize")}
                                </button>
                            </div>
                        </div>
                    }
                        .into_any()
                }
            }}
        </AuthLayout>
    }
}
