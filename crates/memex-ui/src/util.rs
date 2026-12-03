//! Small browser helpers. Nothing here panics when an API is missing.

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

pub fn window() -> Option<web_sys::Window> {
    web_sys::window()
}

pub fn document() -> Option<web_sys::Document> {
    window().and_then(|w| w.document())
}

fn storage() -> Option<web_sys::Storage> {
    window().and_then(|w| w.local_storage().ok().flatten())
}

pub fn store_get(key: &str) -> Option<String> {
    storage().and_then(|s| s.get_item(key).ok().flatten())
}

pub fn store_set(key: &str, value: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(key, value);
    }
}

pub fn store_get_json<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    store_get(key).and_then(|v| serde_json::from_str(&v).ok())
}

pub fn store_set_json<T: serde::Serialize>(key: &str, value: &T) {
    if let Ok(v) = serde_json::to_string(value) {
        store_set(key, &v);
    }
}

/// UNIX time in seconds.
pub fn now() -> i64 {
    (js_sys::Date::now() / 1000.0) as i64
}

/// Local time zone offset in seconds (east of UTC is positive).
pub fn tz_offset() -> i64 {
    -(js_sys::Date::new_0().get_timezone_offset() as i64) * 60
}

pub fn origin() -> String {
    window().and_then(|w| w.location().origin().ok()).unwrap_or_default()
}

/// Raw (percent-encoded) path of the current URL.
pub fn location_path() -> String {
    window().and_then(|w| w.location().pathname().ok()).unwrap_or_else(|| "/".into())
}

/// Query string of the current URL, without the leading `?`.
pub fn location_search() -> String {
    window()
        .and_then(|w| w.location().search().ok())
        .map(|s| s.trim_start_matches('?').to_string())
        .unwrap_or_default()
}

/// Value of one query parameter.
pub fn query_param(search: &str, name: &str) -> Option<String> {
    let params = web_sys::UrlSearchParams::new_with_str(search).ok()?;
    params.get(name)
}

/// Every query parameter, in order.
pub fn query_pairs(search: &str) -> Vec<(String, String)> {
    let Ok(params) = web_sys::UrlSearchParams::new_with_str(search) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Ok(Some(iter)) = js_sys::try_iter(&params) {
        for item in iter.flatten() {
            let pair = js_sys::Array::from(&item);
            if let (Some(k), Some(v)) = (pair.get(0).as_string(), pair.get(1).as_string()) {
                out.push((k, v));
            }
        }
    }
    out
}

pub fn encode_query(value: &str) -> String {
    js_sys::encode_uri_component(value).into()
}

pub fn copy_text(text: &str) {
    if let Some(w) = window() {
        let _ = w.navigator().clipboard().write_text(text);
    }
}

pub fn assign(url: &str) {
    if let Some(w) = window() {
        let _ = w.location().assign(url);
    }
}

pub fn reload() {
    if let Some(w) = window() {
        let _ = w.location().reload();
    }
}

pub fn confirm(message: &str) -> bool {
    window().and_then(|w| w.confirm_with_message(message).ok()).unwrap_or(false)
}

pub fn media_matches(query: &str) -> bool {
    window().and_then(|w| w.match_media(query).ok().flatten()).map(|m| m.matches()).unwrap_or(false)
}

/// Runs `f` once after `ms` milliseconds. Returns the timer id.
pub fn set_timeout(f: impl FnOnce() + 'static, ms: i32) -> i32 {
    let Some(w) = window() else { return 0 };
    let cb = Closure::once_into_js(f);
    w.set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms).unwrap_or(0)
}

pub fn clear_timeout(id: i32) {
    if let Some(w) = window() {
        w.clear_timeout_with_handle(id);
    }
}

/// Runs `f` every `ms` milliseconds for the lifetime of the page.
pub fn set_interval_forever(f: impl FnMut() + 'static, ms: i32) {
    let Some(w) = window() else { return };
    let cb = Closure::<dyn FnMut()>::new(f);
    let _ = w.set_interval_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), ms);
    cb.forget();
}

pub fn request_animation_frame(f: impl FnOnce() + 'static) {
    if let Some(w) = window() {
        let cb = Closure::once_into_js(f);
        let _ = w.request_animation_frame(cb.unchecked_ref());
    }
}

pub async fn sleep(ms: u32) {
    gloo_timers::future::TimeoutFuture::new(ms).await;
}

pub fn focus_selector(selector: &str) {
    if let Some(el) = document().and_then(|d| d.query_selector(selector).ok().flatten()) {
        if let Ok(el) = el.dyn_into::<web_sys::HtmlElement>() {
            let _ = el.focus();
        }
    }
}

/// Initials for an avatar ("Mattéo Leroy" -> "ML").
pub fn initials(name: &str) -> String {
    let mut out: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(|c| c.to_uppercase())
        .collect();
    if out.is_empty() {
        out.push('?');
    }
    out
}

/// True on Apple platforms (the palette shortcut is shown as ⌘K there).
pub fn is_mac() -> bool {
    window()
        .and_then(|w| w.navigator().platform().ok())
        .map(|p| p.starts_with("Mac") || p.starts_with("iP"))
        .unwrap_or(false)
}

/// Calls a command of the desktop/mobile shell, when the page runs inside it.
/// Returns `None` in a plain browser.
pub fn shell_invoke(command: &str, args: &JsValue) -> Option<js_sys::Promise> {
    let window = window()?;
    let tauri =
        js_sys::Reflect::get(&window, &JsValue::from_str("__TAURI__")).ok().filter(|v| v.is_object())?;
    let core = js_sys::Reflect::get(&tauri, &JsValue::from_str("core")).ok().filter(|v| v.is_object())?;
    let invoke = js_sys::Reflect::get(&core, &JsValue::from_str("invoke"))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()?;
    invoke.call2(&core, &JsValue::from_str(command), args).ok()?.dyn_into::<js_sys::Promise>().ok()
}

/// True inside the desktop/mobile shell.
pub fn in_shell() -> bool {
    window()
        .and_then(|w| js_sys::Reflect::get(&w, &JsValue::from_str("__TAURI__")).ok())
        .map(|v| v.is_object())
        .unwrap_or(false)
}

/// Opens a URL outside the app: through the shell when there is one (the
/// app window must never navigate away), else in a new tab.
pub fn open_external(url: &str) {
    let args = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&args, &JsValue::from_str("url"), &JsValue::from_str(url));
    if shell_invoke("open_external", &args).is_some() {
        return;
    }
    if let Some(w) = window() {
        let _ = w.open_with_url_and_target_and_features(url, "_blank", "noopener");
    }
}

/// Calls a shell command and waits for its answer. `None` in a plain
/// browser, and when the shell does not know the command or refuses it:
/// callers fall back to what a browser can do.
pub async fn shell_call(command: &str, args: &JsValue) -> Option<JsValue> {
    let promise = shell_invoke(command, args)?;
    wasm_bindgen_futures::JsFuture::from(promise).await.ok()
}

/// Like [`shell_call`], with the answer decoded from JSON.
pub async fn shell_call_json<T: serde::de::DeserializeOwned>(command: &str, args: &JsValue) -> Option<T> {
    let value = shell_call(command, args).await?;
    let text: String = js_sys::JSON::stringify(&value).ok()?.into();
    serde_json::from_str(&text).ok()
}

/// Arguments of a shell command, from string pairs.
pub fn shell_args(pairs: &[(&str, &str)]) -> JsValue {
    let args = js_sys::Object::new();
    for (key, value) in pairs {
        let _ = js_sys::Reflect::set(&args, &JsValue::from_str(key), &JsValue::from_str(value));
    }
    args.into()
}
