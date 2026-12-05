//! What the app remembers between launches, besides the token.

use anyhow::{Context, Result};
use memex_core::User;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Persisted in `desktop.json` in the application data folder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Settings {
    /// Everything the app is linked to: servers, and this device alone.
    #[serde(default)]
    pub spaces: Vec<SpaceSettings>,
    /// The space the window shows.
    #[serde(default)]
    pub current: Option<String>,
    /// Brains being copied from one space to another.
    #[serde(default)]
    pub transfers: Vec<Transfer>,
    /// The notes folder; `None` means the default one.
    pub local_folder: Option<PathBuf>,
    /// Stable identifier of this installation in the user's device list.
    #[serde(default)]
    pub device_id: String,
    /// The Local space: access for AI assistants.
    #[serde(default)]
    pub ai: AiSettings,
}

/// One space: an account on a server, or the notes of this device alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SpaceSettings {
    pub id: String,
    /// What the switcher shows.
    pub name: String,
    /// Folder of the space inside the notes folder, never renamed. Empty
    /// for the space of an install made before spaces existed: its brains
    /// stay directly in the notes folder and its internals where they
    /// were.
    pub folder: String,
    /// `None`: the Local space, which belongs to no server.
    pub server_url: Option<String>,
    /// The account, as the server described it; for the Local space, the
    /// identity of this device. Kept while signed out: only this account
    /// may sign in to the space again.
    pub user: Option<User>,
    /// Signed in. Always false for the Local space.
    #[serde(default)]
    pub connected: bool,
    /// Local brains that were being handed to the server when the app
    /// last ran a version without spaces; finished at the next start.
    #[serde(default)]
    pub adopting: Vec<Adoption>,
    /// The space is being removed: the folder, in the notes folder, that
    /// receives its files. Finished at the next start if cut short.
    #[serde(default)]
    pub removing: Option<String>,
}

impl SpaceSettings {
    pub fn is_local(&self) -> bool {
        self.server_url.is_none()
    }

    /// The space of an install made before spaces existed.
    pub fn is_flat(&self) -> bool {
        self.folder.is_empty()
    }

    /// Where the brains of the space are, one folder each.
    pub fn brains_dir(&self, notes: &Path) -> PathBuf {
        if self.is_flat() {
            notes.to_path_buf()
        } else {
            notes.join(&self.folder)
        }
    }

    /// Where the token of the space is kept (file store) and what tells
    /// its keychain entry apart.
    pub fn secrets_dir(&self, app_data: &Path) -> PathBuf {
        if self.is_flat() {
            app_data.to_path_buf()
        } else {
            app_data.join("spaces").join(&self.id)
        }
    }

    /// Database, histories and indexes of the local instance of the space.
    pub fn data_dir(&self, app_data: &Path) -> PathBuf {
        self.secrets_dir(app_data).join("data")
    }

    /// State of the sync engine of the space.
    pub fn sync_dir(&self, app_data: &Path) -> PathBuf {
        self.secrets_dir(app_data).join("sync")
    }
}

/// How far the copy of a brain to another space went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// The brain exists in the target; its files are being copied there.
    Copying,
    /// Every file is in the target folder; the server has not confirmed
    /// holding them all yet.
    Uploading,
    Done,
    Failed,
}

/// A brain being copied to another space, and the brain made for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Transfer {
    pub id: String,
    pub name: String,
    pub from_space: String,
    pub from_brain: String,
    pub to_space: String,
    pub to_brain: String,
    pub to_slug: String,
    /// Take the brain out of the source space once the copy is verified.
    pub remove_source: bool,
    pub stage: Stage,
    /// Why it failed (an error code).
    #[serde(default)]
    pub error: Option<String>,
}

/// `desktop.json` as written before spaces existed: one connection.
#[derive(Debug, Default, Deserialize)]
struct Legacy {
    server_url: Option<String>,
    user: Option<User>,
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    adopting: Vec<Adoption>,
    local_folder: Option<PathBuf>,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    ai: AiSettings,
}

impl Legacy {
    /// The same install as one space. Nothing on disk changes place: the
    /// space keeps the notes folder itself and the internals as they are.
    fn into_settings(self, name_of: &dyn Fn(Option<&str>) -> String) -> Settings {
        let server_url = if self.local { None } else { self.server_url };
        let exists = self.user.is_some() && (self.local || server_url.is_some());
        let spaces: Vec<SpaceSettings> = exists
            .then(|| SpaceSettings {
                id: memex_core::new_id(),
                name: name_of(server_url.as_deref()),
                folder: String::new(),
                connected: self.connected && server_url.is_some(),
                server_url,
                user: self.user,
                adopting: self.adopting,
                removing: None,
            })
            .into_iter()
            .collect();
        Settings {
            current: spaces.first().map(|s| s.id.clone()),
            spaces,
            transfers: Vec::new(),
            local_folder: self.local_folder,
            device_id: self.device_id,
            ai: self.ai,
        }
    }
}

/// What the user chose about AI access in Local mode. Whether a tunnel
/// runs is not part of it: a tunnel never starts on its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AiSettings {
    /// The loopback endpoint for AI clients is on.
    #[serde(default)]
    pub enabled: bool,
    /// The port it listens on, kept from one launch to the next so the
    /// address given to AI clients stays valid.
    #[serde(default)]
    pub port: Option<u16>,
    /// Public host name of the user's own Cloudflare tunnel, if they set
    /// one up. Its token is kept apart, in a file only they can read.
    #[serde(default)]
    pub tunnel_hostname: Option<String>,
}

/// A local brain and the brain created for it on a server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Adoption {
    pub local_id: String,
    pub local_slug: String,
    pub remote_id: String,
    pub remote_slug: String,
    pub name: String,
}

impl Settings {
    /// Reads the settings; the second value tells that the file was
    /// written by a version without spaces and has just been converted
    /// (the caller saves it). `name_of` names a space after its server.
    pub fn load(path: &Path, name_of: &dyn Fn(Option<&str>) -> String) -> (Settings, bool) {
        // An unreadable file is treated as a first launch: the worst case is
        // connecting again. No folder of notes is touched for it.
        let Some(value) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        else {
            return (Settings::default(), false);
        };
        if value.get("spaces").is_some() {
            return (serde_json::from_value(value).unwrap_or_default(), false);
        }
        match serde_json::from_value::<Legacy>(value) {
            Ok(legacy) => (legacy.into_settings(name_of), true),
            Err(_) => (Settings::default(), false),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("the settings file has no parent folder")?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::Write::write_all(&mut tmp, &serde_json::to_vec_pretty(self)?)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error).context("cannot write the settings file")?;
        Ok(())
    }

    pub fn space(&self, id: &str) -> Option<&SpaceSettings> {
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn space_mut(&mut self, id: &str) -> Option<&mut SpaceSettings> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    pub fn local_space(&self) -> Option<&SpaceSettings> {
        self.spaces.iter().find(|s| s.is_local())
    }
}

/// A name for the folder of a new space: `wanted`, made safe as a file
/// name, and told apart from what `taken` says is in use. With
/// `never_a_slug` (a space keeps its brains directly in the notes folder)
/// the name is also one no brain folder can ever bear.
pub(crate) fn folder_name(wanted: &str, never_a_slug: bool, taken: &dyn Fn(&str) -> bool) -> String {
    let mut base = String::new();
    for c in wanted.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ' ' | '(' | ')') { c } else { '-' };
        if !(c == '-' && base.ends_with('-')) {
            base.push(c);
        }
    }
    base = base.trim_matches(|c| matches!(c, '.' | '-' | ' ')).chars().take(60).collect();
    if base.is_empty() {
        base = "Space".into();
    }
    // Brain folders are slugs: lower-case letters, digits and dashes.
    let like_a_slug = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if never_a_slug && like_a_slug(&base) {
        base.push_str(" space");
    }
    let mut name = base.clone();
    let mut n = 2;
    while taken(&name) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name_of(server: Option<&str>) -> String {
        server.unwrap_or("Local").to_string()
    }

    fn user(email: &str) -> serde_json::Value {
        serde_json::json!({
            "id": "u1", "email": email, "name": "Ada", "role": "member", "locale": "fr",
            "disabled": false, "created_at": 1
        })
    }

    #[test]
    fn ai_access_is_off_until_chosen_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        // Settings written before AI access existed.
        std::fs::write(
            &path,
            r#"{"server_url":null,"user":null,"connected":false,"local":true,"local_folder":null}"#,
        )
        .unwrap();
        let (mut settings, _) = Settings::load(&path, &name_of);
        assert_eq!(settings.ai, AiSettings::default());
        assert!(!settings.ai.enabled && settings.ai.port.is_none());

        settings.ai =
            AiSettings { enabled: true, port: Some(47821), tunnel_hostname: Some("b.example.org".into()) };
        settings.save(&path).unwrap();
        let (again, converted) = Settings::load(&path, &name_of);
        assert!(!converted);
        assert_eq!(again.ai, settings.ai);
    }

    #[test]
    fn an_install_made_before_spaces_becomes_one_space_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let app = Path::new("/app");
        let notes = Path::new("/notes");

        // Connected to a server.
        let legacy = serde_json::json!({
            "server_url": "https://memex.example.org", "user": user("ada@example.org"), "connected": true,
            "local": false, "adopting": [], "local_folder": "/elsewhere", "device_id": "d1",
            "ai": {"enabled": false}
        });
        std::fs::write(&path, legacy.to_string()).unwrap();
        let (settings, converted) = Settings::load(&path, &name_of);
        assert!(converted);
        assert_eq!(settings.spaces.len(), 1);
        let space = &settings.spaces[0];
        assert_eq!(settings.current.as_deref(), Some(space.id.as_str()));
        assert!(space.is_flat() && !space.is_local() && space.connected);
        assert_eq!(space.server_url.as_deref(), Some("https://memex.example.org"));
        assert_eq!(space.user.as_ref().unwrap().email, "ada@example.org");
        assert_eq!(settings.device_id, "d1");
        assert_eq!(settings.local_folder.as_deref(), Some(Path::new("/elsewhere")));
        // Nothing changes place.
        assert_eq!(space.brains_dir(notes), notes);
        assert_eq!(space.data_dir(app), app.join("data"));
        assert_eq!(space.sync_dir(app), app.join("sync"));
        assert_eq!(space.secrets_dir(app), app);

        // The conversion gives the same space however often it runs before
        // it is saved, but for its identifier, which nothing refers to yet.
        let (again, _) = Settings::load(&path, &name_of);
        let same = SpaceSettings { id: space.id.clone(), ..again.spaces[0].clone() };
        assert_eq!(&same, space);
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path, &name_of), (settings, false));

        // Signed out, the replicas left in place: a space nobody is signed in to.
        let mut out = legacy.clone();
        out["connected"] = false.into();
        std::fs::write(&path, out.to_string()).unwrap();
        let (settings, _) = Settings::load(&path, &name_of);
        assert!(!settings.spaces[0].connected && settings.spaces[0].user.is_some());

        // Local mode, with AI access on and a hand-over cut short.
        let local = serde_json::json!({
            "server_url": null, "user": user(""), "connected": false, "local": true,
            "local_folder": null, "device_id": "d1", "ai": {"enabled": true, "port": 47821}
        });
        std::fs::write(&path, local.to_string()).unwrap();
        let (settings, converted) = Settings::load(&path, &name_of);
        assert!(converted);
        assert!(settings.spaces[0].is_local() && settings.spaces[0].is_flat());
        assert!(!settings.spaces[0].connected);
        assert_eq!(settings.spaces[0].name, "Local");
        assert_eq!(settings.ai.port, Some(47821));
        assert!(settings.local_space().is_some());

        let mut adopting = legacy.clone();
        adopting["adopting"] = serde_json::json!([{
            "local_id": "l", "local_slug": "notes", "remote_id": "r", "remote_slug": "notes-2", "name": "Notes"
        }]);
        std::fs::write(&path, adopting.to_string()).unwrap();
        let (settings, _) = Settings::load(&path, &name_of);
        assert_eq!(settings.spaces[0].adopting.len(), 1);

        // Never connected, or disconnected with the replicas removed: no space.
        for empty in [
            serde_json::json!({"server_url": null, "user": null, "connected": false, "device_id": "d1"}),
            serde_json::json!({}),
        ] {
            std::fs::write(&path, empty.to_string()).unwrap();
            let (settings, converted) = Settings::load(&path, &name_of);
            assert!(converted && settings.spaces.is_empty() && settings.current.is_none());
        }
        // A file that cannot be read is a first launch.
        std::fs::write(&path, b"{ truncated").unwrap();
        assert_eq!(Settings::load(&path, &name_of), (Settings::default(), false));
    }

    #[test]
    fn a_new_space_lives_in_a_folder_of_its_own() {
        let app = Path::new("/app");
        let space = SpaceSettings {
            id: "s1".into(),
            name: "Team".into(),
            folder: "memex.example.org".into(),
            server_url: Some("https://memex.example.org".into()),
            user: None,
            connected: true,
            adopting: Vec::new(),
            removing: None,
        };
        assert_eq!(space.brains_dir(Path::new("/notes")), Path::new("/notes/memex.example.org"));
        assert_eq!(space.data_dir(app), Path::new("/app/spaces/s1/data"));
        assert_eq!(space.sync_dir(app), Path::new("/app/spaces/s1/sync"));
        assert_eq!(space.secrets_dir(app), Path::new("/app/spaces/s1"));
    }

    #[test]
    fn space_folders_have_plain_distinct_names() {
        let free = |_: &str| false;
        assert_eq!(folder_name("Local", false, &free), "Local");
        assert_eq!(folder_name("memex.example.org", false, &free), "memex.example.org");
        assert_eq!(folder_name("127.0.0.1:8080", false, &free), "127.0.0.1-8080");
        assert_eq!(folder_name("[::1]:9000", false, &free), "1-9000");
        assert_eq!(folder_name("../..", false, &free), "Space");
        assert_eq!(folder_name("a/b\\c:d", false, &free), "a-b-c-d");
        let taken = |name: &str| matches!(name, "Local" | "Local 2");
        assert_eq!(folder_name("Local", false, &taken), "Local 3");
        // Next to brains kept directly in the notes folder, a space never
        // bears a name a brain could take, whatever the case of letters.
        assert_eq!(folder_name("Local", true, &free), "Local space");
        assert_eq!(folder_name("localhost-8080", true, &free), "localhost-8080 space");
        assert_eq!(folder_name("memex.example.org", true, &free), "memex.example.org");
        let taken = |name: &str| name == "Local space";
        assert_eq!(folder_name("Local", true, &taken), "Local space 2");
        for name in ["Local space", "memex.example.org", "Local space 2"] {
            assert_ne!(memex_core::slugify(name), name.to_lowercase());
        }
    }
}
