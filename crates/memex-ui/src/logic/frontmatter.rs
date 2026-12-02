//! YAML front matter, as far as notes use it: a flat list of properties.
//!
//! This is deliberately not a YAML parser: it understands `key: value`,
//! inline lists (`[a, b]`), block lists (`- a`) and quoted strings, and keeps
//! anything else as text. Values are only ever displayed (escaped).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Text(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrontMatter {
    pub properties: Vec<(String, Value)>,
}

/// Splits a note into its front matter and the byte offset where the body starts.
pub fn split(text: &str) -> (Option<FrontMatter>, usize) {
    let Some(first_end) = text.find('\n') else {
        return (None, 0);
    };
    if text[..first_end].trim_end_matches('\r') != "---" {
        return (None, 0);
    }
    let mut pos = first_end + 1;
    let start = pos;
    while pos <= text.len() {
        let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
        let line = text[pos..end].trim_end_matches('\r');
        if line == "---" || line == "..." {
            let body = (end + 1).min(text.len());
            return (Some(parse(&text[start..pos])), body);
        }
        if end == text.len() {
            break;
        }
        pos = end + 1;
    }
    (None, 0)
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    let quoted = v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')));
    if quoted {
        v[1..v.len() - 1].to_string()
    } else {
        v.to_string()
    }
}

/// Splits `a, "b, c", [[d|e]]` on top-level commas.
fn split_inline_list(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    for c in inner.chars() {
        match (c, quote) {
            ('"' | '\'', None) => {
                quote = Some(c);
                current.push(c);
            }
            (c, Some(q)) if c == q => {
                quote = None;
                current.push(c);
            }
            ('[', None) => {
                depth += 1;
                current.push(c);
            }
            (']', None) => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            (',', None) if depth == 0 => {
                out.push(unquote(&current));
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        out.push(unquote(&current));
    }
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

fn parse_value(raw: &str) -> Value {
    let v = raw.trim();
    // `[[link]]` is a wiki link, not a list of lists.
    if v.starts_with('[') && v.ends_with(']') && !v.starts_with("[[") {
        return Value::List(split_inline_list(&v[1..v.len() - 1]));
    }
    Value::Text(unquote(v))
}

fn parse(block: &str) -> FrontMatter {
    let mut properties: Vec<(String, Value)> = Vec::new();
    for line in block.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        let trimmed = line.trim_start();
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| (trimmed == "-").then_some("")) {
            // A block list item belongs to the last key.
            if let Some((_, value)) = properties.last_mut() {
                match value {
                    Value::List(items) => items.push(unquote(item)),
                    Value::Text(t) if t.is_empty() => *value = Value::List(vec![unquote(item)]),
                    Value::Text(t) => {
                        t.push(' ');
                        t.push_str(trimmed);
                    }
                }
            }
            continue;
        }
        if !indented {
            if let Some((key, value)) = line.split_once(':') {
                let key = key.trim();
                if !key.is_empty() && (value.is_empty() || value.starts_with(' ') || value.starts_with('\t'))
                {
                    properties.push((unquote(key), parse_value(value)));
                    continue;
                }
            }
        }
        // Continuation of a multi-line value (or something we do not model).
        match properties.last_mut() {
            Some((_, Value::Text(t))) => {
                if !t.is_empty() {
                    t.push(' ');
                }
                t.push_str(trimmed);
            }
            Some((_, Value::List(items))) => items.push(trimmed.to_string()),
            None => {}
        }
    }
    FrontMatter { properties }
}

/// How one property value is displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Display {
    Text(String),
    /// A short state, shown as a pill (`status: in progress`).
    Pill(String),
    /// `#tag`
    Tag(String),
    /// `[[target|label]]`
    Wiki {
        target: String,
        label: String,
    },
    /// An `http(s)` URL.
    Url(String),
}

fn wiki(value: &str) -> Option<Display> {
    let inner = value.trim().strip_prefix("[[")?.strip_suffix("]]")?;
    if inner.contains("[[") || inner.contains("]]") {
        return None;
    }
    let (target, label) = match inner.split_once('|') {
        Some((t, l)) => (t.trim(), l.trim()),
        None => (inner.trim(), inner.trim()),
    };
    let label = label.rsplit('/').next().unwrap_or(label);
    Some(Display::Wiki { target: target.to_string(), label: label.to_string() })
}

const PILL_KEYS: &[&str] =
    &["status", "statut", "state", "état", "etat", "priority", "priorité", "type", "stage"];
const TAG_KEYS: &[&str] = &["tags", "tag", "keywords", "mots-clés"];

fn display_one(key: &str, value: &str) -> Display {
    let lower = key.to_lowercase();
    if let Some(w) = wiki(value) {
        return w;
    }
    if value.starts_with("https://") || value.starts_with("http://") {
        return Display::Url(value.to_string());
    }
    if TAG_KEYS.contains(&lower.as_str()) {
        return Display::Tag(value.trim_start_matches('#').to_string());
    }
    if PILL_KEYS.contains(&lower.as_str()) && value.chars().count() <= 32 {
        return Display::Pill(value.to_string());
    }
    Display::Text(value.to_string())
}

/// Display items of a property (several for lists and space-separated tags).
pub fn display(key: &str, value: &Value) -> Vec<Display> {
    let is_tags = TAG_KEYS.contains(&key.to_lowercase().as_str());
    match value {
        Value::List(items) => items.iter().map(|v| display_one(key, v)).collect(),
        Value::Text(t) if is_tags => {
            t.split([',', ' ']).filter(|s| !s.is_empty()).map(|v| display_one(key, v)).collect()
        }
        Value::Text(t) => vec![display_one(key, t)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn splits_front_matter_and_body() {
        let src = "---\nstatut: en cours\nclient: \"[[Boulangerie Martin]]\"\ntags: [web, ecommerce]\n---\n# Brief\n";
        let (fm, off) = split(src);
        let fm = fm.unwrap();
        assert_eq!(&src[off..], "# Brief\n");
        assert_eq!(
            fm.properties,
            vec![
                ("statut".into(), text("en cours")),
                ("client".into(), text("[[Boulangerie Martin]]")),
                ("tags".into(), Value::List(vec!["web".into(), "ecommerce".into()])),
            ]
        );
    }

    #[test]
    fn no_front_matter() {
        assert_eq!(split("# Title\n---\nx"), (None, 0));
        assert_eq!(split("---\nnever closed\n"), (None, 0));
        assert_eq!(split(""), (None, 0));
        assert_eq!(split("---"), (None, 0));
        // Empty front matter, CRLF line endings, end of file right after.
        assert_eq!(split("---\n---\nbody"), (Some(FrontMatter::default()), 8));
        let (fm, off) = split("---\r\na: 1\r\n---\r\nbody");
        assert_eq!(fm.unwrap().properties, vec![("a".into(), text("1"))]);
        assert_eq!(off, 16);
        assert_eq!(split("---\na: 1\n---").1, 12);
    }

    #[test]
    fn block_lists_and_odd_lines() {
        let (fm, _) = split("---\ntags:\n  - web\n  - \"e commerce\"\nurl: https://example.org/a:b\nempty:\n# comment\ndesc: line one\n  line two\n---\n");
        assert_eq!(
            fm.unwrap().properties,
            vec![
                ("tags".into(), Value::List(vec!["web".into(), "e commerce".into()])),
                ("url".into(), text("https://example.org/a:b")),
                ("empty".into(), text("")),
                ("desc".into(), text("line one line two")),
            ]
        );
    }

    #[test]
    fn html_is_kept_as_plain_text() {
        // Values are data: the view escapes them, the parser must not drop or interpret them.
        let (fm, _) =
            split("---\ntitle: <script>alert(1)</script>\nx: [\"<img src=x onerror=alert(1)>\"]\n---\n");
        let fm = fm.unwrap();
        assert_eq!(fm.properties[0].1, text("<script>alert(1)</script>"));
        assert_eq!(
            display("title", &fm.properties[0].1),
            vec![Display::Text("<script>alert(1)</script>".into())]
        );
        assert_eq!(fm.properties[1].1, Value::List(vec!["<img src=x onerror=alert(1)>".into()]));
    }

    #[test]
    fn display_kinds() {
        assert_eq!(display("statut", &text("en cours")), vec![Display::Pill("en cours".into())]);
        assert_eq!(
            display("client", &text("[[Clients/Boulangerie Martin|BM]]")),
            vec![Display::Wiki { target: "Clients/Boulangerie Martin".into(), label: "BM".into() }]
        );
        assert_eq!(
            display("tags", &Value::List(vec!["web".into(), "#ecommerce".into()])),
            vec![Display::Tag("web".into()), Display::Tag("ecommerce".into())]
        );
        assert_eq!(
            display("tags", &text("web, ecommerce")),
            vec![Display::Tag("web".into()), Display::Tag("ecommerce".into())]
        );
        assert_eq!(
            display("site", &text("https://example.org")),
            vec![Display::Url("https://example.org".into())]
        );
        assert_eq!(
            display("site", &text("javascript:alert(1)")),
            vec![Display::Text("javascript:alert(1)".into())]
        );
        assert_eq!(
            display("links", &Value::List(vec!["[[a]]".into(), "b".into()])),
            vec![Display::Wiki { target: "a".into(), label: "a".into() }, Display::Text("b".into())]
        );
    }
}
