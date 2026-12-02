//! Dialogs for file operations: new note, new folder, rename, move, delete, new brain.

use crate::api;
use crate::components::icons::icon;
use crate::components::share::ShareDialog;
use crate::components::ui::{Dialog, Field, FormError};
use crate::i18n::{t, ta, tr, tu};
use crate::logic::paths;
use crate::logic::tree;
use crate::logic::types::*;
use crate::pages::shell::active_path_untracked;
use crate::state::{app, nav, url_for, Modal};
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

fn brain_api(slug: &str, rest: &str) -> String {
    format!("/brains/{}{rest}", paths::encode_segment(slug))
}

/// Renders the dialog requested through `state.modal`.
#[component]
pub fn ModalHost() -> impl IntoView {
    let state = app();
    move || {
        state.modal.get().map(|modal| match modal {
            Modal::NewNote { dir } => view! { <NewEntry dir=dir folder=false /> }.into_any(),
            Modal::NewFolder { dir } => view! { <NewEntry dir=dir folder=true /> }.into_any(),
            Modal::Rename { path } => view! { <Rename path=path /> }.into_any(),
            Modal::Move { path } => view! { <MoveTo path=path /> }.into_any(),
            Modal::Delete { path } => view! { <Delete path=path /> }.into_any(),
            Modal::Share { path } => view! { <ShareDialog path=path /> }.into_any(),
            Modal::NewBrain => view! { <NewBrain /> }.into_any(),
        })
    }
}

fn close() {
    app().modal.set(None);
}

fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && !n.contains('/') && !n.contains('\\') && n != "." && n != ".."
}

fn dir_label(dir: &str) -> String {
    if dir.is_empty() {
        app().brain_untracked().map(|b| b.name).unwrap_or_else(|| "/".into())
    } else {
        dir.to_string()
    }
}

#[component]
fn NewEntry(dir: String, folder: bool) -> impl IntoView {
    let state = app();
    let name = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let dir = StoredValue::new(dir);
    let title = if folder { "ui-new-folder" } else { "ui-new-note" };

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let typed = name.get_untracked();
        if !valid_name(&typed) {
            error.set(Some(tu("error-path-invalid")));
            return;
        }
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let slug = state.slug.get_untracked();
        let dir = dir.get_value();
        spawn_local(async move {
            let result = if folder {
                let path = paths::join(&dir, typed.trim());
                api::exec("POST", &brain_api(&slug, "/folders"), Some(&json!({ "path": path })))
                    .await
                    .map(|_| path)
            } else {
                let path = paths::join(&dir, &paths::note_file_name(&typed));
                api::write_text(&slug, &path, "", "mode=create").await.map(|_| path)
            };
            match result {
                Ok(path) => {
                    state.expand_to(&path);
                    if folder {
                        state.expanded.update(|s| {
                            s.insert(path.clone());
                        });
                    } else if paths::is_markdown(&path) {
                        state.set_edit_mode(true);
                    }
                    state.load_tree().await;
                    close();
                    nav(&url_for(&slug, &path));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || t(title)) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <p class="muted">{move || ta("ui-create-in", &[("folder", &dir_label(&dir.get_value()))])}</p>
                <Field label="ui-name" value=name name="entry-name" required=true />
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-create")}</button>
                </div>
            </form>
        </Dialog>
    }
}

/// Runs a move and follows the open note when it was inside what moved.
async fn do_move(from: String, to: String) -> Result<(), api::ApiError> {
    let state = app();
    let slug = state.slug.get_untracked();
    api::exec("POST", &brain_api(&slug, "/move"), Some(&json!({ "from": from, "to": to }))).await?;
    let active = active_path_untracked();
    state.path_moved(&from, &to);
    state.load_tree().await;
    if !active.is_empty() && paths::is_within(&active, &from) {
        nav(&url_for(&slug, &format!("{to}{}", &active[from.len()..])));
    }
    Ok(())
}

#[component]
fn Rename(path: String) -> impl IntoView {
    let state = app();
    let is_note =
        !state.entry_untracked(&path).map(|e| e.is_dir).unwrap_or(false) && paths::is_markdown(&path);
    let shown =
        if is_note { paths::title_of(&path).to_string() } else { paths::file_name(&path).to_string() };
    let name = RwSignal::new(shown);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let typed = name.get_untracked();
        if !valid_name(&typed) {
            error.set(Some(tu("error-path-invalid")));
            return;
        }
        let from = path.get_value();
        let new_name = if is_note { paths::note_file_name(&typed) } else { typed.trim().to_string() };
        let to = paths::join(paths::parent(&from), &new_name);
        if to == from {
            close();
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match do_move(from, to).await {
                Ok(()) => close(),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(|| t("ui-rename")) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <Field label="ui-name" value=name name="entry-name" required=true />
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-rename")}</button>
                </div>
            </form>
        </Dialog>
    }
}

#[component]
fn MoveTo(path: String) -> impl IntoView {
    let state = app();
    let filter = RwSignal::new(String::new());
    let chosen = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    // Folders that can receive the entry: writable, and not inside itself.
    let targets = Memo::new(move |_| {
        let from = path.get_value();
        let current = paths::parent(&from).to_string();
        let mut list: Vec<String> = Vec::new();
        if state.dir_level("").can_write() && !current.is_empty() {
            list.push(String::new());
        }
        state.tree.with(|t| {
            for e in t.iter().filter(|e| e.is_dir && e.level.can_write()) {
                if e.path != current && !paths::is_within(&e.path, &from) {
                    list.push(e.path.clone());
                }
            }
        });
        list
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let Some(dir) = chosen.get_untracked() else { return };
        let from = path.get_value();
        let to = paths::join(&dir, paths::file_name(&from));
        busy.set(true);
        spawn_local(async move {
            match do_move(from, to).await {
                Ok(()) => close(),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || ta("ui-move-title", &[("name", paths::file_name(&path.get_value()))])) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <input type="search" placeholder=tr("ui-filter-folders") aria-label=tr("ui-filter-folders") bind:value=filter />
                <div class="list" role="listbox" aria-label=tr("ui-move-to") style="max-height:40vh;overflow:auto">
                    {move || {
                        let needle = filter.get().to_lowercase();
                        let list: Vec<String> = targets.get().into_iter().filter(|d| needle.is_empty() || d.to_lowercase().contains(&needle)).collect();
                        if list.is_empty() {
                            return view! { <p class="info-empty" style="padding:12px 14px">{tr("ui-move-none")}</p> }.into_any();
                        }
                        list.into_iter()
                            .map(|dir| {
                                let label = if dir.is_empty() { dir_label("") } else { dir.clone() };
                                let d = StoredValue::new(dir);
                                view! {
                                    <button
                                        class="list-row"
                                        type="button"
                                        role="option"
                                        style="min-height:38px"
                                        aria-selected=move || if chosen.get() == Some(d.get_value()) { "true" } else { "false" }
                                        on:click=move |_| chosen.set(Some(d.get_value()))
                                    >
                                        <span class="folder-ico">{icon("folder")}</span>
                                        <span class="grow">{label}</span>
                                        <Show when=move || chosen.get() == Some(d.get_value())>
                                            <span class="meta" style="color:var(--accent-text)">{icon("check")}</span>
                                        </Show>
                                    </button>
                                }
                            })
                            .collect_view()
                            .into_any()
                    }}
                </div>
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get() || chosen.get().is_none()>{tr("ui-move-here")}</button>
                </div>
            </form>
        </Dialog>
    }
}

#[component]
fn Delete(path: String) -> impl IntoView {
    let state = app();
    let is_dir = state.entry_untracked(&path).map(|e| e.is_dir).unwrap_or(false);
    let count = state.tree.with_untracked(|t| tree::file_counts(t).get(&path).copied().unwrap_or(0));
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = StoredValue::new(path);

    let confirm = move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let slug = state.slug.get_untracked();
        let target = path.get_value();
        spawn_local(async move {
            match api::exec::<()>("DELETE", &api::file_path(&slug, &target), None).await {
                Ok(()) => {
                    let active = active_path_untracked();
                    state.path_deleted(&target);
                    state.load_tree().await;
                    close();
                    if !active.is_empty() && paths::is_within(&active, &target) {
                        nav(&url_for(&slug, paths::parent(&target)));
                    }
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(move || ta("ui-delete-title", &[("name", paths::file_name(&path.get_value()))])) on_close=move |_| close()>
            <p>
                {move || {
                    if is_dir {
                        ta("ui-delete-folder-confirm", &[("n", &count.to_string())])
                    } else {
                        t("ui-delete-file-confirm")
                    }
                }}
            </p>
            <p class="muted">{tr("ui-delete-history-hint")}</p>
            <FormError error=error />
            <div class="dialog-actions">
                <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                <button class="btn danger" type="button" data-autofocus disabled=move || busy.get() on:click=confirm>{tr("ui-delete")}</button>
            </div>
        </Dialog>
    }
}

#[component]
fn NewBrain() -> impl IntoView {
    let state = app();
    let name = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let typed = name.get_untracked().trim().to_string();
        if typed.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::send::<_, BrainEnvelope>("POST", "/brains", &json!({ "name": typed })).await {
                Ok(res) => {
                    state.load_brains().await;
                    close();
                    nav(&url_for(&res.brain.slug, ""));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <Dialog title=Signal::derive(|| t("ui-new-brain")) on_close=move |_| close()>
            <form class="form" on:submit=submit>
                <p class="muted">{tr("ui-new-brain-hint")}</p>
                <Field label="ui-brain-name" value=name name="brain-name" required=true />
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-create")}</button>
                </div>
            </form>
        </Dialog>
    }
}
