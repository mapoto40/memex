//! Translated terminal output for the command-line tools.

use memex_i18n as i18n;
use std::path::{Path, PathBuf};

/// Carries the language of the current command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ui {
    pub lang: &'static str,
}

/// Where the chosen language is kept: beside the configuration of the
/// instance, or in the user's own configuration directory when that one
/// cannot be written.
fn language_files(config: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = config.parent().map(|dir| dir.join("language")).into_iter().collect();
    let user_dir =
        std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| {
            std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|home| PathBuf::from(home).join(".config"))
        });
    files.extend(user_dir.map(|dir| dir.join("memex").join("language")));
    files
}

/// The language chosen on an earlier run, if any. A person's own choice
/// comes before the one kept with the instance.
pub fn saved_language(config: &Path) -> Option<&'static str> {
    language_files(config).iter().rev().find_map(|file| {
        let text = std::fs::read_to_string(file).ok()?;
        let code = text.trim();
        i18n::LANGS.iter().map(|(known, _)| *known).find(|known| *known == code)
    })
}

/// Remembers the language for the next runs. Failing to is not an error:
/// the question is simply asked again.
pub fn save_language(config: &Path, lang: &str) {
    for file in language_files(config) {
        let dir_ready = file.parent().map(|dir| std::fs::create_dir_all(dir).is_ok()).unwrap_or(false);
        if dir_ready && std::fs::write(&file, format!("{lang}\n")).is_ok() {
            return;
        }
    }
}

impl Ui {
    /// Uses `--lang` when given, else the environment (`MEMEX_LANG`, `LANG`…).
    pub fn new(lang: Option<&str>) -> Ui {
        Ui { lang: lang.map(i18n::normalize).unwrap_or_else(i18n::from_env) }
    }

    /// The language of a run and whether it is settled, in order: `--lang`
    /// (which is then remembered), `MEMEX_LANG`, the remembered choice. When
    /// none applies the system locale is used and the assistant may ask.
    pub fn resolve(flag: Option<&str>, config: &Path) -> (Ui, bool) {
        if let Some(flag) = flag {
            let lang = i18n::normalize(flag);
            save_language(config, lang);
            return (Ui { lang }, true);
        }
        if std::env::var("MEMEX_LANG").is_ok_and(|v| !v.is_empty()) {
            return (Ui { lang: i18n::from_env() }, true);
        }
        match saved_language(config) {
            Some(lang) => (Ui { lang }, true),
            None => (Ui { lang: i18n::from_env() }, false),
        }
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

    #[test]
    fn the_chosen_language_is_remembered_beside_the_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        assert_eq!(saved_language(&config), None);
        save_language(&config, "fr");
        assert_eq!(saved_language(&config), Some("fr"));
        assert_eq!(std::fs::read_to_string(dir.path().join("language")).unwrap(), "fr\n");
        // An explicit flag wins and replaces the remembered choice.
        assert_eq!(Ui::resolve(Some("en_US.UTF-8"), &config), (Ui { lang: "en" }, true));
        assert_eq!(saved_language(&config), Some("en"));
        // Anything else than a known code is ignored.
        std::fs::write(dir.path().join("language"), "xx\n").unwrap();
        assert_eq!(saved_language(&config), None);
    }
}
