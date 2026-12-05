//! Talking to the remote server outside of sync: checking that an address
//! is a Memex server, signing in, and relaying requests.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use memex_core::User;
use serde_json::{json, Value};
use std::error::Error as _;

/// Code of every answer that only says the server could not be reached.
pub(crate) const NETWORK: &str = "error-network";

/// An error answer of the local API, in the same JSON shape as the server's:
/// `{"error": {"kind", "code", "message"}}`.
#[derive(Debug, Clone)]
pub(crate) struct Failure {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Failure {
        Failure { status, code: code.to_string(), message: message.into() }
    }

    pub fn invalid(message: impl Into<String>) -> Failure {
        Failure::new(StatusCode::BAD_REQUEST, "error-invalid", message)
    }

    /// The remote server cannot be reached right now.
    pub fn offline() -> Failure {
        Failure::new(StatusCode::SERVICE_UNAVAILABLE, NETWORK, "the server cannot be reached")
    }

    pub fn internal(e: impl std::fmt::Display) -> Failure {
        tracing::error!("internal error: {e}");
        Failure::new(StatusCode::INTERNAL_SERVER_ERROR, "error-internal", "internal error")
    }

    fn kind(&self) -> &'static str {
        match self.status {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::FORBIDDEN => "forbidden",
            StatusCode::UNAUTHORIZED => "unauthorized",
            StatusCode::CONFLICT => "conflict",
            StatusCode::PAYLOAD_TOO_LARGE => "too_large",
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE => "unavailable",
            s if s.is_client_error() => "invalid",
            _ => "internal",
        }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let body = json!({ "error": { "kind": self.kind(), "code": self.code, "message": self.message } });
        (self.status, Json(body)).into_response()
    }
}

impl From<memex_core::Error> for Failure {
    fn from(e: memex_core::Error) -> Failure {
        if e.kind == memex_core::ErrorKind::Internal {
            return Failure::internal(e.message);
        }
        Failure { status: memex_api::error::status_of(e.kind), code: e.code, message: e.message }
    }
}

fn is_local_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local")
        }
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        url::Host::Ipv6(ip) => {
            let first = ip.segments()[0];
            ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Turns what the user typed into the base URLs to try, in order.
///
/// Without a scheme, `https://` is assumed; for a machine on the local
/// network plain `http://` is tried next, since that is how a server on a
/// LAN is usually reached. Plain HTTP to anything else would send the
/// password in clear over the Internet: it is refused unless
/// `allow_insecure` is set.
pub(crate) fn candidate_urls(input: &str, allow_insecure: bool) -> Result<Vec<String>, Failure> {
    let bad = |why: &str| {
        Failure::new(
            StatusCode::BAD_REQUEST,
            "error-server-url-invalid",
            format!("invalid server address: {why}"),
        )
    };
    let typed = input.trim();
    if typed.is_empty() {
        return Err(bad("empty"));
    }
    let explicit = typed.contains("://");
    let parsed = url::Url::parse(&if explicit { typed.to_string() } else { format!("https://{typed}") })
        .map_err(|e| bad(&e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(bad("only http and https are supported"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(bad("credentials do not belong in the address"));
    }
    let Some(host) = parsed.host() else { return Err(bad("no host")) };
    let local = is_local_host(&host);
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let path = parsed.path().trim_end_matches('/');
    let with = |scheme: &str| format!("{scheme}://{authority}{path}");
    let mut out = Vec::new();
    if parsed.scheme() == "https" {
        out.push(with("https"));
        if !explicit && (local || allow_insecure) {
            out.push(with("http"));
        }
    } else if local || allow_insecure {
        out.push(with("http"));
    } else {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "error-server-insecure",
            "plain http is only accepted for a server on this machine or on the local network; use https",
        ));
    }
    Ok(out)
}

/// The token of an invitation, given either bare or as the invitation link.
pub(crate) fn invitation_token(input: &str) -> String {
    let input = input.trim();
    let without_suffix = input.split(['?', '#']).next().unwrap_or(input);
    without_suffix.trim_end_matches('/').rsplit('/').next().unwrap_or(without_suffix).to_string()
}

/// Why a request did not get an answer, as a connection error for the user.
fn unreachable(e: &reqwest::Error) -> Failure {
    let mut text = e.to_string().to_ascii_lowercase();
    let mut source = e.source();
    while let Some(inner) = source {
        text.push_str(&inner.to_string().to_ascii_lowercase());
        source = inner.source();
    }
    // The TLS library's own wording for a peer that is not speaking TLS,
    // or whose certificate cannot be trusted.
    const TLS_HINTS: &[&str] =
        &["certificate", "tls", "ssl", "handshake", "corrupt message", "peer is incompatible", "fatal alert"];
    if TLS_HINTS.iter().any(|word| text.contains(word)) {
        return Failure::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "error-server-tls",
            "the secure connection to the server failed (invalid certificate, or not an https server)",
        );
    }
    Failure::new(StatusCode::SERVICE_UNAVAILABLE, "error-server-unreachable", "the server cannot be reached")
}

/// A server being set up from the connection screen.
pub(crate) struct Onboarding<'a> {
    pub http: &'a reqwest::Client,
    pub base: String,
    /// How long the address has to say whether it is a Memex server.
    pub patience: std::time::Duration,
}

impl Onboarding<'_> {
    /// Checks that `base` answers like a Memex server.
    pub async fn check(&self) -> Result<(), Failure> {
        let not_memex = || {
            Failure::new(
                StatusCode::BAD_REQUEST,
                "error-server-not-memex",
                "this address does not answer like a Memex server",
            )
        };
        let res = self
            .http
            .get(format!("{}/api/v1/status", self.base))
            // A server that accepts the connection and then says nothing
            // must not keep the connection screen waiting.
            .timeout(self.patience)
            .send()
            .await
            .map_err(|e| unreachable(&e))?;
        if !res.status().is_success() {
            return Err(not_memex());
        }
        let body: Value = res.json().await.map_err(|_| not_memex())?;
        if body["version"].is_string() && body["setup_required"].is_boolean() {
            Ok(())
        } else {
            Err(not_memex())
        }
    }

    /// Posts JSON and returns the JSON answer; a refusal comes back with the
    /// server's own status, code and message.
    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        let res = self
            .http
            .post(format!("{}/api/v1{path}", self.base))
            .json(body)
            .send()
            .await
            .map_err(|e| unreachable(&e))?;
        let status = res.status();
        let answer: Value = res.json().await.unwrap_or_default();
        if status.is_success() {
            return Ok(answer);
        }
        Err(Failure {
            status: StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            code: answer["error"]["code"].as_str().unwrap_or("error-server").to_string(),
            message: answer["error"]["message"]
                .as_str()
                .unwrap_or("the server refused the request")
                .to_string(),
        })
    }

    /// Sends a request as the account `token` belongs to and returns the
    /// JSON answer (`null` when there is none).
    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failure> {
        let mut req = self.http.request(method, format!("{}/api/v1{path}", self.base)).bearer_auth(token);
        if let Some(body) = body {
            req = req.json(body);
        }
        let res = req.timeout(self.patience * 3).send().await.map_err(|e| unreachable(&e))?;
        let status = res.status();
        let answer: Value = res.json().await.unwrap_or_default();
        if status.is_success() {
            return Ok(answer);
        }
        Err(Failure {
            status: StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            code: answer["error"]["code"].as_str().unwrap_or("error-server").to_string(),
            message: answer["error"]["message"]
                .as_str()
                .unwrap_or("the server refused the request")
                .to_string(),
        })
    }

    /// Closes the session `token` stands for. A courtesy: nothing depends
    /// on the answer.
    pub async fn logout(&self, token: &str) {
        let _ = self.call(reqwest::Method::POST, "/auth/logout", token, None).await;
    }

    /// Signs in as a first-party app and returns the account and its token.
    pub async fn login(
        &self,
        email: &str,
        password: &str,
        device_name: &str,
    ) -> Result<(User, String), Failure> {
        let body = json!({ "email": email, "password": password, "device_name": device_name });
        let answer = self.post("/auth/login", &body).await?;
        let user: User = serde_json::from_value(answer["user"].clone()).map_err(Failure::internal)?;
        let token = answer["token"].as_str().ok_or_else(|| Failure::internal("the server sent no token"))?;
        Ok((user, token.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(input: &str, allow_insecure: bool) -> Result<Vec<String>, String> {
        candidate_urls(input, allow_insecure).map_err(|f| f.code)
    }

    #[test]
    fn addresses_are_normalized() {
        assert_eq!(urls("memex.example.org", false).unwrap(), vec!["https://memex.example.org"]);
        assert_eq!(urls(" https://memex.example.org/ ", false).unwrap(), vec!["https://memex.example.org"]);
        assert_eq!(urls("https://example.org/memex/", false).unwrap(), vec!["https://example.org/memex"]);
        // A machine nearby is tried over https first, then plain http.
        assert_eq!(
            urls("localhost:8080", false).unwrap(),
            vec!["https://localhost:8080", "http://localhost:8080"]
        );
        assert_eq!(urls("192.168.1.20:8080", false).unwrap().len(), 2);
        assert_eq!(urls("http://10.0.0.5", false).unwrap(), vec!["http://10.0.0.5"]);
        assert_eq!(urls("http://[::1]:9000", false).unwrap(), vec!["http://[::1]:9000"]);
        assert_eq!(urls("http://nas.local", false).unwrap(), vec!["http://nas.local"]);
    }

    #[test]
    fn plain_http_to_a_public_host_needs_an_explicit_opt_in() {
        assert_eq!(urls("http://memex.example.org", false).unwrap_err(), "error-server-insecure");
        assert_eq!(urls("http://8.8.8.8", false).unwrap_err(), "error-server-insecure");
        assert_eq!(urls("http://memex.example.org", true).unwrap(), vec!["http://memex.example.org"]);
        // Never downgraded silently when https was asked for.
        assert_eq!(urls("https://localhost:1", false).unwrap(), vec!["https://localhost:1"]);
    }

    #[test]
    fn unusable_addresses_are_refused() {
        for bad in
            ["", "   ", "ftp://example.org", "https://", "https://user:pw@example.org", "http://exa mple"]
        {
            assert_eq!(urls(bad, true).unwrap_err(), "error-server-url-invalid", "{bad:?}");
        }
    }

    #[test]
    fn invitation_links_and_bare_tokens() {
        assert_eq!(invitation_token("abc123"), "abc123");
        assert_eq!(invitation_token(" https://memex.example.org/invite/abc123 "), "abc123");
        assert_eq!(invitation_token("https://memex.example.org/invite/abc123/?x=1#top"), "abc123");
    }
}
