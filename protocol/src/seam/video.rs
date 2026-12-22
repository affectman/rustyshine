//! What a video stream is: its negotiated format, the frames the platform encodes and
//! the requests the client sends back to the encoder.
#[cfg(windows)]
use super::{DesktopUpdateTrace, VideoQueueTrace};
#[cfg(all(windows, feature = "nvenc-rfi"))]
use super::{ReferenceFrame, ReferenceStamp};
use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VideoFormat {
    #[default]
    #[serde(rename = "H.264")]
    H264,
    #[serde(rename = "HEVC")]
    Hevc,
    #[serde(rename = "HEVC Main10")]
    HevcMain10,
    #[serde(rename = "HEVC 4:4:4")]
    Hevc444,
    #[serde(rename = "AV1")]
    Av1,
}
/// HDR10 display properties in the units of the GameStream HDR control packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HdrMetadata {
    pub display_primaries: [[u16; 2]; 3],
    pub white_point: [u16; 2],
    pub max_display_luminance: u16,
    pub min_display_luminance: u16,
    pub max_full_frame_luminance: u16,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[derive(serde::Deserialize, serde::Serialize)]
pub enum ColorSpace {
    Rec601 = 0,
    #[default]
    Rec709 = 1,
    Rec2020 = 2,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PassMode {
    #[default]
    Auto,
    Single,
    Quarter,
    Full,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NvencInput {
    #[default]
    Nv12,
    Bgra,
}

impl NvencInput {
    pub fn is_default(&self) -> bool {
        *self == Self::Nv12
    }
}

/// How the host prepares NV12 for NVENC: the default input, and the fallback when
/// BGRA cannot open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NvencNv12 {
    /// D3D11 video processor, one frame in flight.
    #[default]
    VideoProcessor,
    /// D3D11 video processor with asynchronous NVENC submission.
    AsyncVideoProcessor,
    /// HLSL shader that writes NV12 directly, submitted asynchronously. HEVC SDR at
    /// preset P3 only; other streams use the video processor.
    Shader,
}

impl NvencNv12 {
    pub fn is_default(&self) -> bool {
        *self == Self::VideoProcessor
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NvencOptions {
    pub preset: Option<u8>,
    pub passes: PassMode,
    pub spatial_aq: Option<bool>,
    pub vbv_increase: u16,
}

/// How much work AMD's encoder spends on a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AmfQuality {
    Speed,
    Balanced,
    Quality,
}

/// AMD AMF encoder choices. An unset field keeps what the driver picks for its
/// ultra low latency usage.
///
/// Unknown fields are ignored on purpose: a host put back to an older version must
/// still read settings a newer one wrote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct AmfOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<AmfQuality>,
    /// Variance-based adaptive quantization: more bits where the eye notices them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vbaq: Option<bool>,
}

impl AmfOptions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Encoder features still being measured. The host settings turn them on; each also
/// turns on through its old environment variable, which lab tools keep using.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EncoderExperiments {
    /// Draw the cursor inside the NV12 shader pass instead of a separate copy.
    pub fused_cursor: bool,
    /// Relative GPU scheduling priority of the stream's Direct3D device, −7…7.
    /// None keeps the driver's default.
    pub gpu_priority: Option<i8>,
    /// Run the capture loop as an MMCSS "Capture" task in a process above normal priority.
    pub realtime_threads: bool,
    /// Move the capture clock to just after each desktop composition.
    pub present_phase: bool,
    /// Encode a desktop update when it arrives instead of at the next tick.
    pub encode_on_arrival: bool,
}
impl EncoderExperiments {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub enum IdlePolicy {
    Desktop { games: Vec<std::path::PathBuf> },
    Game,
}

#[derive(Debug, Default, Clone, serde::Deserialize, serde::Serialize)]
pub struct VideoStreamContext {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: usize,
    pub video_format: VideoFormat,
    pub full_range: bool,
    pub color_space: ColorSpace,
    /// The client's decoder takes as many reference frames as the codec allows. After a
    /// loss the encoder can then go on from a frame the client still has, without an IDR.
    #[serde(default)]
    pub many_references: bool,
    #[serde(default)]
    pub nvenc: NvencOptions,
    #[serde(default, skip_serializing_if = "NvencInput::is_default")]
    pub nvenc_input: NvencInput,
    #[serde(default, skip_serializing_if = "NvencNv12::is_default")]
    pub nvenc_nv12: NvencNv12,
    #[serde(default, skip_serializing_if = "AmfOptions::is_default")]
    pub amf: AmfOptions,
    #[serde(default)]
    pub windows_encoder: String,
    #[serde(default)]
    pub idle_policy: Option<Box<IdlePolicy>>,
    #[serde(default, skip_serializing_if = "EncoderExperiments::is_default")]
    pub experiments: EncoderExperiments,
}
pub struct EncodedFrame {
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    pub reference: Option<ReferenceFrame>,
    #[cfg(windows)]
    pub queue_trace: Option<VideoQueueTrace>,
    #[cfg(windows)]
    pub desktop_trace: Option<DesktopUpdateTrace>,
    pub data: Vec<u8>,
    pub is_key_frame: bool,
    pub capture_ts: Instant,
    pub ready_ts: Instant,
    pub queued_ts: Instant,
    pub desktop_updated: bool,
    /// How long the desktop update in this frame waited between its composition and
    /// `capture_ts`. `None` when the platform does not say when it composed the update.
    pub present_lag: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderControl {
    Idr,
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    InvalidateReferences(ReferenceStamp),
    /// Retarget the encoder's average bitrate without a new IDR (adaptive bitrate).
    Bitrate {
        kbps: u32,
    },
}
impl EncoderControl {
    /// Drain pending controls: whether an IDR was requested and the latest bitrate.
    pub fn drain(controls: impl IntoIterator<Item = Self>) -> (bool, Option<u32>) {
        controls
            .into_iter()
            .fold((false, None), |(idr, bitrate), control| match control {
                Self::Idr => (true, bitrate),
                #[cfg(all(windows, feature = "nvenc-rfi"))]
                Self::InvalidateReferences(_) => (true, bitrate),
                Self::Bitrate { kbps } => (idr, Some(kbps)),
            })
    }
}
