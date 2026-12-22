pub(in crate::platform::windows) use crate::platform::hardware::EncoderKind;
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::{
    ColorSpace, EncodedFrame, HdrMetadata, PassMode, VideoFormat, VideoStreamContext,
};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
mod adapters;
pub(in crate::platform::windows) mod bench;
mod codec_probe;
mod compare;
mod frames;
mod gpu_priority;
mod idle;
pub(in crate::platform::windows) mod inventory;
mod open;
mod outputs;
mod shared_cursor;
mod stream_encoder;
mod wgc;
pub use adapters::*;
use codec_probe::*;
pub(in crate::platform::windows) use frames::access_lost;
pub use outputs::*;
use stream_encoder::FreshFrameWindow;
use stream_encoder::StreamEncoder;
pub(crate) mod stages;
use compare::FrameComparison;
use idle::IdleCadence;
use stages::{FrameStages, Stage, StageProfiler};
#[cfg(test)]
pub(in crate::platform::windows) mod native_tests;
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};
pub(in crate::platform::windows) struct EncoderOptions {
    pub(in crate::platform::windows) preset: u32,
    pub(in crate::platform::windows) passes: PassMode,
    pub(in crate::platform::windows) spatial_aq: Option<bool>,
    pub(in crate::platform::windows) vbv_increase: u32,
}
use super::ports::Encoder;
enum FrameSource {
    Duplication {
        output: IDXGIOutput1,
        dxgi: Option<IDXGIOutputDuplication>,
        /// GDI shows the desktop until DXGI has a frame.
        startup_surface: Option<super::gdi::DesktopFrames>,
        /// Windows took the duplication away: when to ask for a new one.
        retry: Option<frames::DuplicationRetry>,
    },
    Gdi(super::gdi::DesktopFrames),
    WindowsGraphics(wgc::MonitorCapture),
}
#[derive(Clone, Copy)]
struct CaptureSample {
    changed: bool,
    desktop_updated: bool,
    capture_ts: Instant,
    /// When DWM composed the desktop update this sample took, if DXGI said.
    presented: Option<Instant>,
}
#[derive(PartialEq)]
enum CaptureTarget {
    Monitor {
        name: String,
        id: super::display::Target,
        virtual_wgc_fallback: bool,
    },
    LoginDesktop,
}
pub(in crate::platform::windows) fn validate_stream_mode(s: &VideoStreamContext) -> Result<()> {
    ensure!(
        (1..=120).contains(&s.fps)
            && (64..=3840).contains(&s.width)
            && (64..=2160).contains(&s.height)
            && s.width.is_multiple_of(2)
            && s.height.is_multiple_of(2),
        "Unsupported frame size or FPS"
    );
    Ok(())
}
pub struct Capture {
    target: CaptureTarget,
    adapter_luid: windows::Win32::Foundation::LUID,
    rect: windows::Win32::Foundation::RECT,
    encoder: StreamEncoder,
    /// The hardware encoder of the adapter this capture runs on.
    pub backend: EncoderKind,
    source: FrameSource,
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    hdr: Option<HdrMetadata>,
    initialized: bool,
    cadence: Option<IdleCadence>,
    comparison: Option<FrameComparison>,
    profiler: StageProfiler,
    backpressure_recovery: bool,
    // QueryDisplayConfig on every GDI frame is costly. The target is checked at most
    // every 100 ms; a lost display also fails the GDI read itself.
    target_checked: Option<Instant>,
    fresh_frame_window: FreshFrameWindow,
    /// The "capture by composition" experiment: follow DWM's phase.
    present_phase: bool,
    /// The "encode on arrival" experiment: the tick waits for the desktop update.
    encode_on_arrival: bool,
    /// How long the next Desktop Duplication read waits for an update; once.
    frame_wait: Option<Duration>,
    bitrate_kbps: Option<u32>,
    bitrate_unsupported: bool,
    /// The pointer for a client that draws it itself.
    cursor: shared_cursor::CursorShare,
    /// The pointer moved into or out of the picture: encode the next sample even if the
    /// desktop did not change.
    repaint: bool,
}
fn rect_size(rect: &windows::Win32::Foundation::RECT) -> (i32, i32) {
    (rect.right - rect.left, rect.bottom - rect.top)
}
impl Capture {
    pub fn adapter_id(&self) -> String {
        format!(
            "{:08X}:{:08X}",
            self.adapter_luid.HighPart, self.adapter_luid.LowPart
        )
    }
    pub fn probe_amf_timeout(&self, requested: Option<u8>) -> Result<Option<i64>> {
        match &self.encoder {
            StreamEncoder::Sync(e) => e.timeout(requested),
            StreamEncoder::Async(_) => Ok(None),
        }
    }
    pub fn source_name(&self) -> &'static str {
        match &self.source {
            FrameSource::Duplication {
                startup_surface: None,
                ..
            } => "DXGI",
            FrameSource::Duplication { .. } => "GDI (waiting for DXGI)",
            FrameSource::Gdi(_) => "GDI",
            FrameSource::WindowsGraphics(_) => "Windows Graphics Capture",
        }
    }
    pub fn bounds(&self) -> windows::Win32::Foundation::RECT {
        self.rect
    }
    /// The monitor being captured, or None on the login desktop.
    pub fn output_name(&self) -> Option<&str> {
        match &self.target {
            CaptureTarget::Monitor { name, .. } => Some(name),
            _ => None,
        }
    }
    pub fn hdr_metadata(&self) -> Option<HdrMetadata> {
        self.hdr
    }
    /// The client draws the pointer as its own cursor (true) or watches it in the picture.
    pub fn set_client_cursor(&mut self, client_draws: bool) {
        if self.cursor.client_draws == client_draws {
            return;
        }
        tracing::info!(
            "Pointer drawn by {}",
            if client_draws {
                "the client"
            } else {
                "the host"
            }
        );
        self.cursor.client_draws = client_draws;
        self.repaint = true;
        // A still desktop sends no new frame: the repainted one must already go without the
        // pointer. The sign-in surface keeps the pointer it has in its image.
        if matches!(
            self.source,
            FrameSource::Duplication {
                startup_surface: None,
                ..
            }
        ) {
            self.encoder.paint_pointer(!client_draws);
        }
    }
    /// What changed about the pointer since the last call, for the client.
    pub fn take_cursor_update(&mut self) -> Option<rustyshine_protocol::seam::CursorUpdate> {
        // Only Desktop Duplication reports the pointer apart from the picture. GDI and
        // Windows Graphics Capture have it in the image already.
        let available = matches!(
            self.source,
            FrameSource::Duplication {
                startup_surface: None,
                ..
            }
        );
        self.cursor.take_update(available)
    }
    /// A capture opened again in place of this one keeps what the client knows of the
    /// pointer, and draws it where the client asked.
    fn carry_cursor(&mut self, previous: &mut Self) {
        self.cursor = std::mem::take(&mut previous.cursor);
        self.repaint = true;
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_idle_wakes_on_the_current_tick_for_motion_or_idr() {
        let start = Instant::now();
        let mut cadence = IdleCadence::new(
            &rustyshine_protocol::seam::IdlePolicy::Desktop { games: vec![] },
            start,
        );
        for t in (0..250).step_by(10) {
            assert!(cadence.should_encode(start + Duration::from_millis(t), t == 0, false));
        }
        for t in 250..440 {
            assert!(!cadence.should_encode(start + Duration::from_millis(t), false, false));
        }
        for (ms, changed, idr, expected) in [
            (440, false, false, true),
            (441, false, false, false),
            (442, true, false, true),
            (450, false, false, true),
            (680, false, false, true),
            (700, false, false, false),
            (701, false, true, true),
        ] {
            assert_eq!(
                cadence.should_encode(start + Duration::from_millis(ms), changed, idr),
                expected
            );
        }
    }
    #[test]
    fn login_capture_requires_the_attached_lock_worker() {
        assert!(Capture::login_desktop(&VideoStreamContext::default()).is_err());
    }

    #[test]
    #[ignore = "requires an unlocked Windows physical console, a hardware encoder and desktop motion"]
    fn startup_surface_retires_when_dxgi_presents() -> Result<()> {
        super::super::check_session()?;
        let stream = VideoStreamContext {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 12_000_000,
            ..Default::default()
        };
        let mut capture = Capture::new("", &stream, false)?;
        capture.use_gdi_until_present()?;
        assert_eq!(capture.source_name(), "GDI (waiting for DXGI)");
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while Instant::now() < deadline {
            let frame = capture.next(true)?.context("Missing startup frame")?;
            ensure!(!frame.data.is_empty(), "Missing encoded data");
            if capture.source_name() == "DXGI" {
                ensure!(frame.desktop_updated, "Switched without a desktop update");
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        bail!("No DXGI desktop update before the deadline")
    }
}
