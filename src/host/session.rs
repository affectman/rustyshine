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
}

fn snapshot<T: Serialize, S: serde::Serializer>(
    value: &Arc<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().serialize(serializer)
}

/// A screen name with its current mode, such as `DISPLAY1 · 2560×1440 · 120 Гц`.
/// The refresh rate is left out when the system does not report one.
pub(crate) fn mode_label(name: &str) -> Result<String> {
    Ok(label(name, Os::current_mode(name)?))
}

fn label(name: &str, (width, height, hz): (u32, u32, u32)) -> String {
    if hz == 0 {
        format!("{name} · {width}×{height}")
    } else {
        format!("{name} · {width}×{height} · {hz} Гц")
    }
}

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn an_unknown_refresh_rate_is_left_out_of_the_label() {
        assert_eq!(
            label("DISPLAY1", (2560, 1440, 120)),
            "DISPLAY1 · 2560×1440 · 120 Гц"
        );
        assert_eq!(label("portal", (1920, 1080, 0)), "portal · 1920×1080");
    }
}
