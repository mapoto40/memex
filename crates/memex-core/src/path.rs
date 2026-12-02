use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

/// A normalized, brain-relative path.
///
/// Invariants (enforced by [`NotePath::parse`]):
/// - uses `/` as separator, never starts or ends with one;
/// - no empty, `.` or `..` segment;
/// - no segment starting with `.git` or equal to a reserved name;
/// - no control character, backslash or NUL;
/// - at most 1024 bytes, each segment at most 255 bytes.
///
/// The empty path designates the root of the brain.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NotePath(String);

const RESERVED: &[&str] = &[".git", ".memex", ".trash"];

impl NotePath {
    pub fn root() -> Self {
        NotePath(String::new())
    }

    pub fn parse(input: &str) -> Result<Self> {
        let bad = |why: &str| Error::invalid("error-path-invalid", format!("invalid path: {why}"));
        if input.len() > 1024 {
            return Err(bad("too long"));
        }
        if input.contains('\\') {
            return Err(bad("backslash is not allowed"));
        }
        let trimmed = input.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(NotePath::root());
        }
        let mut out = String::with_capacity(trimmed.len());
        for seg in trimmed.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(bad("empty or relative segment"));
            }
            if seg.len() > 255 {
                return Err(bad("segment too long"));
            }
            if seg.chars().any(|c| c.is_control()) {
                return Err(bad("control character"));
            }
            if seg != seg.trim() || seg.ends_with('.') {
                return Err(bad("segment has leading/trailing space or trailing dot"));
            }
            let lower = seg.to_ascii_lowercase();
            if RESERVED.contains(&lower.as_str()) {
                return Err(bad("reserved name"));
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(seg);
        }
        Ok(NotePath(out))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    /// Last segment, or the empty string for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    pub fn parent(&self) -> Option<NotePath> {
        if self.is_root() {
            return None;
        }
        Some(match self.0.rfind('/') {
            Some(i) => NotePath(self.0[..i].to_string()),
            None => NotePath::root(),
        })
    }

    pub fn join(&self, child: &str) -> Result<NotePath> {
        if self.is_root() {
            NotePath::parse(child)
        } else {
            NotePath::parse(&format!("{}/{}", self.0, child))
        }
    }

    /// True when `self` equals `ancestor` or is located below it.
    pub fn starts_with(&self, ancestor: &NotePath) -> bool {
        is_prefix(&ancestor.0, &self.0)
    }

    pub fn is_markdown(&self) -> bool {
        self.0.to_ascii_lowercase().ends_with(".md")
    }

    /// Replaces the `from` prefix with `to`. Returns `None` if `self` is not under `from`.
    pub fn rebase(&self, from: &NotePath, to: &NotePath) -> Option<NotePath> {
        if !self.starts_with(from) {
            return None;
        }
        let rest = self.0[from.0.len()..].trim_start_matches('/');
        Some(match (to.is_root(), rest.is_empty()) {
            (_, true) => to.clone(),
            (true, false) => NotePath(rest.to_string()),
            (false, false) => NotePath(format!("{}/{}", to.0, rest)),
        })
    }
}

/// Segment-aware prefix test on normalized path strings.
pub fn is_prefix(ancestor: &str, path: &str) -> bool {
    ancestor.is_empty()
        || path == ancestor
        || (path.len() > ancestor.len()
            && path.starts_with(ancestor)
            && path.as_bytes()[ancestor.len()] == b'/')
}

impl fmt::Display for NotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for NotePath {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        NotePath::parse(&s)
    }
}

impl From<NotePath> for String {
    fn from(p: NotePath) -> String {
        p.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(NotePath::parse("/a/b/").unwrap().as_str(), "a/b");
        assert!(NotePath::parse("").unwrap().is_root());
        assert!(NotePath::parse("/").unwrap().is_root());
    }

    #[test]
    fn rejects_traversal_and_reserved() {
        for bad in [
            "../x",
            "a/../b",
            "a//b",
            "a/./b",
            ".git/config",
            "a/.GIT/x",
            "a\\b",
            "a/\u{0}b",
            ".memex/x",
            "a/ b",
            "a/b.",
            "a/b /c",
        ] {
            assert!(NotePath::parse(bad).is_err(), "{bad} should be rejected");
        }
        // Dotfiles other than the reserved ones are fine (.obsidian for instance).
        assert!(NotePath::parse(".obsidian/app.json").is_ok());
    }

    #[test]
    fn prefix_is_segment_aware() {
        let a = NotePath::parse("Clients").unwrap();
        assert!(NotePath::parse("Clients/x.md").unwrap().starts_with(&a));
        assert!(NotePath::parse("Clients").unwrap().starts_with(&a));
        assert!(!NotePath::parse("ClientsOld/x.md").unwrap().starts_with(&a));
        assert!(a.starts_with(&NotePath::root()));
    }

    #[test]
    fn rebase_and_parent() {
        let p = NotePath::parse("a/b/c.md").unwrap();
        let from = NotePath::parse("a/b").unwrap();
        let to = NotePath::parse("z").unwrap();
        assert_eq!(p.rebase(&from, &to).unwrap().as_str(), "z/c.md");
        assert_eq!(from.rebase(&from, &to).unwrap().as_str(), "z");
        assert_eq!(p.rebase(&from, &NotePath::root()).unwrap().as_str(), "c.md");
        assert_eq!(p.parent().unwrap().as_str(), "a/b");
        assert_eq!(p.name(), "c.md");
        assert!(NotePath::root().parent().is_none());
    }
}
