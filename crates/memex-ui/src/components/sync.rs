//! Desktop app: state of the sync with the server, and conflict resolution.

use crate::api;
use crate::components::diffview::{DiffStats, DiffView};
use crate::components::icons::icon;
use crate::components::ui::{Dialog, FormError, Skeleton};
use crate::i18n::{relative_time, t, ta, tr, tu};
use crate::logic::desktop::{BrainSync, Conflict, DesktopState, OpenFolder, Summary};
use crate::logic::diff::{diff, diff_note};
use crate::logic::paths;
use crate::logic::tree;
use crate::state::{app, url_for};
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

/// "Open folder": the local instance says where the folder is, the shell
/// shows it in the file manager.
pub async fn open_folder(brain: Option<String>) {
    let state = app();
    let body = match brain {
        Some(b) => json!({ "brain": b }),
        None => json!({}),
    };
    match api::send::<_, OpenFolder>("POST", "/desktop/open-folder", &body).await {
        Ok(answer) => {
            if let Some(path) = answer.path.filter(|p| !p.is_empty()) {
                util::shell_call("reveal_path", &util::shell_args(&[("path", &path)])).await;
            }
        }
        Err(e) => state.error(&e),
    }
}

/// Result of "Change…" on the notes folder.
pub enum FolderChoice {
    /// No native picker here: the caller shows a field to type the path in.
    NoPicker,
    Canceled,
    Saved,
    Failed(String),
}

/// Lets the user pick the notes folder with the shell's dialog and saves it.
pub async fn choose_folder() -> FolderChoice {
    let state = app();
    let Some(answer) = util::shell_call("pick_folder", &wasm_bindgen::JsValue::UNDEFINED).await else {
        return FolderChoice::NoPicker;
    };
    let Some(path) = answer.as_string().filter(|p| !p.is_empty()) else {
        return FolderChoice::Canceled;
    };
    match api::send::<_, DesktopState>("POST", "/desktop/settings", &json!({ "local_folder": path })).await {
        Ok(desktop) => {
            state.set_desktop(desktop);
            FolderChoice::Saved
        }
        Err(e) => FolderChoice::Failed(e.text()),
    }
}

/// "3 changes to send", "Up to date"…
pub fn brain_status_label(b: &BrainSync) -> String {
    if b.status == "error" {
        t("ui-sync-error")
    } else if !b.conflicts.is_empty() {
        ta("ui-sync-conflicts", &[("n", &b.conflicts.len().to_string())])
    } else if b.status == "syncing" {
        t("ui-sync-syncing")
    } else if b.pending > 0 {
        ta("ui-sync-pending", &[("n", &b.pending.to_string())])
    } else if b.last_sync.is_none() {
        t("ui-sync-waiting")
    } else {
        t("ui-sync-idle")
    }
}

fn summary_label(summary: Summary) -> String {
    ta(summary.label_key(), &[("n", &summary.count().to_string())])
}

fn summary() -> Summary {
    app().desktop.with(|d| d.as_ref().map(|d| d.sync.summary()).unwrap_or(Summary::Idle))
}

/// The line of the status footer in the desktop app; opens the sync panel.
#[component]
pub fn SyncButton(#[prop(into)] on_click: Callback<()>) -> impl IntoView {
    view! {
        <button class="sync-btn" type="button" aria-haspopup="dialog" data-sync=move || format!("{:?}", summary()).to_lowercase() on:click=move |_| on_click.run(())>
            <span class=move || format!("dot {}", summary().tone())></span>
            <span>{move || summary_label(summary())}</span>
        </button>
    }
}

/// Phones: the sync state as a dot in the Home header, leading to "This device".
#[component]
pub fn SyncDot() -> impl IntoView {
    let state = app();
    view! {
        <Show when=move || state.desktop.with(|d| d.as_ref().map(|d| d.connected).unwrap_or(false))>
            <a class="sync-chip" href="/settings/device" data-sync-dot=move || format!("{:?}", summary()).to_lowercase() aria-label=move || summary_label(summary()) title=move || summary_label(summary())>
                <span class=move || format!("dot {}", summary().tone())></span>
            </a>
        </Show>
    }
}

/// Per-brain state, actions and conflicts. Used in the footer popover and in
/// "This device".
#[component]
pub fn SyncPanel() -> impl IntoView {
    let state = app();
    let busy = RwSignal::new(false);
    let conflict = RwSignal::new(None::<(String, Conflict)>);

    let sync_now = move |_| {
        busy.set(true);
        spawn_local(async move {
            if let Err(e) = api::exec::<()>("POST", "/desktop/sync", None).await {
                state.error(&e);
            }
            state.load_desktop().await;
            busy.set(false);
        });
    };
    let reveal = move |brain: Option<String>| {
        spawn_local(async move { open_folder(brain).await });
    };
    let sync = move || state.desktop.with(|d| d.as_ref().map(|d| d.sync.clone()).unwrap_or_default());

    view! {
        <div class="sync-panel" data-sync-panel>
            <Show when=move || sync().is_offline()>
                <p class="notice warn" role="status" data-notice="offline">{tr("ui-sync-offline-banner")}</p>
            </Show>
            {move || sync().error.filter(|e| !e.is_empty()).map(|e| view! { <p class="form-error" role="alert">{e}</p> })}
            <div class="sync-list">
                {move || {
                    let s = sync();
                    if s.brains.is_empty() {
                        return view! { <p class="info-empty">{tr("ui-connect-sync-none")}</p> }.into_any();
                    }
                    s.brains.into_iter().map(|b| {
                        let slug = b.slug.clone();
                        let last = b.last_sync;
                        let tone = if b.status == "error" || !b.conflicts.is_empty() { "off" } else if b.status == "syncing" { "accent" } else if b.pending > 0 { "warn" } else { "ok" };
                        view! {
                            <div class="sync-row" data-brain=b.slug.clone()>
                                <span class=format!("dot {tone}")></span>
                                <span class="grow sync-name">
                                    <strong>{b.name.clone()}</strong>
                                    <small>
                                        {brain_status_label(&b)}
                                        {move || last.map(|at| format!(" · {}", relative_time(state.now.get().max(at), at)))}
                                    </small>
                                    {b.error.clone().filter(|e| !e.is_empty()).map(|e| view! { <small class="sync-error">{e}</small> })}
                                </span>
                                {state.has_visible_folder().then(|| view! {
                                    <button class="icon-btn" type="button" data-action="open-brain-folder" aria-label=tr("ui-sync-open-folder") title=tr("ui-sync-open-folder") on:click=move |_| reveal(Some(slug.clone()))>
                                        {icon("folder")}
                                    </button>
                                })}
                            </div>
                        }
                    }).collect_view().into_any()
                }}
            </div>
            {move || {
                let conflicts = sync().conflicts();
                (!conflicts.is_empty()).then(|| view! {
                    <h3 class="info-title" style="margin:8px 0 2px">{tr("ui-conflicts")} <span class="count">"· " {conflicts.len()}</span></h3>
                    <p class="muted" style="font-size:12px">{tr("ui-conflicts-hint")}</p>
                    <div class="sync-list" data-list="conflicts">
                        {conflicts.into_iter().map(|(slug, c)| {
                            let item = (slug, c.clone());
                            view! {
                                <button class="sync-row conflict" type="button" data-conflict=c.path.clone() on:click=move |_| conflict.set(Some(item.clone()))>
                                    <span class="dot off"></span>
                                    <span class="grow sync-name">
                                        <strong>{paths::title_of(&c.path).to_string()}</strong>
                                        <small>{paths::parent(&c.path).to_string()}</small>
                                    </span>
                                    <span class="link-btn">{tr("ui-conflict-resolve")}</span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                })
            }}
            <div class="row wrap" style="margin-top:6px">
                <button class="btn small" type="button" data-action="sync-now" disabled=move || busy.get() || sync().status == "syncing" on:click=sync_now>
                    {icon("refresh")}{tr("ui-sync-now")}
                </button>
                <Show when=move || state.has_visible_folder()>
                    <button class="btn small" type="button" data-action="open-folder" on:click=move |_| reveal(None)>
                        {icon("folder")}{tr("ui-sync-open-folder")}
                    </button>
                </Show>
                <span class="grow"></span>
                <span class="muted" style="font-size:12px">
                    {move || match sync().last_sync {
                        Some(at) => ta("ui-sync-last", &[("when", &relative_time(state.now.get().max(at), at))]),
                        None => t("ui-sync-never"),
                    }}
                </span>
            </div>
        </div>
        {move || conflict.get().map(|(slug, c)| view! {
            <ConflictDialog slug=slug conflict=c on_close=Callback::new(move |_| conflict.set(None)) />
        })}
    }
}

/// Both versions of a note in conflict, side by side, and the three ways out.
#[component]
fn ConflictDialog(slug: String, conflict: Conflict, #[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let state = app();
    // (theirs at the note's path, mine in the conflict copy)
    let loaded = RwSignal::new(None::<Result<(api::Loaded, api::Loaded), String>>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let slug = StoredValue::new(slug);
    let conflict = StoredValue::new(conflict);
    let wide = !state.mobile.get_untracked();

    spawn_local(async move {
        let (s, c) = (slug.get_value(), conflict.get_value());
        let theirs = api::read_text(&s, &c.path, None).await;
        let mine = api::read_text(&s, &c.conflict_path, None).await;
        loaded.set(Some(match (theirs, mine) {
            (Ok(a), Ok(b)) => Ok((a, b)),
            (Err(e), _) | (_, Err(e)) => Err(e.text()),
        }));
    });

    let finish = move || {
        spawn_local(async move {
            state.load_tree().await;
            state.load_desktop().await;
        });
        on_close.run(());
    };

    #[derive(Clone, Copy)]
    enum Keep {
        Mine,
        Theirs,
        Both,
    }
    let resolve = move |keep: Keep| {
        let Some(Some(Ok((theirs, mine)))) = loaded.try_get_untracked() else { return };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let (s, c) = (slug.get_value(), conflict.get_value());
        spawn_local(async move {
            let copy = api::file_path(&s, &c.conflict_path);
            let result = match keep {
                // My text replaces the note (only if the note is still what was compared), then the copy goes.
                Keep::Mine => {
                    match api::write_text(&s, &c.path, &mine.text, &format!("if_match={}", theirs.hash)).await
                    {
                        Ok(_) => api::delete(&copy).await,
                        Err(e) => Err(e),
                    }
                }
                Keep::Theirs => api::delete(&copy).await,
                // The copy becomes an ordinary note next to the original.
                Keep::Both => {
                    let dir = paths::parent(&c.path).to_string();
                    let base = format!("{} ({})", paths::title_of(&c.path), tu("ui-conflict-copy-suffix"));
                    let ext = if paths::extension(&c.path).is_empty() {
                        String::new()
                    } else {
                        format!(".{}", paths::extension(&c.path))
                    };
                    let name = state.tree.with_untracked(|t| tree::free_name(t, &dir, &base, &ext));
                    let body = json!({ "from": c.conflict_path, "to": paths::join(&dir, &name) });
                    api::exec("POST", &format!("/brains/{}/move", paths::encode_segment(&s)), Some(&body))
                        .await
                }
            };
            busy.set(false);
            match result {
                Ok(()) => {
                    state.success(tu("ui-conflict-resolved"));
                    finish();
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    let title = move || ta("ui-conflict-title", &[("name", paths::title_of(&conflict.get_value().path))]);
    view! {
        <Dialog title=Signal::derive(title) on_close=on_close wide=true>
            <div class="conflict" data-conflict-dialog>
                <p class="muted">{tr("ui-conflict-explain")}</p>
                {move || match loaded.get() {
                    None => view! { <Skeleton lines=4 /> }.into_any(),
                    Some(Err(message)) => view! { <p class="form-error" role="alert">{message}</p> }.into_any(),
                    Some(Ok((theirs, mine))) => {
                        let is_md = paths::is_markdown(&conflict.get_value().path);
                        let d = if is_md {
                            diff_note(&theirs.text, &mine.text)
                        } else {
                            crate::logic::diff::NoteDiff { properties: None, body: diff(&theirs.text, &mine.text) }
                        };
                        view! {
                            <div class="row">
                                <span class="pill neutral">{tr("ui-conflict-theirs")}</span>
                                <span aria-hidden="true">"→"</span>
                                <span class="pill accent">{tr("ui-conflict-mine")}</span>
                                <span class="grow"></span>
                                <DiffStats added=d.added() removed=d.removed() />
                            </div>
                            <div class="restore-diff"><DiffView diff=d side=Signal::derive(move || wide) /></div>
                        }.into_any()
                    }
                }}
                <FormError error=error />
                <div class="dialog-actions wrap">
                    <a class="btn ghost" href=url_for(&slug.get_value(), &conflict.get_value().conflict_path) on:click=move |_| on_close.run(())>{tr("ui-conflict-open-copy")}</a>
                    <span class="grow"></span>
                    <button class="btn" type="button" data-action="keep-both" disabled=move || busy.get() on:click=move |_| resolve(Keep::Both)>{tr("ui-conflict-keep-both")}</button>
                    <button class="btn" type="button" data-action="keep-theirs" disabled=move || busy.get() on:click=move |_| resolve(Keep::Theirs)>{tr("ui-conflict-keep-theirs")}</button>
                    <button class="btn primary" type="button" data-action="keep-mine" disabled=move || busy.get() on:click=move |_| resolve(Keep::Mine)>{tr("ui-conflict-keep-mine")}</button>
                </div>
            </div>
        </Dialog>
    }
}

/// Server address, account and version of the desktop state, for display.
pub fn device_summary(d: &DesktopState) -> (String, String) {
    let account = d.user.as_ref().map(|u| format!("{} · {}", u.name, u.email)).unwrap_or_default();
    (d.server_url.clone().unwrap_or_default(), account)
}
