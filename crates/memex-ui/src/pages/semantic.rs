//! Administration of semantic search: the model, its download, the index.

use crate::api;
use crate::components::icons::icon;
use crate::components::ui::{Empty, Skeleton};
use crate::i18n::{t, ta, tr, tu};
use crate::logic::paths::human_size;
use crate::logic::types::*;
use crate::state::app;
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

fn percent(fraction: f64) -> String {
    format!("{:.0}", (fraction * 100.0).clamp(0.0, 100.0))
}

#[component]
pub fn Semantic() -> impl IntoView {
    let state = app();
    // `Some(None)`: this server has no semantic search.
    let status = RwSignal::new(None::<Option<SemanticStatus>>);
    let busy = RwSignal::new(false);
    let alive = StoredValue::new(true);
    on_cleanup(move || alive.set_value(false));

    let load = move || {
        spawn_local(async move {
            match api::get::<SemanticStatus>("/admin/semantic").await {
                Ok(s) => status.set(Some(Some(s))),
                Err(e) if e.is_not_found() => status.set(Some(None)),
                Err(e) => {
                    state.error(&e);
                    if status.try_get_untracked().map(|s| s.is_none()).unwrap_or(false) {
                        status.set(Some(None));
                    }
                }
            }
        });
    };
    load();

    // Poll while a download or an indexing run is in progress.
    Effect::new(move |_| {
        let active = status.with(|s| s.as_ref().and_then(|s| s.as_ref()).map(|s| s.busy()).unwrap_or(false));
        if active {
            util::set_timeout(
                move || {
                    if alive.try_get_value().unwrap_or(false) {
                        load();
                    }
                },
                1500,
            );
        }
    });

    let post = move |path: &'static str, body: serde_json::Value, done: &'static str| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::exec("POST", path, Some(&body)).await {
                Ok(()) => state.success(tu(done)),
                Err(e) => state.error(&e),
            }
            busy.set(false);
            load();
        });
    };
    let set_enabled = move |enabled: bool| post("/admin/semantic", json!({ "enabled": enabled }), "ui-saved");
    let reindex = move |_| {
        if util::confirm(&tu("ui-semantic-reindex-confirm")) {
            post("/admin/semantic/reindex", json!({}), "ui-semantic-reindex-started");
        }
    };
    let purge = move |_| {
        if util::confirm(&tu("ui-semantic-purge-confirm")) {
            post("/admin/semantic/purge", json!({}), "ui-semantic-purged");
        }
    };

    view! {
        <div class="panel" data-panel="semantic">
            <h2>{tr("ui-admin-semantic")}</h2>
            <p class="muted">{tr("ui-semantic-explain")}</p>
            {move || match status.get() {
                None => view! { <Skeleton lines=4 /> }.into_any(),
                Some(None) => view! {
                    <Empty icon_name="sparkle" title=Signal::derive(|| t("ui-semantic-unavailable")) hint=Signal::derive(|| t("ui-semantic-unavailable-hint")) />
                }
                    .into_any(),
                Some(Some(s)) => {
                    let enabled = s.enabled;
                    let install = s.install.clone();
                    let index = s.index.clone();
                    let installed = s.installed;
                    let total = index.notes_total.max(1);
                    let index_fraction = index.notes_indexed as f64 / total as f64;
                    view! {
                        <label class="check">
                            <input type="checkbox" name="semantic-enabled" role="switch" prop:checked=enabled disabled=move || busy.get()
                                on:change=move |e| set_enabled(event_target_checked(&e)) />
                            <span>{tr("ui-semantic-enable")}</span>
                        </label>
                        {s.model.clone().map(|m| view! {
                            <div class="model-card" data-model=m.id.clone()>
                                <div class="empty-icon">{icon("sparkle")}</div>
                                <div class="grow">
                                    <div style="font-weight:600">{m.name.clone()}</div>
                                    <div class="muted" style="font-size:12.5px">
                                        {ta("ui-semantic-model-meta", &[("size", &human_size(m.size_bytes)), ("dimensions", &m.dimensions.to_string()), ("license", &m.license)])}
                                    </div>
                                </div>
                                {if installed {
                                    view! { <span class="pill ok">{tr("ui-semantic-installed")}</span> }.into_any()
                                } else {
                                    view! { <span class="pill neutral">{tr("ui-semantic-not-installed")}</span> }.into_any()
                                }}
                            </div>
                        })}
                        {match install.state.as_str() {
                            "downloading" | "verifying" => {
                                let label = if install.state == "verifying" { "ui-semantic-verifying" } else { "ui-semantic-downloading" };
                                let value = install.progress;
                                view! {
                                    <div class="progress-row" data-progress="install" role="status">
                                        <span>{tr(label)} {value.map(|v| format!(" {}%", percent(v)))}</span>
                                        <progress max="1" value=value.map(|v| v.to_string())></progress>
                                    </div>
                                }.into_any()
                            }
                            "failed" => view! {
                                <p class="form-error" role="alert">{tr("ui-semantic-install-failed")} " " <span class="mono">{install.error.clone().unwrap_or_default()}</span></p>
                            }.into_any(),
                            _ => ().into_any(),
                        }}
                        {enabled.then(|| view! {
                            <div class="progress-row" data-progress="index" role="status">
                                <span>
                                    {if index.state == "indexing" {
                                        ta("ui-semantic-indexing", &[("done", &index.notes_indexed.to_string()), ("total", &index.notes_total.to_string())])
                                    } else {
                                        ta("ui-semantic-indexed", &[("done", &index.notes_indexed.to_string()), ("total", &index.notes_total.to_string()), ("chunks", &index.chunks.to_string())])
                                    }}
                                </span>
                                <progress max="1" value=index_fraction.to_string()></progress>
                            </div>
                        })}
                        <div class="row wrap">
                            <button class="btn" type="button" data-action="reindex" disabled=move || busy.get() || !enabled on:click=reindex>
                                {icon("refresh")}{tr("ui-semantic-reindex")}
                            </button>
                            <button class="btn danger" type="button" data-action="purge" disabled=move || busy.get() on:click=purge>
                                {icon("trash")}{tr("ui-semantic-purge")}
                            </button>
                        </div>
                        <p class="muted" style="font-size:12.5px">{tr("ui-semantic-purge-hint")}</p>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
