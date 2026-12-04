//! Links to the issue forms of the project (`.github/ISSUE_TEMPLATE`).
//!
//! The query parameters are the ids of the fields of those forms: GitHub
//! fills a field in when the address carries its id.

use super::paths::encode_segment;

/// File names of the two forms.
const BUG_TEMPLATE: &str = "bug.yml";
const IDEA_TEMPLATE: &str = "idea.yml";

/// New bug report, with the version and the platform already filled in.
pub fn bug_url(repository_url: &str, version: &str, platform: &str) -> String {
    let mut url = format!("{}/issues/new?template={BUG_TEMPLATE}", repository_url.trim_end_matches('/'));
    for (field, value) in [("version", version), ("platform", platform)] {
        if !value.trim().is_empty() {
            url.push_str(&format!("&{field}={}", encode_segment(value.trim())));
        }
    }
    url
}

/// New suggestion.
pub fn idea_url(repository_url: &str) -> String {
    format!("{}/issues/new?template={IDEA_TEMPLATE}", repository_url.trim_end_matches('/'))
}

/// What a bug report says about where the app runs: the shell's own words
/// in the desktop and mobile apps, the browser's anywhere else.
pub fn platform(shell: Option<(&str, &str)>, user_agent: &str) -> String {
    match shell {
        Some((platform, arch)) => [platform, arch, "app"]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" "),
        None => format!("web · {}", user_agent.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "https://github.com/example/project";

    #[test]
    fn a_bug_report_opens_prefilled() {
        assert_eq!(
            bug_url(REPO, "0.1.0-rc.3", "macos aarch64 app"),
            "https://github.com/example/project/issues/new?template=bug.yml&version=0.1.0-rc.3&platform=macos%20aarch64%20app"
        );
        // Nothing known: the form opens with its fields empty.
        assert_eq!(bug_url(&format!("{REPO}/"), "", " "), format!("{REPO}/issues/new?template=bug.yml"));
        let odd = bug_url(REPO, "1.0", "web · Mozilla/5.0 (X11; Linux x86_64) a&b=c#d");
        let query = odd.split_once('?').unwrap().1;
        assert_eq!(query.matches('&').count(), 2, "{odd}");
        assert!(!query.contains(['#', ' ', '(']), "{odd}");
    }

    #[test]
    fn an_idea_opens_its_own_form() {
        assert_eq!(idea_url(REPO), "https://github.com/example/project/issues/new?template=idea.yml");
    }

    #[test]
    fn the_platform_names_the_app_or_the_browser() {
        assert_eq!(platform(Some(("macos", "aarch64")), "ignored"), "macos aarch64 app");
        assert_eq!(platform(Some(("android", "")), ""), "android app");
        assert_eq!(platform(None, " Mozilla/5.0 "), "web · Mozilla/5.0");
    }
}
