//! `memex reset`: recover access to an instance, or erase it.

use super::systemd;
use crate::config::Config;
use crate::system::System;
use anyhow::{anyhow, bail, Context, Result};
use memex_core::{Role, User};
use memex_service::Service;
use memex_store::Store;
use std::path::{Path, PathBuf};

/// Best known base URL of the instance: the configured one, else the one the
/// server announced (quick tunnel), else the local address.
pub fn instance_url(config: &Config, store: Option<&Store>) -> String {
    if !config.public_url.is_empty() {
        return config.public_url.trim_end_matches('/').to_string();
    }
    if let Some(url) =
        store.and_then(|s| s.get_setting("public_url").ok().flatten()).filter(|u| !u.is_empty())
    {
        return url.trim_end_matches('/').to_string();
    }
    let mut addr = config.listen;
    if addr.ip().is_unspecified() {
        addr.set_ip(std::net::IpAddr::from([127, 0, 0, 1]));
    }
    let scheme = if config.tls.mode == crate::config::TlsMode::Acme { "https" } else { "http" };
    format!("{scheme}://{addr}")
}

/// Active administrators, oldest first.
pub fn administrators(store: &Store) -> Result<Vec<User>> {
    let mut admins: Vec<User> =
        store.list_users()?.into_iter().filter(|u| u.role == Role::Admin && !u.disabled).collect();
    admins.sort_by_key(|u| u.created_at);
    Ok(admins)
}

/// Creates a single-use password-reset link for an administrator.
pub fn password_link(store: &Store, config: &Config, admin: &User) -> Result<String> {
    let token = memex_auth::accounts::create_password_reset(store, &admin.id)?;
    Ok(format!("{}/reset-password?token={token}", instance_url(config, Some(store))))
}

/// The link that creates the first administrator.
pub fn setup_link(url: &str, key: &str) -> String {
    format!("{}/setup?key={key}", url.trim_end_matches('/'))
}

/// Result of erasing an instance.
#[derive(Debug)]
pub struct Erased {
    /// Backup taken before erasing.
    pub backup: Option<PathBuf>,
    /// Key to set the instance up again.
    pub admin_key: String,
}

/// Deletes every brain, user and setting, then prepares a fresh instance.
/// The binary, the configuration and existing backups are kept.
pub fn erase(sys: &dyn System, config: &Config, config_path: &Path, take_backup: bool) -> Result<Erased> {
    let data_dir = &config.data_dir;
    if !data_dir.join("memex.db").exists() {
        bail!("there is no Memex data in {}", data_dir.display());
    }
    let backup = if take_backup {
        let store = Store::open(&data_dir.join("memex.db"))?;
        let output = data_dir.join("backups").join(format!("pre-erase-{}.tar.gz", crate::util::timestamp()));
        let config_file = config_path.exists().then_some(config_path);
        crate::backup::create(&store, data_dir, config_file, &output)
            .context("cannot take the backup; nothing was erased")?;
        Some(output)
    } else {
        None
    };

    let was_active = systemd::is_active_for(sys, config_path);
    if was_active {
        systemd::systemctl(sys, "stop")?;
    }
    for file in ["memex.db", "memex.db-wal", "memex.db-shm", crate::update::PENDING_FILE] {
        match std::fs::remove_file(data_dir.join(file)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!("cannot remove {file}: {e}")),
        }
    }
    for dir in ["brains", "history", "index", "trash"] {
        match std::fs::remove_dir_all(data_dir.join(dir)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!("cannot remove {dir}: {e}")),
        }
    }
    let admin_key = {
        let service = Service::open(data_dir)?;
        memex_auth::accounts::create_admin_key(&service.store)?
    };
    for item in ["memex.db", "memex.db-wal", "memex.db-shm", "brains", "history", "index", "trash", "backups"]
    {
        crate::util::chown_tree_like(&data_dir.join(item), data_dir)?;
    }
    if was_active {
        systemd::systemctl(sys, "start")?;
    }
    Ok(Erased { backup, admin_key })
}
