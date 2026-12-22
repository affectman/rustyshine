//! The host: the GameStream engine, the session state machine and the owner's panel.
//!
//! `startup` brings everything up and runs the loop. `controller` decides what each
//! engine event means. `backend` turns a negotiated stream into capture, in the
//! host's own session or through a service. Nothing here names an operating system:
//! that is `crate::platform`.
pub(crate) mod backend;
pub mod benchmark;
mod cli;
pub(crate) mod client_reports;
// Only Windows runs a game catalog.
#[cfg(windows)]
pub(crate) mod commands;
mod controller;
mod engine;
pub(crate) mod games;
mod lenient;
#[cfg(windows)]
pub(crate) mod library;
pub mod network;
mod session;
pub mod settings;
mod shared;
mod startup;
mod status;
pub(crate) mod stream_timeline;
#[cfg(test)]
pub(crate) mod testing;
pub mod tuning;
pub(crate) mod updates;
mod upnp;

pub use session::SessionSummary;
pub(crate) use session::mode_label;
pub(crate) use status::HostStatus;

pub fn run(args: &[String]) -> anyhow::Result<()> {
    startup::Host::start(cli::Arguments::parse(args)?)?.serve()
}
