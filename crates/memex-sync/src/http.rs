//! [`Transport`] over the REST API (`/api/v1/sync/…`), for real clients.

use crate::client::{error_from_status, Transport, NETWORK_ERROR};
use crate::protocol::*;
use memex_core::{Error, ErrorKind, Result};
use serde::de::DeserializeOwned;
use serde_json::json;
use std::time::Duration;

/// Blocking HTTP transport. `token` is the app token returned by
/// `POST /api/v1/auth/login` when `device_name` is given.
pub struct HttpTransport {
    http: reqwest::blocking::Client,
    base: String,
    /// The content API of the same brain (`/api/v1/brains/{brain}`).
    brain_api: String,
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
            brain_api: format!("{}/api/v1/brains/{brain}", server.trim_end_matches('/')),
            token: token.to_string(),
        })
    }

    fn check(&self, res: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
        if res.status().is_success() {
            return Ok(res);
        }
        let status = res.status().as_u16();
        let body: serde_json::Value = res.json().unwrap_or_default();
        Err(error_from_status(status, &body))
    }

    fn get(&self, path: &str, query: &[(&str, String)]) -> Result<reqwest::blocking::Response> {
        let res = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        self.check(res)
    }

    fn json<T: DeserializeOwned>(res: reqwest::blocking::Response) -> Result<T> {
        res.json().map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))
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
        Ok(res.bytes().map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?.to_vec())
    }

    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        let res = self
            .http
            .post(format!("{}/push", self.base))
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .json(req)
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        Self::json(self.check(res)?)
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        let res = self
            .http
            .post(format!("{}/move", self.brain_api))
            .bearer_auth(&self.token)
            .header("x-memex-client", "sync")
            .json(&json!({ "from": from, "to": to }))
            .send()
            .map_err(|e| Error::new(ErrorKind::Internal, NETWORK_ERROR, e.to_string()))?;
        self.check(res).map(|_| ())
    }
}
