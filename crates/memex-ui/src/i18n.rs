//! Reactive translations on top of the shared `memex-i18n` catalogues.

use crate::util;
use leptos::prelude::*;
use std::cell::Cell;

thread_local! {
    static LOCALE: Cell<Option<RwSignal<&'static str>>> = const { Cell::new(None) };
}

const KEY: &str = "memex.lang";

fn apply(code: &str) {
    if let Some(root) = util::document().and_then(|d| d.document_element()) {
        let _ = root.set_attribute("lang", code);
    }
}

/// Creates the locale signal: the stored choice, else the browser language.
pub fn init() {
    let initial = util::store_get(KEY)
        .or_else(|| util::window().and_then(|w| w.navigator().language()))
        .map(|l| memex_i18n::normalize(&l))
        .unwrap_or(memex_i18n::DEFAULT_LANG);
    apply(initial);
    LOCALE.with(|l| l.set(Some(RwSignal::new(initial))));
}

/// The current language (tracked: views re-render when it changes).
pub fn locale() -> &'static str {
    LOCALE.with(|l| l.get()).map(|s| s.get()).unwrap_or(memex_i18n::DEFAULT_LANG)
}

pub fn locale_untracked() -> &'static str {
    LOCALE.with(|l| l.get()).map(|s| s.get_untracked()).unwrap_or(memex_i18n::DEFAULT_LANG)
}

pub fn set_locale(code: &str) {
    let code = memex_i18n::normalize(code);
    util::store_set(KEY, code);
    apply(code);
    if let Some(sig) = LOCALE.with(|l| l.get()) {
        sig.set(code);
    }
}

/// True when the user picked a language on this device.
pub fn has_stored_choice() -> bool {
    util::store_get(KEY).is_some()
}

pub fn t(key: &str) -> String {
    memex_i18n::t(locale(), key)
}

pub fn ta(key: &str, args: &[(&str, &str)]) -> String {
    memex_i18n::t_args(locale(), key, args)
}

/// Untracked translation, for toasts and other one-shot messages.
pub fn tu(key: &str) -> String {
    memex_i18n::t(locale_untracked(), key)
}

pub fn tua(key: &str, args: &[(&str, &str)]) -> String {
    memex_i18n::t_args(locale_untracked(), key, args)
}

/// A reactive translation usable directly in a view: `{tr("ui-save")}`.
pub fn tr(key: &'static str) -> impl Fn() -> String + Clone + Send + Sync + 'static {
    move || t(key)
}

/// "2 min ago" for a UNIX time, relative to `now`.
pub fn relative_time(now: i64, at: i64) -> String {
    let r = crate::logic::timefmt::relative(now, at, util::tz_offset());
    ta(r.key, &[("n", &r.n.to_string())])
}
