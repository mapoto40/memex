//! The Memex app: a native window around the `memex-desktop` core.
//!
//! The core runs a local Memex instance and the sync engine, and serves
//! the web interface on `http://127.0.0.1:<port>`. This crate starts it,
//! opens a window on it and adds what only a native program can do: tray
//! icon, deep links, updates, a few commands for the pages. The same
//! crate builds the desktop apps and, as a library, the mobile ones.

mod commands;
mod dialogs;
mod links;
mod local;
mod paths;
mod strings;
#[cfg(desktop)]
mod tray;
mod updates;
mod window;

use anyhow::Context;
use memex_desktop::{Desktop, DesktopConfig, DesktopState, SecretStoreKind};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Duration;
use strings::{text, Key, Lang};
use tauri::{AppHandle, Manager, RunEvent};
use tauri_plugin_deep_link::DeepLinkExt;
use tokio::sync::watch;

/// Folders of the app on this system.
#[derive(Debug, Clone)]
struct Dirs {
    /// Internals of the core (database, sync state, settings).
    app_data: PathBuf,
    /// Where notes go unless the user chose another folder.
    notes: PathBuf,
    logs: PathBuf,
}

/// What the shell knows about the running core without asking it.
struct Local {
    addr: SocketAddr,
    states: watch::Receiver<DesktopState>,
}

/// State shared by the window, the tray and the commands.
#[derive(Default)]
pub(crate) struct Shell {
    /// The core; `None` before it started and after it was shut down.
    core: tokio::sync::RwLock<Option<Desktop>>,
    local: RwLock<Option<Local>>,
    dirs: RwLock<Option<Dirs>>,
    /// A page to open as soon as the window is inside the app (a deep
    /// link received while starting).
    pending_path: Mutex<Option<String>>,
    /// The window has loaded a page of the local instance.
    entered: AtomicBool,
    /// The window has loaded some page, if only the splash.
    loaded: AtomicBool,
    /// Where the window must end up after entering the local instance,
    /// checked once on its first page (see `window::settle`).
    landing: Mutex<Option<Landing>>,
    /// The cookie of the local API, for the shell's own requests.
    cookie: Mutex<Option<String>>,
    /// Launched at login: the window is created hidden, in the tray.
    start_hidden: AtomicBool,
    #[cfg(desktop)]
    downloads: window::Downloads,
}

/// A destination inside the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Landing {
    /// Path and query, e.g. `/connect?server=…`.
    path: String,
    /// Whether the window must be brought there if it is elsewhere (a
    /// deep link), or only if the entry was refused (the home page).
    required: bool,
}

impl Shell {
    /// The language of the native strings: the connected account's.
    pub(crate) fn lang(&self) -> Lang {
        self.state().map(|s| Lang::of(&s.language)).unwrap_or_default()
    }

    fn port(&self) -> Option<u16> {
        read(&self.local).as_ref().map(|l| l.addr.port())
    }

    /// The latest state published by the core.
    fn state(&self) -> Option<DesktopState> {
        read(&self.local).as_ref().map(|l| l.states.borrow().clone())
    }

    fn dirs(&self) -> Option<Dirs> {
        read(&self.dirs).clone()
    }

    /// The folder holding the notes right now (the user may have moved it).
    fn notes_folder(&self) -> Option<PathBuf> {
        self.state().map(|s| PathBuf::from(s.local_folder)).or_else(|| self.dirs().map(|d| d.notes))
    }

    /// Folders the app agrees to show in the file manager.
    fn revealable_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self.notes_folder().into_iter().collect();
        if let Some(dirs) = self.dirs() {
            roots.extend([dirs.app_data, dirs.logs]);
        }
        roots
    }
}

/// A poisoned lock only means a thread panicked while holding it; the
/// values kept here stay meaningful.
fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|p| p.into_inner())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether this copy of the app can install its own updates.
pub(crate) fn self_update(app: &AppHandle) -> bool {
    updates::configured(app) && updates::installable()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    let file_log = log_file_usable(&context.config().identifier);
    let mut builder = tauri::Builder::default();
    #[cfg(desktop)]
    {
        // Registered first: a second launch must stop here, before it
        // starts a second core on the same data. Its deep link, if any,
        // reaches the running app through the deep-link plugin.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| window::show(app)));
    }
    builder = builder
        .plugin(log_plugin(file_log))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        // The plugin's click handler would call its own commands from the
        // page; links are handled by the navigation guard instead.
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build());
    #[cfg(desktop)]
    {
        use tauri_plugin_window_state::StateFlags;
        builder = builder
            .plugin(tauri_plugin_autostart::init(
                tauri_plugin_autostart::MacosLauncher::LaunchAgent,
                Some(vec![HIDDEN_FLAG]),
            ))
            .plugin(tauri_plugin_notification::init())
            .plugin(tauri_plugin_updater::Builder::new().build())
            .plugin(
                tauri_plugin_window_state::Builder::new()
                    .with_denylist(&[window::SPLASH])
                    // Not the visibility: a window hidden to the tray when
                    // the app quit must not start hidden next time.
                    .with_state_flags(
                        StateFlags::SIZE
                            | StateFlags::POSITION
                            | StateFlags::MAXIMIZED
                            | StateFlags::FULLSCREEN,
                    )
                    .build(),
            );
    }
    // On macOS, Tauri installs its default menu when none is given; its
    // Edit menu is what makes copy, paste and undo shortcuts reach the
    // webview. It is kept as is.
    let app = builder
        .manage(Shell::default())
        .manage(updates::Updates::default())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::check_for_updates,
            commands::install_update,
            commands::open_external,
            commands::pick_folder,
            commands::reveal_path,
            commands::save_file,
        ])
        .on_window_event(window::on_event)
        .setup(|app| {
            setup(app.handle())?;
            Ok(())
        })
        .build(context)
        .expect("failed to build the app");
    app.run(|app, event| match event {
        // Every way out ends here (tray, menu, signal, session logout):
        // the core stops its passes and saves their state before the
        // process goes away.
        RunEvent::Exit => tauri::async_runtime::block_on(shutdown(app)),
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => window::show(app),
        // A phone suspends the app at will and may close its listening
        // socket meanwhile.
        #[cfg(mobile)]
        RunEvent::Resumed => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { revive(&app).await });
        }
        _ => {}
    });
}

/// Argument given to the app when it is launched at login: start in the
/// tray, without showing the window.
#[cfg(desktop)]
const HIDDEN_FLAG: &str = "--hidden";

fn log_plugin<R: tauri::Runtime>(to_file: bool) -> tauri::plugin::TauriPlugin<R> {
    use tauri_plugin_log::{RotationStrategy, Target, TargetKind};
    let mut targets = Vec::new();
    if to_file {
        targets.push(Target::new(TargetKind::LogDir { file_name: Some(LOG_FILE.into()) }));
    }
    if cfg!(debug_assertions) || !to_file {
        targets.push(Target::new(TargetKind::Stdout));
    }
    tauri_plugin_log::Builder::new()
        .clear_targets()
        .targets(targets)
        .level(log::LevelFilter::Info)
        // The D-Bus library traces every handshake at this level, and
        // span bookkeeping says nothing a user or a bug report needs.
        .level_for("zbus", log::LevelFilter::Warn)
        .level_for("tracing::span", log::LevelFilter::Warn)
        .max_file_size(2_000_000)
        .rotation_strategy(RotationStrategy::KeepSome(5))
        .build()
}

const LOG_FILE: &str = "memex";

/// Whether the log file can be written, checked before the app is built.
///
/// A plugin that fails to start ends the process before any window or
/// dialog exists. When the disk or the profile is in such a state that
/// not even the log can be opened, the app must still come up and say
/// so: it then logs to the standard output only, and the start of the
/// core reports the actual problem in a dialog.
fn log_file_usable(identifier: &str) -> bool {
    #[cfg(desktop)]
    {
        // The directory `app_log_dir()` resolves to once the app exists.
        let dir = if cfg!(target_os = "macos") {
            dirs::home_dir().map(|home| home.join("Library/Logs").join(identifier))
        } else {
            dirs::data_local_dir().map(|data| data.join(identifier).join("logs"))
        };
        dir.is_some_and(|dir| {
            std::fs::create_dir_all(&dir).is_ok()
                && std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join(format!("{LOG_FILE}.log")))
                    .is_ok()
        })
    }
    // The app's sandbox always has a place for its log.
    #[cfg(mobile)]
    {
        let _ = identifier;
        true
    }
}

fn setup(app: &AppHandle) -> anyhow::Result<()> {
    let shell = app.state::<Shell>();
    shell.start_hidden.store(hidden_launch(), Ordering::SeqCst);

    let deep_links = app.deep_link();
    // The scheme is declared by the installers; an AppImage and a
    // development build have none, so they register at run time.
    #[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
    if let Err(e) = deep_links.register_all() {
        log::warn!("cannot register the {}:// scheme: {e}", links::SCHEME);
    }
    if let Ok(Some(urls)) = deep_links.get_current() {
        open_links(app, urls.iter().map(|u| u.as_str()));
    }
    let handle = app.clone();
    deep_links.on_open_url(move |event| {
        let urls = event.urls();
        open_links(&handle, urls.iter().map(|u| u.as_str()));
        window::show(&handle);
    });

    #[cfg(desktop)]
    {
        if let Err(e) = tray::create(app) {
            // Without a tray the app is still usable: launching it again
            // brings the window back.
            log::warn!("no tray icon: {e}");
        }
        watch_signals(app);
    }
    if single_window() {
        // A phone has one window: it shows the splash at once, so that
        // the launch never waits on the core, and is sent into the app
        // when the core is ready.
        window::create(app, tauri::WebviewUrl::App("index.html".into()), true)?;
    } else {
        #[cfg(desktop)]
        if !shell.start_hidden.load(Ordering::SeqCst) {
            window::create_splash(app)?;
        }
    }
    let handle = app.clone();
    // Off the main thread: opening the database and the index of a large
    // notes folder takes time, and a phone declares an app that blocks
    // its main thread for a few seconds unresponsive.
    tauri::async_runtime::spawn(async move {
        let started = async {
            start_core(&handle).await?;
            open_main(&handle).await
        };
        match started.await {
            Ok(()) => {
                #[cfg(desktop)]
                {
                    tray::follow(&handle);
                    updates::schedule(&handle);
                }
            }
            Err(e) => fail(&handle, &e),
        }
    });
    Ok(())
}

/// Whether the app has a single window that starts on the splash, as on
/// a phone, rather than a splash window followed by the main window.
fn single_window() -> bool {
    // A debug build can be told to behave like a phone, to exercise that
    // path on a computer.
    cfg!(mobile) || (cfg!(debug_assertions) && std::env::var_os("MEMEX_APP_DEBUG_SINGLE_WINDOW").is_some())
}

fn hidden_launch() -> bool {
    #[cfg(desktop)]
    {
        std::env::args().skip(1).any(|a| a == HIDDEN_FLAG)
    }
    #[cfg(mobile)]
    {
        false
    }
}

fn resolve_dirs(app: &AppHandle) -> anyhow::Result<Dirs> {
    let path = app.path();
    // On a phone the notes live in the app's own documents folder: the
    // only place it may write without asking for storage permissions.
    #[cfg(mobile)]
    let notes = path.document_dir()?;
    #[cfg(desktop)]
    let notes = path.home_dir()?.join("Memex");
    Ok(Dirs { app_data: path.app_data_dir()?, notes, logs: path.app_log_dir()? })
}

async fn start_core(app: &AppHandle) -> anyhow::Result<()> {
    let shell = app.state::<Shell>();
    let dirs = resolve_dirs(app)?;
    *shell.dirs.write().unwrap_or_else(|p| p.into_inner()) = Some(dirs.clone());
    log::info!("starting; data in {}, notes in {}", dirs.app_data.display(), dirs.notes.display());
    let desktop = Desktop::start(DesktopConfig {
        app_data_dir: dirs.app_data,
        default_brains_dir: dirs.notes,
        allow_insecure: false,
        // Mobile keeps the token in a file inside the app's sandbox (see
        // docs/mobile.md); desktop systems have a keychain.
        secret_store: if cfg!(mobile) { SecretStoreKind::File } else { SecretStoreKind::Keychain },
        app_version: app.package_info().version.to_string(),
        hosted_url: memex_desktop::OFFICIAL_INSTANCE_URL.to_string(),
        // A tunnel uses the cloudflared installed on the device.
        cloudflared: None,
    })
    .await?;
    let addr = desktop.local_addr();
    // The port changes at each launch, so the right to call the shell's
    // commands is granted now, to that exact origin.
    app.add_capability(links::capability(addr.port(), commands::NAMES).as_str())?;
    *shell.local.write().unwrap_or_else(|p| p.into_inner()) =
        Some(Local { addr, states: desktop.subscribe() });
    // The secret, and so the cookie, changes with each start of the core.
    *lock(&shell.cookie) = None;
    *shell.core.write().await = Some(desktop);
    Ok(())
}

/// Opens the main window on the local instance, or brings an existing
/// one (the splash of a phone, a page of a core that was restarted) to it.
async fn open_main(app: &AppHandle) -> anyhow::Result<()> {
    let shell = app.state::<Shell>();
    let entry = shell.core.read().await.as_ref().map(|c| c.entry_url()).context("the core is not running")?;
    let mut entry: tauri::Url = entry.parse()?;
    // A deep link received while starting rides on the entry itself: the
    // local instance redirects to it, in one navigation. An instance
    // that ignores `next` lands on its home page; the first page then
    // corrects the course (`window::settle`).
    let landing = match lock(&shell.pending_path).take() {
        Some(path) => {
            entry = links::entry_with_next(&entry, &path);
            Landing { path, required: true }
        }
        None => Landing { path: "/".into(), required: false },
    };
    *lock(&shell.landing) = Some(landing);
    shell.entered.store(false, Ordering::SeqCst);
    match app.get_webview_window(window::MAIN) {
        Some(window) => window::replace(app, &window, entry).await,
        None => {
            let visible = !shell.start_hidden.load(Ordering::SeqCst);
            window::create(app, tauri::WebviewUrl::External(entry), visible)?;
        }
    }
    Ok(())
}

/// Shows why the app cannot start instead of leaving an empty window.
fn fail(app: &AppHandle, error: &anyhow::Error) {
    log::error!("cannot start: {error:#}");
    // English unless a core that ran before (a restart on a phone) told
    // the account's language.
    let lang = app.state::<Shell>().lang();
    let logs = app.path().app_log_dir().ok();
    let open_logs = dialogs::ask(
        app,
        dialogs::Message {
            title: text(lang, Key::CannotStartTitle).into(),
            text: format!("{error:#}"),
            kind: dialogs::Kind::Error,
            choice: Some((text(lang, Key::OpenLogs).into(), text(lang, Key::Quit).into())),
        },
    );
    if let (true, Some(logs)) = (open_logs, logs) {
        if let Err(e) = commands::reveal(app, logs) {
            log::warn!("cannot open the logs folder: {e}");
        }
    }
    app.exit(1);
}

/// Handles `memex://` links: the valid ones open the connection page.
fn open_links<'a>(app: &AppHandle, urls: impl Iterator<Item = &'a str>) {
    for url in urls {
        match links::connect_path(url) {
            Some(path) => open_page(app, path),
            // Not logged in full: a link may carry an invitation.
            None => log::warn!("ignored a link that is not a valid memex://connect link"),
        }
    }
}

/// Opens a page of the app, now or as soon as the window is inside it.
fn open_page(app: &AppHandle, path: String) {
    let shell = app.state::<Shell>();
    *lock(&shell.pending_path) = Some(path);
    if shell.entered.load(Ordering::SeqCst) {
        open_pending_page(app);
    }
}

fn open_pending_page(app: &AppHandle) {
    let shell = app.state::<Shell>();
    let (Some(port), Some(window)) = (shell.port(), app.get_webview_window(window::MAIN)) else { return };
    let Some(path) = lock(&shell.pending_path).take() else { return };
    match format!("http://127.0.0.1:{port}{path}").parse() {
        Ok(url) => {
            if let Err(e) = window.navigate(url) {
                log::warn!("cannot open the requested page: {e}");
            }
        }
        Err(e) => log::warn!("cannot open the requested page: {e}"),
    }
}

/// Stops the core, letting it save its state. Safe to call twice.
pub(crate) async fn shutdown(app: &AppHandle) {
    let shell = app.state::<Shell>();
    // A pass that hangs on a dead network must not keep the app from
    // quitting; what it had not saved is redone at the next start.
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        if let Some(core) = shell.core.write().await.take() {
            core.shutdown().await;
            log::info!("stopped");
        }
    })
    .await;
    if stopped.is_err() {
        log::warn!("the core did not stop in time");
    }
}

/// Quits on the signals a terminal, a service manager or a logout send,
/// through the same path as the Quit menu.
#[cfg(desktop)]
fn watch_signals(app: &AppHandle) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let (Ok(mut terminate), Ok(mut interrupt)) =
                (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
            else {
                return;
            };
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            app.exit(0);
        });
    }
    #[cfg(not(unix))]
    let _ = app;
}

/// Restarts the core if its listener did not survive a suspension, and
/// brings the window to the new address.
#[cfg(mobile)]
async fn revive(app: &AppHandle) {
    let Some(addr) = read(&app.state::<Shell>().local).as_ref().map(|l| l.addr) else { return };
    let alive = tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(addr)).await;
    if matches!(alive, Ok(Ok(_))) {
        return;
    }
    log::warn!("the local instance stopped answering while suspended: restarting it");
    // The new instance listens elsewhere: the window is brought back to
    // the page it was showing.
    let shell = app.state::<Shell>();
    let showing = app.get_webview_window(window::MAIN).and_then(|w| w.url().ok());
    if let Some(url) = showing.filter(|url| links::is_local_app(url, addr.port())) {
        let page = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        };
        lock(&shell.pending_path).get_or_insert(page);
    }
    shutdown(app).await;
    let restarted = async {
        start_core(app).await?;
        open_main(app).await
    };
    if let Err(e) = restarted.await {
        fail(app, &e);
    }
}

#[cfg(test)]
mod tests {
    /// The app is released with the server, under the same tag.
    #[test]
    fn version_matches_the_workspace() {
        let root =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../Cargo.toml")).unwrap();
        let expected = format!("version = \"{}\"", env!("CARGO_PKG_VERSION"));
        let workspace = root.split("[workspace.package]").nth(1).unwrap();
        assert!(
            workspace.lines().take_while(|l| !l.starts_with('[')).any(|l| l.trim() == expected),
            "apps/desktop/src-tauri/Cargo.toml and the root Cargo.toml must carry the same version"
        );
    }

    /// The commands granted to the pages are the commands declared to the
    /// access control list, no more.
    #[test]
    fn declared_commands_match() {
        let build = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/build.rs")).unwrap();
        for name in crate::commands::NAMES {
            assert!(build.contains(&format!("\"{name}\"")), "{name} is missing from build.rs");
        }
    }

    /// The splash and the app icon are copies of the web interface's logo.
    #[test]
    fn the_logo_is_the_one_of_the_web_interface() {
        let logo = include_str!("../../../../crates/memex-ui/static/icon.svg");
        assert_eq!(include_str!("../../ui/logo.svg"), logo, "apps/desktop/ui/logo.svg is out of date");
        assert_eq!(include_str!("../icons/src/app-icon.svg"), logo, "run apps/desktop/scripts/icons.sh");
    }
}
