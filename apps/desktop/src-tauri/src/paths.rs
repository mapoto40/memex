//! Which folders the app agrees to show in the file manager.

use std::path::{Path, PathBuf};

/// Resolves `path` and returns it if it lies inside one of `roots` (the
/// notes folder, the application data folder, the logs folder).
///
/// Both sides are canonicalized, so `..` and symbolic links cannot lead
/// outside: the page asking is the app's own, but a note it renders must
/// not be able to make the file manager open an arbitrary location.
pub fn contained(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let path = std::fs::canonicalize(path).ok()?;
    roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| path.starts_with(&root))
        .then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_and_outside() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("Memex");
        let other = dir.path().join("other");
        std::fs::create_dir_all(notes.join("agency/clients")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(notes.join("agency/plan.md"), "x").unwrap();
        std::fs::write(other.join("secret.txt"), "x").unwrap();
        let roots = [notes.clone()];

        assert!(contained(&notes, &roots).is_some());
        assert!(contained(&notes.join("agency/plan.md"), &roots).is_some());
        assert!(contained(&notes.join("agency/clients/../plan.md"), &roots).is_some());

        assert!(contained(&other, &roots).is_none());
        assert!(contained(&notes.join("../other/secret.txt"), &roots).is_none());
        assert!(contained(dir.path(), &roots).is_none());
        assert!(contained(&notes.join("missing.md"), &roots).is_none());
        assert!(contained(Path::new("agency/plan.md"), &roots).is_none());
        assert!(contained(Path::new(""), &roots).is_none());
        // A sibling whose name merely starts like the root is not inside it.
        let sibling = dir.path().join("Memex-old");
        std::fs::create_dir_all(&sibling).unwrap();
        assert!(contained(&sibling, &roots).is_none());
        // A root that does not exist contains nothing.
        assert!(contained(&notes, &[dir.path().join("nowhere")]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_do_not_escape() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("Memex");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, notes.join("link")).unwrap();
        assert!(contained(&notes.join("link"), std::slice::from_ref(&notes)).is_none());
        // The root itself may be a link (a notes folder on another disk).
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&notes, &alias).unwrap();
        assert!(contained(&notes, &[alias]).is_some());
    }
}
