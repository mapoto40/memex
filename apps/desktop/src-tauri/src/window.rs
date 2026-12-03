//! The main window: what it may load, where links and downloads go.

use crate::{links, lock, Shell};
use std::sync::atomic::Ordering;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Window, WindowEvent};
use tauri_plugin_opener::OpenerExt;

pub const MAIN: &str = "main";
#[cfg(desktop)]
pub const SPLASH: &str = "splash";

/// Downloads in progress: address → temporary file.
#[cfg(desktop)]
#[derive(Default)]
pub struct Downloads {
    files: std::sync::Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
    count: std::sync::atomic::AtomicU64,
}

/// Opens the main window on `url`: the entry address of the local
/// instance, or a bundled page when there is none to show.
///
/// The window starts directly on the entry address instead of being sent
/// there from the splash: the entry sets a `SameSite=Strict` cookie and
/// redirects, and a webview does not send such a cookie along a
/// navigation started by a page of another origin.
pub fn create(app: &AppHandle, url: WebviewUrl, visible: bool) -> tauri::Result<WebviewWindow> {
    let guard = app.clone();
    let builder = WebviewWindowBuilder::new(app, MAIN, url)
        .on_navigation(move |url| may_navigate(&guard, url))
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                page_loaded(window.app_handle(), payload.url());
            }
        });
    #[cfg(desktop)]
    let builder = {
        let opener = app.clone();
        builder
            .title("Memex")
            .inner_size(1240.0, 820.0)
            .min_inner_size(360.0, 480.0)
            .visible(visible)
            // Same color as the splash: no white flash before the page paints.
            .background_color(BACKGROUND)
            .on_new_window(move |url, _features| {
                open_outside(&opener, &url);
                tauri::webview::NewWindowResponse::Deny
            })
            .on_download(|webview, event| on_download(webview.app_handle(), event))
    };
    #[cfg(mobile)]
    let _ = visible;
    #[cfg(debug_assertions)]
    let builder =
        builder.on_document_title_changed(|window, title| debug::title_changed(window.app_handle(), title));
    builder.build()
}

#[cfg(desktop)]
const BACKGROUND: tauri::window::Color = tauri::window::Color(0x16, 0x16, 0x17, 0xff);

/// A small window shown while the core starts. Phones show their own
/// launch screen instead.
#[cfg(desktop)]
pub fn create_splash(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, SPLASH, WebviewUrl::App("index.html".into()))
        .title("Memex")
        .inner_size(420.0, 280.0)
        .resizable(false)
        .decorations(false)
        .center()
        .background_color(BACKGROUND)
        // Its own web context, with nothing kept on disk. Sharing the
        // main window's context would also make WebKitGTK deliver the
        // main window's download requests to the handlers of whichever
        // webview was created first: this one, which has none.
        .incognito(true)
        .on_navigation(links::is_bundled_page)
        .build()
}

#[cfg(desktop)]
pub fn close_splash(app: &AppHandle) {
    if let Some(splash) = app.get_webview_window(SPLASH) {
        let _ = splash.close();
    }
}

/// The window only ever shows the local instance (or a bundled page). Anything
/// else a page tries to navigate to opens in the system's browser: the
/// window holds the cookie of the local API and the right to call the
/// shell's commands, so no foreign page may load in it.
fn may_navigate(app: &AppHandle, url: &Url) -> bool {
    let shell = app.state::<Shell>();
    if links::is_bundled_page(url) || shell.port().is_some_and(|port| links::is_local_app(url, port)) {
        return true;
    }
    open_outside(app, url);
    false
}

fn open_outside(app: &AppHandle, url: &Url) {
    match links::external_url(url.as_str()) {
        Some(url) => {
            if let Err(e) = app.opener().open_url(url.as_str(), None::<&str>) {
                log::warn!("cannot open a link in the browser: {e}");
            }
        }
        None => log::warn!("blocked a navigation to a {}: address", url.scheme()),
    }
}

fn page_loaded(app: &AppHandle, url: &Url) {
    let shell = app.state::<Shell>();
    shell.loaded.store(true, Ordering::SeqCst);
    let local = shell.port().is_some_and(|port| links::is_local_app(url, port));
    if local {
        settle(app);
        shell.entered.store(true, Ordering::SeqCst);
        #[cfg(desktop)]
        close_splash(app);
        crate::open_pending_page(app);
    }
    #[cfg(debug_assertions)]
    debug::page_loaded(app, url, local);
}

/// Sends a window that already shows a page (the splash, or a page of an
/// instance that is gone) to `url`, without leaving that page in the
/// history: "back" must never return to it.
pub async fn replace(app: &AppHandle, window: &WebviewWindow, url: Url) {
    let shell = app.state::<Shell>();
    // The script needs a document to run in.
    for _ in 0..100 {
        if shell.loaded.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let script = format!("window.location.replace({})", serde_json::Value::String(url.to_string()));
    if window.eval(script).is_err() {
        let _ = window.navigate(url);
    }
}

/// Corrects the course on the first page loaded from the local instance.
///
/// Two things can leave the window in the wrong place after the entry
/// address:
///
/// - the entry was reached from another page (the splash of a phone). Its
///   cookie is `SameSite=Strict`: the webview stores it but does not send
///   it along that navigation, and the redirect is answered with a
///   refusal, which is not an HTML page;
/// - the local instance ignored the destination given with the entry (a
///   deep link) and went to its home page.
///
/// Either way the page now showing belongs to the local origin, so a
/// navigation it starts itself carries the cookie; it replaces itself
/// with the destination.
fn settle(app: &AppHandle) {
    let Some(landing) = lock(&app.state::<Shell>().landing).take() else { return };
    let Some(window) = app.get_webview_window(MAIN) else { return };
    let script = format!(
        "(function () {{ var to = {path}; var here = location.pathname + location.search; \
         if (document.contentType !== 'text/html' || ({required} && here !== to)) location.replace(to); }})()",
        path = serde_json::Value::String(landing.path),
        required = landing.required,
    );
    if let Err(e) = window.eval(script) {
        log::warn!("cannot check the first page: {e}");
    }
}

/// Development aids, absent from release builds, for scripts that drive
/// and check the app from outside:
///
/// - with `MEMEX_APP_DEBUG_FILE` set, the address of each loaded page, the
///   entry address of the local API (with its secret), the last document
///   title and every page loaded so far are written to that file;
/// - with `MEMEX_APP_DEBUG_EVAL` set, its value is run as JavaScript in
///   each page loaded from the local instance (it can report through
///   `document.title`).
#[cfg(debug_assertions)]
mod debug {
    use super::*;
    use std::sync::Mutex;

    static TITLE: Mutex<String> = Mutex::new(String::new());
    static PAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub fn title_changed(app: &AppHandle, title: String) {
        *lock(&TITLE) = title;
        if let Some(url) = app.get_webview_window(MAIN).and_then(|w| w.url().ok()) {
            report(app, &url);
        }
    }

    pub fn page_loaded(app: &AppHandle, url: &Url, local: bool) {
        lock(&PAGES).push(url.to_string());
        report(app, url);
        if let (true, Ok(script)) = (local, std::env::var("MEMEX_APP_DEBUG_EVAL")) {
            if let Some(window) = app.get_webview_window(MAIN) {
                let _ = window.eval(script);
            }
        }
    }

    fn report(app: &AppHandle, url: &Url) {
        let Some(file) = std::env::var_os("MEMEX_APP_DEBUG_FILE") else { return };
        let shell = app.state::<Shell>();
        let entry = shell.core.try_read().ok().and_then(|core| core.as_ref().map(|c| c.entry_url()));
        let report = serde_json::json!({
            "pid": std::process::id(),
            "page": url.as_str(),
            "title": *lock(&TITLE),
            "pages": *lock(&PAGES),
            "port": shell.port(),
            "entry": entry,
            "state": shell.state(),
        });
        let _ = std::fs::write(file, report.to_string());
    }
}

pub fn show(app: &AppHandle) {
    // Asked for before the window exists (a second launch during
    // startup): it is then created visible.
    app.state::<Shell>().start_hidden.store(false, Ordering::SeqCst);
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        #[cfg(desktop)]
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn on_event(window: &Window, event: &WindowEvent) {
    #[cfg(desktop)]
    if let WindowEvent::CloseRequested { api, .. } = event {
        if window.label() == MAIN {
            // Closing the window keeps the app, and syncing, alive in the
            // tray; Quit is in the tray menu.
            api.prevent_close();
            let _ = window.hide();
            crate::tray::explain_once(window.app_handle());
        }
    }
    #[cfg(mobile)]
    let _ = (window, event);
}

/// Attachments are downloaded to a temporary file, then the user chooses
/// where to keep it. Asking first is not possible: the webview wants the
/// destination at once, from the thread that would show the dialog.
#[cfg(desktop)]
fn on_download(app: &AppHandle, event: tauri::webview::DownloadEvent<'_>) -> bool {
    use tauri::webview::DownloadEvent;
    let shell = app.state::<Shell>();
    match event {
        DownloadEvent::Requested { url, destination } => {
            if !shell.port().is_some_and(|port| links::is_local_app(&url, port)) {
                return false;
            }
            let name = file_name(destination.file_name().and_then(|n| n.to_str()), &url);
            let Ok(cache) = app.path().app_cache_dir() else { return false };
            let n = shell.downloads.count.fetch_add(1, Ordering::SeqCst);
            let dir = cache.join("downloads").join(format!("{}-{n}", std::process::id()));
            if std::fs::create_dir_all(&dir).is_err() {
                return false;
            }
            *destination = dir.join(name);
            lock(&shell.downloads.files).insert(url.to_string(), destination.clone());
            true
        }
        DownloadEvent::Finished { url, path, success } => {
            let Some(file) = lock(&shell.downloads.files).remove(url.as_str()).or(path) else { return true };
            if success {
                keep_download(app, file);
            } else {
                discard(&file);
            }
            true
        }
        _ => true,
    }
}

/// The name to save a download under: the webview's suggestion, else the
/// last part of the address.
#[cfg(desktop)]
fn file_name(suggested: Option<&str>, url: &Url) -> String {
    let from_url = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or_default();
    let decoded = url::form_urlencoded::parse(from_url.replace('+', "%2B").as_bytes())
        .next()
        .map(|(name, _)| name.into_owned())
        .unwrap_or_default();
    suggested
        .and_then(links::file_name)
        .or_else(|| links::file_name(&decoded))
        .unwrap_or_else(|| "download".to_string())
}

#[cfg(desktop)]
fn keep_download(app: &AppHandle, file: std::path::PathBuf) {
    use tauri_plugin_dialog::DialogExt;
    let mut dialog = app.dialog().file();
    if let Some(name) = file.file_name().and_then(|n| n.to_str()) {
        dialog = dialog.set_file_name(name);
    }
    if let Ok(folder) = app.path().download_dir() {
        dialog = dialog.set_directory(folder);
    }
    if let Some(window) = app.get_webview_window(MAIN) {
        dialog = dialog.set_parent(&window);
    }
    dialog.save_file(move |chosen| {
        if let Some(target) = chosen.and_then(|c| c.into_path().ok()) {
            // The cache may be on another disk than the chosen folder.
            let moved =
                std::fs::rename(&file, &target).or_else(|_| std::fs::copy(&file, &target).map(|_| ()));
            if let Err(e) = moved {
                log::warn!("cannot save a download: {e}");
            }
        }
        discard(&file);
    });
}

#[cfg(desktop)]
fn discard(file: &std::path::Path) {
    let _ = std::fs::remove_file(file);
    // Only the per-download folder made above: if the webview saved the
    // file elsewhere, its folder (the user's Downloads) is not ours.
    if let Some(dir) = file.parent().filter(|dir| dir.parent().is_some_and(|p| p.ends_with("downloads"))) {
        let _ = std::fs::remove_dir(dir);
    }
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn download_names_have_no_directory() {
        let url = Url::parse("http://127.0.0.1:1/api/v1/brains/a/files/docs/My%20plan%2Bv2.pdf?download=1")
            .unwrap();
        assert_eq!(file_name(None, &url), "My plan+v2.pdf");
        assert_eq!(file_name(Some(""), &url), "My plan+v2.pdf");
        assert_eq!(file_name(Some("report.pdf"), &url), "report.pdf");
        assert_eq!(file_name(Some("../../.ssh/authorized_keys"), &url), "_.._.ssh_authorized_keys");
        assert_eq!(file_name(Some("C:\\x\\y.txt"), &url), "C__x_y.txt");
        // An unusable suggestion falls back to the name in the address.
        assert_eq!(file_name(Some(".."), &url), "My plan+v2.pdf");
        let bare = Url::parse("http://127.0.0.1:1/").unwrap();
        assert_eq!(file_name(None, &bare), "download");
    }
}
