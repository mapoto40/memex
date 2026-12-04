//! Updates of the app itself.
//!
//! The app reads `latest.json` from the project's latest release, and
//! installs what it lists only if it is signed with the key whose public
//! half is in `tauri.conf.json`. Nothing is ever installed without the
//! user agreeing in a dialog. Mobile apps are updated by their store.

use serde::Serialize;
use tauri::AppHandle;

/// Value of `plugins.updater.pubkey` in `tauri.conf.json` until the owner
/// puts the real key there (docs/desktop-release.md). An app built with
/// it does not look for updates: it could not verify any.
pub const PUBKEY_PLACEHOLDER: &str = "REPLACE_WITH_THE_UPDATER_PUBLIC_KEY";

/// Where a package-managed copy sends the user.
#[cfg(desktop)]
const DOWNLOAD_PAGE: &str = "https://github.com/mlafraise/memex/releases/latest";

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateInfo {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Who started a check: the answer "nothing new" or an error is only
/// worth a dialog when a person is waiting for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    ByUser,
    #[cfg_attr(mobile, allow(dead_code))]
    Automatically,
}

/// Whether the build carries a real updater key.
pub fn configured(app: &AppHandle) -> bool {
    let key = app.config().plugins.0.get("updater").and_then(|u| u.get("pubkey")).and_then(|k| k.as_str());
    cfg!(desktop) && key.is_some_and(|k| !k.is_empty() && k != PUBKEY_PLACEHOLDER)
}

/// Whether this copy can replace itself. On Linux only an AppImage can:
/// a deb or rpm belongs to the package manager, and a bare binary has no
/// installer to hand the download to.
pub fn installable() -> bool {
    #[cfg(target_os = "linux")]
    {
        use tauri::utils::{config::BundleType, platform::bundle_type};
        matches!(bundle_type(), Some(BundleType::AppImage)) && std::env::var_os("APPIMAGE").is_some()
    }
    #[cfg(all(desktop, not(target_os = "linux")))]
    {
        true
    }
    #[cfg(mobile)]
    {
        false
    }
}

/// Cuts release notes down to what fits in a dialog.
#[cfg_attr(mobile, allow(dead_code))]
fn excerpt(notes: &str, max: usize) -> String {
    let notes = notes.trim();
    if notes.chars().count() <= max {
        return notes.to_string();
    }
    let cut: String = notes.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(mobile)]
pub use mobile::*;

#[cfg(mobile)]
mod mobile {
    use super::*;

    /// Nothing to remember: the stores update the mobile apps.
    #[derive(Default)]
    pub struct Updates {}

    pub async fn check(_app: &AppHandle, _asked: Asked) -> Result<UpdateInfo, String> {
        Ok(UpdateInfo::default())
    }

    pub async fn install(_app: &AppHandle) -> Result<(), String> {
        Err("updates are installed by the app store on this device".into())
    }
}

#[cfg(desktop)]
pub use desktop::*;

#[cfg(desktop)]
mod desktop {
    use super::*;
    use crate::dialogs::{self, Kind, Message};
    use crate::strings::{text, Key};
    use crate::{lock, Shell};
    use std::sync::Mutex;
    use std::time::Duration;
    use tauri::Manager;
    use tauri_plugin_opener::OpenerExt;
    use tauri_plugin_updater::{Update, UpdaterExt};

    const FIRST_CHECK: Duration = Duration::from_secs(30);
    const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

    #[derive(Default)]
    pub struct Updates {
        /// The update found by the last check, waiting for the user.
        found: Mutex<Option<Update>>,
        /// The version already offered by an automatic check: a prompt
        /// declined is not repeated every six hours.
        offered: Mutex<Option<String>>,
        /// One check or installation at a time.
        busy: tokio::sync::Mutex<()>,
    }

    /// Checks shortly after startup, then every six hours.
    pub fn schedule(app: &AppHandle) {
        // A development build has no release to compare itself with.
        if cfg!(debug_assertions) || !configured(app) {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            loop {
                let _ = check(&app, Asked::Automatically).await;
                tokio::time::sleep(CHECK_EVERY).await;
            }
        });
    }

    pub async fn check(app: &AppHandle, asked: Asked) -> Result<UpdateInfo, String> {
        let updates = app.state::<Updates>();
        let _busy = updates.busy.lock().await;
        let lang = app.state::<Shell>().lang();
        if !configured(app) {
            let message = text(lang, Key::UpdatesNotConfigured);
            if asked == Asked::ByUser {
                inform(app, Kind::Info, message);
            }
            return Err(message.into());
        }
        let found = match look(app).await {
            Ok(found) => found,
            Err(e) => {
                log::warn!("update check failed: {e}");
                if asked == Asked::ByUser {
                    inform(app, Kind::Warning, &format!("{}\n\n{e}", text(lang, Key::UpdatesCheckFailed)));
                }
                return Err(e);
            }
        };
        let Some(update) = found else {
            *lock(&updates.found) = None;
            if asked == Asked::ByUser {
                let version = app.package_info().version.to_string();
                inform(app, Kind::Info, &text(lang, Key::UpdatesNone).replace("{version}", &version));
            }
            return Ok(UpdateInfo::default());
        };
        let info = UpdateInfo {
            available: true,
            version: Some(update.version.clone()),
            notes: update.body.clone().filter(|b| !b.trim().is_empty()),
        };
        log::info!("version {} is available", update.version);
        *lock(&updates.found) = Some(update);
        let already_offered =
            lock(&updates.offered).replace(info.version.clone().unwrap_or_default()) == info.version;
        if asked == Asked::ByUser || !already_offered {
            offer(app, &info);
        }
        Ok(info)
    }

    async fn look(app: &AppHandle) -> Result<Option<Update>, String> {
        let flush = app.clone();
        let updater = app
            .updater_builder()
            // The Windows installer ends the process itself: the core
            // must have saved its state by then. The hook runs inside
            // the async runtime, where blocking on a future panics; a
            // plain thread may block.
            .on_before_exit(move || {
                let flush = flush.clone();
                let stopping =
                    std::thread::spawn(move || tauri::async_runtime::block_on(crate::shutdown(&flush)));
                let _ = stopping.join();
            })
            .build()
            .map_err(|e| e.to_string())?;
        updater.check().await.map_err(|e| e.to_string())
    }

    fn inform(app: &AppHandle, kind: Kind, message: &str) {
        let lang = app.state::<Shell>().lang();
        let message =
            Message { title: text(lang, Key::UpdatesTitle).into(), text: message.into(), kind, choice: None };
        dialogs::show(app, message, |_| {});
    }

    /// Asks before anything is downloaded or installed.
    fn offer(app: &AppHandle, info: &UpdateInfo) {
        let lang = app.state::<Shell>().lang();
        let available = text(lang, Key::UpdatesAvailable)
            .replace("{version}", info.version.as_deref().unwrap_or_default());
        let notes = info.notes.as_deref().map(|n| format!("\n\n{}", excerpt(n, 600))).unwrap_or_default();
        let handle = app.clone();
        // A copy the package manager owns is only told where to look.
        let (question, accept) = if installable() {
            (Key::UpdatesInstallQuestion, Key::UpdatesInstall)
        } else {
            (Key::UpdatesPackaged, Key::UpdatesDownloadPage)
        };
        let message = Message {
            title: text(lang, Key::UpdatesTitle).into(),
            text: format!("{available}{notes}\n\n{}", text(lang, question)),
            kind: Kind::Info,
            choice: Some((text(lang, accept).into(), text(lang, Key::UpdatesLater).into())),
        };
        dialogs::show(app, message, move |agreed| {
            if !agreed {
                return;
            }
            if installable() {
                tauri::async_runtime::spawn(async move {
                    let _ = install(&handle).await;
                });
            } else {
                let _ = handle.opener().open_url(DOWNLOAD_PAGE, None::<&str>);
            }
        });
    }

    pub async fn install(app: &AppHandle) -> Result<(), String> {
        let updates = app.state::<Updates>();
        let _busy = updates.busy.lock().await;
        if !installable() {
            return Err("this copy of Memex is updated by its package manager".into());
        }
        let Some(update) = lock(&updates.found).take() else {
            return Err("no update is waiting: check for updates first".into());
        };
        log::info!("installing version {}", update.version);
        // The signature is verified by the plugin between the download
        // and the installation; a file that fails is never run.
        if let Err(e) = update.download_and_install(|_, _| {}, || {}).await {
            log::error!("update failed: {e}");
            let lang = app.state::<Shell>().lang();
            inform(app, Kind::Error, &format!("{}\n\n{e}", text(lang, Key::UpdatesFailed)));
            return Err(e.to_string());
        }
        crate::shutdown(app).await;
        app.restart()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts() {
        assert_eq!(excerpt("  short  ", 10), "short");
        assert_eq!(excerpt("exactly ten", 11), "exactly ten");
        assert_eq!(excerpt("one two three", 8), "one two…");
        assert_eq!(excerpt("éééé", 2), "éé…");
    }

    /// The configuration file and the code must agree on the placeholder,
    /// or an unconfigured build would try to verify updates with it.
    #[test]
    fn the_configuration_names_the_release_feed() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json is valid JSON");
        let updater = &conf["plugins"]["updater"];
        let key = updater["pubkey"].as_str().unwrap();
        assert!(key == PUBKEY_PLACEHOLDER || key.len() > 40, "unexpected updater key: {key}");
        // Without it, a tampered latest.json could present an old signed
        // release under a new version number.
        assert_eq!(updater["requireSignedVersion"], true);
        assert_eq!(
            updater["endpoints"],
            serde_json::json!(["https://github.com/mlafraise/memex/releases/latest/download/latest.json"])
        );
    }
}
