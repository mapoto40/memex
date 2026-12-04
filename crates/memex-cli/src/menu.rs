//! The menus of the assistant: what each one offers given the state of the
//! machine, and what each entry does.
//!
//! Building a menu is a pure function of a [`Snapshot`], so the same tree
//! serves the full-screen interface and the line-by-line one, and is
//! tested without a terminal.

use crate::commands::{self, Context};
use crate::notify::{self, ChannelAction};
use crate::settings::{self, Key};
use crate::status::ServiceState;
use crate::ui::Ui;
use anyhow::Result;
use std::path::PathBuf;

/// A menu of the assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuId {
    Main,
    Update,
    Config,
    Notify,
    /// The notification channel with this id.
    Channel(String),
    Model,
    Admin,
}

/// Something the assistant runs, showing its output and asking its
/// questions on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Task {
    Install,
    Update,
    UpdateCheck,
    Rollback,
    Status,
    Backup,
    Restore,
    ConfigShow,
    ConfigEdit(Key),
    NotifyAdd,
    Channel(String, ChannelAction),
    ModelStatus,
    ModelInstall,
    ModelRemove,
    PasswordLink,
    AdminKey,
    Erase,
    Uninstall,
}

impl Task {
    /// Whether the output must stay readable after the full-screen
    /// interface closes: it carries a key or a link shown only once.
    pub fn keep_output(&self) -> bool {
        matches!(self, Task::Install | Task::PasswordLink | Task::AdminKey | Task::Erase)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Open(MenuId),
    Run(Task),
    Back,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// One line of explanation, shown for the highlighted entry.
    pub detail: String,
    pub action: Action,
    /// Why the entry cannot be used right now.
    pub disabled: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelRow {
    pub id: String,
    /// Name, provider and state, already translated.
    pub summary: String,
    pub enabled: bool,
}

/// What the menus depend on.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// A configuration file or a database exists.
    pub installed: bool,
    /// The database exists: accounts, settings and channels can be managed.
    pub has_data: bool,
    pub service: ServiceState,
    /// Address of the instance, when installed.
    pub url: Option<String>,
    /// Changeable settings and their current value.
    pub settings: Vec<(Key, String)>,
    pub channels: Vec<ChannelRow>,
}

impl Snapshot {
    /// A machine without Memex.
    pub fn empty() -> Snapshot {
        Snapshot {
            installed: false,
            has_data: false,
            service: ServiceState::NotInstalled,
            url: None,
            settings: Vec::new(),
            channels: Vec::new(),
        }
    }
}

/// Reads the state of the machine. Never fails: what cannot be read (no
/// permission, nothing installed) is reported as absent.
pub fn snapshot(ctx: &Context) -> Snapshot {
    use crate::setup::systemd;
    use crate::system::System as _;
    let ui = ctx.ui;
    let config_found = ctx.config_path.exists();
    let Ok(config) = ctx.config() else {
        // The file is there but cannot be read: every command will say so.
        return Snapshot { installed: config_found, ..Snapshot::empty() };
    };
    let db = config.data_dir.join("memex.db");
    let store = if db.exists() { memex_store::Store::open(&db).ok() } else { None };
    let installed = config_found || store.is_some();
    let service = if !ctx.sys.exists(std::path::Path::new(systemd::UNIT_PATH)) {
        ServiceState::NotInstalled
    } else if systemd::is_active(&ctx.sys) {
        ServiceState::Active
    } else {
        ServiceState::Stopped
    };
    let snapshot = Snapshot {
        installed,
        has_data: store.is_some(),
        service,
        url: installed.then(|| crate::setup::reset::instance_url(&config, store.as_ref())),
        settings: Key::ALL
            .into_iter()
            .map(|key| (key, settings::read(key, &config, store.as_ref())))
            .collect(),
        channels: store
            .as_ref()
            .and_then(|s| s.list_notify_channels().ok())
            .unwrap_or_default()
            .iter()
            .map(|c| ChannelRow { id: c.id.clone(), summary: notify::summary(c, ui), enabled: c.enabled })
            .collect(),
    };
    drop(store);
    crate::util::chown_db_like(&config.data_dir);
    snapshot
}

/// An entry with its label and the explanation shown when highlighted.
fn item(ui: Ui, key: &str, help: &str, action: Action) -> Item {
    Item { label: ui.t(key), detail: ui.t(help), action, disabled: None }
}

/// An entry that needs no explanation.
fn bare(ui: Ui, key: &str, action: Action) -> Item {
    Item { label: ui.t(key), detail: String::new(), action, disabled: None }
}

fn back(ui: Ui) -> Item {
    bare(ui, "cli-menu-back", Action::Back)
}

/// The content of the menu `id`, or `None` when what it is about no longer
/// exists (a removed channel).
pub fn build(id: &MenuId, snap: &Snapshot, ui: Ui) -> Option<Menu> {
    let run = |key: &str, help: &str, task: Task| item(ui, key, help, Action::Run(task));
    let open = |key: &str, help: &str, menu: MenuId| item(ui, key, help, Action::Open(menu));
    // Everything that reads or changes accounts, settings and channels
    // needs the database.
    let needs_data = |mut entry: Item| {
        if !snap.has_data {
            entry.disabled = Some(ui.t("cli-menu-needs-data"));
        }
        entry
    };
    let menu = match id {
        MenuId::Main if !snap.installed => Menu {
            title: ui.t("cli-menu-title-fresh"),
            items: vec![
                run("cli-menu-install", "cli-menu-install-help", Task::Install),
                bare(ui, "cli-menu-quit", Action::Quit),
            ],
        },
        MenuId::Main => Menu {
            title: ui.t("cli-menu-title"),
            items: vec![
                run("cli-menu-reinstall", "cli-menu-reinstall-help", Task::Install),
                open("cli-menu-update", "cli-menu-update-help", MenuId::Update),
                run("cli-menu-status", "cli-menu-status-help", Task::Status),
                needs_data(run("cli-menu-backup", "cli-menu-backup-help", Task::Backup)),
                run("cli-menu-restore", "cli-menu-restore-help", Task::Restore),
                open("cli-menu-config", "cli-menu-config-help", MenuId::Config),
                needs_data(open("cli-menu-notify", "cli-menu-notify-help", MenuId::Notify)),
                needs_data(open("cli-menu-model", "cli-menu-model-help", MenuId::Model)),
                needs_data(open("cli-menu-admin", "cli-menu-admin-help", MenuId::Admin)),
                needs_data(run("cli-menu-erase", "cli-menu-erase-help", Task::Erase)),
                run("cli-menu-uninstall", "cli-menu-uninstall-help", Task::Uninstall),
                bare(ui, "cli-menu-quit", Action::Quit),
            ],
        },
        MenuId::Update => Menu {
            title: ui.t("cli-menu-update"),
            items: vec![
                run("cli-menu-update-install", "cli-menu-update-install-help", Task::Update),
                run("cli-menu-update-check", "cli-menu-update-check-help", Task::UpdateCheck),
                run("cli-menu-update-rollback", "cli-menu-update-rollback-help", Task::Rollback),
                back(ui),
            ],
        },
        MenuId::Config => {
            let mut items: Vec<Item> = snap
                .settings
                .iter()
                .map(|(key, value)| {
                    let entry = Item {
                        label: ui.ta(
                            "cli-menu-config-entry",
                            &[
                                ("label", &ui.t(key.label_key())),
                                ("value", &settings::display(*key, value, ui)),
                            ],
                        ),
                        detail: ui.t(key.help_key()),
                        action: Action::Run(Task::ConfigEdit(*key)),
                        disabled: None,
                    };
                    match key.origin() {
                        settings::Origin::Database => needs_data(entry),
                        settings::Origin::File => entry,
                    }
                })
                .collect();
            items.push(run("cli-menu-config-show", "cli-menu-config-show-help", Task::ConfigShow));
            items.push(back(ui));
            Menu { title: ui.t("cli-menu-config"), items }
        }
        MenuId::Notify => {
            let mut items: Vec<Item> = snap
                .channels
                .iter()
                .map(|channel| Item {
                    label: channel.summary.clone(),
                    detail: ui.t("cli-menu-channel-help"),
                    action: Action::Open(MenuId::Channel(channel.id.clone())),
                    disabled: None,
                })
                .collect();
            items.push(run("cli-menu-notify-add", "cli-menu-notify-add-help", Task::NotifyAdd));
            items.push(back(ui));
            let title = if snap.channels.is_empty() { "cli-menu-notify-empty" } else { "cli-menu-notify" };
            Menu { title: ui.t(title), items }
        }
        MenuId::Channel(channel_id) => {
            let channel = snap.channels.iter().find(|c| c.id == *channel_id)?;
            let act =
                |key: &str, help: &str, action| run(key, help, Task::Channel(channel_id.clone(), action));
            let (toggle, toggle_help) = if channel.enabled {
                ("cli-menu-channel-disable", "cli-menu-channel-disable-help")
            } else {
                ("cli-menu-channel-enable", "cli-menu-channel-enable-help")
            };
            Menu {
                title: channel.summary.clone(),
                items: vec![
                    act("cli-menu-channel-test", "cli-menu-channel-test-help", ChannelAction::Test),
                    act("cli-menu-channel-edit", "cli-menu-channel-edit-help", ChannelAction::Edit),
                    act(toggle, toggle_help, ChannelAction::Toggle),
                    act("cli-menu-channel-remove", "cli-menu-channel-remove-help", ChannelAction::Remove),
                    back(ui),
                ],
            }
        }
        MenuId::Model => Menu {
            title: ui.t("cli-menu-model"),
            items: vec![
                run("cli-menu-model-status", "cli-menu-model-status-help", Task::ModelStatus),
                run("cli-menu-model-install", "cli-menu-model-install-help", Task::ModelInstall),
                run("cli-menu-model-remove", "cli-menu-model-remove-help", Task::ModelRemove),
                back(ui),
            ],
        },
        MenuId::Admin => Menu {
            title: ui.t("cli-menu-admin"),
            items: vec![
                run("cli-menu-admin-link", "cli-menu-admin-link-help", Task::PasswordLink),
                run("cli-menu-admin-key", "cli-menu-admin-key-help", Task::AdminKey),
                back(ui),
            ],
        },
    };
    Some(menu)
}

/// Title of the screen that shows a task running.
pub fn task_title(task: &Task, ui: Ui) -> String {
    let key = match task {
        Task::Install => "cli-menu-install",
        Task::Update => "cli-menu-update-install",
        Task::UpdateCheck => "cli-menu-update-check",
        Task::Rollback => "cli-menu-update-rollback",
        Task::Status => "cli-menu-status",
        Task::Backup => "cli-menu-backup",
        Task::Restore => "cli-menu-restore",
        Task::ConfigShow => "cli-menu-config-show",
        Task::ConfigEdit(key) => key.label_key(),
        Task::NotifyAdd => "cli-menu-notify-add",
        Task::Channel(_, ChannelAction::Test) => "cli-menu-channel-test",
        Task::Channel(_, ChannelAction::Edit) => "cli-menu-channel-edit",
        Task::Channel(_, ChannelAction::Toggle) => "cli-menu-notify",
        Task::Channel(_, ChannelAction::Remove) => "cli-menu-channel-remove",
        Task::ModelStatus => "cli-menu-model-status",
        Task::ModelInstall => "cli-menu-model-install",
        Task::ModelRemove => "cli-menu-model-remove",
        Task::PasswordLink => "cli-menu-admin-link",
        Task::AdminKey => "cli-menu-admin-key",
        Task::Erase => "cli-menu-erase",
        Task::Uninstall => "cli-menu-uninstall",
    };
    ui.t(key)
}

/// Runs a task of the menu, with the same code as the subcommand.
pub fn run_task(ctx: &Context, task: &Task) -> Result<()> {
    use crate::model::{ModelCommand, ModelInstallArgs, ModelRemoveArgs};
    use crate::settings::ConfigCommand;
    use crate::setup::{plan, wizard};
    use commands::{BackupArgs, InstallArgs, ResetArgs, RestoreArgs, UninstallArgs, UpdateArgs};
    let ui = ctx.ui;
    match task {
        Task::Install => commands::install(
            ctx,
            &InstallArgs {
                port: plan::DEFAULT_PORT,
                data_dir: commands::default_data_dir(ctx),
                ..InstallArgs::default()
            },
        ),
        Task::Update => commands::update(ctx, &UpdateArgs::default()),
        Task::UpdateCheck => commands::update(ctx, &UpdateArgs { check: true, ..UpdateArgs::default() }),
        Task::Rollback => commands::update(ctx, &UpdateArgs { rollback: true, ..UpdateArgs::default() }),
        Task::Status => commands::status(ctx),
        Task::Backup => commands::backup(ctx, &BackupArgs::default()),
        Task::Restore => {
            let file = wizard::text(&ui.t("cli-restore-ask-file"), None)?;
            commands::restore(ctx, &RestoreArgs { file: PathBuf::from(file), yes: false })
        }
        Task::ConfigShow => settings::command(ctx, &ConfigCommand::Show),
        Task::ConfigEdit(key) => settings::edit(ctx, *key),
        Task::NotifyAdd => notify::add(ctx),
        Task::Channel(id, action) => notify::act(ctx, id, *action),
        Task::ModelStatus => commands::model(ctx, &ModelCommand::Status),
        Task::ModelInstall => commands::model(ctx, &ModelCommand::Install(ModelInstallArgs::default())),
        Task::ModelRemove => commands::model(ctx, &ModelCommand::Remove(ModelRemoveArgs::default())),
        Task::PasswordLink => {
            commands::reset(ctx, &ResetArgs { password_link: true, ..ResetArgs::default() })
        }
        Task::AdminKey => commands::admin_key(ctx),
        Task::Erase => commands::reset(ctx, &ResetArgs { erase: true, ..ResetArgs::default() }),
        Task::Uninstall => commands::uninstall(ctx, &UninstallArgs::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UI: Ui = Ui { lang: "en" };

    fn installed() -> Snapshot {
        Snapshot {
            installed: true,
            has_data: true,
            service: ServiceState::Active,
            url: Some("https://brain.example.com".into()),
            settings: vec![
                (Key::PublicUrl, "https://brain.example.com".into()),
                (Key::UpdateMode, "auto".into()),
            ],
            channels: vec![ChannelRow {
                id: "c1".into(),
                summary: "Mail - E-mail (Resend) - on".into(),
                enabled: true,
            }],
        }
    }

    fn actions(menu: &Menu) -> Vec<&Action> {
        menu.items.iter().filter(|i| i.disabled.is_none()).map(|i| &i.action).collect()
    }

    #[test]
    fn a_fresh_machine_only_offers_to_install() {
        let menu = build(&MenuId::Main, &Snapshot::empty(), UI).unwrap();
        assert_eq!(actions(&menu), [&Action::Run(Task::Install), &Action::Quit]);
    }

    #[test]
    fn an_installed_machine_offers_everything() {
        let menu = build(&MenuId::Main, &installed(), UI).unwrap();
        assert!(menu.items.iter().all(|i| i.disabled.is_none()));
        for expected in [
            Action::Run(Task::Install),
            Action::Open(MenuId::Update),
            Action::Run(Task::Status),
            Action::Run(Task::Backup),
            Action::Run(Task::Restore),
            Action::Open(MenuId::Config),
            Action::Open(MenuId::Notify),
            Action::Open(MenuId::Model),
            Action::Open(MenuId::Admin),
            Action::Run(Task::Erase),
            Action::Run(Task::Uninstall),
            Action::Quit,
        ] {
            assert!(actions(&menu).contains(&&expected), "{expected:?}");
        }
        assert_eq!(menu.items.last().unwrap().action, Action::Quit);
    }

    #[test]
    fn without_a_database_what_needs_it_is_disabled_with_a_reason() {
        let snap = Snapshot { has_data: false, channels: Vec::new(), ..installed() };
        let menu = build(&MenuId::Main, &snap, UI).unwrap();
        let disabled: Vec<&Action> = menu
            .items
            .iter()
            .filter(|i| i.disabled.as_deref().is_some_and(|r| !r.is_empty()))
            .map(|i| &i.action)
            .collect();
        assert_eq!(
            disabled,
            [
                &Action::Run(Task::Backup),
                &Action::Open(MenuId::Notify),
                &Action::Open(MenuId::Model),
                &Action::Open(MenuId::Admin),
                &Action::Run(Task::Erase),
            ]
        );
        // File settings stay editable; database ones do not.
        let config = build(&MenuId::Config, &snap, UI).unwrap();
        let editable = actions(&config);
        assert!(editable.contains(&&Action::Run(Task::ConfigEdit(Key::PublicUrl))));
        assert!(!editable.contains(&&Action::Run(Task::ConfigEdit(Key::UpdateMode))));
    }

    #[test]
    fn settings_show_their_value_and_channels_their_state() {
        let config = build(&MenuId::Config, &installed(), UI).unwrap();
        assert!(config.items[0].label.ends_with(": https://brain.example.com"), "{}", config.items[0].label);
        assert_eq!(config.items[0].action, Action::Run(Task::ConfigEdit(Key::PublicUrl)));
        assert_eq!(config.items.last().unwrap().action, Action::Back);

        let notify = build(&MenuId::Notify, &installed(), UI).unwrap();
        assert_eq!(notify.items[0].action, Action::Open(MenuId::Channel("c1".into())));
        assert_eq!(notify.items[1].action, Action::Run(Task::NotifyAdd));

        let channel = build(&MenuId::Channel("c1".into()), &installed(), UI).unwrap();
        assert_eq!(channel.items[0].action, Action::Run(Task::Channel("c1".into(), ChannelAction::Test)));
        assert!(channel.items.iter().any(|i| i.label == UI.t("cli-menu-channel-disable")));
        // The channel was removed meanwhile: its menu is gone.
        assert_eq!(build(&MenuId::Channel("ghost".into()), &installed(), UI), None);
    }

    #[test]
    fn every_entry_is_translated_and_explained() {
        let menus = [
            MenuId::Main,
            MenuId::Update,
            MenuId::Config,
            MenuId::Notify,
            MenuId::Channel("c1".into()),
            MenuId::Model,
            MenuId::Admin,
        ];
        for lang in ["en", "fr"] {
            let ui = Ui { lang };
            for id in &menus {
                let menu = build(id, &installed(), ui).unwrap();
                for entry in &menu.items {
                    assert!(!entry.label.starts_with("cli-"), "{lang} {id:?}: {}", entry.label);
                    assert!(!entry.detail.starts_with("cli-"), "{lang} {id:?}: {}", entry.detail);
                    if let Action::Run(task) = &entry.action {
                        assert!(!task_title(task, ui).starts_with("cli-"), "{task:?}");
                    }
                }
            }
        }
    }
}
