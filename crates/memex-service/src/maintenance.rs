use crate::files::is_text_path;
use crate::Service;
use memex_core::{content_hash, Brain, Error, NotePath, Principal, Result, Role, Via};
use memex_search::links::extract_links;
use memex_vault::FileOp;
use serde::Serialize;
use std::collections::HashMap;

/// What [`Service::reconcile`] found.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ReconcileReport {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub indexed: usize,
}

impl Service {
    /// The principal used for changes that no user made (files edited
    /// directly on the server's disk).
    fn external_principal() -> Principal {
        Principal {
            user_id: "external".into(),
            user_name: "external".into(),
            role: Role::Admin,
            via: Via::External,
            client: None,
            restrictions: None,
            can_write: true,
        }
    }

    /// Brings the index in line with the brain folder: files added, changed
    /// or removed outside of Memex are recorded as changes made via
    /// `external`, so history, search and sync all see them.
    ///
    /// Runs on `memex reindex` and after a restore; an on-disk watcher would
    /// call the same function.
    pub fn reconcile(&self, brain_id: &str) -> Result<ReconcileReport> {
        let brain = self.store.get_brain(brain_id)?.ok_or_else(|| Error::not_found("brain"))?;
        let vault = self.vault(&brain)?;
        let mut known: HashMap<String, String> =
            self.store.list_files(&brain.id)?.into_iter().map(|f| (f.path, f.hash)).collect();
        let mut report = ReconcileReport::default();
        let mut ops = Vec::new();
        for entry in vault.scan()?.into_iter().filter(|e| !e.is_dir) {
            let path = NotePath::parse(&entry.path)?;
            if entry.size > memex_core::MAX_FILE_SIZE {
                tracing::warn!("skipping {}:{} (over 50 MB)", brain.slug, entry.path);
                known.remove(&entry.path);
                continue;
            }
            let bytes = vault.read(&path)?;
            match known.remove(&entry.path) {
                Some(hash) if hash == content_hash(&bytes) => {}
                Some(_) => {
                    report.modified += 1;
                    ops.push(FileOp::Put { path, bytes });
                }
                None => {
                    report.added += 1;
                    ops.push(FileOp::Put { path, bytes });
                }
            }
        }
        for path in known.into_keys() {
            report.removed += 1;
            ops.push(FileOp::Delete { path: NotePath::parse(&path)? });
        }
        // Commit in batches to keep memory and commit size reasonable.
        for chunk in ops.chunks(200) {
            // Committing writes each file again from the copy read above.
            // A file that changed on disk since then must not be put back to
            // that copy: it is left for the next reconciliation.
            let still_true: Vec<FileOp> = chunk
                .iter()
                .filter(|op| match op {
                    FileOp::Put { path, bytes } => vault.read(path).is_ok_and(|now| now == *bytes),
                    FileOp::Delete { path } => !vault.is_file(path),
                })
                .cloned()
                .collect();
            self.commit(&Self::external_principal(), &brain, still_true, "External changes")?;
        }
        if self.index(&brain)?.is_empty() {
            report.indexed = self.reindex(&brain)?;
        }
        Ok(report)
    }

    /// Rebuilds the search index and the link table of a brain from disk.
    pub fn reindex(&self, brain: &Brain) -> Result<usize> {
        let vault = self.vault(brain)?;
        let index = self.index(brain)?;
        index.clear()?;
        let mut docs = Vec::new();
        for f in self.store.list_files(&brain.id)? {
            if !is_text_path(&f.path) {
                continue;
            }
            let path = NotePath::parse(&f.path)?;
            let Ok(bytes) = vault.read(&path) else { continue };
            let Ok(text) = String::from_utf8(bytes) else { continue };
            let links = if path.is_markdown() { extract_links(&text) } else { Vec::new() };
            self.store.set_links(&brain.id, &f.path, &links)?;
            docs.push((f.path, text));
        }
        index.upsert_many(&docs)?;
        Ok(docs.len())
    }

    /// Reconciles every brain. Returns `(slug, report)` pairs.
    pub fn reconcile_all(&self) -> Result<Vec<(String, ReconcileReport)>> {
        let mut out = Vec::new();
        for brain in self.store.list_brains()? {
            out.push((brain.slug.clone(), self.reconcile(&brain.id)?));
        }
        Ok(out)
    }
}
