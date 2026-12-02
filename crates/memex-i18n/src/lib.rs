//! Translations shared by the web UI, the CLI and notification templates.
//!
//! Catalogues live in `locales/<lang>/*.ftl` at the repository root and are
//! embedded at compile time. English is the reference and the fallback; to add
//! a language, copy `locales/en` to `locales/<code>`, translate it, and add the
//! code to [`LANGS`].

use fluent_templates::fluent_bundle::FluentValue;
use fluent_templates::{static_loader, Loader};
use std::borrow::Cow;
use std::collections::HashMap;
use unic_langid::LanguageIdentifier;

static_loader! {
    static LOCALES = {
        locales: "../../locales",
        fallback_language: "en",
        // Do not wrap placeables in Unicode isolation marks: they show up as
        // garbage in terminals and plain-text messages.
        customise: |bundle| bundle.set_use_isolating(false),
    };
}

/// Supported languages: `(code, native name)`. The first one is the default.
pub const LANGS: &[(&str, &str)] = &[("en", "English"), ("fr", "Français")];

pub const DEFAULT_LANG: &str = "en";

fn langid(lang: &str) -> LanguageIdentifier {
    normalize(lang).parse().unwrap_or_else(|_| "en".parse().unwrap())
}

/// Maps any locale string (`fr_FR.UTF-8`, `fr-CA`, `FR`) to a supported code.
pub fn normalize(lang: &str) -> &'static str {
    let lower = lang.trim().to_ascii_lowercase();
    let primary = lower.split(['-', '_', '.', '@']).next().unwrap_or("");
    LANGS.iter().map(|(c, _)| *c).find(|c| *c == primary).unwrap_or(DEFAULT_LANG)
}

/// Picks the best supported language from an `Accept-Language` header.
pub fn negotiate(accept_language: &str) -> &'static str {
    let mut prefs: Vec<(f32, &str)> = accept_language
        .split(',')
        .filter_map(|part| {
            let mut it = part.trim().split(';');
            let tag = it.next()?.trim();
            if tag.is_empty() {
                return None;
            }
            let q = it
                .find_map(|p| p.trim().strip_prefix("q=").and_then(|v| v.parse::<f32>().ok()))
                .unwrap_or(1.0);
            Some((q, tag))
        })
        .collect();
    prefs.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, tag) in prefs {
        let primary = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
        if let Some((code, _)) = LANGS.iter().find(|(c, _)| *c == primary) {
            return code;
        }
    }
    DEFAULT_LANG
}

/// Language for command-line tools, from `LC_ALL`, `LC_MESSAGES` or `LANG`.
pub fn from_env() -> &'static str {
    for var in ["MEMEX_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() && v != "C" && v != "POSIX" {
                return normalize(&v);
            }
        }
    }
    DEFAULT_LANG
}

/// Translates `key`. Unknown keys are returned as-is so they are easy to spot.
pub fn t(lang: &str, key: &str) -> String {
    LOCALES.try_lookup(&langid(lang), key).unwrap_or_else(|| key.to_string())
}

/// Translates `key` with string arguments.
pub fn t_args(lang: &str, key: &str, args: &[(&str, &str)]) -> String {
    let map: HashMap<Cow<'static, str>, FluentValue<'_>> = args
        .iter()
        .map(|(k, v)| {
            // Numbers are passed as numbers so plural rules apply.
            let value = match v.parse::<i64>() {
                Ok(n) => FluentValue::from(n),
                Err(_) => FluentValue::from(*v),
            };
            (Cow::Owned(k.to_string()), value)
        })
        .collect();
    LOCALES.try_lookup_with_args(&langid(lang), key, &map).unwrap_or_else(|| key.to_string())
}

/// True when `key` exists in the reference (English) catalogue.
pub fn has(key: &str) -> bool {
    LOCALES.try_lookup(&langid("en"), key).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn keys(lang: &str) -> BTreeSet<String> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales").join(lang);
        let mut out = BTreeSet::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("ftl") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let res = fluent_syntax::parser::parse(src.as_str())
                .unwrap_or_else(|(_, errs)| panic!("{}: {errs:?}", path.display()));
            for entry in res.body {
                if let fluent_syntax::ast::Entry::Message(m) = entry {
                    assert!(out.insert(m.id.name.to_string()), "duplicate key {} in {lang}", m.id.name);
                }
            }
        }
        out
    }

    /// Every language must define exactly the same keys as English.
    #[test]
    fn catalogues_are_in_sync() {
        let en = keys("en");
        for (lang, _) in LANGS.iter().skip(1) {
            let other = keys(lang);
            let missing: Vec<_> = en.difference(&other).collect();
            let extra: Vec<_> = other.difference(&en).collect();
            assert!(missing.is_empty(), "missing in {lang}: {missing:?}");
            assert!(extra.is_empty(), "unknown keys in {lang}: {extra:?}");
        }
    }

    #[test]
    fn lookup_and_fallback() {
        assert_eq!(t("en", "error-not-found"), "Not found.");
        assert_eq!(t("fr", "error-not-found"), "Introuvable.");
        assert_eq!(t("de", "error-not-found"), "Not found.");
        assert_eq!(t("en", "no-such-key"), "no-such-key");
    }

    #[test]
    fn negotiation() {
        assert_eq!(negotiate("fr-FR,fr;q=0.9,en;q=0.8"), "fr");
        assert_eq!(negotiate("de,en;q=0.5,fr;q=0.7"), "fr");
        assert_eq!(negotiate(""), "en");
        assert_eq!(normalize("fr_FR.UTF-8"), "fr");
        assert_eq!(normalize("pt_BR"), "en");
    }
}
