//! Desktop app: the spaces. A space is an account on a server, or this
//! device alone; the window shows one at a time. The switcher, removing a
//! space, and copying a brain from one space to another.

use crate::api;
use crate::components::icons::icon;
use crate::components::popover::Popover;
use crate::components::ui::{Dialog, FormError};
use crate::i18n::{t, ta, tr};
use crate::logic::desktop::{DesktopState, MoveState, SpaceDot, SpaceState};
use crate::state::{app, Modal};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

fn spaces() -> Vec<SpaceState> {
    app().desktop.with(|d| d.as_ref().map(|d| d.spaces.clone()).unwrap_or_default())
}

fn current_id() -> Option<String> {
    app().desktop.with(|d| d.as_ref().and_then(|d| d.space.clone()))
}

fn dot_class(dot: SpaceDot) -> &'static str {
    match dot {
        SpaceDot::Ok => "dot ok",
        SpaceDot::Busy => "dot accent",
        SpaceDot::Off => "dot",
        SpaceDot::Error => "dot off",
    }
}

/// Shows another space. The window starts again from it: nothing of the
/// space being left stays on screen.
pub fn switch_space(id: String, next: &'static str) {
    spawn_local(async move {
        match api::send::<_, DesktopState>("POST", "/desktop/spaces/current", &json!({ "space": id })).await {
            Ok(_) => {
                api::set_space("");
                util::assign(next);
            }
            Err(e) => app().error(&e),
        }
    });
}

/// Like [`switch_space`], to an address known only at run time.
pub fn switch_space_then(id: String, next: String) {
    spawn_local(async move {
        match api::send::<_, DesktopState>("POST", "/desktop/spaces/current", &json!({ "space": id })).await {
            Ok(_) => {
                api::set_space("");
                util::assign(&next);
            }
            Err(e) => app().error(&e),
        }
    });
}

/// One line that says which space a screen is about.
pub fn space_line(space: &SpaceState) -> String {
    let account = space.account();
    if account.is_empty() {
        space.name.clone()
    } else {
        format!("{} · {account}", space.name)
    }
}

/// The spaces, as menu items: switch, add, remove.
#[component]
pub fn SpaceMenu() -> impl IntoView {
    let state = app();
    view! {
        <div class="menu-label" data-menu="spaces">{tr("ui-spaces")}</div>
        {move || {
            let current = current_id();
            spaces()
                .into_iter()
                .map(|space| {
                    let on = current.as_deref() == Some(space.id.as_str());
                    let id = space.id.clone();
                    let detail = {
                        let account = space.account();
                        let status = t(space.status_key());
                        if account.is_empty() { status } else { format!("{account} · {status}") }
                    };
                    view! {
                        <button class="menu-item space-item" role="menuitemradio" type="button"
                            aria-checked=if on { "true" } else { "false" }
                            data-space=space.id.clone() data-space-name=space.name.clone()
                            data-space-status=space.status_key()
                            on:click=move |_| {
                                if !on {
                                    switch_space(id.clone(), "/");
                                }
                            }>
                            <span class=dot_class(space.dot()) aria-hidden="true"></span>
                            <span class="space-names">
                                <strong>{space.name.clone()}</strong>
                                <small>{detail}</small>
                            </span>
                            {on.then(|| view! { <span class="check">{icon("check")}</span> })}
                        </button>
                    }
                })
                .collect_view()
        }}
        <div class="menu-sep"></div>
        <a class="menu-item" role="menuitem" href="/connect?add=1" data-action="add-space">{icon("plus")}{tr("ui-space-add")}</a>
        <Show when=move || current_id().is_some()>
            <button class="menu-item danger" role="menuitem" type="button" data-action="remove-space"
                on:click=move |_| {
                    if let Some(space) = current_id() {
                        state.modal.set(Some(Modal::RemoveSpace { space }));
                    }
                }>
                {icon("trash")}{tr("ui-space-remove")}
            </button>
        </Show>
    }
}

/// The switcher of the activity bar: always there in the app, it names the
/// current space and tells how it is doing.
#[component]
pub fn SpaceSwitch() -> impl IntoView {
    let state = app();
    let open = RwSignal::new(false);
    let current = move || state.desktop.with(|d| d.as_ref().and_then(|d| d.current_space().cloned()));
    view! {
        <Show when=move || state.is_desktop() && current().is_some()>
            <button class="space-btn" type="button" aria-haspopup="menu" data-action="spaces"
                aria-label=move || ta("ui-space-current", &[("space", &current().map(|s| s.name).unwrap_or_default())])
                title=move || current().map(|s| format!("{} · {}", space_line(&s), t(s.status_key()))).unwrap_or_default()
                data-space=move || current().map(|s| s.id).unwrap_or_default()
                data-space-name=move || current().map(|s| s.name).unwrap_or_default()
                on:click=move |_| open.set(true)>
                <span class="space-initial" aria-hidden="true">
                    {move || current().map(|s| util::initials(&s.name)).unwrap_or_default()}
                </span>
                <span class=move || current().map(|s| dot_class(s.dot())).unwrap_or("dot") aria-hidden="true"></span>
            </button>
            <Popover open=open style="left:54px;top:44px;min-width:260px" label=Signal::derive(|| t("ui-spaces"))>
                <SpaceMenu />
            </Popover>
        </Show>
    }
}

/// The spaces, outside the shell (the screen that asks to sign in again).
#[component]
pub fn SpaceList() -> impl IntoView {
    view! {
        <Show when=move || !spaces().is_empty()>
            <div class="space-list" data-list="spaces">
                <SpaceMenu />
            </div>
        </Show>
    }
}

/// Above the settings of an account: which space they belong to.
#[component]
pub fn SpaceNote(
    /// These settings belong to the device, whatever the space.
    #[prop(default = false)]
    device: bool,
) -> impl IntoView {
    let state = app();
    let current = move || state.desktop.with(|d| d.as_ref().and_then(|d| d.current_space().cloned()));
    view! {
        <Show when=move || state.is_desktop() && current().is_some()>
            <p class="space-note muted" data-note="settings-scope" data-scope=if device { "device" } else { "space" }>
                {move || if device {
                    t("ui-settings-scope-device")
                } else {
                    ta("ui-settings-scope-space", &[("space", &current().map(|s| space_line(&s)).unwrap_or_default())])
                }}
            </p>
        </Show>
    }
}

/// "Remove this space": says what happens to the files before anything
/// is done.
#[component]
pub fn RemoveSpace(space: String) -> impl IntoView {
    let state = app();
    let id = StoredValue::new(space.clone());
    let found = state.desktop.with_untracked(|d| {
        d.as_ref().and_then(|d| {
            d.spaces.iter().find(|s| s.id == space).cloned().map(|s| (s, d.notes_folder.clone()))
        })
    });
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let close = move || state.modal.set(None);
    let Some((space, notes)) = found else {
        return ().into_any();
    };
    let name = space.name.clone();
    // What the folder set aside is named after: the folder of the space,
    // or its name when its brains sit directly in the notes folder.
    let label = match space.folder.strip_prefix(notes.as_str()).map(|rest| rest.trim_matches(['/', '\\'])) {
        Some(folder) if !folder.is_empty() => folder.to_string(),
        _ => name.clone(),
    };
    let local = space.is_local();
    let pending = space.pending;
    let remove = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let body = json!({ "space": id.get_value() });
            match api::send::<_, DesktopState>("POST", "/desktop/spaces/remove", &body).await {
                Ok(_) => {
                    api::set_space("");
                    util::assign("/");
                }
                Err(e) => {
                    error.set(Some(e.text()));
                    busy.set(false);
                }
            }
        });
    };
    let title_name = name.clone();
    view! {
        <Dialog title=Signal::derive(move || ta("ui-space-remove-title", &[("space", &title_name)])) on_close=move |_| close()>
            <form class="form" data-form="remove-space" on:submit=remove>
                <p>{ta("ui-space-remove-files", &[("space", &label), ("folder", &notes)])}</p>
                <p>{if local { tr("ui-space-remove-local").into_any() } else { tr("ui-space-remove-server").into_any() }}</p>
                {(pending > 0).then(|| view! {
                    <p class="notice warn" data-notice="pending">{ta("ui-space-remove-pending", &[("count", &pending.to_string())])}</p>
                })}
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn danger" type="submit" data-action="remove-space-confirm" disabled=move || busy.get()>
                        {tr("ui-space-remove")}
                    </button>
                </div>
            </form>
        </Dialog>
    }
    .into_any()
}

/// Copies a brain of the current space to another one. The copy is the
/// default; the brain only leaves the space it is in when asked to.
#[component]
pub fn MoveBrain(slug: String, name: String) -> impl IntoView {
    let state = app();
    let slug = StoredValue::new(slug);
    let from = current_id().unwrap_or_default();
    let from_local = state.is_local_untracked();
    let targets: Vec<SpaceState> = spaces().into_iter().filter(|s| s.id != from).collect();
    let usable = |s: &SpaceState| s.is_local() || s.connected;
    let to = RwSignal::new(targets.iter().find(|s| usable(s)).map(|s| s.id.clone()).unwrap_or_default());
    let take = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let close = move || state.modal.set(None);
    let from = StoredValue::new(from);
    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        let target = to.get_untracked();
        if busy.get_untracked() || target.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "brain": slug.get_value(),
            "from": from.get_value(),
            "to": target,
            "mode": if take.get_untracked() && from_local { "move" } else { "copy" },
        });
        spawn_local(async move {
            match api::send::<_, DesktopState>("POST", "/desktop/moves", &body).await {
                Ok(desktop) => {
                    state.set_desktop(desktop);
                    state.modal.set(None);
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };
    let none = targets.is_empty();
    view! {
        <Dialog title=Signal::derive(move || ta("ui-brain-copy-title", &[("brain", &name)])) on_close=move |_| close()>
            <form class="form" data-form="move-brain" on:submit=submit>
                {if none {
                    view! { <p data-note="no-target">{tr("ui-brain-copy-no-space")}</p> }.into_any()
                } else {
                    view! {
                        <label class="field">
                            <span class="field-label">{tr("ui-brain-copy-to")}</span>
                            <select name="to" on:change=move |e| to.set(event_target_value(&e)) prop:value=move || to.get()>
                                {targets.iter().map(|s| {
                                    let label = if usable(s) {
                                        space_line(s)
                                    } else {
                                        format!("{} ({})", space_line(s), t(s.status_key()))
                                    };
                                    view! { <option value=s.id.clone() disabled=!usable(s)>{label}</option> }
                                }).collect_view()}
                            </select>
                        </label>
                        <div class="notice" data-notice="copy">
                            <p>{tr("ui-brain-copy-explain")}</p>
                            <p>{tr("ui-brain-copy-history")}</p>
                            <p>{tr("ui-brain-copy-checks")}</p>
                        </div>
                        {if from_local {
                            view! {
                                <label class="check">
                                    <input type="checkbox" name="remove_source" bind:checked=take />
                                    <span>{tr("ui-brain-copy-move")}</span>
                                </label>
                                <Show when=move || take.get()>
                                    <p class="notice warn" data-notice="move">{tr("ui-brain-copy-move-explain")}</p>
                                </Show>
                            }.into_any()
                        } else {
                            view! { <p class="muted" data-note="copy-only">{tr("ui-brain-copy-only")}</p> }.into_any()
                        }}
                    }.into_any()
                }}
                <FormError error=error />
                <div class="dialog-actions">
                    <button class="btn" type="button" on:click=move |_| close()>{tr("ui-cancel")}</button>
                    <button class="btn primary" type="submit" data-action="move-brain-confirm"
                        disabled=move || busy.get() || to.get().is_empty()>
                        {move || if take.get() && from_local { t("ui-brain-copy-submit-move") } else { t("ui-brain-copy-submit") }}
                    </button>
                </div>
            </form>
        </Dialog>
    }
}

fn move_text(m: &MoveState, target: &str) -> String {
    let args = [("brain", m.name.as_str()), ("space", target)];
    match m.stage.as_str() {
        "done" if m.remove_source => ta("ui-move-done-moved", &args),
        "done" => ta("ui-move-done", &args),
        "failed" => ta("ui-move-failed", &args),
        "uploading" => ta("ui-move-uploading", &args),
        _ => ta("ui-move-copying", &args),
    }
}

/// The brains being copied to another space, over every screen: a copy
/// goes on while the user does something else, and its end is said here.
#[component]
pub fn MovesBanner() -> impl IntoView {
    let state = app();
    let moves = move || state.desktop.with(|d| d.as_ref().map(|d| d.moves.clone()).unwrap_or_default());
    // Events may be missed: ask again while a copy runs.
    Effect::new(move |_| {
        state.now.track();
        let running = state
            .desktop
            .with_untracked(|d| d.as_ref().is_some_and(|d| d.moves.iter().any(MoveState::is_running)));
        if running {
            spawn_local(async move {
                state.load_desktop().await;
                let still = state.desktop.with_untracked(|d| {
                    d.as_ref().is_some_and(|d| d.moves.iter().any(MoveState::is_running))
                });
                if !still {
                    state.load_brains().await;
                }
            });
        }
    });
    let dismiss = move |id: String| {
        spawn_local(async move {
            let path = format!("/desktop/moves/{}/dismiss", util::encode_query(&id));
            match api::post_empty::<DesktopState>(&path).await {
                Ok(desktop) => state.set_desktop(desktop),
                Err(e) => state.error(&e),
            }
        });
    };
    view! {
        <Show when=move || !moves().is_empty()>
            <div class="moves" data-list="moves">
                {move || moves().into_iter().map(|m| {
                    let target = state.desktop.with(|d| d.as_ref().map(|d| d.space_named(&m.to_space)).unwrap_or_default());
                    let running = m.is_running();
                    let failed = m.stage == "failed";
                    let id = m.id.clone();
                    let reason = m.error.clone().filter(|_| failed).map(|code| {
                        if memex_i18n::has(&code) { t(&code) } else { code }
                    });
                    view! {
                        <div class="move-row card" role="status" data-move=m.id.clone() data-stage=m.stage.clone() data-brain=m.to_slug.clone()>
                            <span class=if failed { "dot off" } else if running { "dot accent" } else { "dot ok" } aria-hidden="true"></span>
                            <div class="names">
                                <strong>{move_text(&m, &target)}</strong>
                                {reason.map(|reason| view! { <small data-field="move-error">{reason}</small> })}
                                {(!running && !failed).then(|| view! { <small>{tr("ui-move-done-hint")}</small> })}
                            </div>
                            {(!running).then(|| view! {
                                <button class="btn small" type="button" data-action="dismiss-move" on:click=move |_| dismiss(id.clone())>{tr("ui-close")}</button>
                            })}
                        </div>
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}
