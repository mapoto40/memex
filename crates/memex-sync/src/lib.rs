//! The Memex sync protocol.
//!
//! Clients keep a local copy of the folders they are allowed to see and
//! exchange changes with the server; there is no git on the client side.
//!
//! - [`protocol`]: the JSON wire types;
//! - [`server`]: the server side, a thin layer over `memex-service` (so sync
//!   obeys exactly the same rights as the web UI and MCP);
//! - [`client`]: a headless replica engine for one brain, used to test the
//!   protocol end to end and as the base of the desktop app;
//! - [`ignore`]: the files a replica never syncs;
//! - `manager` (cargo feature `manager`): the always-on engine of the
//!   desktop app, one replica per visible brain, driven by real-time
//!   events, file system changes and a safety poll.
//!
//! See `docs/sync-protocol.md` for the protocol description.

pub mod client;
pub mod http;
pub mod ignore;
#[cfg(feature = "manager")]
pub mod manager;
pub mod protocol;
pub mod server;

#[cfg(test)]
mod tests;
