//! Interfaces implemented outside this crate (by the `memex` binary) and
//! called from HTTP handlers.

use serde::{Deserialize, Serialize};

/// State of the self-update subsystem, as shown in the admin UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UpdateStatus {
    /// Version currently running.
    pub current: String,
    /// Latest published version, when known.
    pub latest: Option<String>,
    /// A newer version than `current` is published.
    pub available: bool,
    /// `auto`, `notify` or `manual`.
    pub mode: String,
    /// UNIX time of the last successful check.
    pub last_checked: Option<i64>,
    /// Link to the release notes of `latest`.
    pub notes_url: Option<String>,
    /// False when the binary cannot replace itself (not installed by the
    /// installer, read-only location…). The UI then shows instructions.
    pub can_self_update: bool,
    /// Last error met while checking or updating.
    pub error: Option<String>,
}

/// Self-update operations exposed to administrators.
#[async_trait::async_trait]
pub trait UpdateController: Send + Sync {
    fn status(&self) -> UpdateStatus;
    /// Queries the release feed now.
    async fn check(&self) -> Result<UpdateStatus, String>;
    /// Downloads, verifies and installs the latest version, then restarts
    /// the service. Returns once the restart has been scheduled.
    async fn apply(&self) -> Result<(), String>;
}

/// Used when the binary is run without update support (tests, development).
pub struct NoUpdates;

#[async_trait::async_trait]
impl UpdateController for NoUpdates {
    fn status(&self) -> UpdateStatus {
        UpdateStatus {
            current: env!("CARGO_PKG_VERSION").to_string(),
            mode: "manual".into(),
            ..Default::default()
        }
    }
    async fn check(&self) -> Result<UpdateStatus, String> {
        Ok(self.status())
    }
    async fn apply(&self) -> Result<(), String> {
        Err("self-update is not available in this build".into())
    }
}
