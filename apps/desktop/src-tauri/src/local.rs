//! The shell's own requests to the local instance.
//!
//! The local API answers only to the secret of the current launch, which
//! the window holds as a cookie the shell cannot read. The shell knows
//! the entry address instead, and obtains the same cookie the same way
//! the window did.

use crate::{lock, Shell};
use anyhow::{bail, Context, Result};
use tauri::{AppHandle, Manager, Url};

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        // The entry answers with a redirect; the cookie is on it.
        .redirect(reqwest::redirect::Policy::none())
        // A proxy configured for the system has no business with loopback.
        .no_proxy()
        .build()?)
}

/// The cookie of the local API (`name=value`), asked once per start of
/// the core.
async fn cookie(app: &AppHandle) -> Result<String> {
    let shell = app.state::<Shell>();
    if let Some(cookie) = lock(&shell.cookie).clone() {
        return Ok(cookie);
    }
    let entry =
        shell.core.read().await.as_ref().map(|core| core.entry_url()).context("the app is still starting")?;
    let answer = client()?.get(entry).send().await.context("the local instance does not answer")?;
    let cookie = answer
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|pair| pair.trim().to_string())
        .filter(|pair| pair.contains('='))
        .context("the local instance did not open a session")?;
    *lock(&shell.cookie) = Some(cookie.clone());
    Ok(cookie)
}

/// Fetches a resource of the local instance. The caller has checked the
/// address (see [`crate::links::download_url`]).
pub async fn get(app: &AppHandle, url: Url) -> Result<Vec<u8>> {
    let answer = client()?
        .get(url)
        .header(reqwest::header::COOKIE, cookie(app).await?)
        .send()
        .await
        .context("the local instance does not answer")?;
    if !answer.status().is_success() {
        bail!("the file cannot be read ({})", answer.status());
    }
    Ok(answer.bytes().await.context("the download was interrupted")?.to_vec())
}
