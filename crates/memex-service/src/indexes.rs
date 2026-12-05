//! The search indexes that are open, and for how long.
//!
//! An open index holds file mappings and caches; one that was written to
//! also holds a writer with its threads. An instance has as many indexes
//! as brains, most of which nobody is looking at: an index is opened by
//! the first search or write that needs it and closed again once idle.
//!
//! - A writer nothing was written with for [`INDEX_WRITER_IDLE_SECS`] is
//!   given back; the index stays open for searches.
//! - An index nobody used for [`INDEX_IDLE_SECS`] is closed.
//! - No more than [`MAX_OPEN_INDEXES`] stay open: beyond that, the ones
//!   used least recently are closed first.
//!
//! An index is only ever closed while nothing else holds it, so there is
//! never more than one open for a brain: two would fight over the lock of
//! the directory and one of them would lose its writes.

use crate::Service;
use memex_core::Result;
use memex_search::SearchIndex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long an index stays open after it was last used, in seconds.
pub const INDEX_IDLE_SECS: u64 = 5 * 60;
/// How long an index keeps its writer after the last write, in seconds.
pub const INDEX_WRITER_IDLE_SECS: u64 = 10;
/// How many indexes stay open at most.
pub const MAX_OPEN_INDEXES: usize = 512;
/// Idle indexes are also looked for when one is opened, this often at most.
const SWEEP_EVERY: Duration = Duration::from_secs(30);

/// When open indexes are closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexLimits {
    /// An index nobody used for this long is closed.
    pub idle: Duration,
    /// A writer nothing was written with for this long is given back.
    pub writer_idle: Duration,
    /// Indexes open at most; the least recently used are closed first.
    pub max_open: usize,
}

impl Default for IndexLimits {
    fn default() -> Self {
        IndexLimits {
            idle: Duration::from_secs(INDEX_IDLE_SECS),
            writer_idle: Duration::from_secs(INDEX_WRITER_IDLE_SECS),
            max_open: MAX_OPEN_INDEXES,
        }
    }
}

pub(crate) struct Open {
    index: Arc<SearchIndex>,
    used: Instant,
}

impl Open {
    /// True when nothing but the table holds the index. Callers get theirs
    /// through the table's lock, so under that lock the answer stays true.
    fn is_free(&self) -> bool {
        Arc::strong_count(&self.index) == 1
    }
}

pub(crate) struct Table {
    pub(crate) open: HashMap<String, Open>,
    limits: IndexLimits,
    swept: Instant,
}

pub(crate) struct OpenIndexes {
    table: Mutex<Table>,
}

impl Default for OpenIndexes {
    fn default() -> Self {
        OpenIndexes {
            table: Mutex::new(Table {
                open: HashMap::new(),
                limits: IndexLimits::default(),
                swept: Instant::now(),
            }),
        }
    }
}

impl Table {
    /// Closes what is idle; returns how many indexes were closed.
    ///
    /// Indexes are dropped under the table's lock: a writer releases the
    /// lock of its directory when dropped, and nobody may open the same
    /// index again before that.
    fn sweep(&mut self) -> usize {
        self.swept = Instant::now();
        let limits = self.limits;
        let before = self.open.len();
        self.open.retain(|_, open| !(open.is_free() && open.used.elapsed() >= limits.idle));
        // More than the limit can be open while that many were in use.
        self.trim("");
        for open in self.open.values() {
            open.index.release_idle_writer(limits.writer_idle);
        }
        before - self.open.len()
    }

    /// Closes the least recently used indexes beyond the limit, sparing
    /// `keep` and those in use.
    fn trim(&mut self, keep: &str) {
        let excess = self.open.len().saturating_sub(self.limits.max_open);
        if excess == 0 {
            return;
        }
        let mut free: Vec<(Instant, String)> = self
            .open
            .iter()
            .filter(|(id, open)| id.as_str() != keep && open.is_free())
            .map(|(id, open)| (open.used, id.clone()))
            .collect();
        free.sort();
        for (_, id) in free.into_iter().take(excess) {
            self.open.remove(&id);
        }
    }
}

impl OpenIndexes {
    pub(crate) fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn get_or_open(
        &self,
        brain_id: &str,
        open: impl FnOnce() -> Result<SearchIndex>,
    ) -> Result<Arc<SearchIndex>> {
        let mut table = self.table();
        if let Some(found) = table.open.get_mut(brain_id) {
            found.used = Instant::now();
            return Ok(found.index.clone());
        }
        if table.swept.elapsed() >= SWEEP_EVERY {
            table.sweep();
        }
        let index = Arc::new(open()?);
        table.open.insert(brain_id.to_string(), Open { index: index.clone(), used: Instant::now() });
        table.trim(brain_id);
        Ok(index)
    }

    pub(crate) fn forget(&self, brain_id: &str) {
        self.table().open.remove(brain_id);
    }
}

impl Service {
    /// Closes the search indexes nobody used lately and gives back the
    /// writers of those nothing was written to: their memory, their
    /// threads and their open files return to the system. Called by the
    /// server's periodic upkeep, and when an index is opened. Returns how
    /// many indexes were closed.
    ///
    /// This is about memory only. The keys of an encrypted brain are
    /// another matter, with their own delay (see
    /// [`Service::close_idle_brains`]): closing the index of an encrypted
    /// brain that stays open only means opening it again at the next
    /// search.
    pub fn close_idle_indexes(&self) -> usize {
        self.indexes.table().sweep()
    }

    /// Changes when open indexes are closed.
    pub fn set_index_limits(&self, limits: IndexLimits) {
        self.indexes.table().limits = limits;
    }

    /// `(open indexes, of which hold a writer)`.
    pub fn open_index_count(&self) -> (usize, usize) {
        let table = self.indexes.table();
        (table.open.len(), table.open.values().filter(|open| open.index.has_writer()).count())
    }
}
