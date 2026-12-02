//! Extension point for picking up edits made directly on the server's disk.
//!
//! V0 does not watch the brain folders: every change goes through the app,
//! MCP or sync. The pieces needed to add that later already exist:
//!
//! - [`ChangeSource`] is what a watcher implements (inotify, polling…);
//! - the service layer's `reconcile` compares a brain folder with the file
//!   index and records the differences as changes made via `external`. A
//!   watcher only has to call it for the brains it reports.
//!
//! `memex reindex` runs the same reconciliation by hand.

use std::sync::mpsc::Receiver;

/// A hint that something changed on disk inside a brain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalChange {
    /// Slug (folder name) of the brain that changed.
    pub brain_slug: String,
}

/// Something able to report on-disk changes.
pub trait ChangeSource: Send {
    /// Starts watching `brains_dir`. Events are delivered on the returned channel.
    fn watch(self: Box<Self>, brains_dir: &std::path::Path) -> std::io::Result<Receiver<ExternalChange>>;
}

/// The V0 source: reports nothing.
pub struct NoWatcher;

impl ChangeSource for NoWatcher {
    fn watch(self: Box<Self>, _brains_dir: &std::path::Path) -> std::io::Result<Receiver<ExternalChange>> {
        let (_tx, rx) = std::sync::mpsc::channel();
        Ok(rx)
    }
}
