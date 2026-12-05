//! Domain types shared by every Memex crate.
//!
//! This crate is deliberately free of I/O: it only knows about identifiers,
//! normalized paths, roles, permission levels and the error vocabulary.
//! The one thing it takes from elsewhere is the type of the key handle a
//! [`Principal`] carries (`memex-crypt`).

pub mod encryption;
pub mod error;
pub mod path;
pub mod perm;
pub mod tunnel;
pub mod types;

pub use encryption::{EncryptionMode, BRAIN_ENCRYPTION};
pub use error::{Error, ErrorKind, Result};
pub use memex_crypt::KeyHandle;
pub use path::NotePath;
pub use perm::{Action, Level, Principal, Restriction, Role, Via};
pub use types::*;

/// The one place that names the project's GitHub repository (`owner/name`).
/// A fork changes it here; the release feed, the links to the source and
/// the "Help & feedback" links of the app all derive from it.
macro_rules! repository {
    () => {
        "mlafraise/memex"
    };
}

/// GitHub repository of the project, as `owner/name`.
pub const REPOSITORY: &str = repository!();
/// Web address of the repository.
pub const REPOSITORY_URL: &str = concat!("https://github.com/", repository!());
/// GitHub API address describing the latest release.
pub const RELEASE_FEED_URL: &str =
    concat!("https://api.github.com/repos/", repository!(), "/releases/latest");

/// Address of the official hosted instance, which the apps offer as
/// "Hosted by OpenMemex" next to a self-hosted server.
pub const OFFICIAL_INSTANCE_URL: &str = "https://app.openmemex.dev";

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
