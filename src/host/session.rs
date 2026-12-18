//! What the panel shows about the stream that runs or ran last.
use crate::platform::{self, Os, Platform};
use anyhow::Result;
use rustyshine_protocol::seam::{AudioMetrics, Metrics, SharedTimeline, VideoFormat};
use serde::Serialize;
use std::sync::Arc;

#[derive(Default, Serialize)]
pub struct SessionSummary {
    pub active: bool,
    #[serde(skip)]
    pub inherited_clipboard_generation: Option<u64>,
    pub client: String,
    pub application: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoFormat,
    pub bitrate: usize,
    pub requested_bitrate: usize,
    pub bitrate_limit_mbps: u16,
    pub fec_percent: u8,
    /// What the stream asked of the encoder.
    #[serde(flatten)]
    pub requested: platform::EncoderRequest,
    pub extensions: u32,
    pub profile_overrides: Vec<&'static str>,
    pub screen: String,
    // Read directly by the panel; the final window stays attached after disconnect.
    #[serde(serialize_with = "snapshot")]
    pub metrics: Metrics,
    #[serde(serialize_with = "snapshot")]
    pub audio_metrics: Arc<AudioMetrics>,
    /// Every second of the stream, for the panel's chart (`/timeline`) and the file kept
    /// when it ends.
    #[serde(skip)]
    pub timeline: SharedTimeline,
    /// What capture reports: the encoder in use and the frame counters.
    #[serde(flatten, serialize_with = "snapshot")]
    pub telemetry: Arc<platform::StreamTelemetry>,
    /// How long the stream took to start. None until its first frame has left.
    pub startup: Option<Startup>,
}

/// The start of a stream as the host saw it, in milliseconds: from the request to
/// launch to the first frame that left for the client, and the three parts of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Startup {
    /// The whole of it. Without a launch request before this stream (a client that
    /// came back to its session) it counts from the negotiation.
    pub total_ms: u64,
    /// From the launch request to the negotiated stream: the client's RTSP handshake.
    /// None for a stream without a launch request of its own.
    pub negotiation_ms: Option<u64>,
    /// Preparing the screen and starting capture and the encoder.
    pub capture_ms: u64,
    /// From there to the first frame sent.
    pub first_frame_ms: u64,
}

/// The moments of a stream's start, until its first frame has left.
pub(crate) struct Starting {
    pub launched: Option<std::time::Instant>,
    pub negotiated: std::time::Instant,
    pub captured: std::time::Instant,
}

impl Starting {
    pub(crate) fn finished(&self, first_frame: std::time::Instant) -> Startup {
        let ms = |from: std::time::Instant, to: std::time::Instant| {
            to.saturating_duration_since(from).as_millis() as u64
        };
        Startup {
            total_ms: ms(self.launched.unwrap_or(self.negotiated), first_frame),
            negotiation_ms: self.launched.map(|launched| ms(launched, self.negotiated)),
            capture_ms: ms(self.negotiated, self.captured),
            first_frame_ms: ms(self.captured, first_frame),
        }
    }
}

fn snapshot<T: Serialize, S: serde::Serializer>(
    value: &Arc<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().serialize(serializer)
}

/// A screen name with its current mode, such as `DISPLAY1 · 2560×1440 · 120 Hz`. The panel
/// shows it in its own language (`host.session.display_mode_hz`).
/// The refresh rate is left out when the system does not report one.
pub(crate) fn mode_label(name: &str) -> Result<String> {
    Ok(label(name, Os::current_mode(name)?))
}

fn label(name: &str, (width, height, hz): (u32, u32, u32)) -> String {
    if hz == 0 {
        format!("{name} · {width}×{height}")
    } else {
        format!("{name} · {width}×{height} · {hz} Hz")
    }
}

#[cfg(test)]
mod tests {
    use super::{Starting, Startup, label};
    use std::time::{Duration, Instant};

    #[test]
    fn the_start_of_a_stream_is_the_sum_of_its_parts() {
        let launched = Instant::now();
        let at = |ms| launched + Duration::from_millis(ms);
        let mut starting = Starting {
            launched: Some(launched),
            negotiated: at(180),
            captured: at(1400),
        };
        assert_eq!(
            starting.finished(at(1650)),
            Startup {
                total_ms: 1650,
                negotiation_ms: Some(180),
                capture_ms: 1220,
                first_frame_ms: 250
            }
        );
        // A client that came back to its session asked for no launch.
        starting.launched = None;
        let resumed = starting.finished(at(1650));
        assert_eq!((resumed.total_ms, resumed.negotiation_ms), (1470, None));
    }

    #[test]
    fn an_unknown_refresh_rate_is_left_out_of_the_label() {
        assert_eq!(
            label("DISPLAY1", (2560, 1440, 120)),
            "DISPLAY1 · 2560×1440 · 120 Hz"
        );
        assert_eq!(label("portal", (1920, 1080, 0)), "portal · 1920×1080");
    }
}
