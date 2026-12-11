//! The capture tick: what the host asks of the process that owns the GPU, and its answer.
//!
//! The portable host's GPU child and the console worker of the services speak the same
//! messages; only the transport differs, stdin and stdout or the console pipe. The host
//! asks for the next frame as soon as it has the answer to the last one, and the capture
//! process answers when that frame is due: the stream's clock lives with the capture,
//! whether its encoder paces itself or not (`tick_server`).
use super::service;
use crate::platform::windows::extensions::Pending;
use anyhow::{Context, Result};
use rustyshine_protocol::seam::{
    CursorUpdate, DesktopUpdateTrace, DisplayInfo, EncodedFrame, FrameClock, GamepadFeedback,
    HdrMetadata, NvencNv12, ReferenceFrame, ReferenceStamp,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{Read, Write},
    ops::Not,
    time::{Duration, Instant},
};

const HEADER_LIMIT: usize = 64 * 1024;
const FRAME_LIMIT: usize = 16 * 1024 * 1024;

/// One request of the host for the next frame.
#[derive(Serialize, Deserialize, Default)]
pub(in crate::platform::windows) struct CaptureTick {
    /// The next frame must be a keyframe.
    pub idr: bool,
    /// The client shows the stream and its input arrives: the console worker may turn the
    /// other displays off now.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub desktop_ready: bool,
    /// Reference frames to invalidate instead of a keyframe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<ReferenceStamp>,
    /// The sender is behind: capture nothing this tick.
    #[serde(default)]
    pub skip_video: bool,
    #[serde(default, skip_serializing_if = "Not::not")]
    pub input_active: bool,
    /// Adaptive bitrate requested by the client, in kbit/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
    /// What the client asked of the desktop since the last tick.
    #[serde(default)]
    pub pending: Pending,
}

/// The capture process's answer to a tick. The frame's bytes follow it.
#[derive(Serialize, Deserialize, Default)]
pub(in crate::platform::windows) struct CaptureReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_bitrate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<ReferenceFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_trace: Option<DesktopUpdateTrace>,
    #[serde(default)]
    pub timing: Option<FrameClock>,
    /// What changes rarely travels with a keyframe only: the encoder, its input, the
    /// HDR metadata, the screen and its desktop coordinates.
    #[serde(default)]
    pub encoder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvenc_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvenc_nv12: Option<NvencNv12>,
    /// Microseconds the desktop update waited between its composition and the capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present_lag_us: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<HdrMetadata>,
    pub screen: Option<String>,
    pub input_bounds: Option<[i32; 4]>,
    pub key: bool,
    pub updated: bool,
    #[serde(default, skip_serializing_if = "Not::not")]
    pub backpressure_idr: bool,
    /// The capture process is alive but cannot capture now, for example behind a UAC
    /// prompt or while it opens the capture again.
    #[serde(default, skip_serializing_if = "Not::not")]
    pub paused: bool,
    /// Gamepad effects from the console worker's desktop.
    pub feedback: Vec<GamepadFeedback>,
    /// Text copied on the host desktop, for the clipboard extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displays: Option<Vec<DisplayInfo>>,
    /// The pointer changed, for a client that draws it itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<CursorUpdate>,
}

impl CaptureReply {
    /// The answer of a capture process that is alive but cannot capture now.
    pub fn paused() -> Self {
        Self {
            paused: true,
            ..Self::default()
        }
    }

    /// The frame this answer carries, as the host queues it.
    pub fn frame(&self, data: Vec<u8>) -> EncodedFrame {
        let now = Instant::now();
        let (capture_ts, ready_ts) = self.timing.map(FrameClock::instants).unwrap_or((now, now));
        EncodedFrame {
            reference: self.reference,
            data,
            is_key_frame: self.key,
            desktop_updated: self.updated,
            capture_ts,
            ready_ts,
            queued_ts: now,
            queue_trace: None,
            desktop_trace: self.desktop_trace,
            present_lag: self
                .present_lag_us
                .map(|lag| Duration::from_micros(lag.into())),
        }
    }
}

/// Microseconds for the answer's `present_lag_us`.
pub(in crate::platform::windows) fn lag_micros(lag: Duration) -> u32 {
    lag.as_micros().min(u128::from(u32::MAX)) as u32
}

/// Ask for the next frame and read the answer.
pub(in crate::platform::windows) fn exchange(
    link: &mut (impl Read + Write),
    tick: &CaptureTick,
) -> Result<(CaptureReply, Vec<u8>)> {
    service::send(link, tick)?;
    link.flush()?;
    receive(link)
}

/// The answer to a tick: its header, then the frame's bytes. A capture process that
/// failed sends why instead of a header, and nothing after it.
pub(in crate::platform::windows) fn receive(
    link: &mut impl Read,
) -> Result<(CaptureReply, Vec<u8>)> {
    let reply = decode(&service::read_blob(link, HEADER_LIMIT)?)?;
    let data = service::read_blob(link, FRAME_LIMIT)?;
    Ok((reply, data))
}

/// Answer a tick in two writes instead of four: the lengths and the header together,
/// then the frame. Without a frame the empty length still goes.
pub(in crate::platform::windows) fn respond(
    link: &mut impl Write,
    reply: &CaptureReply,
    frame: &[u8],
) -> Result<()> {
    let header = serde_json::to_vec(reply)?;
    let mut head = Vec::with_capacity(header.len() + 8);
    head.extend_from_slice(&u32::try_from(header.len())?.to_le_bytes());
    head.extend_from_slice(&header);
    head.extend_from_slice(&u32::try_from(frame.len())?.to_le_bytes());
    link.write_all(&head)?;
    if !frame.is_empty() {
        link.write_all(frame)?;
    }
    link.flush()?;
    Ok(())
}

/// Say why the capture process stops, in place of the next answer. Diagnostics only:
/// never a request body, which can hold keyboard input. `launch_failed`: the game did
/// not start, and the stream ends instead of trying it again.
pub(in crate::platform::windows) fn fail(
    link: &mut impl Write,
    error: &anyhow::Error,
    launch_failed: bool,
) -> Result<()> {
    service::send(
        link,
        &serde_json::json!({ "error": format!("{error:#}"), "launch_failed": launch_failed }),
    )?;
    link.flush()?;
    Ok(())
}

/// What a capture process said in place of an answer: why it could not serve the
/// stream.
#[derive(Debug)]
pub(in crate::platform::windows) struct CaptureFailure {
    pub message: String,
    /// The game did not start. Another try would repeat the same launch.
    pub launch_failed: bool,
}

impl std::fmt::Display for CaptureFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CaptureFailure {}

/// A message from the capture process, or the error it reported instead
/// (`CaptureFailure`).
pub(in crate::platform::windows) fn decode<T: DeserializeOwned>(raw: &[u8]) -> Result<T> {
    #[derive(Deserialize)]
    struct Failure {
        error: String,
        /// A capture process from before launch failures ended the stream sends none,
        /// and its stream is tried again as before.
        #[serde(default)]
        launch_failed: bool,
    }

    match serde_json::from_slice(raw) {
        Ok(message) => Ok(message),
        Err(error) => match serde_json::from_slice::<Failure>(raw) {
            Ok(failure) => Err(anyhow::Error::new(CaptureFailure {
                message: failure.error,
                launch_failed: failure.launch_failed,
            })),
            Err(_) => Err(error).context("Invalid capture process response"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts the writes a frame takes, like WriteFile calls on the pipe.
    #[derive(Default)]
    struct Writes(Vec<Vec<u8>>);
    impl Write for Writes {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.push(buf.to_vec());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_answer_takes_two_writes_and_keeps_the_wire_format() -> Result<()> {
        let reply = CaptureReply {
            key: true,
            updated: true,
            ..Default::default()
        };
        let data = vec![7u8; 100_000];
        let mut old = Vec::new();
        service::send(&mut old, &reply)?;
        service::write_blob(&mut old, &data)?;
        let mut new = Writes::default();
        respond(&mut new, &reply, &data)?;
        assert_eq!(new.0.len(), 2);
        assert_eq!(new.0.concat(), old);
        // An empty frame needs one write and still carries its zero length.
        let mut empty = Writes::default();
        respond(&mut empty, &reply, &[])?;
        assert_eq!(empty.0.len(), 1);

        let (read, frame) = receive(&mut old.as_slice())?;
        assert!(read.key && read.updated);
        assert_eq!(frame, data);
        // A truncated frame is an error, not a short frame.
        assert!(receive(&mut &old[..old.len() - 1]).is_err());
        Ok(())
    }

    #[test]
    fn a_failed_capture_process_is_heard_without_a_frame_after_it() -> Result<()> {
        let mut wire = Vec::new();
        fail(&mut wire, &anyhow::anyhow!("Display unavailable"), false)?;
        let error = receive(&mut wire.as_slice()).err().unwrap();
        assert_eq!(error.to_string(), "Display unavailable");
        assert!(
            !error
                .downcast_ref::<CaptureFailure>()
                .unwrap()
                .launch_failed
        );
        let parse = decode::<CaptureReply>(b"not json").err().unwrap();
        assert!(parse.downcast_ref::<serde_json::Error>().is_some());
        Ok(())
    }

    #[test]
    fn a_game_that_did_not_start_is_heard_as_final() -> Result<()> {
        let mut wire = Vec::new();
        let error = anyhow::anyhow!("The game needs administrator rights");
        fail(&mut wire, &error, true)?;
        let heard = receive(&mut wire.as_slice()).err().unwrap();
        let failure = heard.downcast_ref::<CaptureFailure>().unwrap();
        assert_eq!(failure.message, "The game needs administrator rights");
        assert!(failure.launch_failed);
        // A capture process from before this field says nothing about the launch.
        let older = decode::<CaptureReply>(br#"{"error":"Display unavailable"}"#)
            .err()
            .unwrap();
        assert!(
            !older
                .downcast_ref::<CaptureFailure>()
                .unwrap()
                .launch_failed
        );
        Ok(())
    }

    #[test]
    fn a_tick_without_desktop_ready_cannot_engage_exclusive_display() -> Result<()> {
        let tick: CaptureTick = serde_json::from_str(r#"{"idr":true}"#)?;
        assert!(!tick.desktop_ready);
        assert!(serde_json::to_value(tick)?.get("desktop_ready").is_none());
        let ready = CaptureTick {
            desktop_ready: true,
            ..Default::default()
        };
        assert_eq!(serde_json::to_value(ready)?["desktop_ready"], true);
        Ok(())
    }

    #[test]
    fn a_paused_capture_answers_with_an_empty_header() -> Result<()> {
        assert_eq!(
            serde_json::to_value(CaptureReply::paused())?,
            serde_json::json!({
                "timing": null, "encoder": null, "screen": null, "input_bounds": null,
                "key": false, "updated": false, "paused": true, "feedback": [],
            })
        );
        Ok(())
    }

    #[test]
    fn the_answer_round_trips_the_desktop_clock_and_the_composition_lag() -> Result<()> {
        let mut raw = serde_json::json!({"key":true,"updated":true,"feedback":[]});
        let plain: CaptureReply = serde_json::from_value(raw.clone())?;
        assert!(plain.desktop_trace.is_none() && plain.present_lag_us.is_none());
        assert!(serde_json::to_value(plain)?.get("desktop_trace").is_none());
        let update = serde_json::json!({"worker":32,"frame":8,"present":9001,
            "acquired":9100,"accumulated":2});
        raw["desktop_trace"] = update.clone();
        raw["present_lag_us"] = 1_500.into();
        let reply: CaptureReply = serde_json::from_value(raw)?;
        let frame = reply.frame(vec![1]);
        assert!(frame.is_key_frame && frame.desktop_updated);
        assert_eq!(frame.present_lag, Some(Duration::from_micros(1_500)));
        assert_eq!(serde_json::to_value(reply)?["desktop_trace"], update);
        assert_eq!(lag_micros(Duration::from_secs(5_000)), u32::MAX);
        Ok(())
    }
}
