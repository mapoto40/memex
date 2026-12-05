//! What the app remembers between launches, besides the token.

use anyhow::{Context, Result};
use memex_core::User;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Persisted in `desktop.json` in the application data folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Settings {
    /// The server of the current (or last) connection.
    pub server_url: Option<String>,
    /// The account of the current (or last) connection, as the server
    /// described it. Kept after a disconnect that leaves the replicas in
    /// place, to tell whether a later connection is the same account.
    pub user: Option<User>,
    pub connected: bool,
    /// Local mode: the brains of the local instance belong to no server.
    /// `user` is then the identity of this device and `server_url` is
    /// empty.
    #[serde(default)]
    pub local: bool,
    /// Local brains being handed to the server in `server_url`, until
    /// every one of them has become a replica. Finished at the next start
    /// if the app stopped in the middle.
    #[serde(default)]
    pub adopting: Vec<Adoption>,
    /// Where replicas live; `None` means the default folder.
    pub local_folder: Option<PathBuf>,
    /// Stable identifier of this installation in the user's device list.
    #[serde(default)]
    pub device_id: String,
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
    pub fn load(path: &Path) -> Settings {
        // An unreadable file is treated as a first launch: the worst case is
        // connecting again, and the replicas on disk are reconciled.
        std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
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
}
