//! Domain types shared by every Memex crate.
//!
//! This crate is deliberately free of I/O: it only knows about identifiers,
//! normalized paths, roles, permission levels and the error vocabulary.

pub mod error;
pub mod path;
pub mod perm;
pub mod types;

pub use error::{Error, ErrorKind, Result};
pub use path::NotePath;
pub use perm::{Action, Level, Principal, Restriction, Role, Via};
pub use types::*;

/// Maximum size of a single file stored in a brain (50 MiB).
pub const MAX_FILE_SIZE: u64 = 50 * 1024 * 1024;

/// Returns a new time-ordered unique identifier.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// Content hash used by the sync protocol (BLAKE3, lowercase hex).
pub fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Current UNIX time in seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
