//! Compaction of the histories (see [`memex_vault::compact_history`]).

use crate::Service;
use memex_core::Result;
use memex_vault::CompactReport;

pub use memex_vault::CompactOptions;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

/// Held while histories are compacted (exclusively) or copied (shared), by
/// this process or another: a copy made while objects move from loose
/// files to a pack could miss them in both places.
pub struct HistoriesLock(#[allow(dead_code)] File);

fn lock_file(data_dir: &Path) -> std::io::Result<File> {
    let path = data_dir.join("history.lock");
    // Read access is enough to lock, and is what the server and an
    // administrator running a backup both have on a file either created.
    match File::open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            OpenOptions::new().create(true).truncate(false).write(true).open(&path)
        }
        other => other,
    }
}

impl HistoriesLock {
    /// For copying `history/`: waits for a compaction in progress to end,
    /// and keeps the next one from starting until the lock is dropped.
    /// Take it before the database is copied: what the copy of the
    /// database refers to must still be in the histories copied after it.
    pub fn shared(data_dir: &Path) -> std::io::Result<HistoriesLock> {
        let file = lock_file(data_dir)?;
        file.lock_shared()?;
        Ok(HistoriesLock(file))
    }

    /// For compacting: `None` while a copy or another compaction runs.
    fn exclusive(data_dir: &Path) -> std::io::Result<Option<HistoriesLock>> {
        let file = lock_file(data_dir)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(HistoriesLock(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
}

/// What [`Service::compact_histories`] did, over all brains.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Compaction {
    /// Histories that were compacted.
    pub histories: usize,
    /// Objects gathered into packs.
    pub packed: usize,
    /// Loose object files removed.
    pub loose_removed: usize,
    /// Older packs removed after being rewritten.
    pub packs_removed: usize,
}

impl Service {
    /// Compacts the history of every brain that is worth it: the objects
    /// each save leaves as separate files are gathered into packs, and
    /// those no version refers to any more are removed.
    ///
    /// Safe while brains are written to, and needs no key: encrypted
    /// brains are compacted whether or not they are open. Does nothing
    /// while a backup is copying the histories.
    pub fn compact_histories(&self) -> Result<Compaction> {
        self.compact_histories_with(&CompactOptions::default())
    }

    pub fn compact_histories_with(&self, options: &CompactOptions) -> Result<Compaction> {
        let mut total = Compaction::default();
        let Some(_lock) = HistoriesLock::exclusive(&self.data_dir)? else { return Ok(total) };
        for brain in self.store.list_brains()? {
            // Its history is about to be replaced by the encrypted one.
            if self.is_converting(&brain) {
                continue;
            }
            match self.compact_history(&brain.id, options) {
                Ok(Some(report)) => {
                    total.histories += 1;
                    total.packed += report.packed;
                    total.loose_removed += report.loose_removed;
                    total.packs_removed += report.packs_removed;
                }
                Ok(None) => {}
                // One history that cannot be compacted keeps its loose
                // objects; the others are still worth doing.
                Err(e) => tracing::warn!("cannot compact the history of {}: {e}", brain.slug),
            }
        }
        Ok(total)
    }

    /// Compacts the history of one brain. `None`: there was nothing to do.
    pub(crate) fn compact_history(
        &self,
        brain_id: &str,
        options: &CompactOptions,
    ) -> Result<Option<CompactReport>> {
        let Some(brain) = self.store.get_brain(brain_id)? else { return Ok(None) };
        let referenced = || self.store.referenced_blobs(&brain.id);
        memex_vault::compact_history(&self.history_dir(&brain), &referenced, options)
    }
}
