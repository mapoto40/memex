//! Embedding vectors of note chunks (semantic search).
//!
//! One row per chunk. A note counts as indexed when it has rows whose `hash`
//! is the note's current content hash and whose `model` is the active model:
//! the work left to do is always derived by comparing this table with the
//! file index, so there is no separate queue that could be lost or drift.

use crate::{db_err, Store};
use memex_core::Result;
use rusqlite::params;

/// One chunk of a note about to be stored.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEmbedding {
    /// Byte offset of the chunk in the note.
    pub start: usize,
    /// Byte offset one past the end of the chunk.
    pub end: usize,
    /// The L2-normalized vector, as little-endian `f32`s.
    pub vector: Vec<u8>,
}

/// What is stored about one note: enough to tell whether it is up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingState {
    pub path: String,
    /// Content hash of the note when it was embedded.
    pub hash: String,
    /// Model that produced the vectors.
    pub model: String,
}

/// One stored chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingRow {
    pub path: String,
    pub chunk: u32,
    pub start: usize,
    pub end: usize,
    pub vector: Vec<u8>,
}

impl Store {
    /// The embedded notes of a brain, one entry per note, sorted by path.
    pub fn embedding_states(&self, brain_id: &str) -> Result<Vec<EmbeddingState>> {
        let conn = self.conn();
        // Every chunk of a note carries the same hash and model: they are
        // always replaced together.
        let mut st = conn
            .prepare(
                "SELECT path, hash, model FROM embeddings WHERE brain_id = ?1 AND chunk = 0 ORDER BY path",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id], |r| {
                Ok(EmbeddingState { path: r.get(0)?, hash: r.get(1)?, model: r.get(2)? })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    /// Replaces the chunks of a note, atomically. `chunks` must not be
    /// empty: a note without rows looks like one that was never embedded.
    pub fn replace_embeddings(
        &self,
        brain_id: &str,
        path: &str,
        hash: &str,
        model: &str,
        chunks: &[NewEmbedding],
    ) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM embeddings WHERE brain_id = ?1 AND path = ?2", params![brain_id, path])?;
            let mut insert = c.prepare(
                "INSERT INTO embeddings(brain_id, path, chunk, start_byte, end_byte, hash, model, vector)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (index, chunk) in chunks.iter().enumerate() {
                insert.execute(params![
                    brain_id,
                    path,
                    index as i64,
                    chunk.start as i64,
                    chunk.end as i64,
                    hash,
                    model,
                    chunk.vector
                ])?;
            }
            Ok(())
        })
    }

    /// Gives `to` a copy of the chunks of `from` (a note with the same
    /// content), replacing whatever `to` had. Used when a note is moved or
    /// duplicated: identical text needs no new inference. Returns the number
    /// of chunks copied.
    pub fn copy_embeddings(&self, brain_id: &str, from: &str, to: &str) -> Result<usize> {
        self.tx(|c| {
            c.execute("DELETE FROM embeddings WHERE brain_id = ?1 AND path = ?2", params![brain_id, to])?;
            c.execute(
                "INSERT INTO embeddings(brain_id, path, chunk, start_byte, end_byte, hash, model, vector)
                 SELECT brain_id, ?3, chunk, start_byte, end_byte, hash, model, vector
                 FROM embeddings WHERE brain_id = ?1 AND path = ?2",
                params![brain_id, from, to],
            )
        })
    }

    /// Drops the chunks of one note. Returns the number of chunks removed.
    pub fn delete_embeddings(&self, brain_id: &str, path: &str) -> Result<usize> {
        self.conn()
            .execute("DELETE FROM embeddings WHERE brain_id = ?1 AND path = ?2", params![brain_id, path])
            .map_err(db_err)
    }

    /// Drops every vector of every brain. Returns the number of chunks removed.
    pub fn purge_embeddings(&self) -> Result<usize> {
        self.conn().execute("DELETE FROM embeddings", []).map_err(db_err)
    }

    /// `(notes, chunks)` stored for `model` across all brains.
    pub fn embedding_counts(&self, model: &str) -> Result<(usize, usize)> {
        self.conn()
            .query_row(
                "SELECT COALESCE(SUM(chunk = 0), 0), COUNT(*) FROM embeddings WHERE model = ?1",
                params![model],
                |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
            )
            .map_err(db_err)
    }

    /// Number of live notes, across all brains, whose vectors were produced
    /// by `model` from their current content.
    pub fn embeddings_up_to_date(&self, model: &str) -> Result<usize> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM files f JOIN embeddings e
                   ON e.brain_id = f.brain_id AND e.chunk = 0 AND e.path = f.path AND e.hash = f.hash
                 WHERE f.deleted = 0 AND e.model = ?1",
                params![model],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n as usize)
            .map_err(db_err)
    }

    /// Up to `limit` chunks of a brain produced by `model`, in `(path,
    /// chunk)` order, starting after the position `after`. Loading a large
    /// brain page by page keeps the database available to other requests in
    /// between.
    pub fn embeddings_page(
        &self,
        brain_id: &str,
        model: &str,
        after: Option<(&str, u32)>,
        limit: usize,
    ) -> Result<Vec<EmbeddingRow>> {
        let conn = self.conn();
        let (after_path, after_chunk) = after.map_or(("", -1i64), |(path, chunk)| (path, i64::from(chunk)));
        let mut st = conn
            .prepare(
                "SELECT path, chunk, start_byte, end_byte, vector FROM embeddings
                 WHERE brain_id = ?1 AND model = ?2 AND (path, chunk) > (?3, ?4)
                 ORDER BY path, chunk LIMIT ?5",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![brain_id, model, after_path, after_chunk, limit as i64], |r| {
                Ok(EmbeddingRow {
                    path: r.get(0)?,
                    chunk: r.get::<_, i64>(1)? as u32,
                    start: r.get::<_, i64>(2)? as usize,
                    end: r.get::<_, i64>(3)? as usize,
                    vector: r.get(4)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::tests::{brain, user};
    use memex_core::Role;

    fn chunk(start: usize, byte: u8) -> NewEmbedding {
        NewEmbedding { start, end: start + 10, vector: vec![byte; 8] }
    }

    #[test]
    fn replace_copy_delete_and_count() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        assert!(s.embedding_states(&b.id).unwrap().is_empty());

        s.replace_embeddings(&b.id, "a.md", "h1", "m1", &[chunk(0, 1), chunk(10, 2), chunk(20, 3)]).unwrap();
        s.replace_embeddings(&b.id, "z/b.md", "h2", "m1", &[chunk(0, 4)]).unwrap();
        // Replacing shrinks as well as grows.
        s.replace_embeddings(&b.id, "a.md", "h3", "m1", &[chunk(0, 5), chunk(10, 6)]).unwrap();
        let states = s.embedding_states(&b.id).unwrap();
        assert_eq!(
            states,
            vec![
                EmbeddingState { path: "a.md".into(), hash: "h3".into(), model: "m1".into() },
                EmbeddingState { path: "z/b.md".into(), hash: "h2".into(), model: "m1".into() },
            ]
        );
        assert_eq!(s.embedding_counts("m1").unwrap(), (2, 3));
        assert_eq!(s.embedding_counts("other").unwrap(), (0, 0));

        // A copy carries hash, model, offsets and vectors over, and replaces the target.
        assert_eq!(s.copy_embeddings(&b.id, "a.md", "z/b.md").unwrap(), 2);
        let rows = s.embeddings_page(&b.id, "m1", None, 100).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[2].path, "z/b.md");
        assert_eq!(
            (rows[3].chunk, rows[3].start, rows[3].end, rows[3].vector.clone()),
            (1, 10, 20, vec![6; 8])
        );
        assert_eq!(s.embedding_states(&b.id).unwrap()[1].hash, "h3");
        assert_eq!(s.copy_embeddings(&b.id, "missing.md", "c.md").unwrap(), 0);

        assert_eq!(s.delete_embeddings(&b.id, "a.md").unwrap(), 2);
        assert_eq!(s.delete_embeddings(&b.id, "a.md").unwrap(), 0);
        assert_eq!(s.embedding_counts("m1").unwrap(), (1, 2));
        assert_eq!(s.purge_embeddings().unwrap(), 2);
        assert!(s.embedding_states(&b.id).unwrap().is_empty());
    }

    #[test]
    fn up_to_date_means_same_content_and_same_model() {
        use crate::NewChange;
        use memex_core::ChangeOp;
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        let put = |path: &str, hash: &str| NewChange {
            path: path.into(),
            op: ChangeOp::Put,
            hash: Some(hash.into()),
            size: 1,
            blob_oid: None,
            author_id: None,
            author_name: "t".into(),
            via: "web".into(),
            client: None,
            commit_oid: None,
            at: None,
            moved_from: None,
            moved_to: None,
        };
        s.record_changes(&b.id, &[put("fresh.md", "h1"), put("stale.md", "h2"), put("other-model.md", "h3")])
            .unwrap();
        s.record_changes(&b.id, &[put("never.md", "h4"), put("gone.md", "h5")]).unwrap();
        s.replace_embeddings(&b.id, "fresh.md", "h1", "m1", &[chunk(0, 1), chunk(10, 1)]).unwrap();
        s.replace_embeddings(&b.id, "stale.md", "old", "m1", &[chunk(0, 1)]).unwrap();
        s.replace_embeddings(&b.id, "other-model.md", "h3", "m0", &[chunk(0, 1)]).unwrap();
        s.replace_embeddings(&b.id, "gone.md", "h5", "m1", &[chunk(0, 1)]).unwrap();
        s.replace_embeddings(&b.id, "orphan.md", "h9", "m1", &[chunk(0, 1)]).unwrap();
        assert_eq!(s.embeddings_up_to_date("m1").unwrap(), 2);
        let delete = NewChange { op: ChangeOp::Delete, hash: None, ..put("gone.md", "") };
        s.record_changes(&b.id, &[delete]).unwrap();
        assert_eq!(s.embeddings_up_to_date("m1").unwrap(), 1);
        assert_eq!(s.embeddings_up_to_date("m0").unwrap(), 1);
        assert_eq!(s.embeddings_up_to_date("m2").unwrap(), 0);
    }

    #[test]
    fn pages_cover_every_row_exactly_once_and_filter_by_model() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        let other = brain(&s, "other", &u);
        for note in 0..7 {
            let chunks: Vec<NewEmbedding> = (0..=note % 3).map(|c| chunk(c * 10, note as u8)).collect();
            s.replace_embeddings(&b.id, &format!("n{note}.md"), "h", "m1", &chunks).unwrap();
        }
        s.replace_embeddings(&b.id, "old.md", "h", "m0", &[chunk(0, 9)]).unwrap();
        s.replace_embeddings(&other.id, "elsewhere.md", "h", "m1", &[chunk(0, 9)]).unwrap();

        let mut seen = Vec::new();
        let mut cursor: Option<(String, u32)> = None;
        loop {
            let after = cursor.as_ref().map(|(path, chunk)| (path.as_str(), *chunk));
            let page = s.embeddings_page(&b.id, "m1", after, 4).unwrap();
            if page.is_empty() {
                break;
            }
            assert!(page.len() <= 4);
            cursor = page.last().map(|row| (row.path.clone(), row.chunk));
            seen.extend(page.into_iter().map(|row| (row.path, row.chunk)));
        }
        let expected: Vec<(String, u32)> =
            (0..7).flat_map(|note| (0..=note % 3).map(move |c| (format!("n{note}.md"), c as u32))).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn deleting_a_brain_drops_its_vectors() {
        let s = Store::memory().unwrap();
        let u = user(&s, "a@x.io", Role::Admin);
        let b = brain(&s, "b", &u);
        s.replace_embeddings(&b.id, "a.md", "h", "m1", &[chunk(0, 1)]).unwrap();
        s.delete_brain(&b.id).unwrap();
        assert_eq!(s.embedding_counts("m1").unwrap(), (0, 0));
    }
}
