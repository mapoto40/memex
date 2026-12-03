use crate::{Level, Role};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub locale: String,
    pub disabled: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Brain {
    pub id: String,
    /// Immutable, URL- and filesystem-safe identifier; also the folder name on disk.
    pub slug: String,
    pub name: String,
    pub created_by: String,
    pub created_at: i64,
    /// Sequence number of the latest change.
    pub seq: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Grant {
    pub brain_id: String,
    pub path: String,
    pub user_id: String,
    pub level: Level,
}

/// Index entry for one file of a brain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileMeta {
    pub path: String,
    pub hash: String,
    pub size: i64,
    pub seq: i64,
    pub deleted: bool,
    pub updated_by: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeOp {
    Put,
    Delete,
}

impl ChangeOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeOp::Put => "put",
            ChangeOp::Delete => "delete",
        }
    }
    pub fn parse(s: &str) -> ChangeOp {
        if s == "delete" {
            ChangeOp::Delete
        } else {
            ChangeOp::Put
        }
    }
}

/// One entry of a brain's append-only change log.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Change {
    pub seq: i64,
    pub path: String,
    pub op: ChangeOp,
    pub hash: Option<String>,
    pub prev_hash: Option<String>,
    pub size: i64,
    pub author_id: Option<String>,
    pub author_name: String,
    pub via: String,
    pub client: Option<String>,
    pub commit_oid: Option<String>,
    pub at: i64,
    /// On the put of a rename: the path the file was moved from.
    #[serde(default)]
    pub moved_from: Option<String>,
    /// On the delete of a rename: the path the file was moved to.
    #[serde(default)]
    pub moved_to: Option<String>,
}

/// Turns an arbitrary display name into a slug (`[a-z0-9-]`, 1..=48 chars).
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.to_lowercase().chars() {
        let c = match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' | 'õ' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    if out.is_empty() {
        out.push_str("brain");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slugs() {
        assert_eq!(slugify("Mon agence"), "mon-agence");
        assert_eq!(slugify("  Été / 2026!  "), "ete-2026");
        assert_eq!(slugify("!!!"), "brain");
    }
}
