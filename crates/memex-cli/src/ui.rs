//! Translated terminal output for the command-line tools.

use memex_i18n as i18n;

/// Carries the language of the current command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ui {
    pub lang: &'static str,
}

impl Ui {
    /// Uses `--lang` when given, else the environment (`MEMEX_LANG`, `LANG`…).
    pub fn new(lang: Option<&str>) -> Ui {
        Ui { lang: lang.map(i18n::normalize).unwrap_or_else(i18n::from_env) }
    }

    /// Translates `key`.
    pub fn t(&self, key: &str) -> String {
        i18n::t(self.lang, key)
    }

    /// Translates `key` with arguments.
    pub fn ta(&self, key: &str, args: &[(&str, &str)]) -> String {
        i18n::t_args(self.lang, key, args)
    }

    /// Shows a translated line.
    pub fn say(&self, key: &str) {
        crate::front::say(&self.t(key));
    }

    /// Shows a translated line with arguments.
    pub fn say_args(&self, key: &str, args: &[(&str, &str)]) {
        crate::front::say(&self.ta(key, args));
    }

    /// Shows a translated warning.
    pub fn warn(&self, text: &str) {
        crate::front::complain(&format!("{} {text}", self.t("cli-warning")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_in_both_languages() {
        let en = Ui::new(Some("en"));
        let fr = Ui::new(Some("fr_FR.UTF-8"));
        assert_eq!(fr.lang, "fr");
        assert_ne!(en.t("cli-menu-install"), "cli-menu-install");
        assert_ne!(en.t("cli-menu-install"), fr.t("cli-menu-install"));
        // Numeric-looking and dotted arguments are rendered verbatim.
        let s = en.ta("cli-status-version", &[("version", "1.2.3")]);
        assert!(s.contains("1.2.3"), "{s}");
        let s = en.ta("cli-install-ask-port", &[("port", "8787")]);
        assert!(s.contains("8787"), "{s}");
    }
}
