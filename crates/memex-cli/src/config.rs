//! Server configuration file (`/etc/memex/config.toml`).
//!
//! Only what is needed to *start* the server lives here; everything else is
//! stored in the database and edited from the app.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/memex/config.toml";
pub const DEFAULT_DATA_DIR: &str = "/var/lib/memex";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Where the database, brains, history and search index are stored.
    pub data_dir: PathBuf,
    /// Address the HTTP server binds to.
    pub listen: SocketAddr,
    /// Public base URL (`https://brain.example.com`). Left empty in quick
    /// tunnel mode, where it is discovered at runtime.
    pub public_url: String,
    /// Trust `X-Forwarded-*` headers (set when behind nginx, Apache or a tunnel).
    pub trusted_proxy: bool,
    pub tls: TlsConfig,
    pub tunnel: TunnelConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TlsConfig {
    pub mode: TlsMode,
    /// Domain to request a certificate for (ACME mode).
    pub domain: String,
    /// Contact e-mail given to the certificate authority.
    pub email: String,
    /// Use the Let's Encrypt staging environment (for tests).
    pub staging: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    /// Plain HTTP (direct, or TLS is terminated by a reverse proxy or tunnel).
    #[default]
    Off,
    /// Built-in HTTPS with automatic Let's Encrypt certificates.
    Acme,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct TunnelConfig {
    pub mode: TunnelMode,
    /// Token of a named Cloudflare tunnel (permanent mode).
    pub token: String,
    /// Path to the `cloudflared` binary.
    pub cloudflared: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TunnelMode {
    #[default]
    Off,
    /// Cloudflare Quick Tunnel: no account, the URL changes at every start.
    Quick,
    /// Named Cloudflare tunnel with a stable hostname.
    Named,
}

static ACTIVE_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Records which configuration file this process was started with
/// (`memex serve --config …`). Only the first call has an effect.
pub fn set_active_path(path: &Path) {
    let _ = ACTIVE_PATH.set(path.to_path_buf());
}

/// The configuration file this process was started with, when it exists.
/// Used to include it in automatic backups.
pub fn active_path() -> Option<PathBuf> {
    ACTIVE_PATH.get().filter(|p| p.exists()).cloned()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            listen: SocketAddr::from(([127, 0, 0, 1], 8787)),
            public_url: String::new(),
            trusted_proxy: false,
            tls: TlsConfig::default(),
            tunnel: TunnelConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read configuration file {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("invalid configuration file {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    /// The URL to show when no public URL is configured.
    pub fn local_url(&self) -> String {
        let scheme = if self.tls.mode == TlsMode::Acme { "https" } else { "http" };
        format!("{scheme}://{}", self.listen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let c: Config = toml::from_str("listen = \"0.0.0.0:80\"\n[tunnel]\nmode = \"quick\"\n").unwrap();
        assert_eq!(c.tunnel.mode, TunnelMode::Quick);
        assert_eq!(c.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), c);
    }
}
