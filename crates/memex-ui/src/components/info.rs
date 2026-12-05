//! The right column: backlinks, history, connected AIs, recent activity.

use crate::api;
use crate::i18n::{relative_time, t, ta, tr};
use crate::logic::paths;
use crate::logic::types::*;
use crate::state::{app, url_for};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;

fn brain_api(rest: &str) -> String {
    format!("/brains/{}{rest}", paths::encode_segment(&app().slug.get_untracked()))
}

/// "active" when the client was used in the last five minutes.
pub fn ai_is_active(a: &Authorization, now: i64) -> bool {
    a.last_used.map(|t| t > 0 && now - t < 300).unwrap_or(false)
}

#[component]
pub fn InfoColumn(#[prop(into)] path: Signal<String>, #[prop(into)] is_note: Signal<bool>) -> impl IntoView {
    view! {
        <aside class="right" aria-label=tr("ui-details")>
            <Show when=move || is_note.get() fallback=|| view! { <ActivityCard limit=8 /> }>
                <LinksCard path=path />
                <HistoryCard path=path />
            </Show>
            // Local mode: no AI can connect, so there is none to list.
            <Show when=move || !app().is_local()><AisCard /></Show>
        </aside>
    }
}

fn link_item(path: String) -> impl IntoView {
    let href = url_for(&app().slug.get_untracked(), &path);
    view! { <a class="info-item" href=href title=path.clone()><span>{paths::title_of(&path).to_string()}</span></a> }
}

#[component]
pub fn LinksCard(#[prop(into)] path: Signal<String>) -> impl IntoView {
    let state = app();
    let links = RwSignal::new(None::<Links>);
    Effect::new(move |_| {
        let p = path.get();
        state.seq.track();
        if p.is_empty() {
            return;
        }
        spawn_local(async move {
            let res = api::get::<Links>(&brain_api(&format!("/links/{}", paths::encode_path(&p)))).await;
            if path.try_get_untracked().as_deref() == Some(p.as_str()) {
                links.set(Some(res.unwrap_or_default()));
            }
        });
    });
    view! {
        <section class="info-card card" aria-label=tr("ui-backlinks")>
            <h3 class="info-title">
                {tr("ui-backlinks")}
                <span class="count">"· " {move || links.get().map(|l| l.incoming.len()).unwrap_or(0)}</span>
            </h3>
            {move || match links.get() {
                None => view! { <div class="skeleton"><div class="skeleton-line" style="width:70%"></div></div> }.into_any(),
                Some(l) => {
                    let none = l.incoming.is_empty();
                    view! {
                        <div class="info-list" data-list="incoming">{l.incoming.into_iter().map(link_item).collect_view()}</div>
                        {none.then(|| view! { <p class="info-empty">{tr("ui-backlinks-none")}</p> })}
                        {(!l.outgoing.is_empty()).then(|| view! {
                            <h4 class="info-sub">{tr("ui-outgoing")} " · " {l.outgoing.len()}</h4>
                            <div class="info-list" data-list="outgoing">{l.outgoing.clone().into_iter().map(link_item).collect_view()}</div>
                        })}
                        {(!l.unresolved.is_empty()).then(|| view! {
                            <h4 class="info-sub">{tr("ui-unresolved")} " · " {l.unresolved.len()}</h4>
                            <div class="info-list" data-list="unresolved">
                                {l.unresolved.clone().into_iter().map(|target| view! {
                                    <span class="info-item unresolved" title=tr("ui-unresolved-hint")><span>{target}</span></span>
                                }).collect_view()}
                            </div>
                        })}
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

/// "Claude · 2 min ago" for one change.
pub fn change_who(c: &Change) -> impl IntoView {
    let title = match c.ai() {
        Some(ai) => crate::i18n::tua("ui-via", &[("author", &c.author_name), ("client", ai)]),
        None => c.author_name.clone(),
    };
    let ai = c.ai().is_some();
    view! { <span class:ai-name=ai title=title>{c.actor().to_string()}</span> }
}

#[component]
pub fn HistoryCard(#[prop(into)] path: Signal<String>) -> impl IntoView {
    let state = app();
    let history = RwSignal::new(None::<Vec<Change>>);
    let expanded = RwSignal::new(false);
    Effect::new(move |_| {
        let p = path.get();
        state.seq.track();
        if p.is_empty() {
            return;
        }
        spawn_local(async move {
            // A 404 (path moved away, not ours to see) is simply an empty history.
            let res =
                api::get::<Changes>(&brain_api(&format!("/history/{}?limit=50", paths::encode_path(&p))))
                    .await;
            if path.try_get_untracked().as_deref() == Some(p.as_str()) {
                history.set(Some(res.map(|c| c.changes).unwrap_or_default()));
            }
        });
    });
    let shown_version =
        move || util::query_param(&state.route.get().1, "history").and_then(|v| v.parse::<i64>().ok());
    view! {
        <section class="info-card card" aria-label=tr("ui-history")>
            <h3 class="info-title">{tr("ui-history")}</h3>
            {move || match history.get() {
                None => view! { <div class="skeleton"><div class="skeleton-line" style="width:60%"></div></div> }.into_any(),
                Some(list) if list.is_empty() => view! { <p class="info-empty">{tr("ui-history-none")}</p> }.into_any(),
                Some(list) => {
                    let total = list.len();
                    let limit = if expanded.get() { total } else { 5 };
                    let latest = list.first().map(|c| c.seq).unwrap_or(0);
                    let base = url_for(&state.slug.get_untracked(), &path.get_untracked());
                    view! {
                        <div class="info-list" data-list="history">
                            {list
                                .into_iter()
                                .take(limit)
                                .map(|c| {
                                    let seq = c.seq;
                                    let deleted = c.op == "delete";
                                    let href = if seq == latest { base.clone() } else { format!("{base}?history={seq}") };
                                    let at = c.at;
                                    view! {
                                        <a
                                            class="info-item"
                                            class:active=move || shown_version() == Some(seq)
                                            href=href
                                            title=crate::logic::timefmt::absolute(at, util::tz_offset())
                                        >
                                            {change_who(&c)}
                                            <span class="sub">"· " {move || relative_time(state.now.get().max(at), at)}</span>
                                            {deleted.then(|| view! { <span class="sub">"· " {tr("ui-deleted")}</span> })}
                                        </a>
                                    }
                                })
                                .collect_view()}
                        </div>
                        {(total > 5 && !expanded.get()).then(|| view! {
                            <button class="link-btn info-more" type="button" on:click=move |_| expanded.set(true)>
                                {move || ta("ui-show-all", &[("n", &total.to_string())])}
                            </button>
                        })}
                        <a class="info-more" data-action="open-history" style="display:block" href=crate::pages::history::history_url(&state.slug.get_untracked(), &path.get_untracked(), None, None)>
                            {tr("ui-history-open")}
                        </a>
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

#[component]
pub fn AisCard() -> impl IntoView {
    let state = app();
    let list = RwSignal::new(None::<Vec<Authorization>>);
    let minute = Memo::new(move |_| state.now.get() / 60);
    // Refetched every minute, and when an AI has just changed something.
    let ai_changes = Memo::new(move |_| {
        state.presence.with(|p| p.values().filter(|v| v.ai).map(|v| v.at).max().unwrap_or(0))
    });
    Effect::new(move |_| {
        minute.track();
        ai_changes.track();
        state.auth_rev.track();
        spawn_local(async move {
            if let Ok(res) = api::get::<Authorizations>("/me/authorizations").await {
                list.set(Some(res.authorizations));
            } else if list.try_get_untracked().map(|l| l.is_none()).unwrap_or(false) {
                list.set(Some(Vec::new()));
            }
        });
    });
    view! {
        <section class="info-card card" aria-label=tr("ui-connected-ais")>
            <h3 class="info-title">{tr("ui-connected-ais")}</h3>
            {move || match list.get() {
                None => view! { <div class="skeleton"><div class="skeleton-line" style="width:50%"></div></div> }.into_any(),
                Some(l) if l.is_empty() => view! {
                    <p class="info-empty">{move || if state.is_local() { t("ui-ais-none-local") } else { t("ui-ais-none") }}</p>
                    <a class="info-more" href="/settings/connected">{tr("ui-ais-how")}</a>
                }
                    .into_any(),
                Some(l) => view! {
                    <div class="info-list">
                        {l.into_iter().map(|a| {
                            let active = ai_is_active(&a, util::now());
                            let last = a.last_used;
                            view! {
                                <a class="info-item" href="/settings/connected" style="align-items:center">
                                    <span class="dot" class:accent=active style="flex:none"></span>
                                    <span>{a.client_name.clone()}</span>
                                    <span class="sub">"· " {move || {
                                        if active {
                                            t("ui-ai-active")
                                        } else {
                                            match last.filter(|at| *at > 0) {
                                                Some(at) => relative_time(state.now.get().max(at), at),
                                                None => t("ui-ai-never"),
                                            }
                                        }
                                    }}</span>
                                </a>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </section>
    }
}

/// Recent changes in the brain.
#[component]
pub fn ActivityCard(limit: usize) -> impl IntoView {
    let state = app();
    let changes = RwSignal::new(None::<Vec<Change>>);
    Effect::new(move |_| {
        state.seq.track();
        let slug = state.slug.get();
        if slug.is_empty() {
            return;
        }
        spawn_local(async move {
            let res = api::get::<Changes>(&brain_api(&format!("/changes?limit={limit}"))).await;
            if state.slug.get_untracked() == slug {
                changes.set(Some(res.map(|c| c.changes).unwrap_or_default()));
            }
        });
    });
    view! {
        <section class="info-card card" aria-label=tr("ui-activity")>
            <h3 class="info-title">{tr("ui-activity")}</h3>
            {move || match changes.get() {
                None => view! { <div class="skeleton"><div class="skeleton-line" style="width:60%"></div></div> }.into_any(),
                Some(list) if list.is_empty() => view! { <p class="info-empty">{tr("ui-activity-none")}</p> }.into_any(),
                Some(list) => view! {
                    <div class="info-list">
                        {list.into_iter().map(|c| {
                            let at = c.at;
                            let deleted = c.op == "delete";
                            let href = if deleted { url_for(&state.slug.get_untracked(), "") } else { url_for(&state.slug.get_untracked(), &c.path) };
                            view! {
                                <a class="info-item" href=href title=c.path.clone() style="flex-direction:column;align-items:stretch;gap:0">
                                    <span style=if deleted { "text-decoration:line-through" } else { "" }>{paths::title_of(&c.path).to_string()}</span>
                                    <span class="sub" style="font-size:11.5px">
                                        {change_who(&c)} " · " {move || relative_time(state.now.get().max(at), at)}
                                    </span>
                                </a>
                            }
                        }).collect_view()}
                    </div>
                    <a class="info-more" href=move || format!("{}?view=activity", url_for(&state.slug.get(), ""))>{tr("ui-activity-all")}</a>
                }
                    .into_any(),
            }}
        </section>
    }
}

/// Used by the mobile "More" screen and the palette.
pub fn icon_for_path(path: &str) -> &'static str {
    match paths::file_kind(path) {
        paths::FileKind::Markdown => "note",
        paths::FileKind::Image => "image",
        _ => "file",
    }
}
