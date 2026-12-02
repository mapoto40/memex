//! Sign-in, first-time setup, invitation and password-reset screens.

use crate::api;
use crate::components::icons::Logo;
use crate::components::ui::{Field, FormError};
use crate::i18n::{self, t, ta, tr};
use crate::logic::paths::host_of;
use crate::logic::types::*;
use crate::state::{self, app};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

/// Centered card with the logo above and the instance host below.
#[component]
pub fn AuthLayout(children: Children, #[prop(default = false)] wide: bool) -> impl IntoView {
    let state = app();
    let host = move || {
        let url = state.public_url.get();
        if url.is_empty() {
            host_of(&util::origin()).to_string()
        } else {
            host_of(&url).to_string()
        }
    };
    let secure =
        move || state.public_url.get().starts_with("https://") || util::origin().starts_with("https://");
    view! {
        <main class="auth">
            <div class="auth-brand">
                <Logo size=28 />
                <span class="wordmark">"memex"</span>
            </div>
            <div class="auth-card card" class:wide=wide>{children()}</div>
            <footer class="auth-foot">
                <span class="mono">{host}</span>
                <Show when=secure>
                    <span>" · "{tr("ui-secure-connection")}</span>
                </Show>
                <span>" · "</span>
                <LanguageLinks />
            </footer>
        </main>
    }
}

/// "English · Français" switch for signed-out screens.
#[component]
pub fn LanguageLinks() -> impl IntoView {
    view! {
        <span class="lang-links">
            {memex_i18n::LANGS
                .iter()
                .map(|(code, name)| {
                    view! {
                        <button
                            type="button"
                            class="link-btn"
                            class:active=move || i18n::locale() == *code
                            lang=*code
                            on:click=move |_| i18n::set_locale(code)
                        >
                            {*name}
                        </button>
                    }
                })
                .collect_view()}
        </span>
    }
}

/// Where to go after signing in: the `next` parameter when it is a local path.
fn next_url() -> String {
    util::query_param(&util::location_search(), "next")
        .filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\"))
        .unwrap_or_else(|| "/".into())
}

#[component]
pub fn Login() -> impl IntoView {
    let state = app();
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let forgot = RwSignal::new(false);
    let reset_sent = RwSignal::new(false);

    // Already signed in (or just signed in): leave the login screen.
    Effect::new(move |_| {
        if matches!(state.session.get(), state::Session::SignedIn(_)) {
            state::nav_replace(&next_url());
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({ "email": email.get_untracked().trim(), "password": password.get_untracked() });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/auth/login", &body).await {
                Ok(res) => state.signed_in(res.user),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    let send_reset = move |e: SubmitEvent| {
        e.prevent_default();
        busy.set(true);
        let body = json!({ "email": email.get_untracked().trim() });
        spawn_local(async move {
            match api::exec("POST", "/password-reset", Some(&body)).await {
                Ok(()) => reset_sent.set(true),
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            <Show
                when=move || !forgot.get()
                fallback=move || {
                    view! {
                        <form class="form" on:submit=send_reset>
                            <h1>{tr("ui-forgot-title")}</h1>
                            <p class="muted">{tr("ui-forgot-hint")}</p>
                            <Show
                                when=move || !reset_sent.get()
                                fallback=|| view! { <p class="notice" role="status">{tr("ui-forgot-sent")}</p> }
                            >
                                <Field label="ui-email" value=email kind="email" autocomplete="email" name="email" required=true />
                                <FormError error=error />
                                <button class="btn primary block" type="submit" disabled=move || busy.get()>
                                    {tr("ui-forgot-send")}
                                </button>
                            </Show>
                            <button class="link-btn" type="button" on:click=move |_| {
                                forgot.set(false);
                                reset_sent.set(false);
                                error.set(None);
                            }>{tr("ui-back-to-login")}</button>
                        </form>
                    }
                }
            >
                <form class="form" on:submit=submit>
                    <h1>{move || ta("ui-login-title", &[("instance", &state.instance_name())])}</h1>
                    <Field label="ui-email" value=email kind="email" autocomplete="username" name="email" required=true />
                    <Field label="ui-password" value=password kind="password" autocomplete="current-password" name="password" required=true />
                    <FormError error=error />
                    <button class="btn primary block" type="submit" disabled=move || busy.get()>
                        {tr("ui-login-submit")}
                    </button>
                    <button class="link-btn" type="button" on:click=move |_| {
                        forgot.set(true);
                        error.set(None);
                    }>{tr("ui-forgot-link")}</button>
                </form>
            </Show>
        </AuthLayout>
    }
}

/// Fields shared by setup and invitation: name, e-mail, password.
#[component]
fn AccountFields(
    name: RwSignal<String>,
    email: RwSignal<String>,
    password: RwSignal<String>,
) -> impl IntoView {
    view! {
        <Field label="ui-name" value=name autocomplete="name" name="name" required=true />
        <Field label="ui-email" value=email kind="email" autocomplete="username" name="email" required=true />
        <Field
            label="ui-password"
            value=password
            kind="password"
            autocomplete="new-password"
            name="password"
            required=true
            hint=Signal::derive(|| t("ui-password-hint"))
        />
    }
}

#[component]
pub fn Setup() -> impl IntoView {
    let state = app();
    let key = util::query_param(&util::location_search(), "key").unwrap_or_default();
    let has_key = !key.is_empty();
    let name = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);

    // Setup already done: nothing to do here.
    Effect::new(move |_| {
        let done = state.status.with(|s| s.as_ref().map(|s| !s.setup_required).unwrap_or(false));
        if done {
            state::nav_replace("/");
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "key": key,
            "name": name.get_untracked().trim(),
            "email": email.get_untracked().trim(),
            "password": password.get_untracked(),
            "locale": i18n::locale_untracked(),
        });
        spawn_local(async move {
            match api::send::<_, UserEnvelope>("POST", "/auth/bootstrap", &body).await {
                Ok(res) => {
                    state.status.update(|s| {
                        if let Some(s) = s {
                            s.setup_required = false;
                        }
                    });
                    state.signed_in(res.user);
                    state::nav_replace("/");
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            <Show
                when=move || has_key
                fallback=|| {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-setup-title")}</h1>
                            <p class="muted">{tr("ui-setup-no-key")}</p>
                            <p class="notice mono">"memex serve → first-time setup: open …/setup?key=…"</p>
                        </div>
                    }
                }
            >
                <form class="form" on:submit=submit.clone()>
                    <h1>{tr("ui-setup-title")}</h1>
                    <p class="muted">{tr("ui-setup-hint")}</p>
                    <AccountFields name=name email=email password=password />
                    <FormError error=error />
                    <button class="btn primary block" type="submit" disabled=move || busy.get()>
                        {tr("ui-setup-submit")}
                    </button>
                </form>
            </Show>
        </AuthLayout>
    }
}

#[component]
pub fn Invite(token: String) -> impl IntoView {
    let state = app();
    let info = RwSignal::new(None::<Result<InviteInfo, String>>);
    let name = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let token = StoredValue::new(token);

    spawn_local(async move {
        let path = format!("/invite/{}", util::encode_query(&token.get_value()));
        match api::get::<InviteInfo>(&path).await {
            Ok(i) => {
                if let Some(e) = &i.email {
                    email.set(e.clone());
                }
                info.set(Some(Ok(i)));
            }
            Err(e) => info.set(Some(Err(e.text()))),
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({
            "name": name.get_untracked().trim(),
            "email": email.get_untracked().trim(),
            "password": password.get_untracked(),
            "locale": i18n::locale_untracked(),
        });
        spawn_local(async move {
            let path = format!("/invite/{}", util::encode_query(&token.get_value()));
            match api::send::<_, UserEnvelope>("POST", &path, &body).await {
                Ok(res) => {
                    state.signed_in(res.user);
                    state::nav_replace("/");
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            {move || match info.get() {
                None => view! { <crate::components::ui::Skeleton lines=4 /> }.into_any(),
                Some(Err(message)) => {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-invite-invalid-title")}</h1>
                            <p class="form-error" role="alert">{message}</p>
                            <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                        </div>
                    }
                        .into_any()
                }
                Some(Ok(i)) => {
                    let instance = i.instance_name.clone();
                    let inviter = i.inviter.clone().unwrap_or_default();
                    let role = i.role.clone();
                    view! {
                        <form class="form" on:submit=submit>
                            <h1>{move || ta("ui-invite-title", &[("instance", &instance)])}</h1>
                            <p class="muted">
                                {move || {
                                    if inviter.is_empty() {
                                        t("ui-invite-hint-anon")
                                    } else {
                                        ta("ui-invite-hint", &[("inviter", &inviter)])
                                    }
                                }} " "
                                {move || ta("ui-invite-role", &[("role", &t(&format!("ui-role-{role}")))])}
                            </p>
                            <AccountFields name=name email=email password=password />
                            <FormError error=error />
                            <button class="btn primary block" type="submit" disabled=move || busy.get()>
                                {tr("ui-invite-submit")}
                            </button>
                        </form>
                    }
                        .into_any()
                }
            }}
        </AuthLayout>
    }
}

#[component]
pub fn Reset(token: String) -> impl IntoView {
    let state = app();
    let info = RwSignal::new(None::<Result<ResetInfo, String>>);
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let token = StoredValue::new(token);

    spawn_local(async move {
        let path = format!("/password-reset/{}", util::encode_query(&token.get_value()));
        match api::get::<ResetInfo>(&path).await {
            Ok(i) => info.set(Some(Ok(i))),
            Err(e) => info.set(Some(Err(e.text()))),
        }
    });

    let submit = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        let body = json!({ "password": password.get_untracked() });
        spawn_local(async move {
            let path = format!("/password-reset/{}", util::encode_query(&token.get_value()));
            match api::send::<_, UserEnvelope>("POST", &path, &body).await {
                Ok(res) => {
                    state.signed_in(res.user);
                    state::nav_replace("/");
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    view! {
        <AuthLayout>
            {move || match info.get() {
                None => view! { <crate::components::ui::Skeleton lines=3 /> }.into_any(),
                Some(Err(message)) => {
                    view! {
                        <div class="form">
                            <h1>{tr("ui-reset-title")}</h1>
                            <p class="form-error" role="alert">{message}</p>
                            <a class="btn block" href="/login">{tr("ui-back-to-login")}</a>
                        </div>
                    }
                        .into_any()
                }
                Some(Ok(i)) => {
                    let who = i.email.clone();
                    view! {
                        <form class="form" on:submit=submit>
                            <h1>{tr("ui-reset-title")}</h1>
                            <p class="muted">{move || ta("ui-reset-hint", &[("email", &who)])}</p>
                            <Field
                                label="ui-new-password"
                                value=password
                                kind="password"
                                autocomplete="new-password"
                                name="password"
                                required=true
                                hint=Signal::derive(|| t("ui-password-hint"))
                            />
                            <FormError error=error />
                            <button class="btn primary block" type="submit" disabled=move || busy.get()>
                                {tr("ui-reset-submit")}
                            </button>
                        </form>
                    }
                        .into_any()
                }
            }}
        </AuthLayout>
    }
}
