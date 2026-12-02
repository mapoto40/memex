//! Bare git repository recording every change of a brain.

use crate::FileOp;
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use memex_core::{Error, Result};
use std::path::Path;

/// Who made a change. Recorded as the git author; the committer is always Memex.
#[derive(Debug, Clone)]
pub struct Author {
    pub name: String,
    pub email: String,
}

pub(crate) struct History {
    repo: gix::ThreadSafeRepository,
}

fn git_err(e: impl std::fmt::Display) -> Error {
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
        // Isolated: the history repository must not depend on the git
        // configuration or environment of whoever runs the server (a global
        // `init.defaultObjectFormat`, `GIT_DEFAULT_HASH`, hooks, identity…).
        let options = gix::open::Options::isolated();
        let repo = if git_dir.join("HEAD").exists() {
            gix::ThreadSafeRepository::open_opts(git_dir, options).map_err(git_err)?
        } else {
            std::fs::create_dir_all(git_dir)?;
            let create =
                gix::create::Options { object_hash: Some(gix::hash::Kind::Sha1), ..Default::default() };
            gix::ThreadSafeRepository::init_opts(git_dir, gix::create::Kind::Bare, create, options)
                .map_err(git_err)?
        };
        Ok(History { repo })
    }

    /// Writes blobs, updates the tree and creates one commit on `HEAD`.
    /// Returns the commit id and, for each op, its blob id.
    pub fn commit(
        &self,
        ops: &[FileOp],
        author: &Author,
        message: &str,
    ) -> Result<(String, Vec<Option<String>>)> {
        let repo = self.repo.to_thread_local();
        let parent: Option<ObjectId> = repo.head_id().ok().map(|id| id.detach());
        let base_tree = repo.head_tree_id_or_empty().map_err(git_err)?.detach();
        let mut editor = repo.edit_tree(base_tree).map_err(git_err)?;
        let mut blobs = Vec::with_capacity(ops.len());
        for op in ops {
            match op {
                FileOp::Put { path, bytes } => {
                    let blob = repo.write_blob(bytes).map_err(git_err)?.detach();
                    editor.upsert(path.as_str(), EntryKind::Blob, blob).map_err(git_err)?;
                    blobs.push(Some(blob.to_string()));
                }
                FileOp::Delete { path } => {
                    editor.remove(path.as_str()).map_err(git_err)?;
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
        let commit =
            repo.commit_as(committer_sig, author_sig, "HEAD", message, tree, parent).map_err(git_err)?;
        Ok((commit.detach().to_string(), blobs))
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
