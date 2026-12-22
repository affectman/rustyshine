use super::*;

#[derive(Default)]
pub(super) struct FreshFrameWindow {
    last_update: Option<Instant>,
    retry: Option<CaptureRetry>,
    stages: Option<FrameStages>,
}

struct CaptureRetry {
    deadline: Instant,
    poll_at: Instant,
}

impl FreshFrameWindow {
    fn should_retry(
        &mut self,
        sample: Option<CaptureSample>,
        now: Instant,
        period: Duration,
        allowed: bool,
    ) -> bool {
        let retry = self.retry.take();
        if let Some(sample) = sample {
            if sample.desktop_updated {
                self.last_update = Some(sample.capture_ts);
            }
            return false;
        }
        // Preserve the existing 2 ms latency ceiling and scale down at shorter periods.
        let budget = (period / 4).min(Duration::from_millis(2));
        let deadline = match retry {
            Some(retry) => retry.deadline,
            None if allowed
                && self
                    .last_update
                    .is_some_and(|ts| now.saturating_duration_since(ts) <= period * 2) =>
            {
                now + budget
            }
            None => return false,
        };
        if now >= deadline {
            return false;
        }
        self.retry = Some(CaptureRetry {
            deadline,
            poll_at: (now + budget / 4).min(deadline),
        });
        true
    }
}

pub(super) enum StreamEncoder {
    Sync(Box<Encoder>),
    Async(Box<crate::platform::windows::capture::ports::AsyncEncoder>),
}

use crate::platform::windows::placement::Placement;
use rustyshine_protocol::seam::{ColorSpace, NvencInput, NvencNv12, ReferenceStamp};

fn bgra_eligible(
    width: u32,
    height: u32,
    stream: &VideoStreamContext,
    options: &EncoderOptions,
) -> bool {
    stream.nvenc_input == NvencInput::Bgra
        && (width, height) == (stream.width, stream.height)
        && matches!(
            stream.video_format,
            VideoFormat::Hevc | VideoFormat::Hevc444
        )
        && matches!(stream.color_space, ColorSpace::Rec601 | ColorSpace::Rec709)
        && options.preset == 3
}

/// The shader also serves as the NV12 fallback after BGRA fails, so the requested
/// input does not matter here.
fn nv12_shader_eligible(
    width: u32,
    height: u32,
    stream: &VideoStreamContext,
    options: &EncoderOptions,
) -> bool {
    stream.nvenc_nv12 == NvencNv12::Shader
        && stream.video_format == VideoFormat::Hevc
        && matches!(stream.color_space, ColorSpace::Rec601 | ColorSpace::Rec709)
        && options.preset == 3
        // The shader uses a fixed-size sample footprint. Prefer the video processor
        // when stronger downscaling needs its wider filter. A screen of another shape
        // shrinks into its part of the frame, so the ratio is to that part.
        && {
            let placed = Placement::fit((width, height), (stream.width, stream.height));
            u64::from(width) * 2 <= u64::from(placed.width) * 3
                && u64::from(height) * 2 <= u64::from(placed.height) * 3
        }
}

impl StreamEncoder {
    pub(super) fn open(
        dev: &ID3D11Device,
        width: u32,
        height: u32,
        stream: &VideoStreamContext,
        options: &EncoderOptions,
        eligible: bool,
    ) -> Result<Self> {
        use crate::platform::windows::capture::ports::AsyncEncoder;
        if stream.video_format == VideoFormat::HevcMain10 {
            return Encoder::new(dev, width, height, stream, options)
                .map(Box::new)
                .map(Self::Sync);
        }
        if stream.video_format == VideoFormat::Hevc444 {
            ensure!(
                bgra_eligible(width, height, stream, options),
                "HEVC 4:4:4 requires NVENC BGRA, preset P3, Rec.601/709 and an unscaled capture"
            );
            return AsyncEncoder::open_bgra(dev, stream, options)
                .map(Box::new)
                .map(Self::Async);
        }
        if eligible {
            if bgra_eligible(width, height, stream, options) {
                match AsyncEncoder::open_bgra(dev, stream, options) {
                    Ok(enc) => return Ok(Self::Async(Box::new(enc))),
                    Err(error) => {
                        tracing::warn!("NVENC BGRA initialization failed, using NV12: {error:#}")
                    }
                }
            }
            if nv12_shader_eligible(width, height, stream, options) {
                match AsyncEncoder::open_nv12_shader(dev, width, height, stream, options) {
                    Ok(enc) => return Ok(Self::Async(Box::new(enc))),
                    Err(error) => tracing::warn!(
                        "NVENC NV12 shader initialization failed, using video processor: {error:#}"
                    ),
                }
            }
            if stream.nvenc_nv12 == NvencNv12::AsyncVideoProcessor {
                match AsyncEncoder::open(dev, width, height, stream, options) {
                    Ok(enc) => return Ok(Self::Async(Box::new(enc))),
                    Err(error) => tracing::warn!(
                        "Asynchronous NVENC initialization failed, using synchronous encoder: {error:#}"
                    ),
                }
            }
        }
        Encoder::new(dev, width, height, stream, options)
            .map(Box::new)
            .map(Self::Sync)
    }

    pub(super) fn set_bitrate(&mut self, kbps: u32) -> Result<bool> {
        match self {
            Self::Sync(encoder) => encoder.set_bitrate(kbps),
            Self::Async(encoder) => encoder.set_bitrate(kbps),
        }
    }

    pub(super) fn input_name(&self) -> &'static str {
        match self {
            Self::Sync(encoder) => encoder.input_name(),
            Self::Async(encoder) => encoder.input_name(),
        }
    }

    pub(super) fn keeps_references(&self) -> bool {
        match self {
            Self::Sync(encoder) => encoder.keeps_references(),
            Self::Async(encoder) => encoder.keeps_references(),
        }
    }

    pub(super) fn set_hdr_metadata(&mut self, metadata: HdrMetadata) {
        match self {
            Self::Sync(encoder) => encoder.set_hdr_metadata(metadata),
            Self::Async(_) => unreachable!("HDR10 uses the synchronous P010 path"),
        }
    }

    pub(super) fn paint_pointer(&mut self, paint: bool) {
        match self {
            Self::Sync(e) => e.paint_pointer(paint),
            Self::Async(e) => e.paint_pointer(paint),
        }
    }

    /// `position` is `None` when DXGI reported a new shape without a mouse update.
    pub(super) fn pointer(
        &mut self,
        position: Option<&DXGI_OUTDUPL_POINTER_POSITION>,
        shape: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        bytes: &[u8],
    ) -> Result<()> {
        match self {
            Self::Sync(e) => e.pointer(position, shape, bytes),
            Self::Async(e) => e.pointer(position, shape, bytes),
        }
    }
}

impl Capture {
    /// Whether lost frames can be left out of the references instead of a new keyframe.
    pub fn keeps_references(&self) -> bool {
        self.encoder.keeps_references()
    }

    pub fn invalidate_references(&mut self, first: ReferenceStamp) -> bool {
        let result = match &mut self.encoder {
            StreamEncoder::Sync(encoder) => encoder.invalidate_references(first),
            StreamEncoder::Async(encoder) => {
                encoder.invalidate_references(first, &mut self.profiler)
            }
        };
        match result {
            Ok(true) => {
                if let Some(cadence) = &mut self.cadence {
                    cadence.wake(Instant::now());
                }
                true
            }
            Ok(false) => false,
            Err(error) => {
                tracing::warn!(%error, "NVENC reference invalidation failed, requesting IDR");
                false
            }
        }
    }

    /// Adaptive bitrate. Unsupported encoders keep their bitrate and say so once.
    pub fn set_bitrate(&mut self, kbps: u32) -> bool {
        if self.bitrate_kbps == Some(kbps) {
            return true;
        }
        if self.bitrate_unsupported {
            return false;
        }
        match self.encoder.set_bitrate(kbps) {
            Ok(true) => {
                tracing::info!(kbps, "Encoder bitrate changed");
                self.bitrate_kbps = Some(kbps);
                true
            }
            Ok(false) => {
                self.bitrate_unsupported = true;
                tracing::info!("The encoder cannot change bitrate mid-stream");
                false
            }
            Err(error) => {
                tracing::warn!("Encoder bitrate change failed: {error:#}");
                false
            }
        }
    }
    pub fn applied_bitrate(&self) -> Option<u32> {
        self.bitrate_kbps
    }

    pub fn encoder_input_name(&self) -> &'static str {
        self.encoder.input_name()
    }

    pub fn nvenc_input_name(&self) -> Option<&'static str> {
        (self.backend == EncoderKind::Nvenc).then(|| self.encoder_input_name())
    }

    pub fn nvenc_nv12_path(&self) -> Option<NvencNv12> {
        match self.nvenc_input_name()? {
            "NV12-shader" => Some(NvencNv12::Shader),
            "NV12" if self.internally_paced() => Some(NvencNv12::AsyncVideoProcessor),
            "NV12" => Some(NvencNv12::VideoProcessor),
            _ => None,
        }
    }

    /// The "capture by composition" experiment on a synchronous capture. The tick clock
    /// of the capture process (`tick_server`) moves toward the composition with each
    /// frame's `present_lag`.
    pub fn follows_present(&self) -> bool {
        self.present_phase && !self.internally_paced()
    }

    /// The "encode on arrival" experiment on a synchronous Desktop Duplication capture:
    /// the tick waits for the desktop update instead of taking what is there at its time.
    pub fn encodes_on_arrival(&self) -> bool {
        self.encode_on_arrival
            && !self.internally_paced()
            && matches!(self.source, FrameSource::Duplication { .. })
    }

    /// The next Desktop Duplication read waits up to `up_to` for a desktop update.
    pub fn wait_for_frame(&mut self, up_to: Duration) {
        self.frame_wait = Some(up_to);
    }

    pub fn internally_paced(&self) -> bool {
        match self.encoder {
            StreamEncoder::Sync(_) => false,
            StreamEncoder::Async(_) => true,
        }
    }

    pub fn backpressured(&mut self) {
        if let StreamEncoder::Async(p) = &mut self.encoder {
            p.mark_backpressure();
        }
    }

    pub(super) fn next_async(&mut self, idr: bool) -> Result<Option<EncodedFrame>> {
        let StreamEncoder::Async(p) = &mut self.encoder else {
            unreachable!()
        };
        let recovered = p.take_discontinuity();
        if let Some(age) = recovered {
            rustyshine_protocol::seam::record_backpressure_idr(age);
            self.backpressure_recovery = true;
        }
        let idr = recovered.is_some() || idr;
        if idr {
            let window = std::mem::take(&mut self.fresh_frame_window);
            if let Some(sample) = window.stages {
                self.profiler
                    .finish(sample, "DXGI", "NVENC", "skipped", None);
            }
            // A recovery request must return a fresh IDR, never an old predicted picture.
            while p.pending() > 0 {
                p.receive(&mut self.profiler)?;
            }
            p.restart_clock();
        }
        loop {
            let StreamEncoder::Async(p) = &mut self.encoder else {
                unreachable!()
            };
            let retry = self.fresh_frame_window.retry.as_ref();
            let ready = match retry {
                Some(retry) => p.wait_for_capture_at(retry.poll_at)?,
                None => p.wait_for_work()?,
            };
            if ready {
                return p.receive(&mut self.profiler).map(Some);
            }
            let period = p.period();
            let mut stages = if retry.is_some() {
                // A caller can resume after the next tick is due, for example after
                // sending the previous result. Use this sample for that tick too.
                p.advance_elapsed_tick();
                self.fresh_frame_window.stages.take()
            } else {
                p.advance_clock();
                self.profiler.begin(&self.context)
            };
            let sampled = self.sample(stages.as_mut());
            if let Ok(Some(CaptureSample {
                presented: Some(presented),
                ..
            })) = &sampled
                && self.present_phase
                && let StreamEncoder::Async(p) = &mut self.encoder
            {
                p.align_to_present(*presented);
            }
            let source = self.source_name();
            // GDI performs a synchronous screen readback. Starting the next read can
            // hold an already encoded frame for the entire duration of that readback.
            let overlap = matches!(
                self.source,
                FrameSource::Duplication {
                    startup_surface: None,
                    ..
                }
            );
            if let Ok(sample) = sampled.as_ref()
                && overlap
                && self.fresh_frame_window.should_retry(
                    *sample,
                    Instant::now(),
                    period,
                    self.initialized && !idr,
                )
            {
                self.fresh_frame_window.stages = stages;
                continue;
            }
            let prepared = sampled.map(|sample| self.prepare_frame(sample, idr, stages.as_mut()));
            let StreamEncoder::Async(p) = &mut self.encoder else {
                unreachable!()
            };
            match prepared {
                Ok(Some((frame, changed))) => {
                    p.submit(
                        &self.texture,
                        changed,
                        idr,
                        frame,
                        stages,
                        &mut self.profiler,
                        source,
                    )?;
                    if idr || !overlap {
                        return p.receive(&mut self.profiler).map(Some);
                    }
                }
                other => {
                    if let Some(s) = stages {
                        self.profiler.finish(
                            s,
                            source,
                            "NVENC",
                            if other.is_ok() { "skipped" } else { "error" },
                            None,
                        );
                    }
                    other?;
                    return if p.pending() > 0 {
                        p.receive(&mut self.profiler).map(Some)
                    } else {
                        Ok(None)
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_shader_requires_the_setting_hevc_p3_and_supported_color() {
        let mut stream = VideoStreamContext {
            width: 1920,
            height: 1200,
            video_format: VideoFormat::Hevc,
            nvenc_nv12: NvencNv12::Shader,
            ..Default::default()
        };
        let mut options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        for color in [ColorSpace::Rec601, ColorSpace::Rec709] {
            for full_range in [false, true] {
                stream.color_space = color;
                stream.full_range = full_range;
                assert!(nv12_shader_eligible(1920, 1200, &stream, &options));
            }
        }
        // After a failed BGRA open the shader is the NV12 fallback.
        stream.nvenc_input = NvencInput::Bgra;
        assert!(nv12_shader_eligible(2880, 1800, &stream, &options));
        assert!(!nv12_shader_eligible(2881, 1800, &stream, &options));
        assert!(!nv12_shader_eligible(2880, 1801, &stream, &options));
        stream.nvenc_input = NvencInput::Nv12;
        for path in [NvencNv12::VideoProcessor, NvencNv12::AsyncVideoProcessor] {
            stream.nvenc_nv12 = path;
            assert!(!nv12_shader_eligible(1920, 1200, &stream, &options));
        }
        stream.nvenc_nv12 = NvencNv12::Shader;
        stream.video_format = VideoFormat::H264;
        assert!(!nv12_shader_eligible(1920, 1200, &stream, &options));
        stream.video_format = VideoFormat::Hevc;
        stream.color_space = ColorSpace::Rec2020;
        assert!(!nv12_shader_eligible(1920, 1200, &stream, &options));
        stream.color_space = ColorSpace::Rec709;
        options.preset = 2;
        assert!(!nv12_shader_eligible(1920, 1200, &stream, &options));
    }

    #[test]
    fn bgra_requires_opt_in_and_unscaled_hevc_p3_with_supported_color() {
        use rustyshine_protocol::seam::ColorSpace;

        let mut stream = VideoStreamContext {
            width: 2560,
            height: 1600,
            video_format: VideoFormat::Hevc,
            ..Default::default()
        };
        let mut options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        assert!(!bgra_eligible(2560, 1600, &stream, &options));
        stream.nvenc_input = NvencInput::Bgra;
        assert!(bgra_eligible(2560, 1600, &stream, &options));
        assert!(!bgra_eligible(2560, 1440, &stream, &options));
        stream.full_range = true;
        assert!(bgra_eligible(2560, 1600, &stream, &options));
        stream.color_space = ColorSpace::Rec601;
        assert!(bgra_eligible(2560, 1600, &stream, &options));
        stream.full_range = false;
        stream.color_space = ColorSpace::Rec2020;
        assert!(!bgra_eligible(2560, 1600, &stream, &options));
        stream.color_space = ColorSpace::Rec709;
        stream.video_format = VideoFormat::H264;
        assert!(!bgra_eligible(2560, 1600, &stream, &options));
        stream.video_format = VideoFormat::Hevc;
        options.preset = 2;
        assert!(!bgra_eligible(2560, 1600, &stream, &options));
    }

    const PERIOD: Duration = Duration::from_micros(8_333);

    fn desktop_update(at: Instant) -> Option<CaptureSample> {
        Some(CaptureSample {
            changed: true,
            desktop_updated: true,
            capture_ts: at,
            presented: Some(at),
        })
    }

    #[test]
    fn fresh_desktop_update_closes_the_retry_window() {
        let start = Instant::now();
        let mut window = FreshFrameWindow::default();
        assert!(!window.should_retry(desktop_update(start), start, PERIOD, false));
        let missed = start + PERIOD;
        assert!(window.should_retry(None, missed, PERIOD, true));
        let poll = window.retry.as_ref().unwrap().poll_at;
        assert_eq!(poll - missed, Duration::from_micros(500));
        assert!(!window.should_retry(desktop_update(poll), poll, PERIOD, true));
        assert!(window.retry.is_none());
        assert_eq!(window.last_update, Some(poll));
    }

    #[test]
    fn retry_deadline_is_fixed_across_polls_and_frame_delivery() {
        let start = Instant::now();
        let missed = start + PERIOD * 2;
        let mut window = FreshFrameWindow::default();
        assert!(!window.should_retry(desktop_update(start), start, PERIOD, false));
        assert!(window.should_retry(None, missed, PERIOD, true));
        let deadline = missed + Duration::from_millis(2);
        let resumed = missed + Duration::from_micros(1_800);
        assert!(window.should_retry(None, resumed, PERIOD, true));
        assert_eq!(window.retry.as_ref().unwrap().poll_at, deadline);
        assert!(!window.should_retry(None, deadline, PERIOD, true));
        assert!(window.retry.is_none());
        assert!(!window.should_retry(None, deadline + PERIOD, PERIOD, true));
    }

    #[test]
    fn retry_budget_scales_for_shorter_frames() {
        let start = Instant::now();
        let period = Duration::from_millis(4);
        let mut window = FreshFrameWindow::default();
        assert!(!window.should_retry(desktop_update(start), start, period, false));
        let missed = start + period;
        assert!(window.should_retry(None, missed, period, true));
        let retry = window.retry.as_ref().unwrap();
        assert_eq!(retry.deadline - missed, Duration::from_millis(1));
        assert_eq!(retry.poll_at - missed, Duration::from_micros(250));
    }

    #[test]
    fn pointer_updates_and_idr_use_the_current_tick() {
        let start = Instant::now();
        let mut window = FreshFrameWindow::default();
        assert!(!window.should_retry(None, start, PERIOD, true));
        assert!(!window.should_retry(desktop_update(start), start, PERIOD, false));
        let missed = start + PERIOD;
        assert!(!window.should_retry(None, missed, PERIOD, false));
        assert!(window.should_retry(None, missed, PERIOD, true));
        let poll = window.retry.as_ref().unwrap().poll_at;
        let pointer = CaptureSample {
            changed: true,
            desktop_updated: false,
            capture_ts: poll,
            presented: None,
        };
        assert!(!window.should_retry(Some(pointer), poll, PERIOD, true));
        assert!(window.retry.is_none());
        assert_eq!(window.last_update, Some(start));
    }
}
