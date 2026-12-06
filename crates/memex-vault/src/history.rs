//! Bare git repository recording every change of a brain.

use crate::StoredOp;
use gix::objs::tree::EntryKind;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit};
use gix::refs::Target;
use gix::ObjectId;
use memex_core::{Error, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Who made a change. Recorded as the git author; the committer is always Memex.
#[derive(Debug, Clone)]
pub struct Author {
    pub name: String,
    pub email: String,
}

pub(crate) struct History {
    repo: gix::ThreadSafeRepository,
    /// Held while a commit is written; see [`repo_lock`].
    lock: Arc<Mutex<()>>,
}

/// The lock of one history repository, shared by everything in this
/// process that opens it. A commit holds it from its first object to the
/// move of `HEAD`, and compaction holds it while it deletes, so that
/// compaction never judges an object unused while a commit is about to
/// refer to it.
pub(crate) fn repo_lock(git_dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = git_dir.canonicalize().unwrap_or_else(|_| git_dir.to_path_buf());
    LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(key)
        .or_default()
        .clone()
}

pub(crate) fn open_options() -> gix::open::Options {
    // Isolated: the history repository must not depend on the git
    // configuration or environment of whoever runs the server (a global
    // `init.defaultObjectFormat`, `GIT_DEFAULT_HASH`, hooks, identity…).
    gix::open::Options::isolated()
}

pub(crate) fn git_err(e: impl std::fmt::Display) -> Error {
    Error::internal(format!("history error: {e}"))
}

/// Strips characters that would corrupt a git signature.
fn clean(s: &str, fallback: &str) -> String {
    let out: String = s.chars().filter(|c| !matches!(c, '<' | '>' | '\n' | '\r' | '\0')).collect();
    let out = out.trim();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out.to_string()
    }
}

impl History {
    pub fn open(git_dir: &Path) -> Result<History> {
        let options = open_options();
        let repo = if git_dir.join("HEAD").exists() {
            gix::ThreadSafeRepository::open_opts(git_dir, options).map_err(git_err)?
        } else {
            std::fs::create_dir_all(git_dir)?;
            let create =
                gix::create::Options { object_hash: Some(gix::hash::Kind::Sha1), ..Default::default() };
            gix::ThreadSafeRepository::init_opts(git_dir, gix::create::Kind::Bare, create, options)
                .map_err(git_err)?
        };
        Ok(History { repo, lock: repo_lock(git_dir) })
    }

    /// Writes blobs, updates the tree and creates one commit on `HEAD`.
    /// Returns the commit id and, for each op, its blob id.
    ///
    /// With `replace`, and if `HEAD` is that very commit, the new commit
    /// takes its place instead of following it: `HEAD` moves to a commit
    /// whose parent is the parent of the replaced one. The replaced commit
    /// and its trees are then referred to by nothing; its blobs stay
    /// readable by id until compaction, which keeps those the caller
    /// still lists as referenced.
    pub fn commit(
        &self,
        ops: &[StoredOp<'_>],
        author: &Author,
        message: &str,
        replace: Option<&str>,
    ) -> Result<(String, Vec<Option<String>>)> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let repo = self.repo.to_thread_local();
        let parent: Option<ObjectId> = repo.head_id().ok().map(|id| id.detach());
        let replaced = parent.filter(|head| replace.is_some_and(|oid| *head == oid));
        let base_tree = repo.head_tree_id_or_empty().map_err(git_err)?.detach();
        let mut editor = repo.edit_tree(base_tree).map_err(git_err)?;
        let mut blobs = Vec::with_capacity(ops.len());
        for op in ops {
            match &op.bytes {
                Some(bytes) => {
                    let blob = repo.write_blob(bytes).map_err(git_err)?.detach();
                    editor.upsert(op.path.as_ref(), EntryKind::Blob, blob).map_err(git_err)?;
                    blobs.push(Some(blob.to_string()));
                }
                None => {
                    editor.remove(op.path.as_ref()).map_err(git_err)?;
                    blobs.push(None);
                }
            }
        }
        let tree = editor.write().map_err(git_err)?.detach();

        let time = format!("{} +0000", memex_core::now());
        let author_name = clean(&author.name, "unknown");
        let author_email = clean(&author.email, "unknown@memex.invalid");
        let author_sig = gix::actor::SignatureRef {
            name: author_name.as_str().into(),
            email: author_email.as_str().into(),
            time: &time,
        };
        let committer_sig =
            gix::actor::SignatureRef { name: "Memex".into(), email: "memex@localhost".into(), time: &time };
        let Some(replaced) = replaced else {
            let commit =
                repo.commit_as(committer_sig, author_sig, "HEAD", message, tree, parent).map_err(git_err)?;
            return Ok((commit.detach().to_string(), blobs));
        };
        let parents: Vec<ObjectId> =
            repo.find_commit(replaced).map_err(git_err)?.parent_ids().map(|p| p.detach()).collect();
        let commit = gix::objs::Commit {
            message: message.into(),
            tree,
            author: author_sig.into(),
            committer: committer_sig.into(),
            encoding: None,
            parents: parents.into(),
            extra_headers: Default::default(),
        };
        let commit = repo.write_object(&commit).map_err(git_err)?.detach();
        // Fails, and leaves `HEAD` alone, if it is no longer `replaced`.
        repo.edit_reference(RefEdit {
            change: Change::Update {
                log: LogChange::default(),
                expected: PreviousValue::MustExistAndMatch(Target::Object(replaced)),
                new: Target::Object(commit),
            },
            name: "HEAD".try_into().map_err(git_err)?,
            deref: true,
        })
        .map_err(git_err)?;
        Ok((commit.to_string(), blobs))
    }

    pub fn read_blob(&self, oid: &str) -> Result<Vec<u8>> {
        let repo = self.repo.to_thread_local();
        let id = ObjectId::from_hex(oid.as_bytes()).map_err(|_| Error::not_found("version"))?;
        let blob = repo.find_blob(id).map_err(|_| Error::not_found("version"))?;
        Ok(blob.data.clone())
    }

    pub fn commit_count(&self) -> Result<usize> {
        let repo = self.repo.to_thread_local();
        let Ok(head) = repo.head_id() else { return Ok(0) };
        let mut n = 0;
        let mut next = Some(head.detach());
        while let Some(id) = next {
            n += 1;
            let commit = repo.find_commit(id).map_err(git_err)?;
            next = commit.parent_ids().next().map(|p| p.detach());
        }
        Ok(n)
    }
}
