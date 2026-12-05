//! The tray icon: sync status at a glance, and the app's menu while its
//! window is closed.

use crate::strings::{text, Key, Lang};
use crate::{commands, updates, window, Shell};
use memex_desktop::{DesktopState, ServerMode, SyncStatus};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

/// The parts of the tray that change while the app runs: the status, and
/// every label when the account's language changes.
struct Tray {
    icon: TrayIcon,
    status: MenuItem<Wry>,
    sync: MenuItem<Wry>,
    labels: Vec<(Key, MenuItem<Wry>)>,
    autostart: CheckMenuItem<Wry>,
}

/// What the tray shows; derived from the core's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Starting,
    Disconnected,
    /// Local mode: no server, nothing to sync.
    Local,
    Idle,
    Syncing,
    Offline,
    Error,
}

impl Status {
    /// One line for every space: the one that most needs attention among
    /// those signed in to a server speaks for all.
    pub fn of(state: &DesktopState) -> Status {
        let worst = state
            .spaces
            .iter()
            .filter(|space| space.connected)
            .map(|space| match space.status {
                SyncStatus::Idle => Status::Idle,
                SyncStatus::Syncing => Status::Syncing,
                SyncStatus::Offline => Status::Offline,
                SyncStatus::Error => Status::Error,
            })
            .max_by_key(|status| match status {
                Status::Error => 3,
                Status::Offline => 2,
                Status::Syncing => 1,
                _ => 0,
            });
        match worst {
            Some(status) => status,
            None if state.spaces.iter().any(|space| space.mode == ServerMode::Local) => Status::Local,
            None => Status::Disconnected,
        }
    }

    /// There is a server to sync with.
    pub fn can_sync(state: &DesktopState) -> bool {
        state.spaces.iter().any(|space| space.connected)
    }

    pub fn label(self, lang: Lang) -> &'static str {
        text(
            lang,
            match self {
                Status::Starting => Key::StatusStarting,
                Status::Disconnected => Key::StatusDisconnected,
                Status::Local => Key::StatusLocal,
                Status::Idle => Key::StatusIdle,
                Status::Syncing => Key::StatusSyncing,
                Status::Offline => Key::StatusOffline,
                Status::Error => Key::StatusError,
            },
        )
    }

    fn icon(self) -> Image<'static> {
        // macOS draws menu bar icons itself from a monochrome template
        // (light and dark menu bars): the status is in the text there.
        let bytes: &[u8] = if cfg!(target_os = "macos") {
            include_bytes!("../icons/tray/template.png")
        } else {
            match self {
                Status::Starting | Status::Disconnected | Status::Local | Status::Idle => {
                    include_bytes!("../icons/tray/idle.png")
                }
                Status::Syncing => include_bytes!("../icons/tray/syncing.png"),
                Status::Offline => include_bytes!("../icons/tray/offline.png"),
                Status::Error => include_bytes!("../icons/tray/error.png"),
            }
        };
        Image::from_bytes(bytes).expect("the tray icons are valid PNG files")
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    // English until the core tells the account's language (`follow`).
    let lang = Lang::default();
    let item = |id: &str, key: Key, enabled: bool| {
        MenuItem::with_id(app, id, text(lang, key), enabled, None::<&str>)
    };
    // Not every tray can show a tooltip (Linux app indicators cannot):
    // the first line of the menu repeats the status.
    let status = item("status", Key::StatusStarting, false)?;
    let open = item("open", Key::MenuOpen, true)?;
    let sync = item("sync", Key::MenuSync, false)?;
    let folder = item("folder", Key::MenuFolder, true)?;
    let check = item("updates", Key::MenuUpdates, true)?;
    let quit = item("quit", Key::MenuQuit, true)?;
    let autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        text(lang, Key::MenuAutostart),
        true,
        app.autolaunch().is_enabled().unwrap_or(false),
        None::<&str>,
    )?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &sync,
            &folder,
            &PredefinedMenuItem::separator(app)?,
            &check,
            &autostart,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let toggle = autostart.clone();
    let builder = TrayIconBuilder::with_id("main")
        // A template on macOS; a plain icon elsewhere.
        .icon_templated(Status::Starting.icon())
        .tooltip(tooltip(Status::Starting, lang))
        .menu(&menu)
        .on_menu_event(move |app, event| on_menu(app, &event, &toggle));
    // A click opens the menu on macOS, as menu bar items do; elsewhere
    // it opens the window and the menu is on the right button.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.show_menu_on_left_click(false).on_tray_icon_event(|icon, event| {
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
        if let TrayIconEvent::Click {
            button: MouseButton::Left, button_state: MouseButtonState::Up, ..
        } = event
        {
            window::show(icon.app_handle());
        }
    });
    let icon = builder.build(app)?;
    let labels = vec![
        (Key::MenuOpen, open),
        (Key::MenuSync, sync.clone()),
        (Key::MenuFolder, folder),
        (Key::MenuUpdates, check),
        (Key::MenuQuit, quit),
    ];
    app.manage(Tray { icon, status, sync, labels, autostart });
    Ok(())
}

fn tooltip(status: Status, lang: Lang) -> String {
    text(lang, Key::Tooltip).replace("{status}", status.label(lang))
}

fn on_menu(app: &AppHandle, event: &MenuEvent, autostart: &CheckMenuItem<Wry>) {
    match event.id().as_ref() {
        "open" => window::show(app),
        "sync" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Some(core) = app.state::<Shell>().core.read().await.as_ref() {
                    core.sync_now().await;
                }
            });
        }
        "folder" => {
            let Some(folder) = app.state::<Shell>().notes_folder() else { return };
            // Nothing is created before the first connection.
            let _ = std::fs::create_dir_all(&folder);
            if let Err(e) = commands::reveal(app, folder) {
                log::warn!("cannot open the notes folder: {e}");
            }
        }
        "updates" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = updates::check(&app, updates::Asked::ByUser).await;
            });
        }
        "autostart" => {
            let launcher = app.autolaunch();
            let wanted = !launcher.is_enabled().unwrap_or(false);
            let changed = if wanted { launcher.enable() } else { launcher.disable() };
            if let Err(e) = changed {
                log::warn!("cannot change launch at login: {e}");
            }
            // The system toggled the check mark already; show what is true.
            let _ = autostart.set_checked(launcher.is_enabled().unwrap_or(false));
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

/// Keeps the tray in step with the core's state: sync status, and the
/// language of the account once someone is connected.
pub fn follow(app: &AppHandle) {
    let shell = app.state::<Shell>();
    let Some(mut states) = crate::read(&shell.local).as_ref().map(|l| l.states.clone()) else { return };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut shown = None;
        loop {
            let now = {
                let state = states.borrow_and_update();
                (Status::of(&state), Status::can_sync(&state), Lang::of(&state.language))
            };
            if shown != Some(now) {
                shown = Some(now);
                show(&app, now.0, now.1, now.2);
            }
            if states.changed().await.is_err() {
                break;
            }
        }
    });
}

fn show(app: &AppHandle, status: Status, connected: bool, lang: Lang) {
    let Some(tray) = app.try_state::<Tray>() else { return };
    let _ = tray.status.set_text(status.label(lang));
    let _ = tray.sync.set_enabled(connected);
    for (key, item) in &tray.labels {
        let _ = item.set_text(text(lang, *key));
    }
    let _ = tray.autostart.set_text(text(lang, Key::MenuAutostart));
    let _ = tray.icon.set_tooltip(Some(tooltip(status, lang)));
    let _ = tray.icon.set_icon_templated(Some(status.icon()));
}

/// Says, the first time the window is closed, that the app keeps running.
pub fn explain_once(app: &AppHandle) {
    let Some(marker) = app.state::<Shell>().dirs().map(|d| d.app_data.join("tray-notice-shown")) else {
        return;
    };
    if marker.exists() {
        return;
    }
    let lang = app.state::<Shell>().lang();
    let shown = app
        .notification()
        .builder()
        .title(text(lang, Key::StillRunningTitle))
        .body(text(lang, Key::StillRunningBody))
        .show();
    match shown {
        Ok(()) => {
            let _ = std::fs::write(marker, "");
        }
        Err(e) => log::warn!("cannot show a notification: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memex_desktop::{SpaceState, SyncOverview};

    fn space(mode: ServerMode, connected: bool, status: SyncStatus) -> SpaceState {
        SpaceState {
            id: "s".into(),
            name: "Space".into(),
            mode,
            server_url: None,
            user: None,
            connected,
            folder: "/tmp/Memex/Space".into(),
            status,
            pending: 0,
            error: None,
        }
    }

    fn with(spaces: Vec<SpaceState>) -> DesktopState {
        DesktopState {
            desktop: true,
            connected: false,
            server_url: None,
            mode: None,
            hosted_url: String::new(),
            user: None,
            local_folder: "/tmp/Memex".into(),
            notes_folder: "/tmp/Memex".into(),
            version: "0.0.0".into(),
            language: "en".into(),
            sync: SyncOverview::default(),
            space: None,
            spaces,
            moves: Vec::new(),
        }
    }

    fn state(connected: bool, status: SyncStatus) -> DesktopState {
        with(vec![space(ServerMode::SelfHosted, connected, status)])
    }

    #[test]
    fn status_follows_the_core() {
        assert_eq!(Status::of(&with(Vec::new())), Status::Disconnected);
        assert_eq!(Status::of(&state(false, SyncStatus::Idle)), Status::Disconnected);
        // Before a connection there is nothing to be offline from.
        assert_eq!(Status::of(&state(false, SyncStatus::Offline)), Status::Disconnected);
        let local = with(vec![space(ServerMode::Local, false, SyncStatus::Idle)]);
        assert_eq!(Status::of(&local), Status::Local);
        assert!(!Status::can_sync(&local));
        assert_eq!(Status::of(&state(true, SyncStatus::Idle)), Status::Idle);
        assert_eq!(Status::of(&state(true, SyncStatus::Syncing)), Status::Syncing);
        assert_eq!(Status::of(&state(true, SyncStatus::Offline)), Status::Offline);
        assert_eq!(Status::of(&state(true, SyncStatus::Error)), Status::Error);
    }

    #[test]
    fn several_spaces_show_the_one_that_needs_attention() {
        let server = |connected, status| space(ServerMode::SelfHosted, connected, status);
        let local = space(ServerMode::Local, false, SyncStatus::Idle);
        // A server next to the Local space: the server is what syncs.
        let both = with(vec![local.clone(), server(true, SyncStatus::Syncing)]);
        assert_eq!(Status::of(&both), Status::Syncing);
        assert!(Status::can_sync(&both));
        // One server down does not hide behind one that is fine, and a
        // space that is signed out says nothing.
        let mixed = with(vec![
            server(true, SyncStatus::Idle),
            server(true, SyncStatus::Offline),
            server(false, SyncStatus::Error),
        ]);
        assert_eq!(Status::of(&mixed), Status::Offline);
        let failing = with(vec![server(true, SyncStatus::Offline), server(true, SyncStatus::Error)]);
        assert_eq!(Status::of(&failing), Status::Error);
        // Signed out everywhere, with the Local space still there.
        let closed = with(vec![local, server(false, SyncStatus::Idle)]);
        assert_eq!(Status::of(&closed), Status::Local);
        assert!(!Status::can_sync(&closed));
    }

    #[test]
    fn every_status_has_an_icon() {
        for status in [
            Status::Starting,
            Status::Disconnected,
            Status::Local,
            Status::Idle,
            Status::Syncing,
            Status::Offline,
            Status::Error,
        ] {
            let icon = status.icon();
            assert!(icon.width() > 0 && icon.width() == icon.height());
            assert!(tooltip(status, Lang::En).starts_with("Memex — "));
            assert_ne!(tooltip(status, Lang::Fr), tooltip(status, Lang::En));
        }
    }
}
