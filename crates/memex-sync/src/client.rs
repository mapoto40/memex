//! A headless sync client: keeps a local folder in step with one brain.
//!
//! The engine is transport-agnostic ([`Transport`]). It never deletes or
//! overwrites a locally modified file: when both sides changed, the local
//! version is pushed with its base and the server merges or keeps both.

use crate::protocol::*;
use memex_core::{content_hash, NotePath, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// How the client talks to the server.
pub trait Transport {
    fn snapshot(&self) -> Result<Snapshot>;
    fn changes(&self, since: i64) -> Result<ChangesPage>;
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>>;
    fn push(&self, req: &PushRequest) -> Result<PushResponse>;
}

/// What the client remembers between runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SyncState {
    pub cursor: i64,
    pub scope: String,
    /// For each synced path, the hash both sides last agreed on.
    pub files: BTreeMap<String, String>,
}

/// Summary of one sync pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncReport {
    pub downloaded: Vec<String>,
    pub uploaded: Vec<String>,
    pub deleted_locally: Vec<String>,
    pub deleted_remotely: Vec<String>,
    pub merged: Vec<String>,
    /// `(path, conflict copy)` pairs.
    pub conflicts: Vec<(String, String)>,
    /// `(path, error code)` for ops the server refused.
    pub errors: Vec<(String, String)>,
    /// A full snapshot was taken (first run, or rights changed).
    pub full: bool,
}

impl SyncReport {
    pub fn is_noop(&self) -> bool {
        self.downloaded.is_empty()
            && self.uploaded.is_empty()
            && self.deleted_locally.is_empty()
            && self.deleted_remotely.is_empty()
            && self.merged.is_empty()
            && self.conflicts.is_empty()
            && self.errors.is_empty()
    }
}

pub struct SyncClient<T: Transport> {
    transport: T,
    root: PathBuf,
    state_path: PathBuf,
    pub device_id: String,
    pub device_name: String,
}

/// Largest batch of content sent in one push request.
const PUSH_BATCH_BYTES: usize = 8 * 1024 * 1024;

impl<T: Transport> SyncClient<T> {
    /// `root` is the local folder; `state_path` a file outside of it.
    pub fn new(transport: T, root: &Path, state_path: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        Ok(SyncClient {
            transport,
            root: root.to_path_buf(),
            state_path: state_path.to_path_buf(),
            device_id: String::new(),
            device_name: "headless".into(),
        })
    }

    pub fn state(&self) -> SyncState {
        fs::read(&self.state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save_state(&self, state: &SyncState) -> Result<()> {
        if let Some(dir) = self.state_path.parent() {
            fs::create_dir_all(dir)?;
        }
        let dir = self.state_path.parent().unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(state).map_err(memex_core::Error::internal)?)?;
        tmp.persist(&self.state_path).map_err(|e| memex_core::Error::internal(e.error))?;
        Ok(())
    }

    fn full_path(&self, path: &str) -> Result<PathBuf> {
        // Validates the path: nothing coming from the server can escape `root`.
        let p = NotePath::parse(path)?;
        Ok(self.root.join(p.as_str()))
    }

    fn write_local(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let full = self.full_path(path)?;
        let dir = full.parent().unwrap_or(&self.root);
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.persist(&full).map_err(|e| memex_core::Error::internal(e.error))?;
        Ok(())
    }

    fn delete_local(&self, path: &str) -> Result<()> {
        let full = self.full_path(path)?;
        match fs::remove_file(&full) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // Tidy up folders left empty.
        let mut dir = full.parent().map(Path::to_path_buf);
        while let Some(d) = dir.filter(|d| d != &self.root && d.starts_with(&self.root)) {
            if fs::remove_dir(&d).is_err() {
                break;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
        Ok(())
    }

    /// `path → hash` of every syncable local file.
    fn scan(&self) -> Result<BTreeMap<String, String>> {
        fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) -> Result<()> {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else { continue };
                let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
                // Skips reserved names and anything the server would refuse.
                if NotePath::parse(&rel).is_err() {
                    continue;
                }
                let ft = entry.file_type()?;
                if ft.is_dir() {
                    walk(&entry.path(), &rel, out)?;
                } else if ft.is_file() {
                    out.insert(rel, content_hash(&fs::read(entry.path())?));
                }
            }
            Ok(())
        }
        let mut out = BTreeMap::new();
        walk(&self.root, "", &mut out)?;
        Ok(out)
    }

    /// Brings the local copy to `remote` for one path, unless it was
    /// modified locally (then the push will sort it out).
    fn pull_one(
        &self,
        path: &str,
        remote: Option<&str>,
        state: &mut SyncState,
        local: &mut BTreeMap<String, String>,
        report: &mut SyncReport,
    ) -> Result<()> {
        let base = state.files.get(path).cloned();
        let loc = local.get(path).cloned();
        match remote {
            Some(hash) => {
                if loc.as_deref() == Some(hash) {
                    state.files.insert(path.to_string(), hash.to_string());
                } else if loc == base {
                    let bytes = self.transport.blob(path, hash)?;
                    self.write_local(path, &bytes)?;
                    local.insert(path.to_string(), hash.to_string());
                    state.files.insert(path.to_string(), hash.to_string());
                    report.downloaded.push(path.to_string());
                }
                // else: changed on both sides; keep the base, push decides.
            }
            None => {
                if loc == base {
                    if loc.is_some() {
                        self.delete_local(path)?;
                        local.remove(path);
                        report.deleted_locally.push(path.to_string());
                    }
                    state.files.remove(path);
                } else {
                    // Deleted remotely but edited here: it will be pushed
                    // again as a new file rather than silently lost.
                    state.files.remove(path);
                }
            }
        }
        Ok(())
    }

    /// One full pass: pull, push, save.
    pub fn sync_once(&self) -> Result<SyncReport> {
        let mut state = self.state();
        let mut local = self.scan()?;
        let mut report = SyncReport::default();

        // ----- pull -----
        let mut page = if state.cursor > 0 { Some(self.transport.changes(state.cursor)?) } else { None };
        let needs_full = match &page {
            Some(p) => p.scope != state.scope,
            None => true,
        };
        if needs_full {
            let snap = self.transport.snapshot()?;
            report.full = true;
            let remote: BTreeMap<&str, &str> =
                snap.files.iter().map(|f| (f.path.as_str(), f.hash.as_str())).collect();
            for (path, hash) in &remote {
                self.pull_one(path, Some(hash), &mut state, &mut local, &mut report)?;
            }
            // Tracked files that vanished from the snapshot were deleted, or
            // moved out of what we may see.
            let gone: Vec<String> =
                state.files.keys().filter(|p| !remote.contains_key(p.as_str())).cloned().collect();
            for path in gone {
                self.pull_one(&path, None, &mut state, &mut local, &mut report)?;
            }
            state.cursor = snap.seq;
            state.scope = snap.scope;
            page = None;
        }
        loop {
            let p = match page.take() {
                Some(p) => p,
                None => self.transport.changes(state.cursor)?,
            };
            // Only the latest state of each path matters.
            let mut latest: BTreeMap<&str, Option<&str>> = BTreeMap::new();
            for c in &p.changes {
                latest.insert(&c.path, if c.op == Op::Delete { None } else { c.hash.as_deref() });
            }
            for (path, hash) in latest {
                self.pull_one(path, hash, &mut state, &mut local, &mut report)?;
            }
            state.cursor = p.cursor;
            if !p.more {
                break;
            }
        }

        // ----- push -----
        let mut ops: Vec<PushOp> = Vec::new();
        for (path, hash) in &local {
            if state.files.get(path) != Some(hash) {
                let bytes = fs::read(self.full_path(path)?)?;
                ops.push(PushOp::put(path, state.files.get(path).cloned(), &bytes));
            }
        }
        for (path, hash) in &state.files {
            if !local.contains_key(path) {
                ops.push(PushOp::Delete { path: path.clone(), base: Some(hash.clone()) });
            }
        }
        let mut batch: Vec<PushOp> = Vec::new();
        let mut batch_bytes = 0;
        let mut batches: Vec<Vec<PushOp>> = Vec::new();
        for op in ops {
            let size = match &op {
                PushOp::Put { content, .. } => content.len(),
                PushOp::Delete { .. } => 0,
            };
            if !batch.is_empty() && batch_bytes + size > PUSH_BATCH_BYTES {
                batches.push(std::mem::take(&mut batch));
                batch_bytes = 0;
            }
            batch_bytes += size;
            batch.push(op);
        }
        if !batch.is_empty() {
            batches.push(batch);
        }
        for ops in batches {
            let req = PushRequest {
                device_id: Some(self.device_id.clone()).filter(|d| !d.is_empty()),
                device_name: Some(self.device_name.clone()),
                ops,
            };
            let res = self.transport.push(&req)?;
            for (op, result) in req.ops.iter().zip(res.results) {
                self.handle_result(op, result, &mut state, &mut report)?;
            }
        }
        self.save_state(&state)?;
        Ok(report)
    }

    fn fetch(&self, path: &str, hash: &str, state: &mut SyncState) -> Result<()> {
        let bytes = self.transport.blob(path, hash)?;
        self.write_local(path, &bytes)?;
        state.files.insert(path.to_string(), hash.to_string());
        Ok(())
    }

    fn handle_result(
        &self,
        op: &PushOp,
        result: PushResult,
        state: &mut SyncState,
        report: &mut SyncReport,
    ) -> Result<()> {
        match result {
            PushResult::Ok { path, hash: Some(hash) } => {
                state.files.insert(path.clone(), hash);
                report.uploaded.push(path);
            }
            PushResult::Ok { path, hash: None } => {
                state.files.remove(&path);
                if matches!(op, PushOp::Delete { .. }) {
                    report.deleted_remotely.push(path);
                }
            }
            PushResult::Merged { path, hash, content } => {
                let bytes = decode(&content).unwrap_or_default();
                self.write_local(&path, &bytes)?;
                state.files.insert(path.clone(), hash);
                report.merged.push(path);
            }
            PushResult::Conflict { path, server_hash, conflict_path, conflict_hash } => {
                // Our version now lives in the conflict copy; take the server's.
                self.fetch(&conflict_path, &conflict_hash, state)?;
                self.fetch(&path, &server_hash, state)?;
                report.conflicts.push((path, conflict_path));
            }
            PushResult::Kept { path, server_hash } => {
                self.fetch(&path, &server_hash, state)?;
                report.downloaded.push(path);
            }
            PushResult::Error { path, code, .. } => report.errors.push((path, code)),
        }
        Ok(())
    }
}
