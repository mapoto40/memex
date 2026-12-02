//! User settings: profile, notifications, connected AIs, appearance.

use crate::api;
use crate::components::icons::icon;
use crate::components::info::ai_is_active;
use crate::components::ui::{CopyField, Empty, Field, FormError, Skeleton};
use crate::i18n::{self, relative_time, t, ta, tr, tu};
use crate::logic::types::*;
use crate::state::{app, url_for, Session, Theme};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

/// Stores the language on the account, so e-mails use it too.
pub fn save_locale(code: &str) {
    let state = app();
    if !matches!(state.session.get_untracked(), Session::SignedIn(_)) {
        return;
    }
    let body = json!({ "locale": code });
    spawn_local(async move {
        if let Ok(res) = api::send::<_, UserEnvelope>("PATCH", "/me", &body).await {
            state.session.update(|s| {
                if let Session::SignedIn(me) = s {
                    me.user = res.user;
                }
            });
        }
    });
}

const TABS: [(&str, &str, &str); 4] = [
    ("profile", "ui-settings-profile", "user"),
    ("notifications", "ui-settings-notifications", "bell"),
    ("connected", "ui-connected-ais", "sparkle"),
    ("appearance", "ui-settings-appearance", "palette"),
];

#[component]
pub fn Settings(tab: String) -> impl IntoView {
    let state = app();
    if tab == "more" {
        return view! { <More /> }.into_any();
    }
    let current = tab.clone();
    let body = match tab.as_str() {
        "notifications" => view! { <Notifications /> }.into_any(),
        "connected" => view! { <Connected /> }.into_any(),
        "appearance" => view! { <Appearance /> }.into_any(),
        _ => view! { <Profile /> }.into_any(),
    };
    view! {
        <section class="page">
            <Show when=move || state.mobile.get()>
                <div class="m-top" style="padding-left:0;padding-right:0">
                    <a class="back grow" href="/settings/more">{icon("chevron-left")}<span>{tr("ui-more")}</span></a>
                </div>
            </Show>
            <div class="page-head"><h1>{tr("ui-settings")}</h1></div>
            <nav class="subnav" aria-label=tr("ui-settings")>
                {TABS.iter().map(|(id, label, ico)| {
                    let active = current == *id || (*id == "profile" && !TABS.iter().any(|t| t.0 == current));
                    view! {
                        <a href=format!("/settings/{id}") class:active=active aria-current=active.then_some("page")>
                            {icon(ico)}{tr(label)}
                        </a>
                    }
                }).collect_view()}
            </nav>
            {body}
        </section>
    }
    .into_any()
}

/// The mobile "More" tab: everything that is not Home or Graph.
#[component]
fn More() -> impl IntoView {
    let state = app();
    let guest = move || state.me().map(|m| m.user.is_guest()).unwrap_or(true);
    let row = |href: String, ico: &'static str, label: &'static str| {
        view! {
            <a class="list-row" href=href>
                <span class="folder-ico" style="color:var(--muted)">{icon(ico)}</span>
                <span class="title" style="font-weight:500">{tr(label)}</span>
                <span class="meta">{icon("chevron-right")}</span>
            </a>
        }
    };
    view! {
        <section class="folder">
            <div class="m-top" style="padding-left:0;padding-right:0"></div>
            <div class="folder-title"><h1>{tr("ui-more")}</h1></div>
            <p class="folder-sub">
                {move || state.me().map(|m| format!("{} · {}", m.user.name, m.user.email)).unwrap_or_default()}
            </p>
            <div class="list">
                {row("/search".into(), "search", "ui-search")}
                {move || row(format!("{}?view=activity", url_for(&state.slug.get(), "")), "history", "ui-activity")}
                {row("/settings/connected".into(), "sparkle", "ui-connected-ais")}
                <Show when=move || !guest()>{row("/admin/members".into(), "users", "ui-members-sharing")}</Show>
                <Show when=move || state.is_admin()>{row("/admin/settings".into(), "shield", "ui-administration")}</Show>
            </div>
            <div class="list">
                {row("/settings/profile".into(), "user", "ui-settings-profile")}
                {row("/settings/notifications".into(), "bell", "ui-settings-notifications")}
                {row("/settings/appearance".into(), "palette", "ui-settings-appearance")}
            </div>
            <div class="list">
                <button class="list-row" type="button" on:click=move |_| state.toggle_theme()>
                    <span class="folder-ico" style="color:var(--muted)">{move || icon(if state.theme.get() == Theme::Dark { "sun" } else { "moon" })}</span>
                    <span class="title" style="font-weight:500">{move || if state.theme.get() == Theme::Dark { t("ui-theme-light") } else { t("ui-theme-dark") }}</span>
                </button>
                {memex_i18n::LANGS.iter().map(|(code, name)| view! {
                    <button class="list-row" type="button" lang=*code on:click=move |_| {
                        i18n::set_locale(code);
                        save_locale(code);
                    }>
                        <span class="folder-ico" style="color:var(--muted)">{icon("globe")}</span>
                        <span class="title" style="font-weight:500">{*name}</span>
                        <Show when=move || i18n::locale() == *code>
                            <span class="meta" style="color:var(--accent-text)">{icon("check")}</span>
                        </Show>
                    </button>
                }).collect_view()}
            </div>
            <div class="list">
                <button class="list-row" type="button" on:click=move |_| state.sign_out()>
                    <span class="folder-ico" style="color:var(--danger)">{icon("logout")}</span>
                    <span class="title" style="font-weight:500;color:var(--danger)">{tr("ui-sign-out")}</span>
                </button>
            </div>
        </section>
    }
}

#[component]
fn Profile() -> impl IntoView {
    let state = app();
    let me = state.me_untracked().map(|m| m.user).unwrap_or_default();
    let name = RwSignal::new(me.name.clone());
    let email = RwSignal::new(me.email.clone());
    let email_password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let current = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let pw_error = RwSignal::new(None::<String>);
    let original_email = StoredValue::new(me.email.clone());
    let email_changed = move || email.get().trim() != original_email.get_value();

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let mut body = json!({ "name": name.get_untracked().trim() });
        let new_email = email.get_untracked().trim().to_string();
        if new_email != original_email.get_value() {
            body["email"] = json!(new_email);
            body["current_password"] = json!(email_password.get_untracked());
        }
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("PATCH", "/me", &body).await {
                Ok(res) => {
                    original_email.try_set_value(res.user.email.clone());
                    email_password.set(String::new());
                    email.set(res.user.email.clone());
                    state.session.update(|s| {
                        if let Session::SignedIn(me) = s {
                            me.user = res.user;
                        }
                    });
                    state.success(tu("ui-saved"));
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    let change_password = move |e: SubmitEvent| {
        e.prevent_default();
        pw_error.set(None);
        let body = json!({ "current": current.get_untracked(), "new": new.get_untracked() });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/me/password", &body).await {
                Ok(_) => {
                    current.set(String::new());
                    new.set(String::new());
                    state.success(tu("ui-password-changed"));
                }
                Err(e) => pw_error.set(Some(e.text())),
            }
        });
    };

    view! {
        <form class="panel" on:submit=save>
            <h2>{tr("ui-settings-profile")}</h2>
            <div class="grid2">
                <Field label="ui-name" value=name autocomplete="name" name="name" required=true />
                <Field label="ui-email" value=email kind="email" autocomplete="email" name="email" required=true />
            </div>
            <Show when=email_changed>
                <Field
                    label="ui-current-password"
                    value=email_password
                    kind="password"
                    autocomplete="current-password"
                    name="current_password"
                    required=true
                    hint=Signal::derive(|| t("ui-email-change-hint"))
                />
            </Show>
            <label class="field" style="max-width:260px">
                <span class="field-label">{tr("ui-language")}</span>
                <select class="select" style="width:100%" name="language" on:change=move |e| {
                    let code = event_target_value(&e);
                    i18n::set_locale(&code);
                    save_locale(memex_i18n::normalize(&code));
                }>
                    {move || {
                        let langs = state.status.with(|s| s.as_ref().map(|s| s.languages.clone())).unwrap_or_default();
                        let langs = if langs.is_empty() {
                            memex_i18n::LANGS.iter().map(|(c, n)| Language { code: c.to_string(), name: n.to_string() }).collect()
                        } else {
                            langs
                        };
                        let current = i18n::locale();
                        langs.into_iter().map(|l| view! { <option value=l.code.clone() selected=l.code == current>{l.name.clone()}</option> }).collect_view()
                    }}
                </select>
            </label>
            <FormError error=error />
            <div class="row"><button class="btn primary" type="submit" disabled=move || busy.get()>{tr("ui-save")}</button></div>
        </form>
        <form class="panel" on:submit=change_password>
            <h2>{tr("ui-password")}</h2>
            <p class="muted">{tr("ui-password-change-hint")}</p>
            <div class="grid2">
                <Field label="ui-current-password" value=current kind="password" autocomplete="current-password" name="current" required=true />
                <Field label="ui-new-password" value=new kind="password" autocomplete="new-password" name="new" required=true hint=Signal::derive(|| t("ui-password-hint")) />
            </div>
            <FormError error=pw_error />
            <div class="row"><button class="btn" type="submit">{tr("ui-password-change")}</button></div>
        </form>
    }
}

#[component]
fn Notifications() -> impl IntoView {
    let state = app();
    let data = RwSignal::new(None::<MyNotifications>);
    let contacts = RwSignal::new(BTreeMap::<String, String>::new());
    let prefs = RwSignal::new(HashSet::<(String, String)>::new());

    spawn_local(async move {
        match api::get::<MyNotifications>("/me/notifications").await {
            Ok(n) => {
                contacts.set(n.contacts.clone());
                prefs.set(n.prefs.iter().map(|p| (p.event.clone(), p.channel_id.clone())).collect());
                data.set(Some(n));
            }
            Err(e) => {
                state.error(&e);
                data.set(Some(MyNotifications::default()));
            }
        }
    });

    let save = move |e: SubmitEvent| {
        e.prevent_default();
        let list: Vec<NotifyPref> = prefs
            .get_untracked()
            .into_iter()
            .map(|(event, channel_id)| NotifyPref { event, channel_id })
            .collect();
        let cleaned: BTreeMap<String, String> =
            contacts.get_untracked().into_iter().map(|(k, v)| (k, v.trim().to_string())).collect();
        let body = json!({ "contacts": cleaned, "prefs": list });
        spawn_local(async move {
            match api::exec("PUT", "/me/notifications", Some(&body)).await {
                Ok(()) => state.success(tu("ui-saved")),
                Err(e) => state.error(&e),
            }
        });
    };

    view! {
        {move || match data.get() {
            None => view! { <div class="panel"><Skeleton lines=4 /></div> }.into_any(),
            Some(n) if n.channels.is_empty() => view! {
                <div class="panel">
                    <Empty icon_name="bell" title=Signal::derive(|| t("ui-notif-no-channel")) hint=Signal::derive(|| t("ui-notif-no-channel-hint")) />
                </div>
            }
                .into_any(),
            Some(n) => {
                let mut kinds: Vec<String> = n.channels.iter().map(|c| c.address_kind.clone()).filter(|k| k != "none" && !k.is_empty()).collect();
                kinds.sort();
                kinds.dedup();
                let channels = n.channels.clone();
                let events = n.events.clone();
                view! {
                    <form class="panel" on:submit=save>
                        <h2>{tr("ui-notif-contacts")}</h2>
                        <p class="muted">{tr("ui-notif-contacts-hint")}</p>
                        <div class="grid2">
                            {kinds.into_iter().map(|kind| {
                                let k = StoredValue::new(kind.clone());
                                let input_type = match kind.as_str() { "email" => "email", "phone" => "tel", _ => "text" };
                                view! {
                                    <label class="field">
                                        <span class="field-label">{move || t(&format!("notify-address-{}", k.get_value()))}</span>
                                        <input type=input_type name=format!("contact-{kind}")
                                            prop:value=move || contacts.with(|c| c.get(&k.get_value()).cloned().unwrap_or_default())
                                            on:input=move |e| contacts.update(|c| { c.insert(k.get_value(), event_target_value(&e)); }) />
                                    </label>
                                }
                            }).collect_view()}
                        </div>
                        <h2 style="margin-top:6px">{tr("ui-notif-matrix")}</h2>
                        <p class="muted">{tr("ui-notif-defaults")}</p>
                        <div class="table-wrap">
                            <table class="table">
                                <thead>
                                    <tr>
                                        <th>{tr("ui-notif-event")}</th>
                                        {channels.iter().map(|c| view! { <th class="center">{c.name.clone()}</th> }).collect_view()}
                                    </tr>
                                </thead>
                                <tbody>
                                    {events.into_iter().map(|ev| {
                                        let label_key = ev.label_key.clone();
                                        let chans = channels.clone();
                                        view! {
                                            <tr>
                                                <td>{move || t(&label_key)}</td>
                                                {chans.into_iter().map(|c| {
                                                    let key = StoredValue::new((ev.event.clone(), c.id.clone()));
                                                    let label = format!("{} — {}", ev.event, c.name);
                                                    view! {
                                                        <td class="center">
                                                            <input type="checkbox" aria-label=label
                                                                prop:checked=move || prefs.with(|p| p.contains(&key.get_value()))
                                                                on:change=move |e| {
                                                                    let on = event_target_checked(&e);
                                                                    prefs.update(|p| {
                                                                        if on { p.insert(key.get_value()); } else { p.remove(&key.get_value()); }
                                                                    });
                                                                } />
                                                        </td>
                                                    }
                                                }).collect_view()}
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                        <div class="row"><button class="btn primary" type="submit">{tr("ui-save")}</button></div>
                    </form>
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn Connected() -> impl IntoView {
    let state = app();
    let list = RwSignal::new(None::<Vec<Authorization>>);
    let load = move || {
        spawn_local(async move {
            match api::get::<Authorizations>("/me/authorizations").await {
                Ok(res) => list.set(Some(res.authorizations)),
                Err(e) => {
                    state.error(&e);
                    list.set(Some(Vec::new()));
                }
            }
        });
    };
    load();
    let revoke = move |id: String, name: String| {
        if !util::confirm(&i18n::tua("ui-ai-revoke-confirm", &[("name", &name)])) {
            return;
        }
        spawn_local(async move {
            match api::delete(&format!("/me/authorizations/{}", util::encode_query(&id))).await {
                Ok(()) => {
                    state.success(tu("ui-ai-revoked"));
                    state.auth_rev.update(|r| *r += 1);
                }
                Err(e) => state.error(&e),
            }
            load();
        });
    };
    let brain_name = move |id: &str| {
        state
            .brains
            .with(|b| b.iter().find(|x| x.id == id).map(|x| x.name.clone()))
            .unwrap_or_else(|| id.to_string())
    };
    let mcp_url = move || format!("{}/mcp", state.public_url.get().trim_end_matches('/'));

    view! {
        <div class="panel">
            <h2>{tr("ui-connected-ais")}</h2>
            <p class="muted">{tr("ui-ais-explain")}</p>
            {move || match list.get() {
                None => view! { <Skeleton lines=3 /> }.into_any(),
                Some(l) if l.is_empty() => view! { <p class="info-empty" data-empty="ais">{tr("ui-ais-none")}</p> }.into_any(),
                Some(l) => view! {
                    <div>
                        {l.into_iter().map(|a| {
                            let active = ai_is_active(&a, util::now());
                            let (id, name) = (a.id.clone(), a.client_name.clone());
                            let last = a.last_used;
                            let created = a.created_at;
                            let write = a.scope.contains("write");
                            view! {
                                <div class="grant-row" data-client=a.client_name.clone() style="align-items:flex-start;padding:10px 0">
                                    <span class="avatar ai" aria-hidden="true">{icon("sparkle")}</span>
                                    <div class="names">
                                        <span class="row" style="gap:6px">
                                            <strong class="ai-name">{a.client_name.clone()}</strong>
                                            {active.then(|| view! { <span class="pill accent"><span class="dot accent"></span>{tr("ui-ai-active")}</span> })}
                                            {(!write).then(|| view! { <span class="pill neutral">{tr("ui-level-read")}</span> })}
                                        </span>
                                        <small>
                                            {move || ta("ui-ai-connected-on", &[("when", &relative_time(state.now.get().max(created), created))])} " · "
                                            {move || match last.filter(|at| *at > 0) {
                                                Some(at) => ta("ui-ai-last-used", &[("when", &relative_time(state.now.get().max(at), at))]),
                                                None => t("ui-ai-never"),
                                            }}
                                        </small>
                                        <div class="chips" style="margin-top:6px">
                                            {a.restrictions.iter().map(|r| {
                                                let folder = if r.path.is_empty() { t("ui-whole-brain") } else { r.path.clone() };
                                                let level = r.level;
                                                view! {
                                                    <span class="pill neutral">
                                                        {icon("folder")}
                                                        {format!("{} / {}", brain_name(&r.brain_id), folder)}
                                                        " · " {move || t(level.label_key())}
                                                    </span>
                                                }
                                            }).collect_view()}
                                        </div>
                                    </div>
                                    <button class="btn danger small" type="button" on:click=move |_| revoke(id.clone(), name.clone())>{tr("ui-revoke")}</button>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }
                    .into_any(),
            }}
        </div>
        <div class="panel">
            <h2>{tr("ui-ais-how")}</h2>
            <p class="muted">{tr("ui-ais-how-text")}</p>
            {move || view! { <CopyField value=mcp_url() /> }}
        </div>
    }
}

#[component]
fn Appearance() -> impl IntoView {
    let state = app();
    let card = move |theme: Theme, label: &'static str, colors: [&'static str; 3]| {
        view! {
            <button class="theme-card" class:on=move || state.theme.get() == theme type="button"
                aria-pressed=move || if state.theme.get() == theme { "true" } else { "false" }
                data-theme-choice=theme.as_str()
                on:click=move |_| state.set_theme(theme)>
                <span class="theme-swatch" style=format!("background:{}", colors[0])>
                    <i style=format!("background:{}", colors[1])></i>
                    <i style=format!("background:{}", colors[1])></i>
                    <i style=format!("background:{}", colors[1])></i>
                </span>
                <span class="row">
                    <span class="dot" style=format!("background:{}", colors[2])></span>
                    {tr(label)}
                </span>
            </button>
        }
    };
    view! {
        <div class="panel">
            <h2>{tr("ui-theme")}</h2>
            <div class="theme-choice">
                {card(Theme::Dark, "ui-theme-dark", ["#0f0f10", "#1a1a1b", "#6cb6ff"])}
                {card(Theme::Light, "ui-theme-light", ["#efefec", "#ffffff", "#6cb6ff"])}
            </div>
            <p class="muted">{tr("ui-theme-hint")}</p>
        </div>
    }
}
