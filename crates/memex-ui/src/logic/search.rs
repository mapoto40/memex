//! Search modes. Semantic search is optional on the server: the UI only
//! offers a choice when the server says it is available, and older servers
//! are sent exactly the request they always got.

/// How notes are matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Hybrid,
    Keyword,
    Semantic,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Hybrid, Mode::Keyword, Mode::Semantic];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Hybrid => "hybrid",
            Mode::Keyword => "keyword",
            Mode::Semantic => "semantic",
        }
    }

    /// Unknown values (an old stored preference, a newer server) mean the default.
    pub fn parse(text: &str) -> Mode {
        match text {
            "keyword" => Mode::Keyword,
            "semantic" => Mode::Semantic,
            _ => Mode::Hybrid,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Mode::Hybrid => "ui-search-mode-hybrid",
            Mode::Keyword => "ui-search-mode-keyword",
            Mode::Semantic => "ui-search-mode-semantic",
        }
    }
}

/// The `mode` query parameter to send, if any. Until the server has said
/// that semantic search is available, nothing is sent: a keyword-only
/// server must not see a parameter it does not know.
pub fn mode_param(chosen: Mode, semantic_available: Option<bool>) -> Option<&'static str> {
    match semantic_available {
        Some(true) => Some(chosen.as_str()),
        _ => None,
    }
}

/// The mode a result list was produced with: what the server reports, else
/// keyword (older servers only know that).
pub fn mode_used(reported: Option<&str>) -> Mode {
    match reported {
        Some(m) => Mode::parse(m),
        None => Mode::Keyword,
    }
}

/// Whether to suggest "By meaning" on an empty result: only when it exists
/// and was not already part of the search.
pub fn suggest_semantic(hits: usize, used: Mode, semantic_available: bool) -> bool {
    hits == 0 && semantic_available && used == Mode::Keyword
}

/// True for a hit that no keyword matched (shown with a badge).
pub fn by_meaning_only(match_kind: Option<&str>) -> bool {
    match_kind == Some("semantic")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_and_names() {
        for m in Mode::ALL {
            assert_eq!(Mode::parse(m.as_str()), m);
            assert!(m.label_key().starts_with("ui-search-mode-"));
        }
        assert_eq!(Mode::parse(""), Mode::Hybrid);
        assert_eq!(Mode::parse("vector"), Mode::Hybrid);
        assert_eq!(Mode::default(), Mode::Hybrid);
    }

    #[test]
    fn older_servers_get_the_plain_request() {
        assert_eq!(mode_param(Mode::Semantic, None), None);
        assert_eq!(mode_param(Mode::Semantic, Some(false)), None);
        assert_eq!(mode_param(Mode::Hybrid, Some(true)), Some("hybrid"));
        assert_eq!(mode_param(Mode::Keyword, Some(true)), Some("keyword"));
        assert_eq!(mode_used(None), Mode::Keyword);
        assert_eq!(mode_used(Some("semantic")), Mode::Semantic);
        assert_eq!(mode_used(Some("hybrid")), Mode::Hybrid);
    }

    #[test]
    fn hints_and_badges() {
        assert!(suggest_semantic(0, Mode::Keyword, true));
        assert!(!suggest_semantic(0, Mode::Keyword, false));
        assert!(!suggest_semantic(0, Mode::Hybrid, true));
        assert!(!suggest_semantic(3, Mode::Keyword, true));
        assert!(by_meaning_only(Some("semantic")));
        assert!(
            !by_meaning_only(Some("both")) && !by_meaning_only(Some("keyword")) && !by_meaning_only(None)
        );
    }
}
