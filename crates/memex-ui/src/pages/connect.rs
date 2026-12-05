//! Desktop and mobile app onboarding: link this device to a Memex server,
//! or start in Local mode, without one. Also where a space is added next
//! to the ones the app already has, and where the account of a space
//! signs in again.

use crate::api;
use crate::components::icons::icon;
use crate::components::spaces::SpaceList;
use crate::components::sync::{brain_status_label, choose_folder, FolderChoice};
use crate::components::ui::{Field, FormError};
use crate::i18n::{self, t, ta, tr};
use crate::logic::desktop::{
    brain_synced, initial_mode, parse_invitation, parse_server, server_address, server_step_ready,
    signup_url, DesktopState, ServerMode,
};
use crate::logic::paths::host_of;
use crate::pages::auth::AuthLayout;
use crate::state::{self, app};
use crate::util;
use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Welcome,
    Server,
    SignIn,
    Folder,
    Sync,
}

impl Step {
    fn number(self) -> usize {
        match self {
            Step::Welcome => 1,
            Step::Server => 2,
            Step::SignIn => 3,
            Step::Folder => 4,
            Step::Sync => 5,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Password,
    Invitation,
    SetupKey,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Method::Password => "password",
            Method::Invitation => "invitation",
            Method::SetupKey => "setup_key",
        }
    }
}

/// Errors about the server itself send the user back to the address step.
fn is_server_error(code: &str) -> bool {
    code == "error-network" || code.contains("server") || code.contains("unreachable")
}

#[component]
pub fn Connect() -> impl IntoView {
    let state = app();
    let search = util::location_search();
    let linked_server = util::query_param(&search, "server").unwrap_or_default();
    let linked_invitation = util::query_param(&search, "invitation").unwrap_or_default();

    // The app already has spaces: this screen then adds one next to them,
    // or lets the account of the current space sign in again.
    let wants_add = util::query_param(&search, "add").is_some();
    let signed_out = move || {
        state
            .desktop
            .with(|d| d.as_ref().and_then(|d| d.current_space().cloned()))
            .filter(|s| s.is_signed_out())
    };
    let again = Memo::new(move |_| if wants_add { None } else { signed_out() });
    let adding = move || {
        again.get().is_none() && state.desktop.with(|d| d.as_ref().is_some_and(|d| !d.spaces.is_empty()))
    };
    let has_local = move || state.desktop.with(|d| d.as_ref().is_some_and(|d| d.has_local_space()));
    let local_name = RwSignal::new(String::new());
    let server = RwSignal::new(linked_server.clone());
    // Which server: the official instance or a self-hosted one. Chosen by
    // the user, unless a link already named a server.
    let hosted_url =
        move || state.desktop.with(|d| d.as_ref().map(|d| d.hosted_url.clone()).unwrap_or_default());
    let mode = RwSignal::new((!linked_server.is_empty()).then_some(ServerMode::SelfHosted));
    Effect::new(move |_| {
        // Once the app has said whether it offers an official instance.
        if let Some(hosted) = state.desktop.with(|d| d.as_ref().map(|d| d.hosted_url.clone())) {
            if mode.get_untracked().is_none() {
                mode.set(initial_mode(&server.get_untracked(), &hosted));
            }
        }
    });
    let method =
        RwSignal::new(if linked_invitation.is_empty() { Method::Password } else { Method::Invitation });
    let invitation = RwSignal::new(linked_invitation.clone());
    let setup_key = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let email = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let server_error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let folder_edit = RwSignal::new(false);
    let folder = RwSignal::new(String::new());
    // A link that carries the server (and maybe the invitation) skips what it already answers.
    let first = if !linked_server.is_empty() && !linked_invitation.is_empty() {
        Step::SignIn
    } else if !linked_server.is_empty() {
        Step::Server
    } else {
        Step::Welcome
    };
    let step = RwSignal::new(first);
    let started = StoredValue::new(false);
    let reload_after = StoredValue::new(false);

    // What the app already has is learned after this screen opened. With
    // spaces there is no welcome to go through again: a space to choose,
    // or the account of the current one to sign in.
    Effect::new(move |_| {
        if started.get_value() {
            return;
        }
        if let Some(space) = again.get() {
            mode.set(space.mode);
            server.set(space.server_url.clone().unwrap_or_default());
            method.set(Method::Password);
            if email.get_untracked().is_empty() {
                email.set(space.user.map(|u| u.email).unwrap_or_default());
            }
            step.set(Step::SignIn);
        } else if adding() && step.get_untracked() == Step::Welcome {
            step.set(Step::Server);
        }
    });

    // Not the app: nothing to do here.
    Effect::new(move |_| {
        if state.status.with(|s| s.as_ref().map(|s| !s.desktop).unwrap_or(false)) {
            state::nav_replace("/");
        }
    });

    let parsed = Memo::new(move |_| parse_server(&server.get()));
    // Pasting an invitation link in the address field fills both.
    Effect::new(move |_| {
        if let Some(token) = parsed.get().invitation {
            invitation.set(token);
            method.set(Method::Invitation);
        }
    });

    let submit_server = move |e: SubmitEvent| {
        e.prevent_default();
        let chosen = mode.get_untracked();
        if chosen.is_none() {
            return;
        }
        if !server_step_ready(chosen, &server.get_untracked()) {
            server_error.set(Some(i18n::tu("ui-connect-server-invalid")));
            return;
        }
        if chosen == Some(ServerMode::SelfHosted) {
            server.set(parsed.get_untracked().url);
        }
        server_error.set(None);
        error.set(None);
        if chosen != Some(ServerMode::Local) {
            step.set(Step::SignIn);
            return;
        }
        // Local mode: nothing to sign in to.
        if busy.get_untracked() {
            return;
        }
        let body = json!({
            "mode": ServerMode::Local.as_str(),
            "name": local_name.get_untracked().trim(),
            "locale": i18n::locale(),
        });
        busy.set(true);
        let was_adding = adding();
        started.set_value(true);
        spawn_local(async move {
            match api::send::<_, DesktopState>("POST", "/desktop/connect", &body).await {
                Ok(desktop) => {
                    // Next to other spaces: the window starts again from
                    // the new one, and the notes folder is already chosen.
                    if was_adding {
                        crate::api::set_space("");
                        util::assign("/");
                        return;
                    }
                    folder.set(desktop.notes());
                    state.set_desktop(desktop);
                    if state.load_me().await {
                        crate::realtime::connect();
                        state.load_brains().await;
                    }
                    if state.has_visible_folder_untracked() {
                        step.set(Step::Folder);
                    } else {
                        state::nav_replace("/");
                    }
                }
                Err(e) => {
                    started.try_set_value(false);
                    server_error.set(Some(e.text()));
                }
            }
            busy.set(false);
        });
    };
    let choose_mode = move |chosen: ServerMode| {
        mode.set(Some(chosen));
        server_error.set(None);
        if !chosen.offers_setup_key() && method.get_untracked() == Method::SetupKey {
            method.set(Method::Password);
        }
    };

    let connect = move |e: SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let p = parse_server(&server.get_untracked());
        let m = method.get_untracked();
        // The invitation field also accepts a whole link.
        let token = parse_invitation(&invitation.get_untracked())
            .map(|(_, t)| t)
            .unwrap_or_else(|| invitation.get_untracked().trim().to_string());
        let chosen = mode.get_untracked().unwrap_or(ServerMode::SelfHosted);
        let hosted = hosted_url();
        let mut body = json!({
            "mode": chosen.as_str(),
            "method": m.as_str(),
            "email": email.get_untracked().trim(),
            "password": password.get_untracked(),
        });
        // The official instance is named by the app, never by the page.
        if chosen == ServerMode::SelfHosted {
            body["server_url"] = json!(p.url);
        }
        let same_space = again.get_untracked().map(|s| s.id);
        if let Some(space) = &same_space {
            body["space"] = json!(space);
            body["server_url"] = json!(p.url);
        }
        let fresh = !adding() && same_space.is_none();
        match m {
            Method::Password => {}
            Method::Invitation => {
                body["name"] = json!(name.get_untracked().trim());
                body["invitation"] = json!(token);
            }
            Method::SetupKey => {
                body["name"] = json!(name.get_untracked().trim());
                body["setup_key"] = json!(setup_key.get_untracked().trim());
            }
        }
        busy.set(true);
        error.set(None);
        started.set_value(true);
        spawn_local(async move {
            match api::send::<_, DesktopState>("POST", "/desktop/connect", &body).await {
                Ok(desktop) => {
                    // Signed in again: the space is as it was left.
                    if same_space.is_some() {
                        crate::api::set_space("");
                        util::assign("/");
                        return;
                    }
                    folder.set(desktop.notes());
                    state.set_desktop(desktop);
                    password.set(String::new());
                    reload_after.set_value(!fresh);
                    if fresh && state.load_me().await {
                        crate::realtime::connect();
                        state.load_brains().await;
                    }
                    // Phones have no folder to choose, and a space added
                    // next to others goes where the notes already are:
                    // straight to the first sync.
                    if fresh && state.has_visible_folder_untracked() {
                        step.set(Step::Folder);
                    } else {
                        step.set(Step::Sync);
                        let _ = api::exec::<()>("POST", "/desktop/sync", None).await;
                        state.load_desktop().await;
                    }
                }
                Err(e) => {
                    started.try_set_value(false);
                    if is_server_error(&e.code) && chosen == ServerMode::Hosted {
                        // No address to correct: say that it is the
                        // instance that does not answer.
                        error.set(Some(i18n::tua(
                            "ui-connect-hosted-unreachable",
                            &[("host", host_of(&hosted))],
                        )));
                    } else if is_server_error(&e.code) && same_space.is_none() {
                        server_error.set(Some(e.text()));
                        step.set(Step::Server);
                    } else {
                        error.set(Some(e.text()));
                    }
                }
            }
            busy.set(false);
        });
    };

    let save_folder = move |e: SubmitEvent| {
        e.prevent_default();
        let wanted = folder.get_untracked().trim().to_string();
        if wanted.is_empty() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match api::send::<_, DesktopState>(
                "POST",
                "/desktop/settings",
                &json!({ "local_folder": wanted }),
            )
            .await
            {
                Ok(desktop) => {
                    folder.set(desktop.notes());
                    state.set_desktop(desktop);
                    folder_edit.set(false);
                    error.set(None);
                }
                Err(e) => error.set(Some(e.text())),
            }
            busy.set(false);
        });
    };

    // "Change…": the shell's folder dialog when there is one, else a field to type the path in.
    let change_folder = move |_| {
        spawn_local(async move {
            match choose_folder().await {
                FolderChoice::NoPicker => folder_edit.set(true),
                FolderChoice::Canceled => {}
                FolderChoice::Saved => {
                    folder.set(
                        state.desktop.with_untracked(|d| d.as_ref().map(|d| d.notes()).unwrap_or_default()),
                    );
                    error.set(None);
                }
                FolderChoice::Failed(message) => error.set(Some(message)),
            }
        });
    };

    // While the first sync runs, ask for the state regularly: events may be missed.
    Effect::new(move |_| {
        if step.get() != Step::Sync {
            return;
        }
        state.now.track();
        let done =
            state.desktop.with_untracked(|d| d.as_ref().map(|d| d.sync.first_sync_done()).unwrap_or(false));
        if !done {
            spawn_local(async move {
                state.load_desktop().await;
            });
        }
    });
    let start_sync = move |_| {
        // Local mode has nothing to sync: the app is ready.
        if state.is_local_untracked() {
            state::nav_replace("/");
            return;
        }
        step.set(Step::Sync);
        spawn_local(async move {
            let _ = api::exec::<()>("POST", "/desktop/sync", None).await;
            state.load_desktop().await;
        });
    };
    let open = move |_| {
        // A space added next to others: the window starts again from it.
        if reload_after.get_value() {
            crate::api::set_space("");
            util::assign("/");
            return;
        }
        spawn_local(async move {
            state.load_brains().await;
            state::nav_replace("/");
        });
    };

    let method_card = move |m: Method, ico: &'static str, title: &'static str, hint: &'static str| {
        view! {
            <label class="choice" class:on=move || method.get() == m data-method=m.as_str()>
                <input type="radio" name="method" prop:checked=move || method.get() == m on:change=move |_| {
                    method.set(m);
                    error.set(None);
                } />
                <span class="choice-ico">{icon(ico)}</span>
                <span class="choice-text">
                    <strong>{tr(title)}</strong>
                    <small>{tr(hint)}</small>
                </span>
            </label>
        }
    };
    let mode_card = move |m: ServerMode| {
        view! {
            <label class="choice" class:on=move || mode.get() == Some(m) data-mode=m.as_str()>
                <input type="radio" name="mode" prop:checked=move || mode.get() == Some(m) on:change=move |_| choose_mode(m) />
                <span class="choice-ico">{icon(m.icon())}</span>
                <span class="choice-text">
                    <strong>{tr(m.label_key())}</strong>
                    <small>{move || ta(m.hint_key(), &[("host", host_of(&hosted_url()))])}</small>
                </span>
            </label>
        }
    };
    let sync_done =
        move || state.desktop.with(|d| d.as_ref().map(|d| d.sync.first_sync_done()).unwrap_or(false));

    view! {
        <AuthLayout wide=true>
            <div class="connect" data-connect data-step=move || step.get().number()>
                <Show when=move || again.get().is_none()>
                    <ol class="steps" aria-label=tr("ui-connect-steps")>
                        {[Step::Welcome, Step::Server, Step::SignIn, Step::Folder, Step::Sync].into_iter().map(|s| view! {
                            <li class:done=move || { s.number() < step.get().number() } class:current=move || step.get() == s aria-current=move || (step.get() == s).then_some("step")></li>
                        }).collect_view()}
                    </ol>
                </Show>
                {move || match step.get() {
                    Step::Welcome => view! {
                        <div class="form">
                            <h1>{tr("ui-connect-welcome")}</h1>
                            <p class="muted">{tr("ui-connect-welcome-hint")}</p>
                            <div class="lang-choice" role="group" aria-label=tr("ui-language")>
                                {memex_i18n::LANGS.iter().map(|(code, label)| view! {
                                    <button type="button" class="btn" class:primary=move || i18n::locale() == *code lang=*code data-lang=*code
                                        aria-pressed=move || if i18n::locale() == *code { "true" } else { "false" }
                                        on:click=move |_| i18n::set_locale(code)>{*label}</button>
                                }).collect_view()}
                            </div>
                            <button class="btn primary block" type="button" data-action="next" on:click=move |_| step.set(Step::Server)>{tr("ui-connect-start")}</button>
                        </div>
                    }.into_any(),
                    Step::Server => view! {
                        <form class="form" on:submit=submit_server>
                            <h1>{move || if adding() { t("ui-space-add-title") } else { t("ui-connect-server-title") }}</h1>
                            <Show when=adding>
                                <div class="notice" data-notice="add-space">
                                    <p>{tr("ui-space-add-explain")}</p>
                                    <p>{tr("ui-space-add-brains")}</p>
                                </div>
                            </Show>
                            <Show when=move || !hosted_url().is_empty()>
                                <Show when=move || !adding()>
                                    <p class="muted">{tr("ui-connect-mode-hint")}</p>
                                </Show>
                                <div class="choices" role="radiogroup" aria-label=tr("ui-connect-server-title") data-choices="mode">
                                    // One Local space is all a device needs.
                                    {move || if has_local() {
                                        ServerMode::SERVERS.into_iter().map(mode_card).collect_view().into_any()
                                    } else {
                                        ServerMode::ALL.into_iter().map(mode_card).collect_view().into_any()
                                    }}
                                </div>
                            </Show>
                            <Show when=move || mode.get() == Some(ServerMode::Local)>
                                <div class="notice" data-notice="local">
                                    <p>{tr("ui-local-explain")}</p>
                                    <p>{tr("ui-local-limits")}</p>
                                    <p>{tr("ui-local-ai")}</p>
                                    <p><strong>{tr("ui-local-backup")}</strong></p>
                                    <p>{tr("ui-local-later")}</p>
                                </div>
                                <Field label="ui-connect-local-name" value=local_name name="local_name" autocomplete="name" hint=Signal::derive(|| t("ui-connect-local-name-hint")) />
                            </Show>
                            <Show when=move || mode.get() == Some(ServerMode::SelfHosted)>
                                <p class="muted">{tr("ui-connect-server-hint")}</p>
                                <Field label="ui-connect-server" value=server name="server" kind="text" autocomplete="url" required=true placeholder=Signal::derive(|| "https://brain.example.org".to_string()) />
                                <Show when=move || parsed.get().insecure>
                                    <p class="notice warn" data-notice="insecure">{tr("ui-connect-insecure")}</p>
                                </Show>
                                <Show when=move || parsed.get().invitation.is_some()>
                                    <p class="notice ok" data-notice="invitation">{tr("ui-connect-invitation-found")}</p>
                                </Show>
                            </Show>
                            <FormError error=server_error />
                            <div class="row">
                                <button class="btn" type="button" data-action="back" on:click=move |_| {
                                    if adding() {
                                        // Nothing was changed: back to the notes.
                                        state::nav_replace("/");
                                    } else {
                                        step.set(Step::Welcome);
                                    }
                                }>{tr("ui-back")}</button>
                                <button class="btn primary grow" type="submit" data-action="next" disabled=move || mode.get().is_none() || busy.get()>
                                    {move || if mode.get() == Some(ServerMode::Local) { t("ui-connect-local-start") } else { t("ui-continue") }}
                                </button>
                            </div>
                        </form>
                    }.into_any(),
                    Step::SignIn => view! {
                        <form class="form" on:submit=connect>
                            <h1>{move || match again.get() {
                                Some(space) => ta("ui-space-again-title", &[("space", &space.name)]),
                                None => t("ui-connect-signin-title"),
                            }}</h1>
                            <p class="muted mono" style="margin-top:-8px" data-field="connect-server">{move || server_address(mode.get(), &server.get(), &hosted_url())}</p>
                            {move || again.get().map(|space| view! {
                                <div class="notice" data-notice="sign-in-again" data-space=space.id.clone()>
                                    <p>{ta("ui-space-again-explain", &[("account", &space.account())])}</p>
                                    <p>{tr("ui-space-again-other")}</p>
                                </div>
                            })}
                            <Show when=move || again.get().is_none()>
                                <div class="choices" role="radiogroup" aria-label=tr("ui-connect-signin-title")>
                                    {method_card(Method::Password, "user", "ui-connect-have-account", "ui-connect-have-account-hint")}
                                    {method_card(Method::Invitation, "mail", "ui-connect-have-invitation", "ui-connect-have-invitation-hint")}
                                    <Show when=move || mode.get().is_none_or(ServerMode::offers_setup_key)>
                                        {method_card(Method::SetupKey, "shield", "ui-connect-new-server", "ui-connect-new-server-hint")}
                                    </Show>
                                </div>
                            </Show>
                            <Show when=move || mode.get() == Some(ServerMode::Hosted) && method.get() == Method::Password && !signup_url(&hosted_url()).is_empty()>
                                <p class="muted" data-note="hosted-signup">
                                    {tr("ui-connect-hosted-signup-hint")} " "
                                    <a href=move || signup_url(&hosted_url()) target="_blank" rel="noopener external" data-action="hosted-signup">
                                        {move || ta("ui-connect-hosted-signup", &[("host", host_of(&hosted_url()))])}
                                    </a>
                                </p>
                            </Show>
                            <Show when=move || method.get() == Method::Invitation>
                                <Field label="ui-connect-invitation" value=invitation name="invitation" required=true />
                            </Show>
                            <Show when=move || method.get() == Method::SetupKey>
                                <Field label="ui-connect-setup-key" value=setup_key name="setup_key" required=true hint=Signal::derive(|| t("ui-connect-setup-key-hint")) />
                            </Show>
                            <Show when=move || method.get() != Method::Password>
                                <Field label="ui-name" value=name name="name" autocomplete="name" required=true />
                            </Show>
                            <Field label="ui-email" value=email kind="email" name="email" autocomplete="username" required=true />
                            {move || {
                                let new_account = method.get() != Method::Password;
                                view! {
                                    <Field label="ui-password" value=password kind="password" name="password"
                                        autocomplete=if new_account { "new-password" } else { "current-password" } required=true />
                                }
                            }}
                            <FormError error=error />
                            <div class="row">
                                <Show when=move || again.get().is_none()>
                                    <button class="btn" type="button" data-action="back" on:click=move |_| step.set(Step::Server)>{tr("ui-back")}</button>
                                </Show>
                                <button class="btn primary grow" type="submit" data-action="connect" disabled=move || busy.get()>
                                    {move || if busy.get() { t("ui-connect-connecting") } else { t("ui-connect-submit") }}
                                </button>
                            </div>
                            <Show when=move || again.get().is_some()>
                                <SpaceList />
                            </Show>
                        </form>
                    }.into_any(),
                    Step::Folder => view! {
                        <div class="form">
                            <h1>{tr("ui-connect-folder-title")}</h1>
                            <p class="muted">{move || if state.is_local() { t("ui-connect-folder-hint-local") } else { t("ui-connect-folder-hint") }}</p>
                            <Show
                                when=move || folder_edit.get()
                                fallback=move || view! {
                                    <div class="folder-box" data-folder>
                                        {icon("folder")}
                                        <span class="mono grow">{move || folder.get()}</span>
                                        <button class="btn small" type="button" data-action="change-folder" on:click=change_folder>{tr("ui-change")}</button>
                                    </div>
                                }
                            >
                                <form class="row" on:submit=save_folder>
                                    <input class="grow mono" type="text" name="local_folder" aria-label=tr("ui-device-folder") bind:value=folder />
                                    <button class="btn" type="submit" disabled=move || busy.get()>{tr("ui-save")}</button>
                                </form>
                            </Show>
                            <FormError error=error />
                            <button class="btn primary block" type="button" data-action="next" on:click=start_sync>{tr("ui-continue")}</button>
                        </div>
                    }.into_any(),
                    Step::Sync => view! {
                        <div class="form">
                            <h1>{move || if sync_done() { t("ui-connect-sync-done") } else { t("ui-connect-sync-title") }}</h1>
                            <p class="muted">{tr("ui-connect-sync-hint")}</p>
                            <div class="sync-list" data-list="first-sync">
                                {move || {
                                    let brains = state.desktop.with(|d| d.as_ref().map(|d| d.sync.brains.clone()).unwrap_or_default());
                                    if brains.is_empty() {
                                        return view! { <p class="info-empty">{tr("ui-connect-sync-none")}</p> }.into_any();
                                    }
                                    brains.into_iter().map(|b| {
                                        let done = brain_synced(&b);
                                        view! {
                                            <div class="sync-row" data-brain=b.slug.clone() data-done=if done { "true" } else { "false" }>
                                                <span class="dot" class:ok=done class:accent=!done></span>
                                                <span class="grow">{b.name.clone()}</span>
                                                <span class="muted">{brain_status_label(&b)}</span>
                                            </div>
                                        }
                                    }).collect_view().into_any()
                                }}
                            </div>
                            <progress max="1" value=move || state.desktop.with(|d| d.as_ref().map(|d| d.sync.first_sync_progress()).unwrap_or(0.0)).to_string()></progress>
                            <button class="btn primary block" type="button" data-action="open" on:click=open>
                                {move || if sync_done() { t("ui-connect-open") } else { t("ui-connect-open-early") }}
                            </button>
                        </div>
                    }.into_any(),
                }}
            </div>
        </AuthLayout>
        <crate::components::dialogs::ModalHost />
    }
}
