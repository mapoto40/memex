//! Entry points of the maintenance subcommands and of the interactive menu.

use crate::config::Config;
use crate::front;
use crate::menu::{self, Action, MenuId};
use crate::setup::apply::{self, AssumeYes, Outcome};
use crate::setup::plan::{self, Answers, HttpsChoice, Mode, Plan, PlanError, ProxyChoice};
use crate::setup::wizard::{self, Canceled, Prompting};
use crate::setup::{detect, reset, systemd, uninstall as removal};
use crate::system::{RealSystem, System};
use crate::ui::Ui;
use crate::update::{self, UpdateOptions, Updater};
use crate::util;
use anyhow::{anyhow, bail, Context as _, Result};
use memex_store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Word to type to confirm destructive operations.
pub const ERASE_WORD: &str = "ERASE";

/// What every command needs.
pub struct Context {
    pub ui: Ui,
    pub config_path: PathBuf,
    pub sys: RealSystem,
}

impl Context {
    pub fn new(ui: Ui, config_path: PathBuf) -> Result<Context> {
        Ok(Context { ui, config_path, sys: RealSystem::new()? })
    }

    /// The configuration file, or the defaults when there is none.
    pub fn config(&self) -> Result<Config> {
        if self.config_path.exists() {
            Config::load(&self.config_path).map_err(|e| {
                let denied = e.chain().any(|cause| {
                    cause
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
                });
                if denied {
                    anyhow!(self
                        .ui
                        .ta("cli-error-config-unreadable", &[("path", &self.config_path.to_string_lossy())]))
                } else {
                    e
                }
            })
        } else {
            Ok(Config::default())
        }
    }

    /// Opens the database of an installed instance (never creates one).
    pub fn store(&self, config: &Config) -> Result<Store> {
        let db = config.data_dir.join("memex.db");
        if !db.exists() {
            bail!(self.ui.ta("cli-error-no-data", &[("path", &config.data_dir.to_string_lossy())]));
        }
        Ok(Store::open(&db)?)
    }
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct InstallArgs {
    /// How the instance is reached (asked interactively when omitted).
    #[arg(long, value_enum)]
    pub mode: Option<Mode>,
    /// Domain name (domain mode) or public hostname (named tunnel).
    #[arg(long)]
    pub domain: Option<String>,
    /// Port of the Memex server.
    #[arg(long, default_value_t = plan::DEFAULT_PORT)]
    pub port: u16,
    /// Contact e-mail for the certificate authority.
    #[arg(long)]
    pub email: Option<String>,
    /// Reverse proxy to configure in domain mode.
    #[arg(long, value_enum, default_value = "auto")]
    pub proxy: ProxyChoice,
    /// Set up HTTPS in domain mode.
    #[arg(long, value_enum, default_value = "auto")]
    pub https: HttpsChoice,
    /// Token of a named Cloudflare tunnel.
    #[arg(long, env = "MEMEX_TUNNEL_TOKEN", hide_env_values = true)]
    pub tunnel_token: Option<String>,
    /// Where the data is stored.
    #[arg(long, default_value = crate::config::DEFAULT_DATA_DIR)]
    pub data_dir: PathBuf,
    /// Public URL to announce in IP mode (default: http://<detected address>:<port>).
    #[arg(long)]
    pub public_url: Option<String>,
    /// Do not install a systemd service; print the command to run instead.
    #[arg(long)]
    pub no_systemd: bool,
    /// Install and enable the service without starting it.
    #[arg(long)]
    pub no_start: bool,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct UpdateArgs {
    /// Only show whether a new version is available.
    #[arg(long)]
    pub check: bool,
    /// Return to the version that was installed before the last update.
    #[arg(long, conflicts_with = "check")]
    pub rollback: bool,
    /// Set the update mode of the instance.
    #[arg(long, value_parser = ["auto", "notify", "manual"])]
    pub mode: Option<String>,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct BackupArgs {
    /// Archive to write (default: <data_dir>/backups/memex-<timestamp>.tar.gz).
    #[arg(long, short = 'o')]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct RestoreArgs {
    /// Backup archive to restore.
    pub file: PathBuf,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct ResetArgs {
    /// Create a password-reset link for an administrator.
    #[arg(long, conflicts_with = "erase")]
    pub password_link: bool,
    /// E-mail of the administrator (when there are several).
    #[arg(long)]
    pub email: Option<String>,
    /// Erase every brain, user and setting.
    #[arg(long)]
    pub erase: bool,
    /// Do not take a backup before erasing.
    #[arg(long)]
    pub no_backup: bool,
    /// Confirmation word for --erase without a terminal: ERASE.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct UninstallArgs {
    /// Also delete the data and the configuration.
    #[arg(long)]
    pub purge: bool,
    /// Confirmation word for --purge without a terminal: ERASE.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// Asks for confirmation unless `yes`; without a terminal, `--yes` is required.
pub(crate) fn confirmed(ui: Ui, yes: bool, message: &str, default: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !wizard::interactive() {
        bail!(ui.t("cli-error-need-yes"));
    }
    wizard::confirm(ui, message, default)
}

/// Second confirmation of destructive operations: the word ERASE (or the
/// instance URL) must be typed, or passed with `--confirm`.
fn confirmed_erase(ui: Ui, given: Option<&str>, url: &str) -> Result<bool> {
    let matches = |answer: &str| {
        let answer = answer.trim();
        answer == ERASE_WORD || (!url.is_empty() && answer.trim_end_matches('/') == url)
    };
    match given {
        Some(word) => Ok(matches(word)),
        None if wizard::interactive() => {
            let typed =
                wizard::text(&ui.ta("cli-erase-type-word", &[("word", ERASE_WORD), ("url", url)]), None)?;
            Ok(matches(&typed))
        }
        None => bail!(ui.ta("cli-error-need-confirm-word", &[("word", ERASE_WORD)])),
    }
}

fn answers_from(args: &InstallArgs, config_path: &Path) -> Answers {
    Answers {
        mode: args.mode.unwrap_or(Mode::Ip),
        domain: args.domain.clone().unwrap_or_default(),
        port: args.port,
        email: args.email.clone().unwrap_or_default(),
        proxy: args.proxy,
        https: args.https,
        tunnel_token: args.tunnel_token.clone().unwrap_or_default(),
        data_dir: args.data_dir.clone(),
        config_path: config_path.to_path_buf(),
        systemd: !args.no_systemd,
        start: !args.no_start,
        public_url: args.public_url.clone(),
    }
}

/// Text of the final summary of an installation.
pub fn summary(ui: Ui, plan: &Plan, outcome: &Outcome) -> String {
    let mut lines = vec![String::new(), ui.t("cli-summary-title")];
    match &outcome.url {
        Some(url) => lines.push(ui.ta("cli-summary-url", &[("url", url)])),
        None if plan.quick_tunnel => lines.push(ui.t("cli-summary-url-pending")),
        None => {}
    }
    if plan.quick_tunnel {
        lines.push(ui.t("cli-summary-quick-warning"));
    }
    match (&outcome.admin_key, &outcome.url) {
        (Some(key), Some(url)) => {
            lines.push(ui.ta("cli-summary-key", &[("key", key)]));
            lines.push(ui.t("cli-summary-link-intro"));
            lines.push(format!("    {}", reset::setup_link(url, key)));
        }
        (Some(key), None) => {
            lines.push(ui.ta("cli-summary-key", &[("key", key)]));
            lines.push(ui.t("cli-summary-link-later"));
        }
        (None, _) => lines.push(ui.t("cli-summary-already-setup")),
    }
    lines.push(ui.t("cli-summary-app"));
    match outcome.healthy {
        Some(true) => lines.push(ui.t("cli-summary-healthy")),
        Some(false) => lines.push(ui.ta("cli-summary-unhealthy", &[("url", &plan.health_url)])),
        None if plan.service => lines.push(ui.t("cli-summary-not-started")),
        None => {
            lines.push(ui.t("cli-summary-run-manually"));
            lines.push(format!("    {}", plan.serve_command));
            if plan.owner.is_none() {
                lines.push(ui.t("cli-summary-no-user"));
            }
        }
    }
    for note in &plan.notes {
        lines.push(format!("- {}", note.render(ui)));
    }
    for warning in &outcome.warnings {
        lines.push(format!("{} {warning}", ui.t("cli-warning")));
    }
    lines.join("\n")
}

/// `memex install`.
pub fn install(ctx: &Context, args: &InstallArgs) -> Result<()> {
    let ui = ctx.ui;
    // The questions of the assistant are asked full screen when possible,
    // also when it is started as `memex install`.
    if args.mode.is_none() && front::active().is_none() && front::fullscreen() {
        return crate::tui::run_single(ctx, ui.t("cli-menu-install"), |ctx| install(ctx, args));
    }
    let det = detect::detect(&ctx.sys);
    let mut answers = answers_from(args, &ctx.config_path);
    if args.mode.is_none() {
        if !wizard::interactive() {
            bail!(ui.t("cli-error-mode-required"));
        }
        answers = wizard::ask_install(ui, &det, answers)?;
    }
    let plan = plan::build(&answers, &det).map_err(|PlanError(message)| anyhow!(message.render(ui)))?;

    front::say(&ui.t("cli-install-plan-title"));
    for line in plan.lines() {
        front::say(&format!("  {line}"));
    }
    for note in &plan.notes {
        front::say(&format!("- {}", note.render(ui)));
    }
    if !confirmed(ui, args.yes, &ui.t("cli-install-ask-proceed"), true)? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    front::say(&ui.t("cli-install-applying"));
    let outcome = if args.yes {
        apply::apply(&plan, &ctx.sys, &AssumeYes, ui)?
    } else {
        apply::apply(&plan, &ctx.sys, &Prompting(ui), ui)?
    };
    front::say(&summary(ui, &plan, &outcome));
    Ok(())
}

/// `memex status`.
pub fn status(ctx: &Context) -> Result<()> {
    let config = ctx.config()?;
    let status = crate::status::gather(&ctx.sys, &config, &ctx.config_path);
    front::say(&crate::status::render(&status, ctx.ui));
    Ok(())
}

/// `memex backup`.
pub fn backup(ctx: &Context, args: &BackupArgs) -> Result<()> {
    let config = ctx.config()?;
    let store = ctx.store(&config)?;
    let output = args.output.clone().unwrap_or_else(|| crate::backup::default_output(&config.data_dir));
    let config_file = ctx.config_path.exists().then_some(ctx.config_path.as_path());
    let info = crate::backup::create(&store, &config.data_dir, config_file, &output)?;
    drop(store);
    util::chown_db_like(&config.data_dir);
    if output.starts_with(&config.data_dir) {
        // Created by root: the service must still be able to write its own
        // automatic backups there.
        util::chown_tree_like(&config.data_dir.join("backups"), &config.data_dir)?;
    }
    ctx.ui.say_args(
        "cli-backup-done",
        &[
            ("path", &info.path.to_string_lossy()),
            ("size", &util::human_size(info.size)),
            ("files", &info.manifest.file_count.to_string()),
        ],
    );
    ctx.ui.say("cli-backup-hint");
    Ok(())
}

/// `memex restore`.
pub fn restore(ctx: &Context, args: &RestoreArgs) -> Result<()> {
    let ui = ctx.ui;
    let config = ctx.config()?;
    let manifest = crate::backup::inspect(&args.file)?;
    let date = time::OffsetDateTime::from_unix_timestamp(manifest.created_at)
        .map(|d| d.date().to_string())
        .unwrap_or_default();
    ui.say_args(
        "cli-restore-info",
        &[("version", &manifest.memex_version), ("date", &date), ("files", &manifest.file_count.to_string())],
    );
    let question = ui.ta("cli-restore-ask", &[("path", &config.data_dir.to_string_lossy())]);
    if !confirmed(ui, args.yes, &question, false)? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    let report = crate::backup::restore(&args.file, &config.data_dir, Some(&ctx.config_path), &ctx.sys)?;
    ui.say("cli-restore-done");
    if let Some(previous) = &report.previous_data {
        ui.say_args("cli-restore-previous", &[("path", &previous.to_string_lossy())]);
    }
    if let Some(copy) = &report.config_copy {
        ui.say_args("cli-restore-config-kept", &[("path", &copy.to_string_lossy())]);
    }
    for (brain, r) in &report.reconciled {
        ui.say_args("cli-reindex-brain", &[("brain", brain), ("indexed", &r.indexed.to_string())]);
    }
    if !report.service_restarted {
        ui.say("cli-restore-start-hint");
    }
    Ok(())
}

fn print_setup_key(ctx: &Context, config: &Config, store: &Store) -> Result<()> {
    let key = memex_auth::accounts::create_admin_key(store)?;
    let url = reset::instance_url(config, Some(store));
    ctx.ui.say_args("cli-summary-key", &[("key", &key)]);
    ctx.ui.say("cli-summary-link-intro");
    front::say(&format!("    {}", reset::setup_link(&url, &key)));
    Ok(())
}

/// `memex admin-key`.
pub fn admin_key(ctx: &Context) -> Result<()> {
    let config = ctx.config()?;
    let store = ctx.store(&config)?;
    let result = if memex_auth::accounts::setup_required(&store)? {
        print_setup_key(ctx, &config, &store)
    } else {
        ctx.ui.say("cli-admin-key-exists");
        Ok(())
    };
    drop(store);
    util::chown_db_like(&config.data_dir);
    result
}

/// `memex reset`.
pub fn reset(ctx: &Context, args: &ResetArgs) -> Result<()> {
    let ui = ctx.ui;
    let config = ctx.config()?;
    let store = ctx.store(&config)?;
    let url = reset::instance_url(&config, Some(&store));

    let erase = if args.erase {
        true
    } else if args.password_link {
        false
    } else if wizard::interactive() {
        let options = vec![ui.t("cli-reset-option-link"), ui.t("cli-reset-option-erase")];
        wizard::select(ui, &ui.t("cli-reset-ask"), options)? == 1
    } else {
        bail!(ui.t("cli-error-reset-choice"));
    };

    if erase {
        drop(store);
        ui.say_args("cli-erase-warning", &[("path", &config.data_dir.to_string_lossy())]);
        if !confirmed(ui, args.yes, &ui.t("cli-erase-ask"), false)?
            || !confirmed_erase(ui, args.confirm.as_deref(), &url)?
        {
            front::say(&ui.t("cli-canceled"));
            return Ok(());
        }
        let erased = reset::erase(&ctx.sys, &config, &ctx.config_path, !args.no_backup)?;
        ui.say("cli-erase-done");
        if let Some(backup) = &erased.backup {
            ui.say_args("cli-erase-backup", &[("path", &backup.to_string_lossy())]);
        }
        ui.say_args("cli-summary-key", &[("key", &erased.admin_key)]);
        ui.say("cli-summary-link-intro");
        front::say(&format!("    {}", reset::setup_link(&url, &erased.admin_key)));
        return Ok(());
    }

    let result = (|| {
        if memex_auth::accounts::setup_required(&store)? {
            // Nobody has signed up yet: a fresh setup key is all that is needed.
            return print_setup_key(ctx, &config, &store);
        }
        let admins = reset::administrators(&store)?;
        let admin = match (&args.email, admins.as_slice()) {
            (Some(email), _) => admins
                .iter()
                .find(|a| a.email.eq_ignore_ascii_case(email.trim()))
                .ok_or_else(|| anyhow!(ui.ta("cli-error-no-such-admin", &[("email", email)])))?,
            (None, []) => bail!(ui.t("cli-error-no-admin")),
            (None, [only]) => only,
            (None, _) if wizard::interactive() => {
                let labels = admins.iter().map(|a| format!("{} <{}>", a.name, a.email)).collect();
                &admins[wizard::select(ui, &ui.t("cli-reset-ask-admin"), labels)?]
            }
            (None, _) => {
                let emails: Vec<&str> = admins.iter().map(|a| a.email.as_str()).collect();
                bail!(ui.ta("cli-error-several-admins", &[("emails", &emails.join(", "))]))
            }
        };
        let link = reset::password_link(&store, &config, admin)?;
        ui.say_args("cli-reset-link", &[("name", &admin.name), ("email", &admin.email)]);
        front::say(&format!("    {link}"));
        Ok(())
    })();
    drop(store);
    util::chown_db_like(&config.data_dir);
    result
}

/// `memex uninstall`.
pub fn uninstall(ctx: &Context, args: &UninstallArgs) -> Result<()> {
    let ui = ctx.ui;
    if !ctx.sys.is_root() {
        bail!(ui.t("cli-error-need-root"));
    }
    let config = ctx.config()?;
    let mut purge = args.purge;
    if !confirmed(ui, args.yes, &ui.t("cli-uninstall-ask"), false)? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    if !purge && !args.yes && wizard::interactive() {
        let question = ui.ta("cli-uninstall-ask-data", &[("path", &config.data_dir.to_string_lossy())]);
        purge = wizard::confirm(ui, &question, false)?;
    }
    if purge && !confirmed_erase(ui, args.confirm.as_deref(), "")? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    let report = removal::uninstall(&ctx.sys, &config.data_dir, &ctx.config_path, purge)?;
    ui.say("cli-uninstall-done");
    if report.manifest_missing {
        ui.say("cli-uninstall-no-manifest");
    }
    if let Some(data) = &report.kept_data {
        ui.say_args(
            "cli-uninstall-kept",
            &[("path", &data.to_string_lossy()), ("config", &ctx.config_path.to_string_lossy())],
        );
    }
    Ok(())
}

/// `memex reindex`.
pub fn reindex(ctx: &Context) -> Result<()> {
    let config = ctx.config()?;
    drop(ctx.store(&config)?);
    // The search index has a single writer: stop the server meanwhile.
    let was_active = systemd::is_active_for(&ctx.sys, &ctx.config_path);
    if was_active {
        systemd::systemctl(&ctx.sys, "stop")?;
    }
    let result = (|| -> Result<()> {
        let service = memex_service::Service::open(&config.data_dir)?;
        for brain in service.store.list_brains()? {
            // This command holds no key: an encrypted brain is reindexed
            // by the server the next time one of its members opens it.
            if service.is_encrypted(&brain) {
                service.defer_maintenance(&brain)?;
                ctx.ui.say_args("cli-reindex-encrypted", &[("brain", &brain.slug)]);
                continue;
            }
            let report = service.reconcile(&brain.id)?;
            let indexed = service.reindex(&brain)?;
            ctx.ui.say_args(
                "cli-reindex-report",
                &[
                    ("brain", &brain.slug),
                    ("added", &report.added.to_string()),
                    ("modified", &report.modified.to_string()),
                    ("removed", &report.removed.to_string()),
                    ("indexed", &indexed.to_string()),
                ],
            );
        }
        Ok(())
    })();
    for item in ["memex.db", "memex.db-wal", "memex.db-shm", "brains", "history", "index"] {
        util::chown_tree_like(&config.data_dir.join(item), &config.data_dir)?;
    }
    if was_active {
        systemd::systemctl(&ctx.sys, "start")?;
    }
    result?;
    ctx.ui.say("cli-reindex-done");
    Ok(())
}

/// `memex model …`.
pub fn model(ctx: &Context, command: &crate::model::ModelCommand) -> Result<()> {
    use crate::model::{self, ModelCommand};
    let ui = ctx.ui;
    let config = ctx.config()?;
    let store = ctx.store(&config)?;
    let result = match command {
        ModelCommand::Status => {
            model::print_status(ui, &store, &config.data_dir);
            Ok(())
        }
        ModelCommand::Install(args) => model::install_model(ui, &store, &config.data_dir, args),
        ModelCommand::Remove(args) => {
            if confirmed(ui, args.yes, &ui.t("cli-model-remove-ask"), false)? {
                model::remove_model(ui, &store, &config.data_dir, args.purge).map(|_| ())
            } else {
                front::say(&ui.t("cli-canceled"));
                Ok(())
            }
        }
    };
    drop(store);
    // Run as root on an installed instance: the service must own what it
    // will read (the model) and write (the database).
    util::chown_db_like(&config.data_dir);
    util::chown_tree_like(&config.data_dir.join("models"), &config.data_dir)?;
    result
}

/// `memex update`.
pub fn update(ctx: &Context, args: &UpdateArgs) -> Result<()> {
    let ui = ctx.ui;
    let config = ctx.config()?;
    let db = config.data_dir.join("memex.db");
    let installed = db.exists();
    let store = Arc::new(if installed { Store::open(&db)? } else { Store::memory()? });
    let binary = crate::status::service_binary(&config);
    let restart_service = |sys: &dyn System| -> Result<()> {
        if systemd::is_active_for(sys, &ctx.config_path) {
            systemd::systemctl(sys, "restart")?;
            ui.say("cli-update-restarted");
        } else {
            ui.say("cli-update-restart-hint");
        }
        Ok(())
    };

    if let Some(mode) = &args.mode {
        if !installed {
            bail!(ui.ta("cli-error-no-data", &[("path", &config.data_dir.to_string_lossy())]));
        }
        store.set_setting(update::MODE_SETTING, mode)?;
        drop(store);
        util::chown_db_like(&config.data_dir);
        ui.say_args("cli-update-mode-set", &[("mode", mode)]);
        return Ok(());
    }
    if args.rollback {
        if !confirmed(ui, args.yes, &ui.t("cli-update-ask-rollback"), false)? {
            front::say(&ui.t("cli-canceled"));
            return Ok(());
        }
        update::rollback(&binary)?;
        let version = update::binary_version(&binary).unwrap_or_default();
        ui.say_args("cli-update-rolled-back", &[("version", &version)]);
        ui.say_args(
            "cli-update-rollback-db",
            &[("path", &config.data_dir.join("backups").to_string_lossy())],
        );
        return restart_service(&ctx.sys);
    }

    let options = UpdateOptions {
        binary_path: binary,
        // The service is restarted below, once everything is in place.
        restart: Arc::new(|| {}),
        data_dir: installed.then(|| config.data_dir.clone()),
        config_path: ctx.config_path.exists().then(|| ctx.config_path.clone()),
        ..UpdateOptions::default()
    };
    let updater = Updater::new(store, options);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let status = runtime.block_on(updater.check_now()).context(ui.t("cli-error-update-check"))?;
    ui.say_args("cli-update-current", &[("version", &status.current)]);
    let Some(latest) = status.latest.clone().filter(|_| status.available) else {
        ui.say("cli-update-none");
        return Ok(());
    };
    ui.say_args("cli-update-available", &[("version", &latest)]);
    if let Some(notes) = &status.notes_url {
        ui.say_args("cli-update-notes", &[("url", notes)]);
    }
    if args.check {
        return Ok(());
    }
    if let Some(obstacle) = updater.self_update_obstacle() {
        bail!(obstacle);
    }
    if !confirmed(ui, args.yes, &ui.ta("cli-update-ask", &[("version", &latest)]), true)? {
        front::say(&ui.t("cli-canceled"));
        return Ok(());
    }
    ui.say("cli-update-installing");
    let version = runtime.block_on(updater.install_latest())?;
    drop(updater);
    for item in ["memex.db", "memex.db-wal", "memex.db-shm", "backups", update::PENDING_FILE] {
        util::chown_tree_like(&config.data_dir.join(item), &config.data_dir)?;
    }
    ui.say_args("cli-update-done", &[("version", &version)]);
    restart_service(&ctx.sys)
}

/// `memex setup`: the interactive menu, full screen when the terminal
/// allows it and line by line otherwise.
pub fn setup(ctx: &mut Context, ask_language: bool) -> Result<()> {
    if !wizard::interactive() {
        bail!(ctx.ui.t("cli-error-not-interactive"));
    }
    if front::fullscreen() {
        return crate::tui::run(ctx, ask_language);
    }
    if ask_language {
        ctx.ui = Ui { lang: wizard::choose_language(ctx.ui.lang)? };
        crate::ui::save_language(&ctx.config_path, ctx.ui.lang);
    }
    let ui = ctx.ui;
    println!("{}", ui.ta("cli-menu-welcome", &[("version", crate::VERSION)]));
    let mut path = vec![MenuId::Main];
    while let Some(current) = path.last() {
        let snapshot = menu::snapshot(ctx);
        let Some(shown) = menu::build(current, &snapshot, ui) else {
            // What this menu was about is gone (a removed channel).
            path.pop();
            continue;
        };
        // A line-by-line list cannot grey entries out: leave them out.
        let items: Vec<&menu::Item> = shown.items.iter().filter(|item| item.disabled.is_none()).collect();
        let labels = items.iter().map(|item| item.label.clone()).collect();
        let action = match wizard::select(ui, &shown.title, labels) {
            Ok(choice) => items[choice].action.clone(),
            Err(e) if e.is::<Canceled>() => Action::Back,
            Err(e) => return Err(e),
        };
        match action {
            Action::Open(id) => path.push(id),
            Action::Back => {
                path.pop();
            }
            Action::Quit => break,
            Action::Run(task) => {
                match menu::run_task(ctx, &task) {
                    Ok(()) => {}
                    Err(e) if e.is::<Canceled>() => println!("{}", ui.t("cli-canceled")),
                    Err(e) => eprintln!("{} {e:#}", ui.t("cli-error")),
                }
                println!();
            }
        }
    }
    Ok(())
}

/// Data directory of the existing installation, or the default one.
pub(crate) fn default_data_dir(ctx: &Context) -> PathBuf {
    ctx.config().map(|c| c.data_dir).unwrap_or_else(|_| PathBuf::from(crate::config::DEFAULT_DATA_DIR))
}
