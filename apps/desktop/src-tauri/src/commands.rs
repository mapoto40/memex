//! Commands the app's pages can call (`window.__TAURI__.core.invoke`).
//!
//! Only the pages of the local instance reach them (see
//! [`crate::links::capability`]). They still treat their arguments as
//! untrusted: a note is rendered by those pages.

use crate::{links, local, paths, Shell};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, State, Url};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_fs::FsExt;
use tauri_plugin_opener::OpenerExt;

/// The names declared in `build.rs` and granted to the local pages.
pub const NAMES: &[&str] = &[
    "app_info",
    "check_for_updates",
    "install_update",
    "open_external",
    "pick_folder",
    "reveal_path",
    "save_file",
];

#[derive(Serialize)]
pub struct AppInfo {
    version: String,
    /// `linux`, `macos`, `windows`, `android` or `ios`.
    platform: &'static str,
    arch: &'static str,
    mobile: bool,
    /// Whether this copy can install updates by itself.
    self_update: bool,
    /// Whether `save_file` is available: the interface then offers it
    /// where the webview does not handle downloads by itself.
    save_file: bool,
}

#[tauri::command]
pub fn app_info(app: AppHandle) -> AppInfo {
    AppInfo {
        version: app.package_info().version.to_string(),
        platform: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        mobile: cfg!(mobile),
        self_update: crate::self_update(&app),
        save_file: true,
    }
}

/// Opens a web or mail link in the system's browser or mail program.
#[tauri::command]
pub fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    let url = external_target(&url)?;
    app.opener().open_url(url.as_str(), None::<&str>).map_err(|e| e.to_string())
}

fn external_target(url: &str) -> Result<Url, String> {
    links::external_url(url).ok_or_else(|| "this address cannot be opened".to_string())
}

/// Shows a folder or a file in the file manager. The path must lie in the
/// notes folder or in the app's own folders.
#[tauri::command]
pub fn reveal_path(app: AppHandle, shell: State<'_, Shell>, path: String) -> Result<(), String> {
    reveal(&app, revealable(&path, &shell.revealable_roots())?)
}

fn revealable(path: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    paths::contained(&PathBuf::from(path), roots)
        .ok_or_else(|| "this path is outside the folders of the app".to_string())
}

/// Opens a folder, or selects a file in its folder. Never asks the system
/// to *open* a file: that would run whatever program is associated with it.
pub fn reveal(app: &AppHandle, path: PathBuf) -> Result<(), String> {
    if cfg!(mobile) {
        return Err("not available on this device".into());
    }
    if path.is_dir() {
        app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
    } else {
        app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
    }
}

/// Lets the user choose a folder; `null` when the dialog is dismissed.
#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        use tauri::Manager;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut dialog = app.dialog().file().set_can_create_directories(true);
        if let Some(window) = app.get_webview_window(crate::window::MAIN) {
            dialog = dialog.set_parent(&window);
        }
        dialog.pick_folder(move |folder| {
            let _ = sender.send(folder);
        });
        let folder = receiver.await.map_err(|_| "the dialog was closed")?;
        Ok(folder.and_then(|f| f.into_path().ok()).map(|p| p.to_string_lossy().into_owned()))
    }
    #[cfg(mobile)]
    {
        // The notes live in the app's own documents folder on a phone:
        // the system's pickers hand out document handles, not folders the
        // sync engine could watch.
        let _ = app;
        Err("not available on this device".into())
    }
}

/// Saves a file of a brain where the user chooses: a save dialog on a
/// computer, the system's document picker on a phone (whose webview does
/// not download by itself). Answers `false` when the user gives up.
///
/// The page only names the file; the app fetches it from the local
/// instance with its own access, so the page's cookies are not involved
/// and nothing but a brain's file can be fetched.
#[tauri::command]
pub async fn save_file(
    app: AppHandle,
    shell: State<'_, Shell>,
    url: String,
    name: String,
) -> Result<bool, String> {
    let port = shell.port().ok_or("the app is still starting")?;
    let (url, name) = save_request(&url, &name, port)?;
    let content = local::get(&app, url).await.map_err(|e| format!("{e:#}"))?;

    let name = free_name(&shell, name);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog().file().set_file_name(&name).save_file(move |target| {
        let _ = sender.send(target);
    });
    let target = receiver.await.map_err(|_| "the dialog was closed")?;
    forget_placeholder(&shell, &name);
    let Some(target) = target else { return Ok(false) };

    // Through the file-system plugin rather than `std::fs`: on a phone
    // the picker answers with a document handle, not a path.
    let mut options = tauri_plugin_fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    let written = app
        .fs()
        .open(target.clone(), options)
        .and_then(|mut file| std::io::Write::write_all(&mut file, &content));
    #[cfg(target_os = "ios")]
    let _ = app.fs().stop_accessing_security_scoped_resource(target);
    written.map_err(|e| e.to_string())?;
    Ok(true)
}

fn save_request(url: &str, name: &str, port: u16) -> Result<(Url, String), String> {
    let url = links::download_url(url, port).ok_or("this address is not a file of a brain")?;
    let name = links::file_name(name).ok_or("this is not a file name")?;
    Ok((url, name))
}

/// On iOS the document picker exports a file it first creates, empty,
/// under the requested name in the app's documents folder, which is the
/// notes folder. A name already taken there (a brain's folder) would be
/// exported in its place, so another one is proposed.
fn free_name(shell: &Shell, name: String) -> String {
    if !cfg!(target_os = "ios") {
        return name;
    }
    let Some(folder) = shell.dirs().map(|d| d.notes) else { return name };
    let mut candidate = name.clone();
    let mut n = 1;
    while folder.join(&candidate).exists() {
        candidate = format!("{n} {name}");
        n += 1;
    }
    candidate
}

/// Removes the empty file the iOS picker left in the notes folder.
fn forget_placeholder(shell: &Shell, name: &str) {
    if !cfg!(target_os = "ios") {
        return;
    }
    let Some(file) = shell.dirs().map(|d| d.notes.join(name)) else { return };
    if std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() == 0) {
        let _ = std::fs::remove_file(file);
    }
}

/// Looks for a new version. The answer is also shown to the user in a
/// native dialog, which offers to install it.
#[tauri::command]
pub async fn check_for_updates(app: AppHandle) -> Result<crate::updates::UpdateInfo, String> {
    crate::updates::check(&app, crate::updates::Asked::ByUser).await
}

/// Downloads and installs the version found by the last check, then
/// restarts the app.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    crate::updates::install(&app).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT: u16 = 4100;

    /// What the interface reads from `app_info`.
    #[test]
    fn app_info_shape() {
        let info = AppInfo {
            version: "1.2.3".into(),
            platform: "linux",
            arch: "x86_64",
            mobile: false,
            self_update: true,
            save_file: true,
        };
        let json = serde_json::to_value(info).unwrap();
        let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["arch", "mobile", "platform", "save_file", "self_update", "version"]);
        assert!(
            json["mobile"].is_boolean() && json["self_update"].is_boolean() && json["save_file"].is_boolean()
        );
    }

    /// What the interface reads from `check_for_updates`.
    #[test]
    fn check_for_updates_shape() {
        let none = serde_json::to_value(crate::updates::UpdateInfo::default()).unwrap();
        assert_eq!(none, serde_json::json!({ "available": false }));
        let found = crate::updates::UpdateInfo {
            available: true,
            version: Some("1.2.4".into()),
            notes: Some("Fixes.".into()),
        };
        assert_eq!(
            serde_json::to_value(found).unwrap(),
            serde_json::json!({ "available": true, "version": "1.2.4", "notes": "Fixes." })
        );
    }

    #[test]
    fn open_external_arguments() {
        assert!(external_target("https://example.org/page").is_ok());
        assert!(external_target("mailto:ada@example.org").is_ok());
        for refused in ["", "file:///etc/passwd", "javascript:alert(1)", "memex://connect", "calc.exe"] {
            assert!(external_target(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn reveal_path_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("Memex");
        std::fs::create_dir_all(notes.join("agency")).unwrap();
        let roots = [notes.clone()];
        assert!(revealable(notes.join("agency").to_str().unwrap(), &roots).is_ok());
        for refused in ["", "agency", "/", "/etc", dir.path().to_str().unwrap()] {
            assert!(revealable(refused, &roots).is_err(), "{refused}");
        }
        assert!(revealable(notes.join("agency/../..").to_str().unwrap(), &roots).is_err());
        // Before the core has started there is no folder to reveal.
        assert!(revealable(notes.to_str().unwrap(), &[]).is_err());
    }

    #[test]
    fn save_file_arguments() {
        let url = "http://127.0.0.1:4100/api/v1/brains/agency/files/docs/plan.pdf?download=1";
        let (target, name) = save_request(url, "plan.pdf", PORT).unwrap();
        assert_eq!(target.as_str(), url);
        assert_eq!(name, "plan.pdf");
        // The name never carries a directory to the save dialog.
        assert_eq!(save_request(url, "../../etc/cron.d/x", PORT).unwrap().1, "_.._etc_cron.d_x");
        assert!(save_request(url, "", PORT).is_err());
        assert!(save_request(url, "..", PORT).is_err());
        for refused in [
            "",
            "/api/v1/brains/agency/files/docs/plan.pdf",
            "http://127.0.0.1:4101/api/v1/brains/agency/files/docs/plan.pdf",
            "https://example.org/api/v1/brains/agency/files/docs/plan.pdf",
            "http://127.0.0.1:4100/api/v1/me",
            "http://127.0.0.1:4100/api/v1/brains/../me",
            "http://127.0.0.1:4100/desktop/enter?secret=x",
        ] {
            assert!(save_request(refused, "plan.pdf", PORT).is_err(), "{refused}");
        }
    }

    /// `pick_folder`, `check_for_updates` and `install_update` take no
    /// argument: nothing a page sends can reach them. This pins the list
    /// of commands that do, so that a new one gets its own test here.
    #[test]
    fn commands_with_arguments() {
        let source = include_str!("commands.rs");
        let with_arguments: Vec<&str> = NAMES
            .iter()
            .copied()
            .filter(|name| {
                let signature = source.split(&format!("fn {name}(")).nth(1).unwrap();
                let signature = signature.split(')').next().unwrap();
                signature.contains(": String")
            })
            .collect();
        assert_eq!(with_arguments, ["open_external", "reveal_path", "save_file"]);
    }
}
