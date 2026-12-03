//! Deep links (`memex://…`) and the address checks of the window.
//!
//! Everything here is pure: the callers do the navigating.

use url::Url;

/// The scheme registered with the operating system.
pub const SCHEME: &str = "memex";

/// Longest accepted value for a parameter of a deep link.
const MAX_PARAM: usize = 2048;

/// Translates `memex://connect?server=<url>&invitation=<token>` into the
/// path of the app's connection page, with both values validated and
/// percent-encoded again. Any other link gives `None`.
///
/// A link comes from outside the app (a web page, an e-mail): it only ever
/// pre-fills the connection form, and nothing in it reaches the window
/// without passing through here.
pub fn connect_path(link: &str) -> Option<String> {
    let url = Url::parse(link.trim()).ok()?;
    if url.scheme() != SCHEME || url.host_str() != Some("connect") {
        return None;
    }
    if !matches!(url.path(), "" | "/") || !url.username().is_empty() || url.port().is_some() {
        return None;
    }
    let mut server = None;
    let mut invitation = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "server" if server.is_none() => server = Some(server_address(&value)?),
            "invitation" if invitation.is_none() => invitation = Some(plain_value(&value)?),
            // A repeated parameter is ambiguous; unknown ones are dropped.
            "server" | "invitation" => return None,
            _ => {}
        }
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    if let Some(server) = &server {
        query.append_pair("server", server);
    }
    if let Some(invitation) = &invitation {
        query.append_pair("invitation", invitation);
    }
    let query = query.finish();
    Some(if query.is_empty() { "/connect".to_string() } else { format!("/connect?{query}") })
}

/// A value without spaces or control characters, of a sane length.
fn plain_value(value: &str) -> Option<String> {
    let ok = !value.is_empty()
        && value.len() <= MAX_PARAM
        && !value.chars().any(|c| c.is_control() || c.is_whitespace());
    ok.then(|| value.to_string())
}

/// A server address as the connection form accepts it: an http(s) URL, or
/// a bare host name (the form assumes `https://`). No credentials.
fn server_address(value: &str) -> Option<String> {
    let value = plain_value(value)?;
    let parsed = if value.contains("://") {
        Url::parse(&value).ok()?
    } else {
        Url::parse(&format!("https://{value}")).ok()?
    };
    let ok = matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none();
    ok.then_some(value)
}

/// Checks an address the app is asked to open outside its window: web and
/// mail links only, so that a note cannot make the system launch a file or
/// another application's handler.
pub fn external_url(raw: &str) -> Option<Url> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw.trim()).ok()?;
    match url.scheme() {
        "http" | "https" => url.host_str().is_some_and(|h| !h.is_empty()).then_some(url),
        "mailto" => (!url.path().is_empty()).then_some(url),
        _ => None,
    }
}

/// Checks the address of a file the page asks the app to save: it must be
/// a file of a brain, served by the local instance. The app fetches it
/// with its own access to the local API, so nothing else may be reachable
/// this way (not another host, not another part of the API).
pub fn download_url(raw: &str, port: u16) -> Option<Url> {
    if raw.len() > 4096 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    // The parser has resolved `..` and its encoded forms by now.
    let ok = is_local_app(&url, port)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/api/v1/brains/");
    ok.then_some(url)
}

/// A file name without any directory part, whatever was suggested;
/// `None` when nothing usable is left.
pub fn file_name(suggested: &str) -> Option<String> {
    let name: String = suggested
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() { '_' } else { c })
        .collect();
    let name = name.trim_matches(|c| c == '.' || c == ' ');
    (!name.is_empty() && name.len() <= 255).then(|| name.to_string())
}

/// The entry address extended so that the local instance redirects to
/// `next` (a path of the app) instead of its home page.
pub fn entry_with_next(entry: &Url, next: &str) -> Url {
    let mut url = entry.clone();
    url.query_pairs_mut().append_pair("next", next);
    url
}

/// True for a page of the local instance listening on `port`.
pub fn is_local_app(url: &Url, port: u16) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(port)
}

/// True for the pages bundled in the app itself (the splash).
pub fn is_bundled_page(url: &Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        // Windows and Android serve the bundled pages from this host.
        "http" | "https" => url.host_str() == Some("tauri.localhost"),
        "about" => url.path() == "blank",
        _ => false,
    }
}

/// The capability handed to the local instance's pages: the commands of
/// this shell, for that exact origin and nothing else.
pub fn capability(port: u16, commands: &[&str]) -> String {
    let permissions: Vec<String> =
        commands.iter().map(|c| format!("allow-{}", c.replace('_', "-"))).collect();
    serde_json::json!({
        "identifier": format!("local-app-{port}"),
        "description": "Commands available to the pages of the local Memex instance",
        "local": false,
        "remote": { "urls": [format!("http://127.0.0.1:{port}/*")] },
        "windows": ["main"],
        "permissions": permissions,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_links_are_translated() {
        assert_eq!(
            connect_path("memex://connect?server=https://memex.example.org&invitation=abc_DEF-123")
                .as_deref(),
            Some("/connect?server=https%3A%2F%2Fmemex.example.org&invitation=abc_DEF-123")
        );
        assert_eq!(
            connect_path("memex://connect?server=memex.example.org").as_deref(),
            Some("/connect?server=memex.example.org")
        );
        assert_eq!(
            connect_path("memex://connect/?server=http%3A%2F%2F192.168.1.10%3A8080").as_deref(),
            Some("/connect?server=http%3A%2F%2F192.168.1.10%3A8080")
        );
        assert_eq!(connect_path("memex://connect").as_deref(), Some("/connect"));
        assert_eq!(connect_path("  memex://connect?utm=x  ").as_deref(), Some("/connect"));
    }

    #[test]
    fn an_invitation_may_be_a_whole_link() {
        let path = connect_path(
            "memex://connect?server=memex.example.org&invitation=https%3A%2F%2Fmemex.example.org%2Finvite%2Ftok%3Fa%3D1%26b%3D2",
        )
        .unwrap();
        // The link's own `&` must not become a parameter of the page.
        assert_eq!(
            path,
            "/connect?server=memex.example.org&invitation=https%3A%2F%2Fmemex.example.org%2Finvite%2Ftok%3Fa%3D1%26b%3D2"
        );
    }

    #[test]
    fn values_are_encoded_again() {
        let path =
            connect_path("memex://connect?server=example.org&invitation=a%26admin%3D1%23x%2B").unwrap();
        assert_eq!(path, "/connect?server=example.org&invitation=a%26admin%3D1%23x%2B");
        let path = connect_path("memex://connect?invitation=%3Cscript%3E%22").unwrap();
        assert_eq!(path, "/connect?invitation=%3Cscript%3E%22");
    }

    #[test]
    fn other_links_are_ignored() {
        for link in [
            "",
            "memex://",
            "memex://open?path=/etc/passwd",
            "memex://connect/extra?server=example.org",
            "memex://connect:8080?server=example.org",
            "memex://user@connect?server=example.org",
            "https://connect?server=example.org",
            "memex:connect?server=example.org",
            "memex://connect?server=javascript:alert(1)//",
            "memex://connect?server=file:///etc/passwd",
            "memex://connect?server=ftp://example.org",
            "memex://connect?server=https://user:pw@example.org",
            "memex://connect?server=",
            "memex://connect?server=a.org&server=b.org",
            "memex://connect?server=example.org%0d%0aX",
            "memex://connect?server=example.org&invitation=a%20b",
            "memex://connect?invitation=a%00b",
            "/connect?server=example.org",
            "--hidden",
        ] {
            assert_eq!(connect_path(link), None, "{link}");
        }
        let long = format!("memex://connect?invitation={}", "a".repeat(MAX_PARAM + 1));
        assert_eq!(connect_path(&long), None);
    }

    #[test]
    fn only_web_and_mail_links_leave_the_app() {
        for ok in ["https://example.org/a?b#c", "http://example.org", "mailto:ada@example.org"] {
            assert!(external_url(ok).is_some(), "{ok}");
        }
        for refused in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "memex://connect",
            "smb://host/share",
            "tel:+33123456789",
            "https://",
            "mailto:",
            "/relative",
            "https://example.org/\n",
            "C:\\Windows\\System32\\calc.exe",
            "ms-msdt:/id",
        ] {
            assert!(external_url(refused).is_none(), "{refused}");
        }
        assert!(external_url(&format!("https://example.org/{}", "a".repeat(5000))).is_none());
    }

    #[test]
    fn the_local_origin_is_exact() {
        let url = |s: &str| Url::parse(s).unwrap();
        assert!(is_local_app(&url("http://127.0.0.1:4100/notes?x=1"), 4100));
        for other in [
            "http://127.0.0.1:4101/",
            "https://127.0.0.1:4100/",
            "http://localhost:4100/",
            "http://127.0.0.1/",
            "http://127.0.0.1.example.org:4100/",
            "http://127.0.0.1:4100@example.org/",
            "http://example.org:4100/",
        ] {
            assert!(!is_local_app(&url(other), 4100), "{other}");
        }
    }

    #[test]
    fn bundled_pages() {
        let url = |s: &str| Url::parse(s).unwrap();
        assert!(is_bundled_page(&url("tauri://localhost/index.html")));
        assert!(is_bundled_page(&url("http://tauri.localhost/")));
        assert!(is_bundled_page(&url("about:blank")));
        assert!(!is_bundled_page(&url("tauri://evil/")));
        assert!(!is_bundled_page(&url("https://tauri.localhost.example.org/")));
        assert!(!is_bundled_page(&url("about:srcdoc")));
    }

    #[test]
    fn the_capability_names_one_origin() {
        let capability: serde_json::Value =
            serde_json::from_str(&capability(4100, &["open_external", "app_info"])).unwrap();
        assert_eq!(capability["remote"]["urls"], serde_json::json!(["http://127.0.0.1:4100/*"]));
        assert_eq!(capability["local"], false);
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert_eq!(capability["permissions"], serde_json::json!(["allow-open-external", "allow-app-info"]));
    }

    #[test]
    fn only_brain_files_of_the_local_instance_are_saved() {
        let ok = "http://127.0.0.1:4100/api/v1/brains/agency/files/docs/plan%20v2.pdf?download=1";
        assert_eq!(download_url(ok, 4100).unwrap().as_str(), ok);
        for refused in [
            "",
            "/api/v1/brains/agency/files/a.pdf",
            "http://127.0.0.1:4101/api/v1/brains/agency/files/a.pdf",
            "http://localhost:4100/api/v1/brains/agency/files/a.pdf",
            "https://127.0.0.1:4100/api/v1/brains/agency/files/a.pdf",
            "http://example.org/api/v1/brains/agency/files/a.pdf",
            "http://127.0.0.1:4100@example.org/api/v1/brains/agency/files/a.pdf",
            "http://user:pw@127.0.0.1:4100/api/v1/brains/agency/files/a.pdf",
            "http://127.0.0.1:4100/api/v1/me",
            "http://127.0.0.1:4100/api/v1/desktop/state",
            "http://127.0.0.1:4100/api/v1/brains",
            "http://127.0.0.1:4100/api/v1/brains/../desktop/state",
            "http://127.0.0.1:4100/api/v1/brains/%2e%2e/desktop/state",
            "http://127.0.0.1:4100/desktop/enter?secret=x",
            "file:///etc/passwd",
        ] {
            assert!(download_url(refused, 4100).is_none(), "{refused}");
        }
        let long = format!("http://127.0.0.1:4100/api/v1/brains/a/files/{}", "a".repeat(5000));
        assert!(download_url(&long, 4100).is_none());
    }

    #[test]
    fn file_names_have_no_directory() {
        assert_eq!(file_name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(file_name("My plan+v2 (final).pdf").as_deref(), Some("My plan+v2 (final).pdf"));
        assert_eq!(file_name("../../.ssh/authorized_keys").as_deref(), Some("_.._.ssh_authorized_keys"));
        assert_eq!(file_name("C:\\x\\y.txt").as_deref(), Some("C__x_y.txt"));
        assert_eq!(file_name("a\nb.txt").as_deref(), Some("a_b.txt"));
        for refused in ["", "..", " . ", "..."] {
            assert_eq!(file_name(refused), None, "{refused:?}");
        }
        assert_eq!(file_name(&"a".repeat(300)), None);
    }

    #[test]
    fn the_entry_can_carry_a_destination() {
        let entry = Url::parse("http://127.0.0.1:4100/desktop/enter?secret=abc").unwrap();
        let url = entry_with_next(&entry, "/connect?server=https%3A%2F%2Fa.example&invitation=x%26y");
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:4100/desktop/enter?secret=abc&next=%2Fconnect%3Fserver%3Dhttps%253A%252F%252Fa.example%26invitation%3Dx%2526y"
        );
        let next = url.query_pairs().find(|(k, _)| k == "next").unwrap().1.into_owned();
        assert_eq!(next, "/connect?server=https%3A%2F%2Fa.example&invitation=x%26y");
    }
}
