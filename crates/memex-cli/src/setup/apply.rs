//! The effectful half of the installer: executes a [`Plan`] through
//! [`System`].

use super::plan::{OnFailure, Plan, Step};
use crate::config::{Config, TunnelMode};
use crate::system::System;
use crate::ui::Ui;
use crate::SERVICE_USER;
use anyhow::{Context, Result};
use memex_store::Store;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How the installer talks to the person (or to nobody, with `--yes`).
pub trait Interact {
    /// May this existing, different file be replaced (after a backup)?
    fn confirm_overwrite(&self, path: &Path) -> bool;
    /// Reports what is being done.
    fn progress(&self, line: &str);
}

/// Answers yes to everything and prints progress lines.
pub struct AssumeYes;

impl Interact for AssumeYes {
    fn confirm_overwrite(&self, _path: &Path) -> bool {
        true
    }
    fn progress(&self, line: &str) {
        crate::front::say(&format!("  {line}"));
    }
}

/// Result of an installation, for the final summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The configuration as written (certbot failures downgrade the URL).
    pub config: Config,
    /// One-time key to create the first administrator; `None` when the
    /// instance already has users.
    pub admin_key: Option<String>,
    /// Public URL, when known.
    pub url: Option<String>,
    /// `Some(true)` when the server answered `/health`, `Some(false)` when it
    /// did not in time, `None` when it was not started.
    pub healthy: Option<bool>,
    /// Translated warnings to show in the summary.
    pub warnings: Vec<String>,
}

/// Seconds to wait for `/health`, and for the quick tunnel URL.
const HEALTH_TRIES: u32 = 30;
const ACME_HEALTH_TRIES: u32 = 90;
const TUNNEL_URL_TRIES: u32 = 40;

pub(crate) fn config_text(config: &Config) -> Result<String> {
    Ok(format!(
        "# Memex server configuration, written by `memex install`.\n\
         # Only what is needed to start the server lives here; everything else is\n\
         # configured in the app. Restart after editing: systemctl restart memex\n\n{}",
        toml::to_string_pretty(config)?
    ))
}

/// What [`write_guarded`] did.
#[derive(Debug, PartialEq)]
enum Written {
    /// The file already had this content.
    Unchanged,
    /// An existing different file was kept because the user declined.
    Kept,
    /// The file did not exist.
    Created,
    /// The file replaced a different one. `backup` is the `.memex.bak` copy
    /// when this call created it.
    Replaced { previous: Vec<u8>, backup: Option<PathBuf> },
}

/// Writes `contents` to `path`, asking before replacing a different file and
/// keeping a copy of it as `<path>.memex.bak`.
fn write_guarded(
    sys: &dyn System,
    io: &dyn Interact,
    path: &Path,
    contents: &[u8],
    mode: u32,
) -> Result<Written> {
    if !sys.exists(path) {
        sys.write(path, contents, mode)?;
        return Ok(Written::Created);
    }
    let previous = sys.read(path).unwrap_or_default();
    if previous == contents {
        return Ok(Written::Unchanged);
    }
    if !io.confirm_overwrite(path) {
        return Ok(Written::Kept);
    }
    let backup = crate::util::with_suffix(path, ".memex.bak");
    // Keep the oldest backup: it is the file as it was before Memex.
    let created = !sys.exists(&backup);
    if created {
        sys.write(&backup, &previous, mode)?;
    }
    sys.write(path, contents, mode)?;
    Ok(Written::Replaced { previous, backup: created.then_some(backup) })
}

/// How to take back a change made to the reverse-proxy configuration.
enum Undo {
    /// Created by this run.
    Remove(PathBuf),
    /// Replaced by this run.
    Restore { path: PathBuf, previous: Vec<u8>, mode: u32, backup: Option<PathBuf> },
}

/// Puts the reverse-proxy configuration back as it was before this run.
fn roll_back(plan: &Plan, sys: &dyn System, undo: Vec<Undo>) {
    let created_site = undo.iter().any(|u| matches!(u, Undo::Remove(_)));
    if created_site && plan.manifest.proxy.as_deref() == Some("apache2") {
        // Removes the link `a2ensite` created in sites-enabled.
        sys.run(&["a2dissite", "memex"]);
    }
    for change in undo.into_iter().rev() {
        // Best effort: the validator's error is what gets reported.
        match change {
            Undo::Remove(path) => {
                let _ = sys.remove(&path);
            }
            Undo::Restore { path, previous, mode, backup } => {
                let _ = sys.write(&path, &previous, mode);
                if let Some(backup) = backup {
                    let _ = sys.remove(&backup);
                }
            }
        }
    }
}

fn init_data(plan: &Plan, sys: &dyn System) -> Result<Option<String>> {
    let data_dir = &plan.config.data_dir;
    let key = {
        let service = memex_service::Service::open(data_dir)
            .with_context(|| format!("cannot initialize the data directory {}", data_dir.display()))?;
        if plan.quick_tunnel {
            // A URL left by a previous run would be shown as the current one.
            service.store.delete_setting("public_url")?;
        }
        if memex_auth::accounts::setup_required(&service.store)? {
            Some(memex_auth::accounts::create_admin_key(&service.store)?)
        } else {
            None
        }
    };
    if let Some(owner) = &plan.owner {
        sys.run_checked(&["chown", "-R", owner, &data_dir.to_string_lossy()])?;
    }
    Ok(key)
}

/// Reads the URL the server announced for its quick tunnel.
fn quick_tunnel_url(data_dir: &Path, sys: &dyn System) -> Option<String> {
    for _ in 0..TUNNEL_URL_TRIES {
        let url = Store::open(&data_dir.join("memex.db"))
            .ok()
            .and_then(|store| store.get_setting("public_url").ok().flatten())
            .filter(|url| !url.is_empty());
        if url.is_some() {
            return url;
        }
        sys.sleep(Duration::from_secs(1));
    }
    None
}

/// Executes the plan. Stops at the first failing step that is not optional.
pub fn apply(plan: &Plan, sys: &dyn System, io: &dyn Interact, ui: Ui) -> Result<Outcome> {
    let mut config = plan.config.clone();
    let mut admin_key = None;
    let mut healthy = None;
    let mut warnings = Vec::new();
    let mut url = None;
    // Changes to the reverse-proxy configuration, undone if it is rejected.
    let mut undo: Vec<Undo> = Vec::new();
    let is_proxy_file = |path: &Path| plan.manifest.proxy_files.iter().any(|f| f == path);

    for step in &plan.steps {
        io.progress(&step.line());
        match step {
            Step::CreateUser => {
                let home = config.data_dir.to_string_lossy().into_owned();
                let shell = if sys.exists(Path::new("/usr/sbin/nologin")) {
                    "/usr/sbin/nologin"
                } else {
                    "/sbin/nologin"
                };
                sys.run_checked(&[
                    "useradd",
                    "--system",
                    "--user-group",
                    "--home-dir",
                    &home,
                    "--no-create-home",
                    "--shell",
                    shell,
                    SERVICE_USER,
                ])?;
            }
            Step::Mkdir { path, mode, owner } => {
                sys.mkdir(path, *mode)?;
                if path == &config.data_dir {
                    // Also when it already existed: the data is private.
                    sys.run_checked(&["chmod", &format!("{mode:04o}"), &path.to_string_lossy()])?;
                }
                if let Some(owner) = owner {
                    sys.run_checked(&["chown", owner, &path.to_string_lossy()])?;
                }
            }
            Step::InstallBinary { from, to } => sys.copy(from, to, 0o755)?,
            Step::Link { target, link } => {
                if is_proxy_file(link) && !sys.exists(link) {
                    undo.push(Undo::Remove(link.clone()));
                }
                sys.symlink(target, link)?
            }
            Step::Precheck { argv, program } => {
                let args: Vec<&str> = argv.iter().map(String::as_str).collect();
                let out = sys.run(&args);
                if !out.ok() {
                    let detail =
                        if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
                    anyhow::bail!(ui.ta(
                        "cli-error-proxy-config-invalid",
                        &[("program", program), ("command", &argv.join(" ")), ("detail", detail)]
                    ));
                }
            }
            Step::Download { url, dest } => sys.download(url, dest)?,
            Step::WriteFile { path, contents, mode } => {
                match write_guarded(sys, io, path, contents.as_bytes(), *mode)? {
                    Written::Kept => {
                        warnings.push(ui.ta("cli-warn-file-kept", &[("path", &path.to_string_lossy())]))
                    }
                    Written::Created if is_proxy_file(path) => undo.push(Undo::Remove(path.clone())),
                    Written::Replaced { previous, backup } if is_proxy_file(path) => {
                        undo.push(Undo::Restore { path: path.clone(), previous, mode: *mode, backup })
                    }
                    _ => {}
                }
            }
            Step::WriteConfig => {
                let text = config_text(&config)?;
                // 0640: the file may hold the tunnel token.
                if write_guarded(sys, io, &plan.config_path, text.as_bytes(), 0o640)? != Written::Kept {
                    if plan.owner.is_some() {
                        let owner = format!("root:{SERVICE_USER}");
                        sys.run_checked(&["chown", &owner, &plan.config_path.to_string_lossy()])?;
                    }
                } else {
                    warnings
                        .push(ui.ta("cli-warn-file-kept", &[("path", &plan.config_path.to_string_lossy())]));
                }
            }
            Step::InitData => admin_key = init_data(plan, sys)?,
            Step::Run { argv, on_failure } => {
                let args: Vec<&str> = argv.iter().map(String::as_str).collect();
                let out = sys.run(&args);
                if !out.ok() {
                    let detail =
                        if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
                    let last = detail.lines().last().unwrap_or("").to_string();
                    let command = argv.join(" ");
                    match on_failure {
                        OnFailure::Abort => {
                            anyhow::bail!(ui
                                .ta("cli-error-command-failed", &[("command", &command), ("detail", detail)]))
                        }
                        OnFailure::Rollback => {
                            roll_back(plan, sys, std::mem::take(&mut undo));
                            anyhow::bail!(ui.ta(
                                "cli-error-proxy-site-rejected",
                                &[("command", &command), ("detail", detail)]
                            ))
                        }
                        OnFailure::Warn => warnings.push(
                            ui.ta("cli-warn-command-failed", &[("command", &command), ("detail", &last)]),
                        ),
                        OnFailure::HttpOnly => {
                            config.public_url = config.public_url.replacen("https://", "http://", 1);
                            warnings.push(
                                ui.ta("cli-warn-https-failed", &[("command", &command), ("detail", &last)]),
                            );
                        }
                    }
                }
            }
            Step::WaitHealthy => {
                let tries = if config.tls.mode == crate::config::TlsMode::Acme {
                    ACME_HEALTH_TRIES
                } else {
                    HEALTH_TRIES
                };
                let mut up = false;
                for _ in 0..tries {
                    if sys.http_ok(&plan.health_url) {
                        up = true;
                        break;
                    }
                    sys.sleep(Duration::from_secs(1));
                }
                healthy = Some(up);
                if config.tunnel.mode == TunnelMode::Quick && up {
                    url = quick_tunnel_url(&config.data_dir, sys);
                    if url.is_none() {
                        warnings.push(ui.t("cli-warn-tunnel-url-unknown"));
                    }
                }
            }
        }
    }

    let mut manifest = plan.manifest.clone();
    manifest.installed_at = crate::util::unix_now();
    manifest.save(sys)?;
    if plan.owner.is_some() {
        // Files created above by root in the data directory.
        let _ = sys.run(&[
            "chown",
            "-R",
            plan.owner.as_deref().unwrap_or(SERVICE_USER),
            &config.data_dir.to_string_lossy(),
        ]);
    }

    if !config.public_url.is_empty() {
        url = Some(config.public_url.clone());
    }
    Ok(Outcome { config, admin_key, url, healthy, warnings })
}
