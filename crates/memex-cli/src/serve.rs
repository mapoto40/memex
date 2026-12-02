//! `memex serve`: runs the HTTP server.

use crate::config::Config;
use anyhow::Result;

pub async fn run(config: Config) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!("memex {} listening on {}", env!("CARGO_PKG_VERSION"), config.local_url());
    axum::serve(listener, memex_api::router()).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("cannot install SIGTERM handler");
    tokio::select! {
        _ = ctrl_c => {},
        _ = term.recv() => {},
    }
}
