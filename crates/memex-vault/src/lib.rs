//! On-disk storage of a brain.
//!
//! A brain is a plain folder of files (Obsidian-compatible). Its history is
//! kept in a *separate* bare git repository, written directly with `gix`: one
//! commit per change, no index and no working tree involved.
//!
//! This crate knows nothing about users or rights; callers must authorize
//! first. It does guarantee that no operation escapes the brain folder.

mod history;
pub mod merge;
pub mod watch;

pub use history::Author;
pub use merge::{merge3, MergeOutcome};

use history::History;
use memex_core::{Error, NotePath, Result, MAX_FILE_SIZE};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A write to apply to a brain.
#[derive(Debug, Clone)]
pub enum FileOp {
    Put { path: NotePath, bytes: Vec<u8> },
    Delete { path: NotePath },
}

impl FileOp {
    pub fn path(&self) -> &NotePath {
        match self {
            FileOp::Put { path, .. } | FileOp::Delete { path } => path,
        }
    }
}

/// Result of [`Vault::apply`].
#[derive(Debug, Clone)]
pub struct Applied {
    /// Id of the commit recording the change.
    pub commit: String,
    /// For each op, in order: the git blob id (`None` for deletions).
    pub blobs: Vec<Option<String>>,
}

/// One entry found while scanning the brain folder.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

pub struct Vault {
    root: PathBuf,
    history: History,
    /// Serializes writers: disk and history must advance together.
    write_lock: Mutex<()>,
}

impl Vault {
    /// Opens the brain stored in `root`, creating the folder and its history
    /// repository (`git_dir`) if needed.
    pub fn open(root: &Path, git_dir: &Path) -> Result<Vault> {
        fs::create_dir_all(root)?;
        let root = root.canonicalize()?;
        Ok(Vault { root, history: History::open(git_dir)?, write_lock: Mutex::new(()) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves `path` inside the brain, refusing to follow any symlink.
    fn resolve(&self, path: &NotePath) -> Result<PathBuf> {
        let mut full = self.root.clone();
        for seg in path.segments() {
            full.push(seg);
            match fs::symlink_metadata(&full) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(Error::invalid("error-path-invalid", "symbolic links are not allowed"));
                }
                _ => {}
            }
        }
        Ok(full)
    }

    pub fn read(&self, path: &NotePath) -> Result<Vec<u8>> {
        let full = self.resolve(path)?;
        if !full.is_file() {
            return Err(Error::not_found("file"));
        }
        Ok(fs::read(full)?)
    }

    pub fn is_file(&self, path: &NotePath) -> bool {
        self.resolve(path).map(|p| p.is_file()).unwrap_or(false)
    }

    pub fn is_dir(&self, path: &NotePath) -> bool {
        self.resolve(path).map(|p| p.is_dir()).unwrap_or(false)
    }

    /// Creates a (possibly nested) folder. Folders are not versioned.
    pub fn create_dir(&self, path: &NotePath) -> Result<()> {
        let full = self.resolve(path)?;
        if full.is_file() {
            return Err(Error::conflict("error-exists", "a file with this name already exists"));
        }
        fs::create_dir_all(full)?;
        Ok(())
    }

    /// Removes a folder left empty (recursively removes empty sub-folders).
    /// Fails if any file remains.
    pub fn remove_empty_dir(&self, path: &NotePath) -> Result<()> {
        if path.is_root() {
            return Ok(());
        }
        let full = self.resolve(path)?;
        if !full.is_dir() {
            return Ok(());
        }
        fn has_files(dir: &Path) -> std::io::Result<bool> {
            for e in fs::read_dir(dir)? {
                let e = e?;
                let ft = e.file_type()?;
                if !ft.is_dir() || has_files(&e.path())? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        if has_files(&full)? {
            return Err(Error::conflict("error-conflict", "folder is not empty"));
        }
        fs::remove_dir_all(full)?;
        Ok(())
    }

    /// Applies `ops` to disk and records them as a single commit.
    pub fn apply(&self, ops: &[FileOp], author: &Author, message: &str) -> Result<Applied> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        // Validate everything before touching anything.
        let mut targets = Vec::with_capacity(ops.len());
        for op in ops {
            let path = op.path();
            if path.is_root() {
                return Err(Error::invalid("error-path-invalid", "the root is not a file"));
            }
            let full = self.resolve(path)?;
            if let FileOp::Put { bytes, .. } = op {
                if bytes.len() as u64 > MAX_FILE_SIZE {
                    return Err(Error::new(
                        memex_core::ErrorKind::TooLarge,
                        "error-too-large",
                        "file exceeds the 50 MB limit",
                    ));
                }
                if full.is_dir() {
                    return Err(Error::conflict("error-exists", "a folder with this name already exists"));
                }
                // No ancestor may be a regular file.
                let mut anc = path.parent();
                while let Some(a) = anc {
                    if !a.is_root() && self.resolve(&a)?.is_file() {
                        return Err(Error::conflict("error-exists", "a parent of this path is a file"));
                    }
                    anc = a.parent();
                }
            }
            targets.push(full);
        }

        // History first: if this fails nothing changed on disk.
        let (commit, blobs) = self.history.commit(ops, author, message)?;

        for (op, full) in ops.iter().zip(&targets) {
            match op {
                FileOp::Put { bytes, .. } => write_atomic(full, bytes)?,
                FileOp::Delete { .. } => match fs::remove_file(full) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                },
            }
        }
        Ok(Applied { commit, blobs })
    }

    /// Records `ops` as one commit in the history **without touching the
    /// brain folder**: for changes that are already on disk (files edited
    /// outside of Memex). The bytes of a put are what the caller read from
    /// the file; writing them back, as [`Vault::apply`] would, could undo an
    /// edit made since they were read. Invariant: after this call the folder
    /// is byte for byte what it was before it.
    pub fn record_found(&self, ops: &[FileOp], author: &Author, message: &str) -> Result<Applied> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        if ops.iter().any(|op| op.path().is_root()) {
            return Err(Error::invalid("error-path-invalid", "the root is not a file"));
        }
        let (commit, blobs) = self.history.commit(ops, author, message)?;
        Ok(Applied { commit, blobs })
    }

    /// Reads a past version by git blob id.
    pub fn read_blob(&self, oid: &str) -> Result<Vec<u8>> {
        self.history.read_blob(oid)
    }

    /// Number of commits in the history (mostly for tests and status output).
    pub fn commit_count(&self) -> Result<usize> {
        self.history.commit_count()
    }

    /// Recursively lists files and folders, sorted by path. Symlinks and
    /// reserved names are skipped.
    pub fn scan(&self) -> Result<Vec<DiskEntry>> {
        let mut out = Vec::new();
        self.scan_dir(&self.root, "", &mut out)?;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    fn scan_dir(&self, dir: &Path, prefix: &str, out: &mut Vec<DiskEntry>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else { continue };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if NotePath::parse(&rel).is_err() {
                continue;
            }
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                out.push(DiskEntry { path: rel.clone(), is_dir: true, size: 0 });
                self.scan_dir(&entry.path(), &rel, out)?;
            } else if ft.is_file() {
                if name.starts_with(".memex-tmp-") {
                    continue;
                }
                out.push(DiskEntry { path: rel, is_dir: false, size: entry.metadata()?.len() });
            }
        }
        Ok(())
    }
}

/// Writes `bytes` to `dest` through a temporary file and an atomic rename.
fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let dir = dest.parent().ok_or_else(|| Error::internal("file has no parent directory"))?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new().prefix(".memex-tmp-").tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o644))?;
    }
    tmp.persist(dest).map_err(|e| Error::internal(e.error))?;
    Ok(())
}

// A vault is shared between request threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Vault>();
};

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let v = Vault::open(&dir.path().join("brain"), &dir.path().join("history.git")).unwrap();
        (dir, v)
    }

    fn p(s: &str) -> NotePath {
        NotePath::parse(s).unwrap()
    }

    fn author() -> Author {
        Author { name: "Ada".into(), email: "ada@example.test".into() }
    }

    #[test]
    fn write_read_delete_with_history() {
        let (_d, v) = vault();
        let a = v
            .apply(&[FileOp::Put { path: p("Clients/brief.md"), bytes: b"v1".to_vec() }], &author(), "create")
            .unwrap();
        assert_eq!(v.read(&p("Clients/brief.md")).unwrap(), b"v1");
        let b = v
            .apply(&[FileOp::Put { path: p("Clients/brief.md"), bytes: b"v2".to_vec() }], &author(), "edit")
            .unwrap();
        assert_ne!(a.commit, b.commit);
        assert_eq!(v.commit_count().unwrap(), 2);
        // Old content is still readable from history.
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"v1");
        v.apply(&[FileOp::Delete { path: p("Clients/brief.md") }], &author(), "delete").unwrap();
        assert!(v.read(&p("Clients/brief.md")).is_err());
        assert_eq!(v.commit_count().unwrap(), 3);
        // The folder survives; it can be removed once empty.
        assert!(v.is_dir(&p("Clients")));
        v.remove_empty_dir(&p("Clients")).unwrap();
        assert!(!v.is_dir(&p("Clients")));
    }

    #[test]
    fn recording_found_changes_leaves_the_folder_alone() {
        let (_d, v) = vault();
        v.apply(&[FileOp::Put { path: p("gone.md"), bytes: b"x".to_vec() }], &author(), "create").unwrap();
        // The file changed on disk after the caller read it.
        fs::write(v.root().join("a.md"), "newer on disk").unwrap();
        let recorded = v
            .record_found(
                &[
                    FileOp::Put { path: p("a.md"), bytes: b"as read earlier".to_vec() },
                    FileOp::Put { path: p("not/on/disk.md"), bytes: b"y".to_vec() },
                    FileOp::Delete { path: p("gone.md") },
                ],
                &author(),
                "found",
            )
            .unwrap();
        assert_eq!(v.read(&p("a.md")).unwrap(), b"newer on disk");
        assert!(!v.root().join("not").exists());
        assert_eq!(v.read(&p("gone.md")).unwrap(), b"x");
        // The history has what was given.
        assert_eq!(v.commit_count().unwrap(), 2);
        assert_eq!(v.read_blob(recorded.blobs[0].as_ref().unwrap()).unwrap(), b"as read earlier");
        assert_eq!(recorded.blobs[2], None);
        assert!(v.record_found(&[FileOp::Delete { path: NotePath::root() }], &author(), "m").is_err());
    }

    #[test]
    fn several_ops_make_one_commit() {
        let (_d, v) = vault();
        v.apply(
            &[
                FileOp::Put { path: p("a.md"), bytes: b"a".to_vec() },
                FileOp::Put { path: p("d/b.md"), bytes: b"b".to_vec() },
            ],
            &author(),
            "two",
        )
        .unwrap();
        // A move is a delete plus a put.
        v.apply(
            &[FileOp::Delete { path: p("a.md") }, FileOp::Put { path: p("d/a.md"), bytes: b"a".to_vec() }],
            &author(),
            "move",
        )
        .unwrap();
        assert_eq!(v.commit_count().unwrap(), 2);
        let files: Vec<_> = v.scan().unwrap().into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect();
        assert_eq!(files, vec!["d/a.md", "d/b.md"]);
    }

    #[test]
    fn history_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let (root, git) = (dir.path().join("brain"), dir.path().join("h.git"));
        let v = Vault::open(&root, &git).unwrap();
        let a = v.apply(&[FileOp::Put { path: p("a.md"), bytes: b"1".to_vec() }], &author(), "m").unwrap();
        drop(v);
        let v = Vault::open(&root, &git).unwrap();
        v.apply(&[FileOp::Put { path: p("b.md"), bytes: b"2".to_vec() }], &author(), "m").unwrap();
        assert_eq!(v.commit_count().unwrap(), 2);
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"1");
    }

    #[test]
    fn history_ignores_ambient_git_settings() {
        // A machine-wide default of SHA-256 (or any other git setting of the
        // account running the server) must not affect brain histories.
        std::env::set_var("GIT_DEFAULT_HASH", "sha256");
        let (_d, v) = vault();
        let a = v.apply(&[FileOp::Put { path: p("a.md"), bytes: b"1".to_vec() }], &author(), "m");
        std::env::remove_var("GIT_DEFAULT_HASH");
        let a = a.unwrap();
        assert_eq!(a.commit.len(), 40, "history uses SHA-1 object ids");
        assert_eq!(v.read_blob(a.blobs[0].as_ref().unwrap()).unwrap(), b"1");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused() {
        let (d, v) = vault();
        let outside = d.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, v.root().join("link")).unwrap();
        assert!(v.read(&p("link/secret.md")).is_err());
        assert!(v.apply(&[FileOp::Put { path: p("link/x.md"), bytes: vec![] }], &author(), "m").is_err());
        assert!(!outside.join("x.md").exists());
        assert!(v.scan().unwrap().is_empty());
    }

    #[test]
    fn file_and_folder_cannot_collide() {
        let (_d, v) = vault();
        v.apply(&[FileOp::Put { path: p("a"), bytes: vec![] }], &author(), "m").unwrap();
        assert!(v.apply(&[FileOp::Put { path: p("a/b.md"), bytes: vec![] }], &author(), "m").is_err());
        v.create_dir(&p("dir")).unwrap();
        assert!(v.apply(&[FileOp::Put { path: p("dir"), bytes: vec![] }], &author(), "m").is_err());
        assert!(v.create_dir(&p("a")).is_err());
        // Nothing was committed by the failed attempts.
        assert_eq!(v.commit_count().unwrap(), 1);
    }
}
