//! The setup assistant: `memex install`, `uninstall`, `reset` and the
//! interactive menu.
//!
//! Installing is split in two: [`plan::build`] is a pure function turning
//! the answers and what was detected on the machine into a [`plan::Plan`]
//! (configuration, files, commands), and [`apply::apply`] executes that plan
//! through the [`crate::system::System`] trait.

pub mod apply;
pub mod detect;
pub mod manifest;
pub mod plan;
pub mod proxy;
pub mod reset;
pub mod systemd;
pub mod uninstall;
pub mod wizard;

#[cfg(test)]
mod tests;
