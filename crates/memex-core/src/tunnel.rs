//! What the server and the desktop app share about Cloudflare tunnels.

/// Extracts the public URL of a quick tunnel from a line of `cloudflared`
/// output, e.g. `… INF |  https://calm-river-1234.trycloudflare.com  |`.
pub fn parse_quick_url(line: &str) -> Option<String> {
    const SUFFIX: &str = ".trycloudflare.com";
    let mut rest = line;
    while let Some(start) = rest.find("https://") {
        let candidate = &rest[start..];
        let host_len = candidate["https://".len()..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
            .unwrap_or(candidate.len() - "https://".len());
        let after = &candidate["https://".len() + host_len..];
        // A sentence may end right after the URL.
        let host = candidate["https://".len()..][..host_len].trim_end_matches('.').to_ascii_lowercase();
        if let Some(sub) = host.strip_suffix(SUFFIX) {
            // `api.trycloudflare.com` is the provisioning endpoint and shows
            // up in error messages; a URL with a path is not the banner either.
            let is_banner = !sub.is_empty() && !sub.contains('.') && sub != "api" && !after.starts_with('/');
            if is_banner {
                return Some(format!("https://{host}"));
            }
        }
        rest = &candidate["https://".len()..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_banner_of_a_quick_tunnel_is_an_address() {
        assert_eq!(
            parse_quick_url("INF |  https://calm-river-1234.trycloudflare.com  |"),
            Some("https://calm-river-1234.trycloudflare.com".to_string())
        );
        for line in
            ["https://api.trycloudflare.com/tunnel", "https://a.b.trycloudflare.com", "https://example.com"]
        {
            assert_eq!(parse_quick_url(line), None, "{line}");
        }
    }
}
