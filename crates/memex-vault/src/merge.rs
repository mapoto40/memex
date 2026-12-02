//! Three-way merge of Markdown notes.

/// Outcome of merging two edits made from a common ancestor.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeOutcome {
    /// Both edits were combined without overlap.
    Clean(String),
    /// The edits overlap; the caller must keep both versions.
    Conflict,
}

/// Merges `ours` and `theirs`, both derived from `base`.
///
/// Line-based, like `git merge-file`. Line endings are normalized to `\n`
/// before merging so that a CRLF/LF difference alone never conflicts.
pub fn merge3(base: &str, ours: &str, theirs: &str) -> MergeOutcome {
    if ours == theirs {
        return MergeOutcome::Clean(ours.to_string());
    }
    if base == ours {
        return MergeOutcome::Clean(theirs.to_string());
    }
    if base == theirs {
        return MergeOutcome::Clean(ours.to_string());
    }
    let norm = |s: &str| s.replace("\r\n", "\n");
    let (b, o, t) = (norm(base), norm(ours), norm(theirs));
    match diffy::merge(&b, &o, &t) {
        Ok(merged) => MergeOutcome::Clean(merged),
        Err(_) => MergeOutcome::Conflict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_edits_merge() {
        let base = "# Title\n\none\n\ntwo\n\nthree\n";
        let ours = "# Title\n\none (mine)\n\ntwo\n\nthree\n";
        let theirs = "# Title\n\none\n\ntwo\n\nthree (theirs)\n";
        assert_eq!(
            merge3(base, ours, theirs),
            MergeOutcome::Clean("# Title\n\none (mine)\n\ntwo\n\nthree (theirs)\n".into())
        );
    }

    #[test]
    fn overlapping_edits_conflict() {
        assert_eq!(merge3("a\n", "b\n", "c\n"), MergeOutcome::Conflict);
    }

    #[test]
    fn trivial_cases() {
        assert_eq!(merge3("a", "a", "b"), MergeOutcome::Clean("b".into()));
        assert_eq!(merge3("a", "b", "a"), MergeOutcome::Clean("b".into()));
        assert_eq!(merge3("a", "b", "b"), MergeOutcome::Clean("b".into()));
    }

    #[test]
    fn both_append_at_different_places() {
        let base = "top\nmid\nend\n";
        let ours = "new top\ntop\nmid\nend\n";
        let theirs = "top\nmid\nend\nnew end\n";
        assert_eq!(
            merge3(base, ours, theirs),
            MergeOutcome::Clean("new top\ntop\nmid\nend\nnew end\n".into())
        );
    }
}
