//! Host side of the Rustylight extensions that need the user's desktop session:
//! clipboard, display selection and the client's microphone.
//!
//! Without the services the host process runs on the user's desktop and handles them
//! in place (`serve_local`). With the services the network service has no desktop; the
//! console worker owns them and the console IPC carries the messages (`Pending`).
pub(super) mod binary_clipboard;
mod clipboard;

use super::{check_session, service, sound::microphone::Microphone};
use clipboard::Clipboard;
use rustyshine_protocol::{
    extensions::{CLIPBOARD, MICROPHONE},
    seam::{ClientMessage, CursorUpdate, DisplayInfo, Extensions, HostMessage, HostUpdates},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// Extension state on the desktop that is being streamed.
#[derive(Default)]
pub(super) struct Desktop {
    clipboard: Option<(Clipboard, Arc<Mutex<Option<String>>>)>,
    microphone: Option<Microphone>,
}

/// Which desktop extensions may run for a stream.
#[derive(Debug, PartialEq, Eq)]
struct Allowed {
    clipboard: bool,
    microphone: bool,
}

impl Allowed {
    fn new(mask: u32, microphone_output: &str, secure_desktop: bool) -> Self {
        // The secure desktop runs as SYSTEM in the locked worker. Its clipboard must never
        // reach a client, and client audio must not be decoded there: libopus would parse
        // network data with SYSTEM rights, and nobody is logged in to use the microphone.
        Self {
            clipboard: mask & CLIPBOARD != 0 && !secure_desktop,
            microphone: mask & MICROPHONE != 0 && !microphone_output.is_empty() && !secure_desktop,
        }
    }
}

impl Desktop {
    pub(super) fn start(mask: u32, microphone_output: &str, secure_desktop: bool) -> Self {
        let mut desktop = Self::default();
        let allowed = Allowed::new(mask, microphone_output, secure_desktop);
        if allowed.clipboard {
            let copied = Arc::new(Mutex::new(None));
            let updates = Arc::clone(&copied);
            match Clipboard::start(move |text| {
                *updates.lock().unwrap() = Some(text);
            }) {
                Ok(clipboard) => desktop.clipboard = Some((clipboard, copied)),
                Err(error) => tracing::warn!("The clipboard is unavailable: {error:#}"),
            }
        }
        if allowed.microphone {
            match Microphone::open(microphone_output) {
                Ok(microphone) => desktop.microphone = Some(microphone),
                Err(error) => tracing::warn!("The client microphone is unavailable: {error:#}"),
            }
        }
        desktop
    }

    pub(super) fn apply(&mut self, pending: Pending) {
        if let (Some(text), Some((clipboard, _))) = (pending.clipboard, &self.clipboard) {
            clipboard.set(text);
        }
        if let Some(microphone) = &mut self.microphone {
            for (sequence, opus) in pending.microphone {
                microphone.push(sequence, &opus);
            }
        }
    }

    /// Text copied on the host since the last call.
    pub(super) fn copied(&self) -> Option<String> {
        self.clipboard
            .as_ref()
            .and_then(|(_, copied)| copied.lock().unwrap().take())
    }
}

/// Client messages collected for one console IPC tick.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Pending {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub microphone: Vec<(u16, Vec<u8>)>,
    /// The client draws the pointer itself (true) or watches it in the picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_mode: Option<bool>,
}

impl Pending {
    pub(super) fn drain(extensions: &Extensions) -> Self {
        let mut pending = Self::default();
        for message in extensions.from_client.try_iter() {
            match message {
                ClientMessage::Clipboard(text) => pending.clipboard = Some(text),
                ClientMessage::SelectDisplay(id) => pending.display = Some(id),
                ClientMessage::Microphone { sequence, opus } => {
                    pending.microphone.push((sequence, opus))
                }
                ClientMessage::CursorMode(client_draws) => pending.cursor_mode = Some(client_draws),
            }
        }
        pending
    }

    /// Who draws the pointer goes with every tick: a capture process that takes over
    /// the console (the sign-in screen, the owner's desktop after a lock) starts with the
    /// host drawing it, and the client says it only once. `last` is what it said last.
    pub(super) fn repeat_cursor_mode(mut self, last: &mut Option<bool>) -> Self {
        if self.cursor_mode.is_some() {
            *last = self.cursor_mode;
        }
        self.cursor_mode = *last;
        self
    }
}

/// Forward host-desktop changes reported by the capture process.
pub(super) fn forward(
    to_client: &HostUpdates,
    clipboard: Option<String>,
    displays: Option<Vec<DisplayInfo>>,
    cursor: Option<CursorUpdate>,
) {
    if let Some(text) = clipboard {
        let _ = to_client.try_send(HostMessage::Clipboard(text));
    }
    if let Some(list) = displays {
        let _ = to_client.try_send(HostMessage::Displays(list));
    }
    if let Some(update) = cursor {
        let _ = to_client.try_send(HostMessage::Cursor(update));
    }
}

/// What the client asks of the capture loop in this process.
pub(super) struct CaptureRequests {
    pub select_display: crossbeam_channel::Sender<u32>,
    pub cursor_mode: crossbeam_channel::Sender<bool>,
}

/// Without the services: handle the extensions in this process until `stop`.
/// Display and pointer requests go to `capture`, which the capture loop reads.
pub(super) fn serve_local(
    extensions: Extensions,
    microphone_output: String,
    capture: CaptureRequests,
    stop: Arc<AtomicBool>,
) -> Option<thread::JoinHandle<()>> {
    if extensions.mask == 0 {
        return None;
    }
    thread::Builder::new()
        .name("rustylight-extensions".into())
        .spawn(move || {
            let mut desktop = Desktop::start(extensions.mask, &microphone_output, false);
            while !stop.load(Ordering::Acquire) {
                let mut pending = Pending::default();
                match extensions
                    .from_client
                    .recv_timeout(Duration::from_millis(20))
                {
                    Ok(ClientMessage::Clipboard(text)) => pending.clipboard = Some(text),
                    Ok(ClientMessage::SelectDisplay(id)) => {
                        let _ = capture.select_display.try_send(id);
                    }
                    Ok(ClientMessage::Microphone { sequence, opus }) => {
                        pending.microphone.push((sequence, opus))
                    }
                    Ok(ClientMessage::CursorMode(client_draws)) => {
                        let _ = capture.cursor_mode.try_send(client_draws);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
                desktop.apply(pending);
                forward(&extensions.to_client, desktop.copied(), None, None);
            }
        })
        .inspect_err(|e| tracing::warn!("Rustylight extensions: {e}"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_is_not_opened_on_secure_desktop() {
        let mask = CLIPBOARD | MICROPHONE;
        assert_eq!(
            Allowed::new(mask, "CABLE Input", true),
            Allowed {
                clipboard: false,
                microphone: false,
            }
        );
        assert_eq!(
            Allowed::new(mask, "CABLE Input", false),
            Allowed {
                clipboard: true,
                microphone: true,
            }
        );
    }

    #[test]
    fn microphone_needs_an_output_device() {
        assert!(!Allowed::new(MICROPHONE, "", false).microphone);
        assert!(!Allowed::new(0, "CABLE Input", false).microphone);
    }

    #[test]
    fn every_tick_repeats_who_draws_the_pointer() {
        let mut last = None;
        assert_eq!(
            Pending::default().repeat_cursor_mode(&mut last).cursor_mode,
            None
        );
        let said = Pending {
            cursor_mode: Some(true),
            ..Default::default()
        };
        assert_eq!(said.repeat_cursor_mode(&mut last).cursor_mode, Some(true));
        // A new capture process hears it again although the client said it once.
        assert_eq!(
            Pending::default().repeat_cursor_mode(&mut last).cursor_mode,
            Some(true)
        );
        let changed = Pending {
            cursor_mode: Some(false),
            ..Default::default()
        };
        assert_eq!(
            changed.repeat_cursor_mode(&mut last).cursor_mode,
            Some(false)
        );
        assert_eq!(last, Some(false));
    }
}
