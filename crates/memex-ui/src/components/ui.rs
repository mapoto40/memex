//! Small building blocks shared by every screen.

use crate::components::icons::icon;
use crate::i18n::{t, tr};
use crate::logic::types::Level;
use crate::state::{app, ToastKind};
use crate::util;
use leptos::ev;
use leptos::prelude::*;

/// A modal dialog. Esc and a click on the backdrop close it.
#[component]
pub fn Dialog(
    #[prop(into)] title: Signal<String>,
    #[prop(into)] on_close: Callback<()>,
    #[prop(default = false)] wide: bool,
    children: Children,
) -> impl IntoView {
    let handle = window_event_listener(ev::keydown, move |e| {
        if e.key() == "Escape" {
            e.stop_propagation();
            on_close.run(());
        }
    });
    on_cleanup(move || handle.remove());
    // Focus the first field once the dialog is in the page.
    util::set_timeout(
        || {
            // Someone already typing in the dialog keeps the focus.
            let inside = util::document()
                .and_then(|d| d.active_element())
                .and_then(|el| el.closest(".dialog").ok().flatten())
                .is_some();
            if inside {
                return;
            }
            util::focus_selector(".dialog [data-autofocus], .dialog input:not([type=hidden]), .dialog select, .dialog button.primary")
        },
        30,
    );
    view! {
        <div class="overlay" on:mousedown=move |e| {
            if e.target() == e.current_target() {
                on_close.run(());
            }
        }>
            <div class="dialog card" class:wide=wide role="dialog" aria-modal="true" aria-label=move || title.get()>
                <header class="dialog-head">
                    <h2>{move || title.get()}</h2>
                    <button class="icon-btn" type="button" aria-label=tr("ui-close") title=tr("ui-close") on:click=move |_| on_close.run(())>
                        {icon("x")}
                    </button>
                </header>
                <div class="dialog-body">{children()}</div>
            </div>
        </div>
    }
}

/// The stack of toasts, bottom right.
#[component]
pub fn Toasts() -> impl IntoView {
    let state = app();
    view! {
        <div class="toasts" role="status" aria-live="polite">
            <For each=move || state.toasts.get() key=|toast| toast.id let:toast>
                {
                    let id = toast.id;
                    let class = match toast.kind {
                        ToastKind::Info => "toast",
                        ToastKind::Success => "toast success",
                        ToastKind::Error => "toast error",
                    };
                    let link = toast.link.clone();
                    let copy = toast.copy.clone();
                    view! {
                        <div class=class>
                            <span class="toast-text">{toast.text.clone()}</span>
                            {link.map(|(label, href)| view! { <a class="toast-link" href=href>{label}</a> })}
                            {copy.map(|text| {
                                view! {
                                    <button class="btn small" type="button" on:click=move |_| {
                                        util::copy_text(&text);
                                        app().success(crate::i18n::tu("ui-copied"));
                                    }>{tr("ui-copy")}</button>
                                }
                            })}
                            <button class="icon-btn small" type="button" aria-label=tr("ui-close") on:click=move |_| {
                                state.toasts.update(|t| t.retain(|x| x.id != id));
                            }>{icon("x")}</button>
                        </div>
                    }
                }
            </For>
        </div>
    }
}

/// A labeled text input bound to a signal.
#[component]
pub fn Field(
    /// Translation key of the label.
    label: &'static str,
    value: RwSignal<String>,
    #[prop(default = "text")] kind: &'static str,
    #[prop(default = "off")] autocomplete: &'static str,
    #[prop(default = "")] name: &'static str,
    #[prop(default = false)] required: bool,
    #[prop(optional, into)] hint: Option<Signal<String>>,
    #[prop(optional, into)] placeholder: Option<Signal<String>>,
) -> impl IntoView {
    // A password can be shown while typing it: nobody should have to
    // guess what they are about to rely on.
    let secret = kind == "password";
    let shown = RwSignal::new(false);
    view! {
        <label class="field">
            <span class="field-label">{tr(label)}</span>
            <span class="field-input" class:with-toggle=secret>
                <input
                    type=move || if secret && shown.get() { "text" } else { kind }
                    name=name
                    autocomplete=autocomplete
                    required=required
                    placeholder=move || placeholder.map(|p| p.get()).unwrap_or_default()
                    bind:value=value
                />
                {secret.then(|| view! {
                    <button
                        class="icon-btn field-toggle"
                        type="button"
                        data-action="toggle-password"
                        aria-pressed=move || shown.get().to_string()
                        aria-label=move || t(if shown.get() { "ui-password-hide" } else { "ui-password-show" })
                        title=move || t(if shown.get() { "ui-password-hide" } else { "ui-password-show" })
                        on:click=move |e| {
                            // Inside a <label>: the click must not also go to the input.
                            e.prevent_default();
                            shown.update(|s| *s = !*s);
                        }
                    >
                        {move || if shown.get() { icon("eye-off").into_any() } else { icon("eye").into_any() }}
                    </button>
                })}
            </span>
            {hint.map(|h| view! { <span class="field-hint">{move || h.get()}</span> })}
        </label>
    }
}

/// A read-only value with a "Copy" button (invitation links…).
#[component]
pub fn CopyField(#[prop(into)] value: String) -> impl IntoView {
    let text = value.clone();
    view! {
        <div class="copy-field">
            <input type="text" readonly value=value aria-label=tr("ui-link") on:focus=move |e| {
                use wasm_bindgen::JsCast;
                if let Some(input) = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                    input.select();
                }
            } />
            <button class="btn" type="button" on:click=move |_| {
                util::copy_text(&text);
                app().success(crate::i18n::tu("ui-copied"));
            }>
                {icon("copy")}
                <span>{tr("ui-copy")}</span>
            </button>
        </div>
    }
}

/// Round avatar with initials; AI clients get the accent color.
#[component]
pub fn Avatar(#[prop(into)] name: String, #[prop(default = false)] ai: bool) -> impl IntoView {
    view! { <span class="avatar" class:ai=ai aria-hidden="true">{util::initials(&name)}</span> }
}

#[component]
pub fn Empty(
    icon_name: &'static str,
    #[prop(into)] title: Signal<String>,
    #[prop(optional, into)] hint: Option<Signal<String>>,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="empty">
            <div class="empty-icon">{icon(icon_name)}</div>
            <p class="empty-title">{move || title.get()}</p>
            {hint.map(|h| view! { <p class="empty-hint">{move || h.get()}</p> })}
            {children.map(|c| c())}
        </div>
    }
}

/// Gray placeholder lines shown while something loads.
#[component]
pub fn Skeleton(#[prop(default = 3)] lines: usize) -> impl IntoView {
    view! {
        <div class="skeleton" aria-busy="true" aria-label=tr("ui-loading")>
            {(0..lines).map(|i| view! { <div class="skeleton-line" style=format!("width:{}%", 90 - (i * 17) % 45)></div> }).collect_view()}
        </div>
    }
}

/// A `<select>` of access levels bound to a signal.
#[component]
pub fn LevelSelect(
    value: RwSignal<Level>,
    /// Levels offered, in order.
    options: Vec<Level>,
    #[prop(optional, into)] on_change: Option<Callback<Level>>,
    #[prop(optional, into)] label: Option<Signal<String>>,
    #[prop(default = false)] disabled: bool,
) -> impl IntoView {
    view! {
        <select
            class="select"
            disabled=disabled
            aria-label=move || label.map(|l| l.get()).unwrap_or_else(|| t("ui-level"))
            on:change=move |e| {
                let level = Level::parse(&event_target_value(&e));
                value.set(level);
                if let Some(cb) = on_change {
                    cb.run(level);
                }
            }
            prop:value=move || value.get().as_str()
        >
            {options
                .into_iter()
                .map(|l| view! { <option value=l.as_str() selected=move || value.get() == l>{tr(l.label_key())}</option> })
                .collect_view()}
        </select>
    }
}

/// Inline error message of a form.
#[component]
pub fn FormError(error: RwSignal<Option<String>>) -> impl IntoView {
    view! {
        <Show when=move || error.get().is_some()>
            <p class="form-error" role="alert">{move || error.get().unwrap_or_default()}</p>
        </Show>
    }
}

/// Desktop app, offline: one calm notice for screens that need the server.
#[component]
pub fn NeedsConnection() -> impl IntoView {
    let state = app();
    view! {
        <Show when=move || state.needs_connection.get()>
            <p class="notice warn" role="status" data-notice="needs-connection">
                <strong>{tr("ui-needs-connection")}</strong> " " {tr("ui-needs-connection-hint")}
            </p>
        </Show>
    }
}

/// A way to get a file out of the app: a download link in a browser, the
/// shell's `save_file` on phones (their web view ignores download links),
/// nothing where neither works.
#[component]
pub fn DownloadLink(
    /// URL of the file (the `?download=1` form).
    #[prop(into)]
    url: String,
    /// File name offered when saving.
    #[prop(into)]
    name: String,
    #[prop(default = "btn")] class: &'static str,
    /// Icon-only buttons need a label.
    #[prop(default = false)]
    icon_only: bool,
) -> impl IntoView {
    use crate::logic::desktop::Download;
    let state = app();
    let url = StoredValue::new(url);
    let name = StoredValue::new(name);
    let label = move || icon_only.then(|| t("ui-download"));
    move || {
        match state.download_method() {
        Download::Link => view! {
            <a class=class href=url.get_value() download rel="external" data-action="download" aria-label=label title=label>
                {icon("download")}
                {(!icon_only).then(|| tr("ui-download"))}
            </a>
        }
        .into_any(),
        Download::Shell => view! {
            <button class=class type="button" data-action="save-file" aria-label=label title=label on:click=move |_| {
                let absolute = format!("{}{}", util::origin(), url.get_value());
                leptos::task::spawn_local(async move {
                    let args = util::shell_args(&[("url", &absolute), ("name", &name.get_value())]);
                    if util::shell_call("save_file", &args).await.is_some() {
                        app().success(crate::i18n::tu("ui-file-saved"));
                    } else {
                        app().error_text(crate::i18n::tu("ui-file-save-failed"));
                    }
                });
            }>
                {icon("download")}
                {(!icon_only).then(|| tr("ui-download"))}
            </button>
        }
        .into_any(),
        Download::Unavailable => ().into_any(),
    }
    }
}
