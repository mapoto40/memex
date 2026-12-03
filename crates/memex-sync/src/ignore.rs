//! Files a replica never syncs.
//!
//! Operating systems and editors drop housekeeping files next to notes:
//! they change constantly, mean nothing on another machine and would only
//! produce conflicts.

use memex_core::NotePath;

/// Prefix of the temporary files written by Memex itself (vault and sync).
pub const TEMP_PREFIX: &str = ".memex-tmp-";

/// True when `path` (brain-relative, `/`-separated) names a file that must
/// stay local: anything the server would refuse, OS metadata, editor swap
/// and lock files, and Obsidian's per-device workspace layout. The rest of
/// `.obsidian/` syncs like any file.
pub fn is_ignored(path: &str) -> bool {
    if NotePath::parse(path).is_err() {
        return true;
    }
    let mut segments = path.rsplit('/');
    let name = segments.next().unwrap_or_default();
    let parent = segments.next();
    let lower = name.to_ascii_lowercase();
    lower == ".ds_store"
        || lower == "thumbs.db"
        || lower.ends_with(".swp")
        || lower.ends_with(".tmp")
        || name.starts_with("~$")
        || name.starts_with(".~lock.")
        || name.starts_with(TEMP_PREFIX)
        || (parent == Some(".obsidian") && lower.starts_with("workspace") && lower.ends_with(".json"))
}

#[cfg(test)]
mod tests {
    use super::is_ignored;

    #[test]
    fn housekeeping_files_stay_local() {
        for path in [
            ".DS_Store",
            "Clients/.DS_Store",
            "Thumbs.db",
            "notes/.brief.md.swp",
            "~$report.docx",
            "a/.~lock.sheet.ods#",
            "draft.tmp",
            ".memex-tmp-abc123",
            ".obsidian/workspace.json",
            ".obsidian/workspace-mobile.json",
            "sub/.obsidian/workspace.json",
            ".git/config",
            ".memex/state",
            "a/../b.md",
            "trailing /x.md",
        ] {
            assert!(is_ignored(path), "{path} should be ignored");
        }
        for path in [
            "note.md",
            ".obsidian/app.json",
            ".obsidian/plugins/x/data.json",
            "workspace.json",
            "tmp/note.md",
            "swp.md",
            "img.png",
        ] {
            assert!(!is_ignored(path), "{path} should sync");
        }
    }
}
