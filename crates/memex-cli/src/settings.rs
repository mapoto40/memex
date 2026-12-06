//! `memex config`: the settings an administrator changes after installing.
//!
//! Two places hold them. The configuration file has what the server needs
//! to start, so changing it takes a restart. The database has what the web
//! app also edits (through the same rules, see [`memex_api::admin`]); the
//! running server reads it on every use, so those changes apply at once.
//! How the instance is reached (port, domain, tunnel) is decided by
//! `memex install` and shown here read-only.

use crate::commands::Context;
use crate::config::{Config, TlsMode, TunnelMode};
use crate::front::{self, Field, Form};
use crate::setup::{systemd, wizard};
use crate::system::System;
use crate::ui::Ui;
use crate::util;
use anyhow::{anyhow, bail, Context as _, Result};
use memex_api::admin;
use memex_store::Store;
use std::path::Path;

/// Subcommands of `memex config`.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum ConfigCommand {
    /// Show every setting and where it is stored.
    Show,
    /// Print the value of one setting.
    Get {
        /// Name of the setting, as listed by `memex config show`.
        key: String,
    },
    /// Change a setting.
    Set {
        /// Name of the setting, as listed by `memex config show`.
        key: String,
        /// New value (an empty string clears it).
        value: String,
        /// Restart the service right away when the change needs it.
        #[arg(long)]
        restart: bool,
    },
}

/// A setting that can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    PublicUrl,
    TrustedProxy,
    TlsEmail,
    UpdateMode,
    InstanceName,
    AllowMemberBrains,
    Registration,
    MaxAccounts,
    MaxBrainsPerMember,
    MaxStorageMbPerMember,
    TrashRetentionDays,
    BrainEncryption,
    TermsUrl,
    PrivacyUrl,
    LoginAttempts,
    LoginAccountAttempts,
    LoginWindowMinutes,
}

/// Where a setting is stored, which decides when a change applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Read when the server starts.
    File,
    /// Read by the running server every time it is needed.
    Database,
}

/// How a setting is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Text,
    Choice(&'static [&'static str]),
}

const BOOLEANS: &[&str] = &["true", "false"];

impl Key {
    pub const ALL: [Key; 17] = [
        Key::PublicUrl,
        Key::UpdateMode,
        Key::InstanceName,
        Key::AllowMemberBrains,
        Key::Registration,
        Key::MaxAccounts,
        Key::MaxBrainsPerMember,
        Key::MaxStorageMbPerMember,
        Key::TrashRetentionDays,
        Key::BrainEncryption,
        Key::TermsUrl,
        Key::PrivacyUrl,
        Key::LoginAttempts,
        Key::LoginAccountAttempts,
        Key::LoginWindowMinutes,
        Key::TrustedProxy,
        Key::TlsEmail,
    ];

    /// Name on the command line; file settings use their TOML path.
    pub fn name(self) -> &'static str {
        match self {
            Key::PublicUrl => "public_url",
            Key::TrustedProxy => "trusted_proxy",
            Key::TlsEmail => "tls.email",
            Key::UpdateMode => "update_mode",
            Key::InstanceName => "instance_name",
            Key::AllowMemberBrains => "allow_member_brains",
            Key::Registration => "registration",
            Key::MaxAccounts => "max_accounts",
            Key::MaxBrainsPerMember => "max_brains_per_member",
            Key::MaxStorageMbPerMember => "max_storage_mb_per_member",
            Key::TrashRetentionDays => "trash_retention_days",
            Key::BrainEncryption => memex_core::BRAIN_ENCRYPTION,
            Key::TermsUrl => "terms_url",
            Key::PrivacyUrl => "privacy_url",
            Key::LoginAttempts => admin::LOGIN_ATTEMPTS,
            Key::LoginAccountAttempts => admin::LOGIN_ACCOUNT_ATTEMPTS,
            Key::LoginWindowMinutes => admin::LOGIN_WINDOW_MINUTES,
        }
    }

    pub fn from_name(name: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|key| key.name() == name.trim())
    }

    /// Translation key of the label shown in the menu.
    pub fn label_key(self) -> &'static str {
        match self {
            Key::PublicUrl => "cli-config-public-url",
            Key::TrustedProxy => "cli-config-trusted-proxy",
            Key::TlsEmail => "cli-config-tls-email",
            Key::UpdateMode => "cli-config-update-mode",
            Key::InstanceName => "cli-config-instance-name",
            Key::AllowMemberBrains => "cli-config-allow-member-brains",
            Key::Registration => "cli-config-registration",
            Key::MaxAccounts => "cli-config-max-accounts",
            Key::MaxBrainsPerMember => "cli-config-max-brains",
            Key::MaxStorageMbPerMember => "cli-config-max-storage",
            Key::TrashRetentionDays => "cli-config-trash-retention",
            Key::BrainEncryption => "cli-config-brain-encryption",
            Key::TermsUrl => "cli-config-terms-url",
            Key::PrivacyUrl => "cli-config-privacy-url",
            Key::LoginAttempts => "cli-config-login-attempts",
            Key::LoginAccountAttempts => "cli-config-login-account-attempts",
            Key::LoginWindowMinutes => "cli-config-login-window",
        }
    }

    /// Translation key of the explanation shown next to the label.
    pub fn help_key(self) -> &'static str {
        match self {
            Key::PublicUrl => "cli-config-public-url-help",
            Key::TrustedProxy => "cli-config-trusted-proxy-help",
            Key::TlsEmail => "cli-config-tls-email-help",
            Key::UpdateMode => "cli-config-update-mode-help",
            Key::InstanceName => "cli-config-instance-name-help",
            Key::AllowMemberBrains => "cli-config-allow-member-brains-help",
            Key::Registration => "cli-config-registration-help",
            Key::MaxAccounts => "cli-config-max-accounts-help",
            Key::MaxBrainsPerMember => "cli-config-max-brains-help",
            Key::MaxStorageMbPerMember => "cli-config-max-storage-help",
            Key::TrashRetentionDays => "cli-config-trash-retention-help",
            Key::BrainEncryption => "cli-config-brain-encryption-help",
            Key::TermsUrl => "cli-config-terms-url-help",
            Key::PrivacyUrl => "cli-config-privacy-url-help",
            Key::LoginAttempts => "cli-config-login-attempts-help",
            Key::LoginAccountAttempts => "cli-config-login-account-attempts-help",
            Key::LoginWindowMinutes => "cli-config-login-window-help",
        }
    }

    pub fn origin(self) -> Origin {
        match self {
            Key::PublicUrl | Key::TrustedProxy | Key::TlsEmail => Origin::File,
            _ => Origin::Database,
        }
    }

    pub fn input(self) -> Input {
        match self {
            Key::TrustedProxy | Key::AllowMemberBrains => Input::Choice(BOOLEANS),
            Key::UpdateMode => Input::Choice(admin::UPDATE_MODES),
            Key::Registration => Input::Choice(admin::REGISTRATION_MODES),
            Key::BrainEncryption => Input::Choice(admin::ENCRYPTION_MODES),
            _ => Input::Text,
        }
    }

    /// Name of the database setting behind a limit or a link.
    fn limit(self) -> Option<&'static str> {
        matches!(self, Key::MaxAccounts | Key::MaxBrainsPerMember | Key::MaxStorageMbPerMember)
            .then(|| self.name())
    }

    /// `(default, smallest, largest)` of a setting that bounds failed
    /// sign-ins.
    fn login(self) -> Option<(i64, i64, i64)> {
        matches!(self, Key::LoginAttempts | Key::LoginAccountAttempts | Key::LoginWindowMinutes)
            .then(|| admin::login_setting_range(self.name()))
            .flatten()
    }

    fn link(self) -> Option<&'static str> {
        matches!(self, Key::TermsUrl | Key::PrivacyUrl).then(|| self.name())
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "oui" => Some(true),
        "false" | "no" | "off" | "0" | "non" => Some(false),
        _ => None,
    }
}

/// A public base URL: `http(s)://host[:port]`, nothing after it. The app
/// builds its links by appending paths to it.
fn normalize_url(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return Some(String::new());
    }
    let url = url::Url::parse(raw).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none();
    plain.then(|| url.origin().ascii_serialization())
}

/// Checks a value typed for `key` and returns the form that is stored, or
/// the translated reason why it is refused.
pub fn normalize(key: Key, raw: &str, ui: Ui) -> Result<String, String> {
    let raw = raw.trim();
    match key {
        Key::PublicUrl => normalize_url(raw).ok_or_else(|| ui.t("cli-config-error-url")),
        Key::TrustedProxy | Key::AllowMemberBrains => {
            parse_bool(raw).map(|b| b.to_string()).ok_or_else(|| ui.t("cli-config-error-bool"))
        }
        Key::TlsEmail if raw.is_empty() => Ok(String::new()),
        Key::TlsEmail => memex_notify::validate_address(memex_notify::AddressKind::Email, raw)
            .map_err(|_| ui.t("cli-config-error-email")),
        Key::UpdateMode | Key::Registration | Key::BrainEncryption => {
            let Input::Choice(modes) = key.input() else { unreachable!("all three are choices") };
            let mode = raw.to_lowercase();
            if modes.contains(&mode.as_str()) {
                Ok(mode)
            } else {
                Err(ui.ta("cli-config-error-choice", &[("choices", &modes.join(", "))]))
            }
        }
        Key::MaxAccounts | Key::MaxBrainsPerMember | Key::MaxStorageMbPerMember | Key::TrashRetentionDays => {
            let max =
                if key == Key::TrashRetentionDays { admin::TRASH_RETENTION_MAX } else { admin::LIMIT_MAX };
            let number = if raw.is_empty() { Some(0) } else { raw.parse::<i64>().ok() };
            number
                .filter(|n| (0..=max).contains(n))
                .map(|n| n.to_string())
                .ok_or_else(|| ui.t("cli-config-error-number"))
        }
        Key::LoginAttempts | Key::LoginAccountAttempts | Key::LoginWindowMinutes => {
            let (default, min, max) = key.login().expect("a sign-in setting");
            // Nothing typed puts the default back.
            let number = if raw.is_empty() { Some(default) } else { raw.parse::<i64>().ok() };
            number.filter(|n| (min..=max).contains(n)).map(|n| n.to_string()).ok_or_else(|| {
                ui.ta("cli-config-error-range", &[("min", &min.to_string()), ("max", &max.to_string())])
            })
        }
        // The length limit and the cleaning are those of the web app, and
        // so is the check of a link.
        Key::InstanceName | Key::TermsUrl | Key::PrivacyUrl => Ok(raw.to_string()),
    }
}

/// Current value of `key`. Database settings read their default when
/// there is no database yet.
pub fn read(key: Key, config: &Config, store: Option<&Store>) -> String {
    let setting = |name: &str| store.and_then(|s| s.get_setting(name).ok().flatten());
    match key {
        Key::PublicUrl => config.public_url.clone(),
        Key::TrustedProxy => config.trusted_proxy.to_string(),
        Key::TlsEmail => config.tls.email.clone(),
        Key::UpdateMode => setting("update_mode").unwrap_or_else(|| admin::DEFAULT_UPDATE_MODE.into()),
        Key::InstanceName => {
            setting("instance_name").filter(|n| !n.is_empty()).unwrap_or_else(|| "Memex".into())
        }
        Key::AllowMemberBrains => (setting("allow_member_brains").as_deref() == Some("true")).to_string(),
        Key::Registration => {
            let open = setting("registration").as_deref() == Some("open");
            if open { "open" } else { "closed" }.to_string()
        }
        Key::MaxAccounts | Key::MaxBrainsPerMember | Key::MaxStorageMbPerMember | Key::TrashRetentionDays => {
            setting(key.name()).and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0).max(0).to_string()
        }
        Key::BrainEncryption => {
            memex_core::EncryptionMode::parse(setting(key.name()).as_deref()).as_str().to_string()
        }
        Key::TermsUrl | Key::PrivacyUrl => setting(key.name()).unwrap_or_default(),
        Key::LoginAttempts | Key::LoginAccountAttempts | Key::LoginWindowMinutes => {
            let (default, min, max) = key.login().expect("a sign-in setting");
            setting(key.name())
                .and_then(|v| v.trim().parse::<i64>().ok())
                .filter(|n| (min..=max).contains(n))
                .unwrap_or(default)
                .to_string()
        }
    }
}

/// One line of `memex config show`.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: &'static str,
    pub value: String,
    pub origin: Origin,
    /// `None` for what only `memex install` changes.
    pub key: Option<Key>,
}

/// Every setting, the changeable ones first.
pub fn entries(config: &Config, store: Option<&Store>) -> Vec<Entry> {
    let mut list: Vec<Entry> = Key::ALL
        .into_iter()
        .map(|key| Entry {
            name: key.name(),
            value: read(key, config, store),
            origin: key.origin(),
            key: Some(key),
        })
        .collect();
    let tls = match config.tls.mode {
        TlsMode::Off => "off",
        TlsMode::Acme => "acme",
    };
    let tunnel = match config.tunnel.mode {
        TunnelMode::Off => "off",
        TunnelMode::Quick => "quick",
        TunnelMode::Named => "named",
    };
    // The tunnel token is a credential: only say whether there is one.
    let token = if config.tunnel.token.is_empty() { "" } else { "********" };
    let fixed = [
        ("data_dir", config.data_dir.to_string_lossy().into_owned()),
        ("listen", config.listen.to_string()),
        ("tls.mode", tls.to_string()),
        ("tls.domain", config.tls.domain.clone()),
        ("tunnel.mode", tunnel.to_string()),
        ("tunnel.token", token.to_string()),
    ];
    list.extend(fixed.into_iter().map(|(name, value)| Entry {
        name,
        value,
        origin: Origin::File,
        key: None,
    }));
    list
}

/// Value as shown to a person: yes/no for switches, a placeholder for
/// nothing.
pub fn display(key: Key, value: &str, ui: Ui) -> String {
    let switch = matches!(key, Key::TrustedProxy | Key::AllowMemberBrains);
    match value {
        "true" if switch => ui.t("cli-config-yes"),
        _ if switch => ui.t("cli-config-no"),
        "" => ui.t("cli-config-empty"),
        _ => value.to_string(),
    }
}

/// Replaces the configuration file, keeping its owner and permissions: the
/// service user must still be able to read it, and nobody else.
fn write_config(path: &Path, config: &Config) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let staged = util::with_suffix(path, &format!(".memex-tmp-{}", std::process::id()));
    let text = crate::setup::apply::config_text(config)?;
    let write = || -> Result<()> {
        std::fs::write(&staged, text)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        // Fails for anyone but root when the owner differs; the rename
        // below would then silently change who can read the file.
        std::os::unix::fs::chown(&staged, Some(meta.uid()), Some(meta.gid()))?;
        std::fs::rename(&staged, path)?;
        Ok(())
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        e.context(format!("cannot write {}", path.display()))
    })
}

/// Validates and stores a new value. Returns the value as stored.
pub fn set(ctx: &Context, key: Key, raw: &str) -> Result<String> {
    let ui = ctx.ui;
    let value = normalize(key, raw, ui).map_err(|reason| anyhow!(reason))?;
    let mut config = ctx.config()?;
    match key.origin() {
        Origin::File => {
            if !ctx.config_path.exists() {
                bail!(ui.ta("cli-config-error-no-file", &[("path", &ctx.config_path.to_string_lossy())]));
            }
            match key {
                Key::PublicUrl => config.public_url = value.clone(),
                Key::TrustedProxy => config.trusted_proxy = value == "true",
                Key::TlsEmail => config.tls.email = value.clone(),
                _ => unreachable!("database settings are handled below"),
            }
            write_config(&ctx.config_path, &config)?;
        }
        Origin::Database => {
            let store = ctx.store(&config)?;
            let result = (|| {
                match key {
                    Key::UpdateMode => admin::set_update_mode(&store, &value)?,
                    Key::InstanceName => admin::set_instance_name(&store, &value)?,
                    Key::AllowMemberBrains => admin::set_allow_member_brains(&store, value == "true")?,
                    Key::Registration => admin::set_registration(&store, &value)?,
                    Key::TrashRetentionDays => {
                        admin::set_trash_retention(&store, value.parse().unwrap_or(0))?
                    }
                    Key::BrainEncryption => admin::set_brain_encryption(&store, &value)?,
                    Key::LoginAttempts | Key::LoginAccountAttempts | Key::LoginWindowMinutes => {
                        // `normalize` only lets a number in range through.
                        admin::set_login_setting(&store, key.name(), value.parse().unwrap_or(0))?
                    }
                    _ => {
                        if let Some(name) = key.limit() {
                            admin::set_limit(&store, name, value.parse().unwrap_or(0))?;
                        } else if let Some(name) = key.link() {
                            admin::set_link(&store, name, &value)?;
                        } else {
                            unreachable!("file settings are handled above")
                        }
                    }
                }
                // Same trace as a change made in the web app.
                store.audit(&memex_store::AuditEntry {
                    actor: "memex config".into(),
                    action: "settings.updated".into(),
                    target: key.name().into(),
                    ..Default::default()
                })
            })();
            let stored = read(key, &config, Some(&store));
            drop(store);
            util::chown_db_like(&config.data_dir);
            // A refusal that has a translation is told in the person's
            // language, as the web app does.
            result.map_err(|e: memex_core::Error| {
                if e.code != "error-invalid" && memex_i18n::has(&e.code) {
                    anyhow!(ui.t(&e.code))
                } else {
                    anyhow!(e)
                }
            })?;
            return Ok(stored);
        }
    }
    Ok(value)
}

/// What to do about the running service after the configuration file
/// changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// Restart without asking (`--restart`).
    Now,
    /// Ask when someone is there to answer; otherwise only say how.
    Offer,
}

/// After a change to the configuration file: restarts the service, or says
/// how and when the change applies.
pub fn offer_restart(sys: &dyn System, config_path: &Path, ui: Ui, restart: Restart) -> Result<()> {
    // Only the service that runs this very configuration is concerned.
    if !systemd::is_active_for(sys, config_path) {
        ui.say("cli-config-restart-later");
        return Ok(());
    }
    let wanted = match restart {
        Restart::Now => true,
        Restart::Offer => {
            wizard::interactive() && wizard::confirm(ui, &ui.t("cli-config-ask-restart"), true)?
        }
    };
    if wanted {
        systemd::systemctl(sys, "restart")?;
        ui.say("cli-config-restarted");
    } else {
        ui.say("cli-config-restart-hint");
    }
    Ok(())
}

fn store_if_any(config: &Config) -> Option<Store> {
    let db = config.data_dir.join("memex.db");
    db.exists().then(|| Store::open(&db).ok()).flatten()
}

fn lookup(name: &str, config: &Config, store: Option<&Store>, ui: Ui) -> Result<Entry> {
    let all = entries(config, store);
    let names: Vec<&str> = all.iter().map(|e| e.name).collect();
    all.iter().find(|e| e.name == name.trim()).cloned().ok_or_else(|| {
        anyhow!(ui.ta("cli-config-error-unknown", &[("key", name), ("keys", &names.join(", "))]))
    })
}

/// Text of `memex config show`.
pub fn render(config: &Config, store: Option<&Store>, config_path: &Path, ui: Ui) -> String {
    let all = entries(config, store);
    let width = all.iter().map(|e| e.name.len()).max().unwrap_or(0);
    let line = |e: &Entry| format!("  {:width$}  {}", e.name, e.value);
    let section = |title: String, keep: &dyn Fn(&Entry) -> bool| {
        let mut lines = vec![title];
        lines.extend(all.iter().filter(|e| keep(e)).map(line));
        lines
    };
    let mut lines =
        section(ui.ta("cli-config-section-file", &[("path", &config_path.to_string_lossy())]), &|e| {
            e.key.is_some() && e.origin == Origin::File
        });
    lines.push(String::new());
    lines.extend(section(ui.t("cli-config-section-database"), &|e| e.origin == Origin::Database));
    lines.push(String::new());
    lines.extend(section(ui.t("cli-config-section-install"), &|e| e.key.is_none()));
    lines.push(String::new());
    lines.push(ui.t("cli-config-show-hint"));
    lines.join("\n")
}

/// `memex config …`.
pub fn command(ctx: &Context, command: &ConfigCommand) -> Result<()> {
    let ui = ctx.ui;
    match command {
        ConfigCommand::Show => {
            let config = ctx.config()?;
            let store = store_if_any(&config);
            front::say(&render(&config, store.as_ref(), &ctx.config_path, ui));
            drop(store);
            util::chown_db_like(&config.data_dir);
            Ok(())
        }
        ConfigCommand::Get { key } => {
            let config = ctx.config()?;
            let store = store_if_any(&config);
            let entry = lookup(key, &config, store.as_ref(), ui);
            drop(store);
            util::chown_db_like(&config.data_dir);
            front::say(&entry?.value);
            Ok(())
        }
        ConfigCommand::Set { key, value, restart } => {
            let config = ctx.config()?;
            let entry = lookup(key, &config, None, ui)?;
            let Some(key) = entry.key else {
                bail!(ui.ta("cli-config-error-readonly", &[("key", entry.name)]));
            };
            let stored = set(ctx, key, value)?;
            ui.say_args("cli-config-set-done", &[("key", key.name()), ("value", &stored)]);
            match key.origin() {
                Origin::File => {
                    let restart = if *restart { Restart::Now } else { Restart::Offer };
                    offer_restart(&ctx.sys, &ctx.config_path, ui, restart)
                }
                Origin::Database => {
                    ui.say("cli-config-applies-now");
                    Ok(())
                }
            }
        }
    }
}

/// The Configuration screen: asks a new value for `key` and applies it.
pub fn edit(ctx: &Context, key: Key) -> Result<()> {
    let ui = ctx.ui;
    let config = ctx.config()?;
    let store = store_if_any(&config);
    let current = read(key, &config, store.as_ref());
    drop(store);
    front::say(&ui.t(key.help_key()));
    let label = ui.t(key.label_key());
    let wanted = match key.input() {
        Input::Choice(options) => {
            let labels = options.iter().map(|o| display(key, o, ui)).collect();
            let start = options.iter().position(|o| *o == current).unwrap_or(0);
            options[wizard::select_from(ui, &label, labels, start)?].to_string()
        }
        Input::Text => {
            let form = Form { title: label, fields: vec![Field::text("", current.as_str())], error: None };
            front::fill(form, |values| normalize(key, &values[0], ui))?
        }
    };
    if wanted == current {
        ui.say("cli-config-unchanged");
        return Ok(());
    }
    let stored = set(ctx, key, &wanted)?;
    ui.say_args("cli-config-set-done", &[("key", key.name()), ("value", &stored)]);
    match key.origin() {
        Origin::File => offer_restart(&ctx.sys, &ctx.config_path, ui, Restart::Offer),
        Origin::Database => {
            ui.say("cli-config-applies-now");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UI: Ui = Ui { lang: "en" };

    #[test]
    fn names_are_unique_and_round_trip() {
        for key in Key::ALL {
            assert_eq!(Key::from_name(key.name()), Some(key));
            assert!(memex_i18n::has(key.label_key()), "{}", key.label_key());
            assert!(memex_i18n::has(key.help_key()), "{}", key.help_key());
        }
        assert_eq!(Key::from_name("listen"), None, "the port is changed by `memex install`");
    }

    #[test]
    fn public_url_is_a_bare_origin() {
        let ok = |raw: &str| normalize(Key::PublicUrl, raw, UI).unwrap();
        assert_eq!(ok(" https://brain.example.com/ "), "https://brain.example.com");
        assert_eq!(ok("http://203.0.113.7:8787"), "http://203.0.113.7:8787");
        assert_eq!(ok("HTTPS://Brain.Example.com:443"), "https://brain.example.com");
        assert_eq!(ok(""), "", "empty: found at run time (quick tunnel) or the local address");
        for bad in [
            "brain.example.com",
            "ftp://brain.example.com",
            "https://",
            "https://brain.example.com/memex",
            "https://brain.example.com/?x=1",
            "https://user:pw@brain.example.com",
        ] {
            assert!(normalize(Key::PublicUrl, bad, UI).is_err(), "{bad}");
        }
    }

    #[test]
    fn switches_modes_and_addresses_are_checked() {
        assert_eq!(normalize(Key::TrustedProxy, "Yes", UI).unwrap(), "true");
        assert_eq!(normalize(Key::AllowMemberBrains, "non", UI).unwrap(), "false");
        assert!(normalize(Key::TrustedProxy, "maybe", UI).is_err());
        assert_eq!(normalize(Key::UpdateMode, " AUTO ", UI).unwrap(), "auto");
        let refusal = normalize(Key::UpdateMode, "weekly", UI).unwrap_err();
        assert!(refusal.contains("auto, notify, manual"), "{refusal}");
        assert_eq!(normalize(Key::TlsEmail, "ops@example.com", UI).unwrap(), "ops@example.com");
        assert_eq!(normalize(Key::TlsEmail, "", UI).unwrap(), "");
        assert!(normalize(Key::TlsEmail, "ops", UI).is_err());
    }

    fn context(dir: &Path) -> Context {
        let config_path = dir.join("config.toml");
        let config = Config { data_dir: dir.join("data"), ..Config::default() };
        config.save(&config_path).unwrap();
        drop(memex_service::Service::open(&config.data_dir).unwrap());
        Context { ui: UI, config_path, sys: crate::system::RealSystem::new().unwrap() }
    }

    #[test]
    fn file_settings_are_written_and_keep_the_file_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        std::fs::set_permissions(&ctx.config_path, std::fs::Permissions::from_mode(0o640)).unwrap();

        assert_eq!(
            set(&ctx, Key::PublicUrl, "https://brain.example.com/").unwrap(),
            "https://brain.example.com"
        );
        set(&ctx, Key::TrustedProxy, "yes").unwrap();
        let saved = Config::load(&ctx.config_path).unwrap();
        assert_eq!(saved.public_url, "https://brain.example.com");
        assert!(saved.trusted_proxy);
        assert_eq!(saved.data_dir, dir.path().join("data"), "the rest of the file is kept");
        let mode = std::fs::metadata(&ctx.config_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("memex-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // A refused value changes nothing.
        assert!(set(&ctx, Key::PublicUrl, "not a url").is_err());
        assert_eq!(Config::load(&ctx.config_path).unwrap(), saved);
    }

    #[test]
    fn database_settings_use_the_rules_of_the_web_app() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let config = ctx.config().unwrap();
        assert_eq!(read(Key::UpdateMode, &config, None), "notify");
        assert_eq!(read(Key::InstanceName, &config, None), "Memex");

        assert_eq!(set(&ctx, Key::UpdateMode, "auto").unwrap(), "auto");
        assert_eq!(set(&ctx, Key::InstanceName, &format!(" {} ", "n".repeat(70))).unwrap().len(), 60);
        set(&ctx, Key::AllowMemberBrains, "on").unwrap();
        let store = ctx.store(&config).unwrap();
        assert_eq!(store.get_setting("update_mode").unwrap().as_deref(), Some("auto"));
        assert_eq!(read(Key::AllowMemberBrains, &config, Some(&store)), "true");
        let audit = store.list_audit(None, 10).unwrap();
        assert!(
            audit.iter().any(|e| e.action == "settings.updated" && e.target == "update_mode"),
            "{audit:?}"
        );
    }

    #[test]
    fn hosting_settings_use_the_rules_of_the_web_app() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let config = ctx.config().unwrap();
        assert_eq!(read(Key::Registration, &config, None), "closed");
        assert_eq!(read(Key::MaxStorageMbPerMember, &config, None), "0");

        assert_eq!(normalize(Key::Registration, " Open ", UI).unwrap(), "open");
        assert!(normalize(Key::Registration, "invite", UI).unwrap_err().contains("closed, open"));
        assert_eq!(normalize(Key::MaxAccounts, "", UI).unwrap(), "0");
        assert!(normalize(Key::MaxAccounts, "-1", UI).is_err());
        assert!(normalize(Key::MaxBrainsPerMember, "many", UI).is_err());

        // Nobody could confirm their address: the refusal says what to do.
        let refusal = set(&ctx, Key::Registration, "open").unwrap_err().to_string();
        assert!(refusal.contains("e-mail channel"), "{refusal}");
        assert_eq!(set(&ctx, Key::Registration, "closed").unwrap(), "closed");

        assert_eq!(set(&ctx, Key::MaxBrainsPerMember, "3").unwrap(), "3");
        assert_eq!(set(&ctx, Key::MaxStorageMbPerMember, "500").unwrap(), "500");
        assert_eq!(set(&ctx, Key::MaxAccounts, "200").unwrap(), "200");
        // The trash is kept for ever unless a retention is set.
        assert_eq!(read(Key::TrashRetentionDays, &config, None), "0");
        assert_eq!(Key::from_name("trash_retention_days"), Some(Key::TrashRetentionDays));
        assert!(normalize(Key::TrashRetentionDays, "-1", UI).is_err());
        assert!(normalize(Key::TrashRetentionDays, "40000", UI).is_err());
        assert_eq!(set(&ctx, Key::TrashRetentionDays, "90").unwrap(), "90");
        assert_eq!(
            set(&ctx, Key::TermsUrl, "https://example.com/terms").unwrap(),
            "https://example.com/terms"
        );
        assert!(set(&ctx, Key::PrivacyUrl, "javascript:alert(1)").is_err());
        assert_eq!(set(&ctx, Key::TermsUrl, "").unwrap(), "");
        let store = ctx.store(&config).unwrap();
        assert_eq!(store.get_setting("max_brains_per_member").unwrap().as_deref(), Some("3"));
        assert_eq!(store.get_setting("max_storage_mb_per_member").unwrap().as_deref(), Some("500"));
        assert_eq!(store.get_setting("trash_retention_days").unwrap().as_deref(), Some("90"));
    }

    #[test]
    fn sign_in_limits_have_defaults_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let config = ctx.config().unwrap();
        assert_eq!(Key::from_name("login_attempts"), Some(Key::LoginAttempts));
        assert_eq!(read(Key::LoginAttempts, &config, None), "10");
        assert_eq!(read(Key::LoginAccountAttempts, &config, None), "10");
        assert_eq!(read(Key::LoginWindowMinutes, &config, None), "5");

        // None of them can be turned off.
        for key in [Key::LoginAttempts, Key::LoginAccountAttempts, Key::LoginWindowMinutes] {
            assert!(normalize(key, "0", UI).is_err(), "{key:?}");
            assert!(normalize(key, "-3", UI).is_err(), "{key:?}");
            assert!(normalize(key, "many", UI).is_err(), "{key:?}");
        }
        assert!(normalize(Key::LoginWindowMinutes, "1441", UI).unwrap_err().contains("1440"));
        assert!(normalize(Key::LoginAttempts, "100001", UI).is_err());

        assert_eq!(set(&ctx, Key::LoginAttempts, "200").unwrap(), "200");
        assert_eq!(set(&ctx, Key::LoginWindowMinutes, " 15 ").unwrap(), "15");
        let store = ctx.store(&config).unwrap();
        let limits = admin::login_limits(&store);
        assert_eq!((limits.attempts, limits.account_attempts, limits.window_minutes), (200, 10, 15));
        drop(store);
        // Nothing typed puts the default back.
        assert_eq!(set(&ctx, Key::LoginAttempts, "").unwrap(), "10");
    }

    #[test]
    fn settings_need_an_installed_instance() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context {
            ui: UI,
            config_path: dir.path().join("absent.toml"),
            sys: crate::system::RealSystem::new().unwrap(),
        };
        let refusal = set(&ctx, Key::PublicUrl, "https://brain.example.com").unwrap_err().to_string();
        assert!(refusal.contains("absent.toml"), "{refusal}");
        assert!(!ctx.config_path.exists(), "nothing is created");
    }

    #[test]
    fn a_file_change_restarts_only_the_service_that_uses_the_file() {
        use crate::system::fake::FakeSystem;
        let config = Path::new("/etc/memex/config.toml");
        let unit = "[Service]\nExecStart=/var/lib/memex/bin/memex serve --config /etc/memex/config.toml\n";
        let restarted =
            |sys: &FakeSystem| sys.commands().iter().any(|c| c == "systemctl restart memex.service");

        let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
        sys.put_file(systemd::UNIT_PATH, unit);
        offer_restart(&sys, config, UI, Restart::Now).unwrap();
        assert!(restarted(&sys), "{:?}", sys.commands());

        // Without a terminal nobody can be asked: the command is only shown.
        let sys = FakeSystem::new(true).with_programs(&["systemctl"]);
        sys.put_file(systemd::UNIT_PATH, unit);
        if !wizard::interactive() {
            offer_restart(&sys, config, UI, Restart::Offer).unwrap();
            assert!(!restarted(&sys), "{:?}", sys.commands());
        }

        // Another instance (`--config elsewhere`), a stopped service, or no
        // systemd at all: nothing is restarted.
        offer_restart(&sys, Path::new("/srv/other/config.toml"), UI, Restart::Now).unwrap();
        assert!(!restarted(&sys));
        sys.respond("systemctl is-active", 3, "");
        offer_restart(&sys, config, UI, Restart::Now).unwrap();
        offer_restart(&FakeSystem::new(true), config, UI, Restart::Now).unwrap();
        assert!(!restarted(&sys));
    }

    #[test]
    fn show_lists_everything_and_hides_the_tunnel_token() {
        let mut config = Config::default();
        config.tunnel.token = "eyJhIjoic2VjcmV0In0".into();
        config.public_url = "https://brain.example.com".into();
        let text = render(&config, None, Path::new("/etc/memex/config.toml"), UI);
        for expected in
            ["public_url", "https://brain.example.com", "update_mode", "notify", "listen", "tunnel.token"]
        {
            assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
        }
        assert!(!text.contains("eyJ"), "{text}");
        assert_eq!(display(Key::TrustedProxy, "true", UI), "yes");
        assert_eq!(display(Key::PublicUrl, "", UI), "(not set)");
    }
}
