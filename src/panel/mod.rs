//! The owner's panel: a page the host serves on loopback, optionally also over HTTPS
//! for the owner's other devices, and the API behind it.
//!
//! `http` is the transport: who may ask. `api` is what can be asked. `admin` holds the
//! HTTPS listener and its password, `approved` the owner's approvals of game
//! commands, `owner` the profile folder and the link that opens the panel.
mod admin;
pub(crate) mod api;
pub(crate) mod approved;
#[cfg(test)]
pub(crate) mod catalog;
pub(crate) mod http;
mod listener;
pub(crate) mod owner;

pub use http::PanelHttp;
pub(crate) use listener::PanelListener;

use crate::settings::{Profiles, Settings};
use rustyshine_protocol::server::ProtocolServer;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

type RestoreReply = crossbeam_channel::Sender<std::result::Result<(), String>>;

/// The owner asked to put the displays back now. The host loop answers.
pub(crate) struct RestoreRequest {
    deadline: Instant,
    reply: RestoreReply,
}

impl RestoreRequest {
    pub(crate) fn claim(self, now: Instant) -> Option<RestoreReply> {
        if now < self.deadline {
            Some(self.reply)
        } else {
            let _ = self.reply.send(Err("The recovery request expired".into()));
            None
        }
    }
}

/// What the API reads and changes. The host loop shares the same state.
pub struct Panel {
    pub network: Mutex<crate::host::network::NetworkState>,
    pub engine: Arc<ProtocolServer>,
    pub settings: Arc<Mutex<Settings>>,
    pub path: PathBuf,
    pub profiles: Arc<Mutex<Profiles>>,
    pub profiles_path: PathBuf,
    /// One change of the settings or the profiles at a time. A change works on a copy,
    /// saves it and swaps it in, so `settings` and `profiles` are locked only to copy
    /// and to swap: a stream thread that reads them, such as the audio of a session
    /// following its source, never waits for the disk.
    pub saving: Mutex<()>,
    /// The screen being streamed, as the capture side names it.
    pub detail: Arc<Mutex<String>>,
    /// The capture side publishes finished screen labels. Otherwise `detail` is a
    /// display name and the panel adds its current mode.
    pub screen_is_labelled: bool,
    pub session: Arc<Mutex<crate::host::SessionSummary>>,
    pub(crate) restore: crossbeam_channel::Sender<RestoreRequest>,
    pub(crate) status: Arc<Mutex<crate::host::HostStatus>>,
    pub test: crate::host::benchmark::TestStore,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_restore_requests_cannot_be_claimed() {
        let (reply, result) = crossbeam_channel::bounded(1);
        let deadline = Instant::now();
        let request = RestoreRequest { deadline, reply };
        assert!(request.claim(deadline).is_none());
        assert!(result.try_recv().unwrap().is_err());
    }

    #[test]
    fn a_pending_restore_request_can_be_claimed_once() {
        let (reply, result) = crossbeam_channel::bounded(1);
        let now = Instant::now();
        let request = RestoreRequest {
            deadline: now + std::time::Duration::from_secs(1),
            reply,
        };
        request.claim(now).unwrap().send(Ok(())).unwrap();
        assert!(result.try_recv().unwrap().is_ok());
    }
}
