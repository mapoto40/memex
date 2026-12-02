//! `<data_dir>/install-manifest.json`: what `memex install` created on this
//! machine, so that `memex uninstall` removes exactly that and nothing else.

use crate::system::System;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "install-manifest.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Manifest {
    /// Version of Memex that performed the installation.
    pub version: String,
    pub installed_at: i64,
    /// `ip`, `domain`, `tunnel-quick` or `tunnel-named`.
    pub mode: String,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    /// The installed binary (`<data_dir>/bin/memex`), when it was copied there.
    pub binary: Option<PathBuf>,
    /// The `/usr/local/bin/memex` symlink.
    pub link: Option<PathBuf>,
    /// The systemd unit file.
    pub unit: Option<PathBuf>,
    /// Service of the reverse proxy that was configured (`nginx`, `apache2`, `httpd`).
    pub proxy: Option<String>,
    /// Reverse-proxy files and links created by the installer.
    pub proxy_files: Vec<PathBuf>,
    /// `cloudflared`, only when the installer downloaded it.
    pub cloudflared: Option<PathBuf>,
    /// The `memex` system user was created by the installer.
    pub created_user: bool,
}

impl Manifest {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    pub fn load(sys: &dyn System, data_dir: &Path) -> Option<Manifest> {
        let bytes = sys.read(&Self::path(data_dir)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, sys: &dyn System) -> Result<()> {
        sys.write(&Self::path(&self.data_dir), &serde_json::to_vec_pretty(self)?, 0o644)
    }
}
