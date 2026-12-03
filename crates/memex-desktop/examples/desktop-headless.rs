//! Runs the desktop core without a window.
//!
//! ```text
//! cargo run -p memex-desktop --example desktop-headless -- <app-data-dir> <brains-dir> [--allow-insecure]
//! ```
//!
//! Prints the entry URL on standard output and runs until interrupted. Open
//! that URL once to receive the secret cookie; the local API then answers
//! on the same origin.

use memex_desktop::{Desktop, DesktopConfig, SecretStoreKind};
use std::path::PathBuf;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut dirs = Vec::new();
    let mut allow_insecure = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--allow-insecure" => allow_insecure = true,
            _ => dirs.push(PathBuf::from(arg)),
        }
    }
    let [app_data_dir, default_brains_dir] = <[PathBuf; 2]>::try_from(dirs).map_err(|_| {
        anyhow::anyhow!("usage: desktop-headless <app-data-dir> <brains-dir> [--allow-insecure]")
    })?;
    let desktop = Desktop::start(DesktopConfig {
        app_data_dir,
        default_brains_dir,
        allow_insecure,
        // A headless run has no keychain prompt to answer.
        secret_store: SecretStoreKind::File,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
    })
    .await?;
    println!("{}", desktop.entry_url());
    tokio::signal::ctrl_c().await?;
    desktop.shutdown().await;
    Ok(())
}
