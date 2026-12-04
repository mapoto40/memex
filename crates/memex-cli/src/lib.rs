//! Library side of the `memex` binary: the setup assistant, backups,
//! self-update and the tunnel supervisor.
//!
//! The binary (`main.rs`) only parses arguments and dispatches here; the
//! server itself (`serve.rs`) calls [`tunnel::start`], [`update::Updater`],
//! [`update::confirm_boot`] and [`update::rollback_if_boot_failed`].

pub mod backup;
pub mod commands;
pub mod config;
pub mod front;
pub mod menu;
pub mod model;
pub mod notify;
pub mod settings;
pub mod setup;
pub mod status;
pub mod system;
pub mod tui;
pub mod tunnel;
pub mod ui;
pub mod update;
pub mod util;

/// GitHub repository releases are published to.
pub const REPOSITORY: &str = memex_core::REPOSITORY;
/// Name of the systemd service.
pub const SERVICE_NAME: &str = "memex.service";
/// System user and group the service runs as.
pub const SERVICE_USER: &str = "memex";
/// Version of this binary.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
