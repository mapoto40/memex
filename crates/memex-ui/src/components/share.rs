//! Sharing dialog of a folder (owners only).

use crate::api;
use crate::components::ui::{Avatar, CopyField, Dialog, FormError, LevelSelect, Skeleton};
use crate::i18n::{t, ta, tr, tu};
use crate::logic::paths;
use crate::logic::types::*;
use crate::state::app;
use crate::util;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

const GRANT_LEVELS: [Level; 4] = [Level::Read, Level::Editor, Level::Owner, Level::None];

fn folder_label(path: &str) -> String {
    if path.is_empty() {
        app().brain_untracked().map(|b| b.name).unwrap_or_else(|| "/".into())
    } else {
        path.to_string()
    }
}

#[component]
pub fn ShareDialog(path: String) -> impl IntoView {
    let state = app();
    let path = StoredValue::new(path);
    let grants = RwSignal::new(None::<Vec<Grant>>);
    let users = RwSignal::new(Vec::<User>::new());
    let error = RwSignal::new(None::<String>);
    let add_user = RwSignal::new(String::new());
    let add_level = RwSignal::new(Level::Read);
    let invite_open = RwSignal::new(false);
    let invite_email = RwSignal::new(String::new());
    let invite_level = RwSignal::new(Level::Read);
    let invite_url = RwSignal::new(None::<String>);
    // Where members are strangers to each other there is nobody to pick
    // from: the folder is shared by typing an address.
    let directory = RwSignal::new(true);
    let share_email = RwSignal::new(String::new());
    let share_level = RwSignal::new(Level::Read);
    let shared_with = RwSignal::new(None::<String>);
    let pending = RwSignal::new(Vec::<PendingShare>::new());
    let sharing = RwSignal::new(false);
    let slug = state.slug.get_untracked();
    let base = StoredValue::new(format!("/brains/{}/grants", paths::encode_segment(&slug)));
    let shares = StoredValue::new(format!("/brains/{}/shares", paths::encode_segment(&slug)));

    let reload = move || {
        let Some(url) = base.try_get_value() else { return };
        spawn_local(async move {
            match api::get::<Grants>(&url).await {
                Ok(g) => grants.set(Some(g.grants)),
                Err(e) => {
                    error.set(Some(e.text()));
                    grants.set(Some(Vec::new()));
                }
            }
        });
    };
    reload();
    spawn_local(async move {
        if let Ok(u) = api::get::<Users>("/users").await {
            directory.set(u.directory);
            users.set(u.users);
        }
    });
    let reload_pending = move || {
        let Some(url) = shares.try_get_value() else { return };
        spawn_local(async move {
            // An older server has no waiting shares: nothing to show.
            if let Ok(list) = api::get::<PendingShares>(&url).await {
                pending.set(list.shares);
            }
        });
    };
    reload_pending();

    let share_by_email = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let email = share_email.get_untracked().trim().to_string();
        if email.is_empty() || sharing.get_untracked() {
            return;
        }
        sharing.set(true);
        let body = json!({ "path": path.get_value(), "email": email, "level": share_level.get_untracked() });
        let url = base.get_value();
        spawn_local(async move {
            match api::exec("PUT", &url, Some(&body)).await {
                Ok(()) => {
                    error.set(None);
                    share_email.set(String::new());
                    shared_with.set(Some(email));
                    state.refresh_tree();
                }
                Err(e) => {
                    shared_with.set(None);
                    error.set(Some(e.text()));
                }
            }
            sharing.set(false);
            reload();
            reload_pending();
        });
    };

    let cancel_pending = move |id: String| {
        let url = format!("{}/{}", shares.get_value(), paths::encode_segment(&id));
        spawn_local(async move {
            if let Err(e) = api::delete(&url).await {
                error.set(Some(e.text()));
            }
            reload_pending();
        });
    };

    let set_level = move |user_id: String, level: Level| {
        let body = json!({ "path": path.get_value(), "user_id": user_id, "level": level });
        let url = base.get_value();
        spawn_local(async move {
            match api::exec("PUT", &url, Some(&body)).await {
                Ok(()) => {
                    error.set(None);
                    state.success(tu("ui-share-updated"));
                    state.refresh_tree();
                }
                Err(e) => error.set(Some(e.text())),
            }
            reload();
        });
    };

    let remove = move |user_id: String| {
        let url = format!(
            "{}?path={}&user_id={}",
            base.get_value(),
            util::encode_query(&path.get_value()),
            util::encode_query(&user_id)
        );
        spawn_local(async move {
            match api::delete(&url).await {
                Ok(()) => {
                    error.set(None);
                    state.refresh_tree();
                }
                Err(e) => error.set(Some(e.text())),
            }
            reload();
        });
    };

    let add = move |_| {
        let user_id = add_user.get_untracked();
        if user_id.is_empty() {
            return;
        }
        add_user.set(String::new());
        set_level(user_id, add_level.get_untracked());
    };

    let invite = move |_| {
        let Some(brain) = state.brain_untracked() else { return };
        let email = invite_email.get_untracked().trim().to_string();
        let mut body = json!({
            "role": "guest",
            "grants": [{ "brain_id": brain.id, "path": path.get_value(), "level": invite_level.get_untracked() }],
        });
        if !email.is_empty() {
            body["email"] = json!(email);
            body["send"] = json!(true);
        }
        spawn_local(async move {
            match api::send::<_, InvitationCreated>("POST", "/invitations", &body).await {
                Ok(res) => {
                    invite_url.set(Some(res.url));
                    if res.sent {
                        state.success(tu("ui-invite-sent"));
                    }
                }
                Err(e) => error.set(Some(e.text())),
            }
        });
    };

    let grant_row = move |g: Grant, editable: bool| {
        let level = RwSignal::new(g.level);
        let uid = StoredValue::new(g.user_id.clone());
        let from = (!editable).then(|| folder_label(&g.path));
        view! {
            <div class="grant-row" data-user=g.user_email.clone()>
                <Avatar name=g.user_name.clone() />
                <div class="names">
                    <span>{g.user_name.clone()}</span>
                    <small>
                        {g.user_email.clone()}
                        {from.clone().map(|f| view! { " · " {move || ta("ui-share-from", &[("folder", &f)])} })}
                    </small>
                </div>
                {if editable {
                    view! {
                        <LevelSelect
                            value=level
                            options=GRANT_LEVELS.to_vec()
                            on_change=Callback::new(move |l| set_level(uid.get_value(), l))
                            label=Signal::derive(move || ta("ui-level-for", &[("name", &g.user_name)]))
                        />
                        <button class="btn small" type="button" on:click=move |_| remove(uid.get_value())>{tr("ui-remove")}</button>
                    }
                        .into_any()
                } else {
                    view! { <span class="pill neutral">{move || t(g.level.label_key())}</span> }.into_any()
                }}
            </div>
        }
    };

    view! {
        <Dialog
            title=Signal::derive(move || ta("ui-share-title", &[("folder", &folder_label(&path.get_value()))]))
            on_close=move |_| state.modal.set(None)
            wide=true
        >
            <p class="muted">{tr("ui-share-explain")}</p>
            <FormError error=error />
            {move || match grants.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(list) => {
                    let here = path.get_value();
                    let direct: Vec<Grant> = list.iter().filter(|g| g.path == here).cloned().collect();
                    let inherited: Vec<Grant> =
                        list.iter().filter(|g| g.path != here && paths::is_within(&here, &g.path)).cloned().collect();
                    let deeper: Vec<Grant> =
                        list.iter().filter(|g| g.path != here && paths::is_within(&g.path, &here)).cloned().collect();
                    let direct_ids: Vec<String> = direct.iter().map(|g| g.user_id.clone()).collect();
                    let me = state.me_untracked().map(|m| m.user.id).unwrap_or_default();
                    let candidates: Vec<User> =
                        users.get().into_iter().filter(|u| !direct_ids.contains(&u.id) && u.id != me).collect();
                    view! {
                        <section class="stack" style="gap:6px">
                            <h3 class="info-title">{tr("ui-share-direct")}</h3>
                            {if direct.is_empty() {
                                view! { <p class="info-empty">{tr("ui-share-direct-none")}</p> }.into_any()
                            } else {
                                view! { <div>{direct.into_iter().map(|g| grant_row(g, true)).collect_view()}</div> }.into_any()
                            }}
                            {if directory.get() {
                                view! {
                                    <div class="row wrap" style="margin-top:6px">
                                        <select class="select grow" aria-label=tr("ui-share-person") bind:value=add_user>
                                            <option value="">{tr("ui-share-pick")}</option>
                                            {candidates
                                                .into_iter()
                                                .map(|u| view! { <option value=u.id.clone()>{format!("{} — {}", u.name, u.email)}</option> })
                                                .collect_view()}
                                        </select>
                                        <LevelSelect value=add_level options=vec![Level::Read, Level::Editor, Level::Owner, Level::None] />
                                        <button class="btn primary" type="button" disabled=move || add_user.get().is_empty() on:click=add>
                                            {tr("ui-share-add")}
                                        </button>
                                    </div>
                                }
                                    .into_any()
                            } else {
                                view! {
                                    <form class="stack" style="gap:6px;margin-top:6px" data-form="share-email" on:submit=share_by_email>
                                        <div class="row wrap">
                                            <input class="grow" style="width:auto" type="email" name="share-email" required=true
                                                placeholder=tr("ui-share-email") aria-label=tr("ui-share-email") bind:value=share_email />
                                            <LevelSelect value=share_level options=vec![Level::Read, Level::Editor] />
                                            <button class="btn primary" type="submit" disabled=move || sharing.get() || share_email.get().trim().is_empty()>
                                                {tr("ui-share-send")}
                                            </button>
                                        </div>
                                        <p class="muted" style="font-size:12.5px">{tr("ui-share-email-hint")}</p>
                                        {move || shared_with.get().map(|email| view! {
                                            <p class="notice ok" role="status" data-note="shared">{ta("ui-share-email-done", &[("email", &email)])}</p>
                                        })}
                                    </form>
                                }
                                    .into_any()
                            }}
                        </section>
                        {move || {
                            let here = path.get_value();
                            let waiting: Vec<PendingShare> = pending
                                .get()
                                .into_iter()
                                .filter(|s| paths::is_within(&here, &s.path) || paths::is_within(&s.path, &here))
                                .collect();
                            (!waiting.is_empty()).then(|| view! {
                                <section class="stack" style="gap:6px" data-list="pending-shares">
                                    <h3 class="info-title">{tr("ui-share-pending")}</h3>
                                    <p class="muted" style="font-size:12.5px">{tr("ui-share-pending-hint")}</p>
                                    <div>
                                        {waiting.into_iter().map(|s| {
                                            let id = StoredValue::new(s.id.clone());
                                            let elsewhere = (s.path != here).then(|| folder_label(&s.path));
                                            view! {
                                                <div class="grant-row" data-pending=s.email.clone()>
                                                    <span class="row-ico">{crate::components::icons::icon("mail")}</span>
                                                    <div class="names">
                                                        <span>{s.email.clone()}</span>
                                                        {elsewhere.map(|f| view! { <small>{move || ta("ui-share-from", &[("folder", &f)])}</small> })}
                                                    </div>
                                                    <span class="pill neutral">{move || t(s.level.label_key())}</span>
                                                    <button class="btn small" type="button" data-action="cancel-share" on:click=move |_| cancel_pending(id.get_value())>
                                                        {tr("ui-cancel")}
                                                    </button>
                                                </div>
                                            }
                                        }).collect_view()}
                                    </div>
                                </section>
                            })
                        }}
                        {(!inherited.is_empty()).then(|| view! {
                            <section class="stack" style="gap:6px">
                                <h3 class="info-title">{tr("ui-share-inherited")}</h3>
                                <div>{inherited.into_iter().map(|g| grant_row(g, false)).collect_view()}</div>
                            </section>
                        })}
                        {(!deeper.is_empty()).then(|| view! {
                            <section class="stack" style="gap:6px">
                                <h3 class="info-title">{tr("ui-share-deeper")}</h3>
                                <div>{deeper.into_iter().map(|g| grant_row(g, false)).collect_view()}</div>
                            </section>
                        })}
                    }
                        .into_any()
                }
            }}
            <p class="notice">{tr("ui-share-rules")}</p>
            <section class="stack" style="gap:8px" hidden=move || !directory.get()>
                <Show
                    when=move || invite_open.get()
                    fallback=move || view! {
                        <button class="link-btn" type="button" style="align-self:flex-start" on:click=move |_| invite_open.set(true)>
                            {tr("ui-share-invite-new")}
                        </button>
                    }
                >
                    <h3 class="info-title">{tr("ui-share-invite-new")}</h3>
                    <Show
                        when=move || invite_url.get().is_none()
                        fallback=move || view! {
                            <p class="muted">{tr("ui-invitation-once")}</p>
                            <CopyField value=invite_url.get().unwrap_or_default() />
                        }
                    >
                        <p class="muted">{tr("ui-share-invite-hint")}</p>
                        <div class="row wrap">
                            <input class="grow" style="width:auto" type="email" placeholder=tr("ui-email-optional") aria-label=tr("ui-email-optional") bind:value=invite_email />
                            <LevelSelect value=invite_level options=vec![Level::Read, Level::Editor] />
                            <button class="btn" type="button" on:click=invite>{tr("ui-invitation-create")}</button>
                        </div>
                    </Show>
                </Show>
            </section>
        </Dialog>
    }
}
