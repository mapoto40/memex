//! Desktop app, Local mode: AI access. The requests of AI clients waiting
//! for an answer, and the panel of "This device" that turns the endpoint
//! and the tunnel on and off.

use crate::api;
use crate::components::icons::icon;
use crate::components::ui::{CopyField, FormError};
use crate::i18n::{t, ta, tr};
use crate::logic::desktop::{AiRequest, AiState};
use crate::state::app;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

const CLOUDFLARED_DOWNLOADS: &str =
    "https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/";

pub fn request_url(id: &str) -> String {
    format!("/ai/request/{id}")
}

/// Where a request comes from and how to recognize it.
pub fn request_origin(request: &AiRequest) -> String {
    let origin = if request.remote { t("ui-ai-request-remote") } else { t("ui-ai-request-device") };
    format!("{origin} · {}", ta("ui-ai-request-code", &[("code", &request.code)]))
}

/// The requests waiting for an answer, each with a way to review it.
#[component]
pub fn AiWaiting() -> impl IntoView {
    let state = app();
    let waiting = move || {
        let now = state.now.get();
        state.ai.with(|ai| ai.as_ref().map(|ai| ai.waiting(now)).unwrap_or_default())
    };
    view! {
        <Show when=move || !waiting().is_empty()>
            <div class="ai-waiting" data-list="ai-requests">
                <h3>{tr("ui-ai-waiting")}</h3>
                {move || waiting().into_iter().map(|request| {
                    let name = request.client_name.clone();
                    view! {
                        <div class="grant-row" data-request=request.id.clone()>
                            <span class="avatar ai" aria-hidden="true">{icon("sparkle")}</span>
                            <div class="names">
                                <strong>{move || ta("ui-ai-request", &[("client", &name)])}</strong>
                                <small>{request_origin(&request)}</small>
                            </div>
                            <a class="btn small primary" data-action="review-request" href=request_url(&request.id)>{tr("ui-ai-review")}</a>
                        </div>
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}

/// Shown over every screen of the app while an AI client waits: the
/// request was made in a browser, the answer is given here.
#[component]
pub fn AiRequestsBanner() -> impl IntoView {
    let state = app();
    let first = move || {
        let now = state.now.get();
        state.ai.with(|ai| ai.as_ref().and_then(|ai| ai.waiting(now).into_iter().next()))
    };
    let reviewing = move || state.route.with(|r| r.0.starts_with("/ai/request/"));
    view! {
        {move || first().filter(|_| !reviewing()).map(|request| {
            let name = request.client_name.clone();
            let review = request.id.clone();
            view! {
                <div class="ai-ask card" role="alert" data-ai-request=request.id.clone()>
                    <span class="avatar ai" aria-hidden="true">{icon("sparkle")}</span>
                    <div class="names">
                        <strong>{move || ta("ui-ai-request", &[("client", &name)])}</strong>
                        <small>{request_origin(&request)}</small>
                    </div>
                    <a class="btn small primary" data-action="review-request" href=request_url(&request.id)
                        on:click=move |e| {
                            // The answer is about the brains of the Local
                            // space: it is given from there.
                            let local = state.desktop.with_untracked(|d| {
                                d.as_ref().and_then(|d| d.spaces.iter().find(|s| s.is_local()).map(|s| s.id.clone()))
                            });
                            if let (false, Some(local)) = (state.is_local_untracked(), local) {
                                e.prevent_default();
                                e.stop_propagation();
                                crate::components::spaces::switch_space_then(local, request_url(&review));
                            }
                        }>{tr("ui-ai-review")}</a>
                </div>
            }
        })}
    }
}

/// "This device", Local mode: the endpoint for AI assistants and the
/// tunnel.
#[component]
pub fn AiAccess() -> impl IntoView {
    let state = app();
    let ai = move || state.ai.get().unwrap_or_default();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let kind = RwSignal::new("quick".to_string());
    let hostname = RwSignal::new(String::new());
    let token = RwSignal::new(String::new());
    // The host name given last time is offered again.
    Effect::new(move |_| {
        let known = state.ai.with(|ai| ai.as_ref().and_then(|ai| ai.tunnel.hostname.clone()));
        if let Some(known) = known {
            if hostname.get_untracked().is_empty() {
                hostname.set(known);
            }
        }
    });
    spawn_local(async move { state.load_ai().await });

    let post = move |path: &'static str, body: serde_json::Value| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match api::send::<_, AiState>("POST", path, &body).await {
                Ok(fresh) => {
                    token.set(String::new());
                    state.ai.set(Some(fresh));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let open_tunnel = move |e: SubmitEvent| {
        e.prevent_default();
        let mode = kind.get_untracked();
        let body = if mode == "named" {
            json!({ "mode": mode, "hostname": hostname.get_untracked(), "token": token.get_untracked() })
        } else {
            json!({ "mode": mode })
        };
        post("/desktop/ai/tunnel", body);
    };
    let origin = move || format!("http://127.0.0.1:{}", ai().port.unwrap_or_default());
    let radio = move |value: &'static str, label: &'static str| {
        view! {
            <label class="check">
                <input type="radio" name="tunnel-kind" value=value
                    prop:checked=move || kind.get() == value
                    on:change=move |_| kind.set(value.to_string()) />
                <span>{tr(label)}</span>
            </label>
        }
    };

    view! {
        <div class="panel" data-panel="ai-access">
            <h2>{tr("ui-ai-title")}</h2>
            <Show
                when=move || ai().available
                fallback=|| view! { <p data-note="ai-unavailable">{tr("ui-ai-mobile")}</p> }
            >
                <p class="muted">{tr("ui-ai-explain")}</p>
                <label class="check">
                    <input type="checkbox" name="ai-enabled" data-action="ai-toggle"
                        prop:checked=move || ai().enabled
                        disabled=move || busy.get()
                        on:change=move |e| post("/desktop/ai", json!({ "enabled": event_target_checked(&e) })) />
                    <span>{tr("ui-ai-enable")}</span>
                </label>
                <Show when=move || !ai().enabled>
                    <p class="muted" data-note="ai-off">{tr("ui-ai-off")}</p>
                </Show>
                {move || ai().error.map(|code| view! {
                    <p class="form-error" role="alert">{crate::i18n::tu(&code)}</p>
                })}
                <Show when=move || ai().listening>
                    <Show when=move || ai().tunnel.is_off()>
                        <p class="notice" data-note="ai-device-only">{tr("ui-ai-device-only")}</p>
                    </Show>
                    <div data-field="ai-url">
                        <span class="field-label">{tr("ui-ai-address")}</span>
                        {move || view! { <CopyField value=ai().url.unwrap_or_default() /> }}
                    </div>
                    <p class="muted">{tr("ui-ai-how")}</p>
                    <AiWaiting />
                </Show>
            </Show>
            <FormError error=error />
        </div>
        <Show when=move || ai().available && ai().listening && ai().tunnel.available>
            <div class="panel" data-panel="ai-tunnel" data-status=move || ai().tunnel.status>
                <h2>{tr("ui-ai-tunnel-title")}</h2>
                <p class="muted">{tr("ui-ai-tunnel-explain")}</p>
                <Show when=move || ai().tunnel.is_off()>
                    <Show
                        when=move || ai().tunnel.cloudflared
                        fallback=|| view! {
                            <p class="notice" data-note="cloudflared-missing">
                                {tr("ui-ai-cloudflared-missing")} " "
                                <a href=CLOUDFLARED_DOWNLOADS target="_blank" rel="noreferrer external">{tr("ui-ai-cloudflared-link")}</a>
                            </p>
                        }
                    >
                        <form class="form" on:submit=open_tunnel>
                            {radio("quick", "ui-ai-tunnel-quick")}
                            <p class="muted" style="margin-top:-8px">{tr("ui-ai-tunnel-quick-hint")}</p>
                            {radio("named", "ui-ai-tunnel-named")}
                            <p class="muted" style="margin-top:-8px">{move || ta("ui-ai-tunnel-named-hint", &[("origin", &origin())])}</p>
                            <Show when=move || kind.get() == "named">
                                <label class="field">
                                    <span class="field-label">{tr("ui-ai-tunnel-hostname")}</span>
                                    <input type="text" name="tunnel-hostname" autocomplete="off" placeholder="brain.example.org" bind:value=hostname />
                                </label>
                                <label class="field">
                                    <span class="field-label">{tr("ui-ai-tunnel-token")}</span>
                                    <input type="password" name="tunnel-token" autocomplete="off" bind:value=token />
                                    <Show when=move || ai().tunnel.has_token>
                                        <small class="muted">{tr("ui-ai-tunnel-token-saved")}</small>
                                    </Show>
                                </label>
                            </Show>
                            <p class="notice warn" data-note="tunnel-warning">{tr("ui-ai-tunnel-warning")}</p>
                            <div class="row">
                                <button class="btn" type="submit" data-action="tunnel-open" disabled=move || busy.get()>{tr("ui-ai-tunnel-open")}</button>
                            </div>
                        </form>
                    </Show>
                </Show>
                <Show when=move || !ai().tunnel.is_off()>
                    <p class="notice warn" role="status" data-note="tunnel-on"><strong>{tr("ui-ai-tunnel-on")}</strong></p>
                    {move || {
                        let tunnel = ai().tunnel;
                        match tunnel.url.clone() {
                            Some(url) => view! {
                                <div data-field="tunnel-url">
                                    <span class="field-label">{tr("ui-ai-tunnel-address")}</span>
                                    <CopyField value=url />
                                </div>
                                {(tunnel.mode == "quick").then(|| view! {
                                    <p class="muted" data-note="tunnel-temporary">{tr("ui-ai-tunnel-changes")}</p>
                                })}
                            }
                                .into_any(),
                            None => view! {
                                <p class="muted" role="status" data-note="tunnel-starting">
                                    {if tunnel.retrying { tr("ui-ai-tunnel-retrying") } else { tr("ui-ai-tunnel-starting") }}
                                </p>
                            }
                                .into_any(),
                        }
                    }}
                    <div class="row">
                        <button class="btn danger" type="button" data-action="tunnel-close" disabled=move || busy.get()
                            on:click=move |_| post("/desktop/ai/tunnel", json!({ "mode": "off" }))>
                            {tr("ui-ai-tunnel-close")}
                        </button>
                    </div>
                </Show>
                <p class="muted">{tr("ui-ai-tunnel-session")}</p>
            </div>
        </Show>
    }
}
