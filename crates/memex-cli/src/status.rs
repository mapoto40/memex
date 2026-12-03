//! `memex status`.

use crate::config::{Config, TlsMode, TunnelMode};
use crate::setup::reset::instance_url;
use crate::system::System;
use crate::ui::Ui;
use crate::util;
use memex_api::hooks::{UpdateController, UpdateStatus};
use memex_store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// State of the systemd service.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ServiceState {
    Active,
    Stopped,
    /// No unit installed, or no systemd.
    NotInstalled,
}

/// Counters read from the database.
#[derive(Debug, Clone, PartialEq)]
pub struct DataInfo {
    pub users: i64,
    pub brains: usize,
    pub schema_version: i64,
    pub size: u64,
}

/// Everything `memex status` shows.
#[derive(Debug, Clone)]
pub struct Status {
    pub version: String,
    pub service: ServiceState,
    pub config_path: PathBuf,
    pub config_found: bool,
    pub config: Config,
    pub url: String,
    /// `None` when there is no database yet.
    pub data: Option<DataInfo>,
    pub update: Option<UpdateStatus>,
    /// Semantic search, when there is a database to read it from.
    pub semantic: Option<crate::model::ModelStatus>,
    pub health_url: String,
    pub healthy: bool,
}

/// URL of the health endpoint as seen from this machine.
pub fn health_url(config: &Config) -> String {
    if config.tls.mode == TlsMode::Acme && !config.tls.domain.is_empty() {
        return format!("https://{}/health", config.tls.domain);
    }
    format!("http://127.0.0.1:{}/health", config.listen.port())
}

/// Collects the status. Never fails: what cannot be read is left out.
pub fn gather(sys: &dyn System, config: &Config, config_path: &Path) -> Status {
    let service =
        if sys.which("systemctl").is_none() || !sys.exists(Path::new(crate::setup::systemd::UNIT_PATH)) {
            ServiceState::NotInstalled
        } else if crate::setup::systemd::is_active(sys) {
            ServiceState::Active
        } else {
            ServiceState::Stopped
        };
    let db = config.data_dir.join("memex.db");
    let store = if db.exists() { Store::open(&db).ok().map(Arc::new) } else { None };
    let data = store.as_ref().and_then(|store| {
        Some(DataInfo {
            users: store.count_users().ok()?,
            brains: store.list_brains().ok()?.len(),
            schema_version: store.schema_version().ok()?,
            size: util::dir_size(&config.data_dir),
        })
    });
    let update = store.as_ref().map(|store| {
        let options = crate::update::UpdateOptions {
            binary_path: service_binary(config),
            ..crate::update::UpdateOptions::default()
        };
        crate::update::Updater::new(store.clone(), options).status()
    });
    let url = instance_url(config, store.as_deref());
    let semantic = store.as_ref().map(|store| crate::model::status(store, &config.data_dir));
    drop(store);
    util::chown_db_like(&config.data_dir);
    let health_url = health_url(config);
    Status {
        version: crate::VERSION.to_string(),
        service,
        config_path: config_path.to_path_buf(),
        config_found: sys.exists(config_path),
        config: config.clone(),
        url,
        data,
        update,
        semantic,
        healthy: sys.http_ok(&health_url),
        health_url,
    }
}

/// The binary the service runs: `<data_dir>/bin/memex` when installed by
/// the installer, else the running executable.
pub fn service_binary(config: &Config) -> PathBuf {
    let installed = config.data_dir.join("bin/memex");
    if installed.exists() {
        installed
    } else {
        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("memex"))
    }
}

/// One-line description of how the instance is exposed.
fn access_summary(config: &Config, ui: Ui) -> String {
    let key = match (config.tunnel.mode, config.tls.mode, config.trusted_proxy) {
        (TunnelMode::Quick, _, _) => "cli-status-access-quick",
        (TunnelMode::Named, _, _) => "cli-status-access-named",
        (TunnelMode::Off, TlsMode::Acme, _) => "cli-status-access-acme",
        (TunnelMode::Off, TlsMode::Off, true) => "cli-status-access-proxy",
        (TunnelMode::Off, TlsMode::Off, false) => "cli-status-access-direct",
    };
    ui.ta(key, &[("listen", &config.listen.to_string())])
}

/// Renders the status as text.
pub fn render(status: &Status, ui: Ui) -> String {
    let mut lines = vec![ui.ta("cli-status-version", &[("version", &status.version)])];
    let service = match status.service {
        ServiceState::Active => "cli-status-service-active",
        ServiceState::Stopped => "cli-status-service-stopped",
        ServiceState::NotInstalled => "cli-status-service-none",
    };
    lines.push(ui.t(service));
    let config_key = if status.config_found { "cli-status-config" } else { "cli-status-config-missing" };
    lines.push(ui.ta(config_key, &[("path", &status.config_path.to_string_lossy())]));
    lines.push(access_summary(&status.config, ui));
    lines.push(ui.ta("cli-status-url", &[("url", &status.url)]));
    if status.config.tunnel.mode == TunnelMode::Quick {
        lines.push(ui.t("cli-status-url-changes"));
    }
    match &status.data {
        Some(data) => {
            lines.push(ui.ta(
                "cli-status-data",
                &[
                    ("path", &status.config.data_dir.to_string_lossy()),
                    ("size", &util::human_size(data.size)),
                ],
            ));
            lines.push(ui.ta(
                "cli-status-counts",
                &[("users", &data.users.to_string()), ("brains", &data.brains.to_string())],
            ));
            lines.push(ui.ta("cli-status-schema", &[("version", &data.schema_version.to_string())]));
        }
        None => {
            lines.push(ui.ta("cli-status-no-data", &[("path", &status.config.data_dir.to_string_lossy())]))
        }
    }
    if let Some(update) = &status.update {
        lines.push(ui.ta("cli-status-update-mode", &[("mode", &update.mode)]));
        match (&update.latest, update.available) {
            (Some(latest), true) => lines.push(ui.ta("cli-status-update-available", &[("version", latest)])),
            (Some(_), false) => lines.push(ui.t("cli-status-update-current")),
            (None, _) => lines.push(ui.t("cli-status-update-unknown")),
        }
    }
    if let Some(semantic) = &status.semantic {
        lines.push(crate::model::status_line(semantic, ui));
    }
    let health = if status.healthy { "cli-status-health-ok" } else { "cli-status-health-down" };
    lines.push(ui.ta(health, &[("url", &status.health_url)]));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::fake::FakeSystem;

    #[test]
    fn status_of_an_installed_instance_and_of_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ui = Ui { lang: "en" };
        let mut config = Config { data_dir: dir.path().join("data"), ..Config::default() };

        // Nothing installed.
        let sys = FakeSystem::new(false);
        let status = gather(&sys, &config, Path::new("/etc/memex/config.toml"));
        assert_eq!(status.service, ServiceState::NotInstalled);
        assert!(status.data.is_none() && !status.healthy && !status.config_found);
        let text = render(&status, ui);
        assert!(text.contains("No data yet"), "{text}");
        assert!(!dir.path().join("data").exists(), "status must not create anything");

        // A running quick-tunnel instance.
        config.tunnel.mode = TunnelMode::Quick;
        let service = memex_service::Service::open(&config.data_dir).unwrap();
        service.store.set_setting("public_url", "https://abc.trycloudflare.com").unwrap();
        service.store.set_setting("update_mode", "auto").unwrap();
        drop(service);
        let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
        sys.put_file(crate::setup::systemd::UNIT_PATH, "unit");
        sys.put_file("/etc/memex/config.toml", "");
        sys.healthy.lock().unwrap().insert("http://127.0.0.1:8787/health".into());
        let status = gather(&sys, &config, Path::new("/etc/memex/config.toml"));
        assert_eq!(status.service, ServiceState::Active);
        assert_eq!(status.url, "https://abc.trycloudflare.com");
        assert!(status.healthy);
        let data = status.data.clone().unwrap();
        assert_eq!((data.users, data.brains), (0, 0));
        assert!(data.schema_version >= 1 && data.size > 0);
        let text = render(&status, ui);
        for expected in [
            concat!("Memex ", env!("CARGO_PKG_VERSION")),
            "running",
            "https://abc.trycloudflare.com",
            "changes every time",
            "Users: 0",
            "Updates: auto",
            "Semantic search: off",
            "answers",
        ] {
            assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
        }
        let french = render(&status, Ui { lang: "fr" });
        assert!(french.contains("Utilisateurs") && french != text, "{french}");

        sys.respond("systemctl is-active", 3, "");
        assert_eq!(gather(&sys, &config, Path::new("/x")).service, ServiceState::Stopped);
    }
}
