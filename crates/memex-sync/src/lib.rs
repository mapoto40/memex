//! The Memex sync protocol.
//!
//! Clients keep a local copy of the folders they are allowed to see and
//! exchange changes with the server; there is no git on the client side.
//!
//! - [`protocol`]: the JSON wire types;
//! - [`server`]: the server side, a thin layer over `memex-service` (so sync
//!   obeys exactly the same rights as the web UI and MCP);
//! - [`client`]: a headless replica engine. V0 uses it to test the protocol
//!   end to end; the desktop app (V1) builds on it.
//!
//! See `docs/sync-protocol.md` for the protocol description.

pub mod client;
pub mod http;
pub mod protocol;
pub mod server;

#[cfg(test)]
mod tests;
