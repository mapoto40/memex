//! Wiki-link resolution, with the same rules as the server
//! (`memex-search::links::Resolver`): relative to the note's folder, then
//! from the brain root, then by file name anywhere (shortest path wins).
//! Case-insensitive; `.md` is optional.

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolver {
    /// Lowercased path -> original path.
    by_path: HashMap<String, String>,
    /// Lowercased file name -> (lowercased path, original path).
    by_name: HashMap<String, Vec<(String, String)>>,
}

/// Joins `rel` onto `base`, resolving `.` and `..`. None when the result
/// escapes the brain root or is empty.
fn normalize(base: &str, rel: &str) -> Option<String> {
    let mut segments: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            s => segments.push(s),
        }
    }
    (!segments.is_empty()).then(|| segments.join("/"))
}

impl Resolver {
    /// `paths`: every file path of the brain.
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a str>) -> Resolver {
        let mut by_path: HashMap<String, String> = HashMap::new();
        for path in paths {
            let path = path.trim_matches('/');
            if path.is_empty() {
                continue;
            }
            by_path
                .entry(path.to_lowercase())
                .and_modify(|existing| {
                    if path < existing.as_str() {
                        *existing = path.to_string();
                    }
                })
                .or_insert_with(|| path.to_string());
        }
        let mut by_name: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (lower, original) in &by_path {
            let name = lower.rsplit('/').next().unwrap_or(lower);
            by_name.entry(name.to_string()).or_default().push((lower.clone(), original.clone()));
        }
        Resolver { by_path, by_name }
    }

    /// Resolves `target` found in the note at path `from`.
    pub fn resolve(&self, from: &str, target: &str) -> Option<String> {
        let target = target.trim();
        let absolute = target.starts_with('/');
        if !absolute {
            let dir = from.rsplit_once('/').map_or("", |(dir, _)| dir);
            if let Some(hit) = normalize(dir, target).and_then(|p| self.exact(&p)) {
                return Some(hit);
            }
        }
        let rooted = normalize("", target)?;
        if let Some(hit) = self.exact(&rooted) {
            return Some(hit);
        }
        if absolute {
            return None;
        }
        self.suffix(&rooted)
    }

    fn exact(&self, path: &str) -> Option<String> {
        let lower = path.to_lowercase();
        self.by_path.get(&lower).or_else(|| self.by_path.get(&format!("{lower}.md"))).cloned()
    }

    fn suffix(&self, path: &str) -> Option<String> {
        let lower = path.to_lowercase();
        for candidate in [lower.clone(), format!("{lower}.md")] {
            let name = candidate.rsplit('/').next().unwrap_or(&candidate);
            let Some(entries) = self.by_name.get(name) else {
                continue;
            };
            let tail = format!("/{candidate}");
            let best = entries
                .iter()
                .filter(|(l, _)| *l == candidate || l.ends_with(&tail))
                .map(|(_, original)| original)
                .min_by_key(|original| (original.chars().count(), original.as_str()));
            if let Some(best) = best {
                return Some(best.clone());
            }
        }
        None
    }
}

/// Splits the inside of `[[target#heading|alias]]` (alias already removed)
/// into the target and the optional heading.
pub fn split_heading(dest: &str) -> (&str, Option<&str>) {
    match dest.split_once('#') {
        Some((target, heading)) => (target.trim(), Some(heading.trim()).filter(|h| !h.is_empty())),
        None => (dest.trim(), None),
    }
}

/// Where a note linked as `target` from `from` would be created: next to the
/// source note unless the target has a folder of its own.
pub fn creation_path(from: &str, target: &str) -> Option<String> {
    let target = target.trim();
    let dir = if target.starts_with('/') || target.contains('/') {
        ""
    } else {
        from.rsplit_once('/').map_or("", |(d, _)| d)
    };
    let path = normalize(dir, target)?;
    let name = path.rsplit('/').next().unwrap_or(&path);
    Some(if name.contains('.') { path } else { format!("{path}.md") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver() -> Resolver {
        Resolver::new([
            "Clients/Boulangerie Martin/brief.md",
            "Clients/Boulangerie Martin/contrat.md",
            "Clients/Cabinet Leroux/brief.md",
            "Projets/Site v2.md",
            "brief.md",
            "img/logo.png",
            "Process/deep/er/contrat.md",
        ])
    }

    #[test]
    fn relative_to_the_note_first() {
        let r = resolver();
        assert_eq!(
            r.resolve("Clients/Boulangerie Martin/brief.md", "contrat").as_deref(),
            Some("Clients/Boulangerie Martin/contrat.md")
        );
        assert_eq!(
            r.resolve("Clients/Cabinet Leroux/brief.md", "../Boulangerie Martin/contrat.md").as_deref(),
            Some("Clients/Boulangerie Martin/contrat.md")
        );
        assert_eq!(
            r.resolve("Clients/Cabinet Leroux/x.md", "brief").as_deref(),
            Some("Clients/Cabinet Leroux/brief.md")
        );
    }

    #[test]
    fn then_from_the_root_then_by_name() {
        let r = resolver();
        assert_eq!(
            r.resolve("Clients/Cabinet Leroux/brief.md", "Projets/Site v2").as_deref(),
            Some("Projets/Site v2.md")
        );
        assert_eq!(r.resolve("Projets/Site v2.md", "brief").as_deref(), Some("brief.md"));
        // Shortest path wins among several candidates.
        assert_eq!(r.resolve("Projets/Site v2.md", "contrat").as_deref(), Some("Process/deep/er/contrat.md"));
        assert_eq!(
            r.resolve("Projets/Site v2.md", "Boulangerie Martin/brief").as_deref(),
            Some("Clients/Boulangerie Martin/brief.md")
        );
        assert_eq!(r.resolve("Projets/Site v2.md", "logo.png").as_deref(), Some("img/logo.png"));
    }

    #[test]
    fn case_insensitive_and_absolute() {
        let r = resolver();
        assert_eq!(r.resolve("x.md", "SITE V2").as_deref(), Some("Projets/Site v2.md"));
        assert_eq!(r.resolve("Clients/Cabinet Leroux/brief.md", "/brief").as_deref(), Some("brief.md"));
        assert_eq!(r.resolve("x.md", "/contrat"), None);
        assert_eq!(r.resolve("x.md", "missing"), None);
        assert_eq!(r.resolve("x.md", "../../etc"), None);
        assert_eq!(r.resolve("x.md", ""), None);
    }

    #[test]
    fn headings_and_creation() {
        assert_eq!(split_heading("note#Section 2"), ("note", Some("Section 2")));
        assert_eq!(split_heading("note"), ("note", None));
        assert_eq!(split_heading("#top"), ("", Some("top")));
        assert_eq!(creation_path("Clients/a.md", "new idea").as_deref(), Some("Clients/new idea.md"));
        assert_eq!(creation_path("Clients/a.md", "Projets/plan").as_deref(), Some("Projets/plan.md"));
        assert_eq!(creation_path("a.md", "x.png").as_deref(), Some("x.png"));
        assert_eq!(creation_path("a.md", "../x"), None);
    }
}
