//! [`Transport`] over the REST API (`/api/v1/sync/…`), for real clients.

use crate::client::Transport;
use crate::protocol::*;
use memex_core::{Error, ErrorKind, Result};
use serde::de::DeserializeOwned;
use std::time::Duration;

/// Blocking HTTP transport. `token` is the app token returned by
/// `POST /api/v1/auth/login` when `device_name` is given.
pub struct HttpTransport {
    http: reqwest::blocking::Client,
    base: String,
    token: String,
}

impl HttpTransport {
    /// `server` is the instance URL, `brain` its id or slug.
    pub fn new(server: &str, brain: &str, token: &str) -> Result<HttpTransport> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(Error::internal)?;
        Ok(HttpTransport {
            http,
            base: format!("{}/api/v1/sync/{brain}", server.trim_end_matches('/')),
            token: token.to_string(),
        })
    }

    fn check(&self, res: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status().as_u16();
        let body: serde_json::Value = res.json().unwrap_or_default();
        let kind = match status {
            401 => ErrorKind::Unauthorized,
            403 => ErrorKind::Forbidden,
            404 => ErrorKind::NotFound,
            409 => ErrorKind::Conflict,
            413 => ErrorKind::TooLarge,
            429 => ErrorKind::RateLimited,
            400..=499 => ErrorKind::Invalid,
            _ => ErrorKind::Internal,
        };
        Err(Error::new(
            kind,
            body["error"]["code"].as_str().unwrap_or("error-network"),
            body["error"]["message"].as_str().unwrap_or("request failed").to_string(),
        ))
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<reqwest::blocking::Response> {
        let res = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, "error-network", e.to_string()))?;
        self.check(res)
    }

    fn json<T: DeserializeOwned>(res: reqwest::blocking::Response) -> Result<T> {
        res.json().map_err(|e| Error::new(ErrorKind::Internal, "error-network", e.to_string()))
    }
}

impl Transport for HttpTransport {
    fn snapshot(&self) -> Result<Snapshot> {
        Self::json(self.get("/snapshot", &[])?)
    }

    fn changes(&self, since: i64) -> Result<ChangesPage> {
        Self::json(self.get("/changes", &[("since", since.to_string())])?)
    }

    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        let res = self.get("/blob", &[("path", path.to_string()), ("hash", hash.to_string())])?;
        Ok(res.bytes().map_err(|e| Error::new(ErrorKind::Internal, "error-network", e.to_string()))?.to_vec())
    }

    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        let res = self
            .http
            .post(format!("{}/push", self.base))
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .json(req)
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, "error-network", e.to_string()))?;
        Self::json(self.check(res)?)
    }
}
