//! `memex uninstall`: removes what `memex install` created, and nothing else.

use super::manifest::Manifest;
use super::plan::LINK_PATH;
use super::systemd;
use crate::system::System;
use crate::util::with_suffix;
use crate::{SERVICE_NAME, SERVICE_USER};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// What an uninstallation did.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// The data directory was kept and is here.
    pub kept_data: Option<PathBuf>,
    /// No installation manifest was found: only the default files were removed.
    pub manifest_missing: bool,
}

/// Removes the service, the binary, the reverse-proxy configuration created
/// by the installer and, with `purge`, the data and the configuration.
/// nginx, Apache, certbot and their certificates are never removed.
pub fn uninstall(sys: &dyn System, data_dir: &Path, config_path: &Path, purge: bool) -> Result<Report> {
    let manifest = Manifest::load(sys, data_dir);
    let mut report = Report { manifest_missing: manifest.is_none(), ..Report::default() };
    let manifest = manifest.unwrap_or_else(|| Manifest {
        unit: Some(PathBuf::from(systemd::UNIT_PATH)),
        link: Some(PathBuf::from(LINK_PATH)),
        binary: Some(data_dir.join("bin/memex")),
        ..Manifest::default()
    });

    // Service.
    if let Some(unit) = &manifest.unit {
        if sys.which("systemctl").is_some() {
            // Fails when the unit is already gone: not a problem.
            sys.run(&["systemctl", "disable", "--now", SERVICE_NAME]);
        }
        sys.remove(unit)?;
        if sys.which("systemctl").is_some() {
            sys.run(&["systemctl", "daemon-reload"]);
        }
    }

    // Reverse proxy: remove our files, put back what was there before.
    if !manifest.proxy_files.is_empty() {
        if manifest.proxy.as_deref() == Some("apache2") {
            sys.run(&["a2dissite", "memex"]);
        }
        for file in &manifest.proxy_files {
            sys.remove(file)?;
            let backup = with_suffix(file, ".memex.bak");
            if sys.exists(&backup) {
                sys.rename(&backup, file)?;
            }
        }
        if let Some(service) = &manifest.proxy {
            let test: &[&str] = match service.as_str() {
                "nginx" => &["nginx", "-t"],
                "apache2" => &["apache2ctl", "configtest"],
                _ => &["apachectl", "configtest"],
            };
            // Only reload a configuration that is valid without our site.
            if sys.run(test).ok() {
                sys.run(&["systemctl", "reload", service]);
            }
        }
    }

    // Binaries.
    if let Some(link) = &manifest.link {
        sys.remove(link)?;
    }
    if let Some(cloudflared) = &manifest.cloudflared {
        sys.remove(cloudflared)?;
    }
    if let Some(binary) = &manifest.binary {
        sys.remove(binary)?;
        sys.remove(&with_suffix(binary, ".previous"))?;
    }
    sys.remove(&Manifest::path(data_dir))?;

    if purge {
        sys.remove_dir_all(data_dir)?;
        sys.remove(config_path)?;
        sys.remove(&with_suffix(config_path, ".memex.bak"))?;
        if config_path.parent() == Some(Path::new("/etc/memex")) {
            sys.remove_dir_all(Path::new("/etc/memex"))?;
        }
        if manifest.created_user {
            sys.run(&["userdel", SERVICE_USER]);
        }
    } else if sys.exists(data_dir) {
        report.kept_data = Some(data_dir.to_path_buf());
    }
    Ok(report)
}
