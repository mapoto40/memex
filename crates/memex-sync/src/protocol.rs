//! Wire types (JSON). Binary content travels base64-encoded inside push
//! requests and raw in blob downloads.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use memex_core::Level;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

/// The caller's effective level on one folder (the root is the empty path).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccessEntry {
    pub path: String,
    pub level: Level,
}

/// Level on `path` according to a snapshot's access list: the entry with the
/// longest matching folder wins, exactly as the server resolves grants.
pub fn level_at(access: &[AccessEntry], path: &str) -> Level {
    memex_core::perm::resolve(access.iter().map(|e| (e.path.as_str(), e.level)), path)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub hash: String,
    pub size: i64,
    /// Who last changed the file, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    /// UNIX time of that change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

impl FileEntry {
    /// An entry without attribution.
    pub fn new(path: &str, hash: &str, size: i64) -> FileEntry {
        FileEntry { path: path.to_string(), hash: hash.to_string(), size, author_name: None, at: None }
    }
}

/// Everything the caller can see in a brain, at sequence number `seq`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub protocol: u32,
    pub seq: i64,
    /// Fingerprint of the caller's rights on the brain. When it changes, the
    /// client must take a new snapshot instead of an incremental pull.
    pub scope: String,
    /// Folders the caller can read (the roots of its local copy).
    pub roots: Vec<String>,
    pub files: Vec<FileEntry>,
    /// The caller's effective level on every folder where it changes. A
    /// replica mirrors it so that it does not offer edits the server would
    /// refuse. Absent from servers older than this field: clients then fall
    /// back to `roots`.
    #[serde(default)]
    pub access: Vec<AccessEntry>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Put,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChangeEntry {
    pub seq: i64,
    pub path: String,
    pub op: Op,
    /// Content hash after the change (`None` for deletions).
    pub hash: Option<String>,
    pub size: i64,
    /// Who made the change. This and the following fields let a replica
    /// keep a history that reads like the server's; servers older than
    /// them send none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    /// Interface the change was made through (`web`, `mcp`, `sync`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// AI client that made it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// UNIX time of the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    /// On the put of a rename: the path the file was moved from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    /// On the delete of a rename: the path the file was moved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
}

/// Changes after a cursor, oldest first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChangesPage {
    pub scope: String,
    pub changes: Vec<ChangeEntry>,
    /// Pass this as `since` next time.
    pub cursor: i64,
    /// More changes are available right now.
    pub more: bool,
}

/// One local change sent to the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum PushOp {
    Put {
        path: String,
        /// Hash of the version this edit started from; `None` for a new file.
        base: Option<String>,
        /// Base64 content.
        content: String,
    },
    Delete {
        path: String,
        /// Hash of the version that was deleted locally.
        base: Option<String>,
    },
}

impl PushOp {
    pub fn put(path: &str, base: Option<String>, bytes: &[u8]) -> PushOp {
        PushOp::Put { path: path.to_string(), base, content: STANDARD.encode(bytes) }
    }
    pub fn path(&self) -> &str {
        match self {
            PushOp::Put { path, .. } | PushOp::Delete { path, .. } => path,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PushRequest {
    /// Stable identifier of the device (shown in the user's device list).
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub ops: Vec<PushOp>,
}

/// What happened to one pushed op. Results come back in request order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PushResult {
    /// Applied as sent (or already identical on the server).
    Ok { path: String, hash: Option<String> },
    /// The server had moved on; both edits were merged. `content` (base64)
    /// is what the file now contains.
    Merged { path: String, hash: String, content: String },
    /// Edits overlap. The server kept its version (`server_hash`); the
    /// pushed version was saved as `conflict_path`.
    Conflict { path: String, server_hash: String, conflict_path: String, conflict_hash: String },
    /// A delete was refused because the file changed on the server in the
    /// meantime; the client should download `server_hash`.
    Kept { path: String, server_hash: String },
    /// The op was rejected (no right, invalid path, too large…).
    Error { path: String, code: String, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PushResponse {
    pub results: Vec<PushResult>,
    /// Sequence number of the brain after the push.
    pub seq: i64,
}

pub fn decode(content: &str) -> Option<Vec<u8>> {
    STANDARD.decode(content).ok()
}

pub fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}
