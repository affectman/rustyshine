//! Which codecs an adapter can really encode: found by opening an encoder, and
//! remembered per adapter.
use super::*;

/// The codecs an adapter offers clients by default.
pub(super) fn cached_probe(adapter: &IDXGIAdapter1) -> Result<Vec<VideoFormat>> {
    cached_codecs(adapter, false)
}
/// The codecs of an adapter, with those only an experiment offers when `experimental`.
pub(super) fn cached_codecs(
    adapter: &IDXGIAdapter1,
    experimental: bool,
) -> Result<Vec<VideoFormat>> {
    static CACHE: LazyLock<ProbeCache> = LazyLock::new(Default::default);
    // SAFETY: the adapter is a live DXGI object and the call only reads it.
    let luid = unsafe { adapter.GetDesc1()? }.AdapterLuid;
    let id = (u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart);
    let entry = CACHE.entry(id);
    let mut entry = entry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((time, result)) = entry.as_ref()
        && result.is_current(time.elapsed())
    {
        return Ok(result.codecs(experimental));
    }
    let result = probe(adapter)
        .inspect_err(|e| tracing::warn!(adapter_luid = id, "Encoder probe failed: {e:#}"))
        .unwrap_or_default();
    let formats = result.codecs(experimental);
    *entry = Some((Instant::now(), result));
    Ok(formats)
}
pub(super) type ProbeEntry = Arc<Mutex<Option<(Instant, ProbeResult)>>>;
#[derive(Default)]
pub(super) struct ProbeCache(Mutex<HashMap<u64, ProbeEntry>>);
impl ProbeCache {
    pub(super) fn entry(&self, id: u64) -> ProbeEntry {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(id)
            .or_default()
            .clone()
    }
}
#[derive(Default)]
pub(super) struct ProbeResult {
    pub(super) formats: Vec<VideoFormat>,
    /// Codecs the encoder has that only an experiment offers: AV1 on AMD.
    pub(super) experimental: Vec<VideoFormat>,
    pub(super) incomplete: bool,
}
impl ProbeResult {
    fn codecs(&self, experimental: bool) -> Vec<VideoFormat> {
        let mut codecs = self.formats.clone();
        if experimental {
            codecs.extend(&self.experimental);
        }
        codecs
    }
    pub(super) fn is_current(&self, age: Duration) -> bool {
        age < Duration::from_secs(30) || (!self.incomplete && !self.formats.is_empty())
    }
}
pub(super) fn probe(adapter: &IDXGIAdapter1) -> Result<ProbeResult> {
    let mut device = None;
    // SAFETY: the device and context out-parameters are locals owned once the call returns.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    let device = device.context("D3D11")?;
    let mask = Encoder::mask(&device)?;
    let formats = [(1, VideoFormat::H264), (2, VideoFormat::Hevc)]
        .into_iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, format)| format)
        .collect();
    let mut result = ProbeResult {
        formats,
        experimental: Vec::new(),
        incomplete: false,
    };
    let nvenc = backend(adapter) == Some(EncoderKind::Nvenc);
    let amf = backend(adapter) == Some(EncoderKind::Amf);
    if mask & 4 != 0 && amf {
        // The mask opened an AV1 encoder already. Clients see it only when the owner
        // turns the experiment on: nobody has streamed AV1 from a Radeon yet.
        result.experimental.push(VideoFormat::Av1);
    }
    if mask & 2 != 0 && amf {
        // The P010 surface in front of the encoder is drawn by a shader that does not
        // depend on the GPU: asking the encoder is enough.
        let stream = VideoStreamContext {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 10_000_000,
            video_format: VideoFormat::HevcMain10,
            color_space: ColorSpace::Rec2020,
            ..Default::default()
        };
        let options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        match Encoder::probe(&device, &stream, &options) {
            Ok(()) => result.formats.push(VideoFormat::HevcMain10),
            Err(error) => {
                result.incomplete = true;
                tracing::debug!(%error, "AMF HEVC Main10 P010 probe failed");
            }
        }
    }
    if mask & 2 != 0 && nvenc {
        let stream = VideoStreamContext {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 10_000_000,
            video_format: VideoFormat::HevcMain10,
            color_space: ColorSpace::Rec2020,
            ..Default::default()
        };
        let options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        match Encoder::new(&device, stream.width, stream.height, &stream, &options) {
            Ok(_) => result.formats.push(VideoFormat::HevcMain10),
            Err(error) => {
                result.incomplete = true;
                tracing::debug!(%error, "NVENC HEVC Main10 P010 probe failed");
            }
        }
    }
    if mask & 4 != 0 && nvenc {
        let stream = VideoStreamContext {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 10_000_000,
            video_format: VideoFormat::Av1,
            color_space: rustyshine_protocol::seam::ColorSpace::Rec709,
            ..Default::default()
        };
        let options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        match Encoder::new(&device, stream.width, stream.height, &stream, &options) {
            Ok(_) => result.formats.push(VideoFormat::Av1),
            Err(error) => {
                result.incomplete = true;
                tracing::debug!(%error, "NVENC AV1 Main 8-bit NV12 probe failed");
            }
        }
    }
    if mask & 2 != 0 && nvenc {
        let stream = VideoStreamContext {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 10_000_000,
            video_format: VideoFormat::Hevc444,
            color_space: rustyshine_protocol::seam::ColorSpace::Rec709,
            nvenc_input: rustyshine_protocol::seam::NvencInput::Bgra,
            ..Default::default()
        };
        let options = EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        match StreamEncoder::open(
            &device,
            stream.width,
            stream.height,
            &stream,
            &options,
            true,
        ) {
            Ok(_) => result.formats.push(VideoFormat::Hevc444),
            Err(error) => {
                result.incomplete = true;
                tracing::debug!(%error, "NVENC HEVC 4:4:4 BGRA probe failed");
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_codec_probes_share_only_the_matching_adapter_entry() {
        let cache = ProbeCache::default();
        let adapter = cache.entry(1);
        let _probing = adapter.lock().unwrap();
        assert!(Arc::ptr_eq(&adapter, &cache.entry(1)));
        assert!(cache.entry(2).try_lock().is_ok());
    }

    #[test]
    fn an_experimental_codec_is_offered_only_when_asked_for() {
        let radeon = ProbeResult {
            formats: vec![VideoFormat::H264, VideoFormat::Hevc],
            experimental: vec![VideoFormat::Av1],
            incomplete: false,
        };
        assert_eq!(radeon.codecs(false), [VideoFormat::H264, VideoFormat::Hevc]);
        assert_eq!(
            radeon.codecs(true),
            [VideoFormat::H264, VideoFormat::Hevc, VideoFormat::Av1]
        );
    }

    #[test]
    fn partial_encoder_probe_is_retried_even_when_sdr_is_available() {
        let partial = ProbeResult {
            formats: vec![VideoFormat::H264],
            experimental: Vec::new(),
            incomplete: true,
        };
        assert!(partial.is_current(Duration::from_secs(29)));
        assert!(!partial.is_current(Duration::from_secs(30)));
        let complete = ProbeResult {
            incomplete: false,
            ..partial
        };
        assert!(complete.is_current(Duration::from_secs(30)));
        assert!(!ProbeResult::default().is_current(Duration::from_secs(30)));
    }
}
