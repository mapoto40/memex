//! SQLite persistence for everything that is not note content.
//!
//! Note content lives on disk (see `memex-vault`); this crate stores users,
//! rights, the file index, the change log and OAuth state.
//!
//! All methods are synchronous and short. The connection is guarded by a
//! mutex, which is plenty for a self-hosted instance and keeps every
//! multi-statement operation trivially atomic.

mod schema;

pub mod embeddings;
pub mod files;
pub mod keys;
pub mod notify;
pub mod oauth;
pub mod users;

pub use embeddings::*;
pub use files::*;
pub use keys::*;
pub use notify::*;
pub use oauth::*;
pub use users::*;

use memex_core::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

pub struct Store {
    conn: Mutex<Connection>,
    /// Brain id → whether what is stored for it is encrypted.
    encrypted: RwLock<HashMap<String, bool>>,
    /// The ciphers of the encrypted brains that are open.
    ciphers: RwLock<HashMap<String, Arc<memex_crypt::BrainCipher>>>,
}

/// The database holds password hashes, token hashes and channel
/// credentials: only the service user may read it. The file is created
/// with mode 0600 (SQLite gives its `-wal` and `-shm` companions the same
/// mode), and files from older versions are tightened.
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Only ever create the file here, never open an existing one:
        // closing any descriptor of a file releases every POSIX lock the
        // process holds on it, SQLite's included. A database that looks
        // unlocked has its write-ahead log deleted by the next process that
        // closes a connection to it (any `memex` command), and what the
        // server writes afterwards is lost.
        if !path.exists() {
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
        }
        for suffix in ["", "-wal", "-shm"] {
            let file = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            if file.exists() {
                let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub(crate) fn db_err(e: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(f, _) = &e {
        if f.code == rusqlite::ErrorCode::ConstraintViolation {
            return Error::conflict("error-exists", format!("constraint violation: {e}"));
        }
    }
    Error::internal(format!("database error: {e}"))
}

impl Store {
    /// Opens (and migrates) the database at `path`.
    pub fn open(path: &Path) -> Result<Store> {
        restrict_permissions(path);
        let conn = Connection::open(path).map_err(db_err)?;
        let store = Self::init(conn)?;
        restrict_permissions(path);
        Ok(store)
    }

    /// In-memory database, for tests.
    pub fn memory() -> Result<Store> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;
             -- Paths are case-sensitive everywhere else (filesystem, grant
             -- resolution): prefix matches must be too, or `clients/%` would
             -- also hit `Clients/…`.
             PRAGMA case_sensitive_like = ON;",
        )
        .map_err(db_err)?;
        let store =
            Store { conn: Mutex::new(conn), encrypted: RwLock::default(), ciphers: RwLock::default() };
        store.migrate()?;
        Ok(store)
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `f` inside a transaction; rolls back if it fails.
    pub(crate) fn tx<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut guard = self.conn();
        let tx = guard.transaction().map_err(db_err)?;
        let out = f(&tx).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    /// Applies pending migrations. Returns the resulting schema version.
    pub fn migrate(&self) -> Result<usize> {
        let mut guard = self.conn();
        let current: usize =
            guard.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).map_err(db_err)? as usize;
        if current > schema::MIGRATIONS.len() {
            return Err(Error::internal(format!(
                "database schema v{current} is newer than this binary (v{}); upgrade Memex",
                schema::MIGRATIONS.len()
            )));
        }
        for (i, sql) in schema::MIGRATIONS.iter().enumerate().skip(current) {
            let tx = guard.transaction().map_err(db_err)?;
            tx.execute_batch(sql).map_err(db_err)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64).map_err(db_err)?;
            tx.commit().map_err(db_err)?;
        }
        Ok(schema::MIGRATIONS.len())
    }

    pub fn schema_version(&self) -> Result<i64> {
        self.conn().query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(db_err)
    }

    /// Writes a consistent copy of the database to `dest` (used by backups).
    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        let dest = dest.to_str().ok_or_else(|| Error::internal("non UTF-8 backup path"))?;
        self.conn().execute("VACUUM INTO ?1", params![dest]).map_err(db_err)?;
        Ok(())
    }

    // ----- settings ---------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .map_err(db_err)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn().execute("DELETE FROM settings WHERE key = ?1", params![key]).map_err(db_err)?;
        Ok(())
    }

    /// True when the `registration` setting is `open`: anyone may create an
    /// account, and the people on the instance are strangers to each other.
    pub fn registration_open(&self) -> bool {
        matches!(self.get_setting("registration"), Ok(Some(v)) if v == "open")
    }

    pub fn all_settings(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT key, value FROM settings ORDER BY key").map_err(db_err)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    // ----- audit log --------------------------------------------------

    pub fn audit(&self, e: &AuditEntry) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO audit_log(at, user_id, actor, client, action, target, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![memex_core::now(), e.user_id, e.actor, e.client, e.action, e.target, e.detail],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_audit(&self, before_id: Option<i64>, limit: i64) -> Result<Vec<AuditEntry>> {
        let conn = self.conn();
        let mut st = conn
            .prepare(
                "SELECT id, at, user_id, actor, client, action, target, detail FROM audit_log
                 WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows = st
            .query_map(params![before_id.unwrap_or(i64::MAX), limit], |r| {
                Ok(AuditEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    user_id: r.get(2)?,
                    actor: r.get(3)?,
                    client: r.get(4)?,
                    action: r.get(5)?,
                    target: r.get(6)?,
                    detail: r.get(7)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AuditEntry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: i64,
    pub user_id: Option<String>,
    pub actor: String,
    pub client: Option<String>,
    pub action: String,
    pub target: String,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_stores_settings() {
        let s = Store::memory().unwrap();
        assert_eq!(s.schema_version().unwrap() as usize, schema::MIGRATIONS.len());
        // Idempotent.
        s.migrate().unwrap();
        assert_eq!(s.get_setting("x").unwrap(), None);
        s.set_setting("x", "1").unwrap();
        s.set_setting("x", "2").unwrap();
        assert_eq!(s.get_setting("x").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn audit_roundtrip() {
        let s = Store::memory().unwrap();
        s.audit(&AuditEntry { actor: "a".into(), action: "login".into(), ..Default::default() }).unwrap();
        s.audit(&AuditEntry { actor: "b".into(), action: "logout".into(), ..Default::default() }).unwrap();
        let l = s.list_audit(None, 10).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].action, "logout");
        assert_eq!(s.list_audit(Some(l[0].id), 10).unwrap().len(), 1);
    }
}
