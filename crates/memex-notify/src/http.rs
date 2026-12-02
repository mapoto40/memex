//! Helpers shared by the HTTP providers.

use crate::NotifyError;
use std::time::Duration;

/// Every provider call is bounded by this timeout.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(15);

/// How much of a provider's error answer is kept.
const MAX_BODY_CHARS: usize = 500;

/// An HTTP client with the timeout and conventions shared by all providers.
/// Redirects are not followed: API endpoints do not redirect, and requests
/// carry credentials.
pub(crate) fn client() -> Result<reqwest::Client, NotifyError> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Memex/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| NotifyError::Transport(e.to_string()))
}

/// Sends `request` and maps any non-2xx answer to [`NotifyError::Provider`].
pub(crate) async fn execute(request: reqwest::RequestBuilder) -> Result<(), NotifyError> {
    // URLs can embed credentials (Telegram bot token, webhook URLs): they
    // must never end up in an error message.
    let response = request.send().await.map_err(|e| NotifyError::Transport(e.without_url().to_string()))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    Err(NotifyError::Provider { status: status.as_u16(), body: truncate(&body) })
}

/// Shortens a provider answer to something that fits in a log line.
pub(crate) fn truncate(body: &str) -> String {
    let body = body.trim();
    match body.char_indices().nth(MAX_BODY_CHARS) {
        Some((end, _)) => format!("{}…", &body[..end]),
        None => body.to_string(),
    }
}

/// Validates an `http(s)` URL and removes its trailing slash, so paths can be
/// appended with `format!("{base}/path")`.
pub(crate) fn base_url(raw: &str) -> Result<String, String> {
    let url = checked_url(raw)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not contain a query string or a fragment".into());
    }
    Ok(raw.trim().trim_end_matches('/').to_string())
}

/// Validates a complete `http(s)` URL.
pub(crate) fn checked_url(raw: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(raw.trim()).map_err(|e| format!("not a valid URL ({e})"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("must start with http:// or https://".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("has no host".into());
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls() {
        assert_eq!(base_url(" https://api.example.org/ ").unwrap(), "https://api.example.org");
        assert_eq!(base_url("http://127.0.0.1:8080/v1").unwrap(), "http://127.0.0.1:8080/v1");
        assert!(base_url("ftp://example.org").is_err());
        assert!(base_url("example.org").is_err());
        assert!(base_url("https://example.org/?a=1").is_err());
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate("  short  "), "short");
        let long = "é".repeat(600);
        let cut = truncate(&long);
        assert_eq!(cut.chars().count(), MAX_BODY_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
