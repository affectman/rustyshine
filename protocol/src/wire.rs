use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashMap,
    io::{Read, Write},
    time::{Duration, Instant},
};

pub struct Request {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub(crate) struct RequestHead {
    pub(crate) request: Request,
    pub(crate) length: usize,
    pub(crate) prefetched: Vec<u8>,
    started: Instant,
}

impl Request {
    /// GameStream opens one connection per RTSP command. HTTP replies also
    /// close the connection, so we consume just one bounded request.
    pub fn read(reader: &mut impl Read) -> Result<Self> {
        RequestHead::read(reader)?.complete(reader, 32 * 1024)
    }
}

impl RequestHead {
    pub(crate) fn read(reader: &mut impl Read) -> Result<Self> {
        const HEADER_LIMIT: usize = 32 * 1024;
        let start = Instant::now();
        let mut data = Vec::<u8>::with_capacity(2048);
        let mut buf = [0; 2048];
        let body_at = loop {
            ensure!(
                data.len() < HEADER_LIMIT && start.elapsed() < Duration::from_secs(3),
                "request headers too large or slow"
            );
            let from = data.len().saturating_sub(3);
            let n = reader.read(&mut buf)?;
            ensure!(n > 0, "end of connection");
            data.extend_from_slice(&buf[..n]);
            if let Some(i) = data[from..].windows(4).position(|item| item == b"\r\n\r\n") {
                break from + i + 4;
            }
        };
        ensure!(body_at <= HEADER_LIMIT, "header limit exceeded");
        let mut lines = std::str::from_utf8(&data[..body_at - 4])?.split("\r\n");
        let mut parts = lines
            .next()
            .context("missing request line")?
            .split_ascii_whitespace();
        let method = parts.next().context("method")?.to_string();
        let target = parts.next().context("target")?.to_string();
        let version = parts.next().context("protocol version")?.to_string();
        ensure!(parts.next().is_none(), "malformed request line");
        let mut headers = HashMap::new();
        for line in lines {
            let (name, value) = line.split_once(':').context("header syntax")?;
            let name = name.trim().to_ascii_lowercase();
            ensure!(
                headers.insert(name, value.trim().to_string()).is_none(),
                "duplicate header"
            );
        }
        ensure!(
            !headers.contains_key("transfer-encoding"),
            "unsupported transfer encoding"
        );
        let length = headers
            .get("content-length")
            .map(|s| s.parse::<usize>())
            .transpose()?
            .unwrap_or(0);
        Ok(Self {
            request: Request {
                method,
                target,
                version,
                headers,
                body: Vec::new(),
            },
            length,
            prefetched: data.split_off(body_at),
            started: start,
        })
    }

    pub(crate) fn complete(self, reader: &mut impl Read, limit: usize) -> Result<Request> {
        self.complete_within(reader, limit, Duration::from_secs(3))
    }

    /// [`Self::complete`] for a body that may take longer than the usual three seconds,
    /// counted from the first byte of the request.
    pub(crate) fn complete_within(
        mut self,
        reader: &mut impl Read,
        limit: usize,
        time: Duration,
    ) -> Result<Request> {
        ensure!(self.length <= limit, "request body too large");
        self.prefetched.truncate(self.length);
        let mut buf = [0; 16 * 1024];
        while self.prefetched.len() < self.length {
            ensure!(self.started.elapsed() < time, "request timeout");
            let remaining = (self.length - self.prefetched.len()).min(buf.len());
            let n = reader.read(&mut buf[..remaining])?;
            ensure!(n > 0, "incomplete request body");
            self.prefetched.extend_from_slice(&buf[..n]);
        }
        self.request.body = self.prefetched;
        Ok(self.request)
    }
}

pub(crate) fn http_xml(out: &mut impl Write, status: u16, body: &str, message: &str) -> Result<()> {
    let xml = format!(
        "<?xml version=\"1.0\"?><root status_code=\"{status}\" status_message=\"{}\">{body}</root>",
        escape(message)
    );
    // Protocol errors are carried in XML. Moonlight first checks the HTTP
    // transfer status, then extracts the error inside the protocol envelope.
    http_ok(out, "application/xml", xml.as_bytes())
}
pub(crate) fn http_ok(out: &mut impl Write, content_type: &str, body: &[u8]) -> Result<()> {
    write!(
        out,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len(),
    )?;
    out.write_all(body)?;
    out.flush()?;
    Ok(())
}
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
pub fn rtsp_reply(
    out: &mut impl Write,
    seq: u32,
    status: u16,
    headers: &str,
    body: &str,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        454 => "Session Not Found",
        455 => "Method Not Valid In This State",
        _ => "Not Implemented",
    };
    write!(
        out,
        "RTSP/1.0 {status} {reason}\r\nCSeq: {seq}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    out.flush()?;
    Ok(())
}

#[derive(Clone)]
pub struct Negotiation {
    pub video: crate::seam::VideoStreamContext,
    pub mtu: usize,
    pub min_fec: usize,
    pub audio_ms: u32,
    pub audio_layout: crate::audio::AudioLayout,
    pub audio_encrypted: bool,
    pub video_encrypted: bool,
    /// The client sends X-SS-Ping-Payload pings and X-SS-Connect-Data
    /// (`ML_FF_SESSION_ID_V1` in x-ml-general.featureFlags).
    pub session_id: bool,
    /// Rustyshine extensions the client enabled (`x-rs-general.extensions`).
    pub extensions: u32,
    /// The client asks for a priority mark on the video and on the audio datagrams
    /// (`qosTrafficType`). Moonlight and Rustylight ask on a local route only.
    pub video_priority: bool,
    pub audio_priority: bool,
}
impl Negotiation {
    pub fn parse(payload: &[u8]) -> Result<Self> {
        let mut values = HashMap::new();
        for line in std::str::from_utf8(payload)?.lines() {
            if let Some((key, value)) = line.strip_prefix("a=").and_then(|s| s.split_once(':')) {
                values.insert(key, value.trim());
            }
        }
        let number = |key: &str, default: Option<u32>| -> Result<u32> {
            match values.get(key) {
                Some(s) => Ok(s.parse().with_context(|| format!("invalid {key}"))?),
                None => default.with_context(|| format!("missing {key}")),
            }
        };
        let width = number("x-nv-video[0].clientViewportWd", None)?;
        let height = number("x-nv-video[0].clientViewportHt", None)?;
        let fps = number("x-nv-video[0].maxFPS", None)?;
        ensure!(
            (64..=3840).contains(&width)
                && (64..=2160).contains(&height)
                && width % 2 == 0
                && height % 2 == 0,
            "unsupported resolution"
        );
        ensure!((1..=120).contains(&fps), "unsupported frame rate");
        let kbps = number(
            "x-ml-video.configuredBitrateKbps",
            Some(number("x-nv-vqos[0].bw.maximumBitrateKbps", Some(10000))?),
        )?;
        ensure!((100..=250_000).contains(&kbps), "unsupported bitrate");
        let format = match (
            number("x-nv-vqos[0].bitStreamFormat", Some(0))?,
            number("x-ss-video[0].chromaSamplingType", Some(0))?,
            number("x-nv-video[0].dynamicRangeMode", Some(0))?,
        ) {
            (0, 0, 0) => crate::seam::VideoFormat::H264,
            (1, 0, 0) => crate::seam::VideoFormat::Hevc,
            (1, 0, 1) => crate::seam::VideoFormat::HevcMain10,
            (1, 1, 0) => crate::seam::VideoFormat::Hevc444,
            (2, 0, 0) => crate::seam::VideoFormat::Av1,
            _ => bail!("unsupported video codec, chroma sampling, or dynamic range"),
        };
        let audio_layout = crate::audio::AudioLayout::from_channels(number(
            "x-nv-audio.surround.numChannels",
            Some(2),
        )?)
        .context("unsupported audio channels")?;
        ensure!(
            number("x-nv-audio.surround.channelMask", Some(audio_layout.mask()))?
                == audio_layout.mask(),
            "unsupported audio channel mask"
        );
        let mtu = number("x-nv-video[0].packetSize", None)? as usize;
        let min_fec = number("x-nv-vqos[0].fec.minRequiredFecPackets", Some(0))? as usize;
        ensure!(
            (128..=1392).contains(&mtu) && min_fec <= 8,
            "unsupported packet size or FEC minimum"
        );
        let audio_ms = number("x-nv-aqos.packetDuration", Some(5))?;
        ensure!(
            matches!(audio_ms, 5 | 10 | 20),
            "unsupported audio packet duration"
        );
        let features = number("x-ss-general.encryptionEnabled", Some(0))?;
        ensure!(
            features & 1 != 0,
            "Moonlight control encryption v2 required"
        );

        let legacy_audio = number("x-nv-general.featureFlags", Some(0))? & 0x20 != 0;
        let session_id = number("x-ml-general.featureFlags", Some(0))? & 0x02 != 0;
        let csc = number("x-nv-video[0].encoderCscMode", Some(2))?;
        let hdr = format == crate::seam::VideoFormat::HevcMain10;
        let color_space = match (hdr, csc >> 1) {
            (true, 0..=2) | (false, 2) => crate::seam::ColorSpace::Rec2020,
            (false, 0) => crate::seam::ColorSpace::Rec601,
            (false, 1) => crate::seam::ColorSpace::Rec709,
            _ => bail!("unsupported color space"),
        };
        let full_range = !hdr && csc & 1 != 0;
        // Moonlight sends 0, no limit, only for a decoder it knows to take them, and 1
        // for any other.
        let many_references = number("x-nv-video[0].maxNumReferenceFrames", Some(1))? == 0;
        let extensions = number("x-rs-general.extensions", Some(0))? & crate::extensions::KNOWN;
        let video_priority = number("x-nv-vqos[0].qosTrafficType", Some(0))? != 0;
        let audio_priority = number("x-nv-aqos.qosTrafficType", Some(0))? != 0;
        Ok(Self {
            video: crate::seam::VideoStreamContext {
                width,
                height,
                fps,
                bitrate: kbps as usize * 1000,
                video_format: format,
                full_range,
                color_space,
                many_references,
                ..Default::default()
            },
            mtu,
            min_fec,
            audio_ms,
            audio_layout,
            video_encrypted: features & 2 != 0,
            audio_encrypted: features & 4 != 0 || legacy_audio,
            session_id,
            extensions,
            video_priority,
            audio_priority,
        })
    }
}

const SDP: &str = concat!(
    "v=0\r\n",
    "s=Rustyshine\r\n",
    "t=0 0\r\n",
    "a=x-ss-general.encryptionSupported:5\r\n"
);

pub fn description(
    codecs: &[crate::seam::VideoFormat],
    controller_sensors: bool,
    native_pointers: bool,
    secure: bool,
    max_audio: crate::audio::AudioLayout,
    canonical_audio: Option<crate::audio::AudioLayout>,
) -> String {
    use crate::audio::AudioLayout;
    use crate::seam::VideoFormat;
    let mut sdp = if secure {
        SDP.replace(
            "encryptionSupported:5",
            "encryptionSupported:7\r\na=x-ss-general.encryptionRequested:7",
        )
    } else {
        SDP.to_owned()
    };
    // Sunshine uses one bit for both desktop pen and touch, and another for controller touch.
    let features = u8::from(native_pointers) | (u8::from(controller_sensors) << 1);
    sdp.push_str(&format!("a=x-ss-general.featureFlags:{features}\r\n"));
    if codecs.iter().any(|format| {
        matches!(
            format,
            VideoFormat::Hevc | VideoFormat::HevcMain10 | VideoFormat::Hevc444
        )
    }) {
        // Moonlight recognizes the HEVC parameter-set prefix in DESCRIBE.
        sdp.push_str("a=fmtp:96 packetization-mode=1;sprop-parameter-sets=AAAAAU\r\n");
    }
    if codecs.contains(&VideoFormat::Av1) {
        sdp.push_str("a=rtpmap:98 AV1/90000\r\n");
    }
    if let Some(params) = canonical_audio.and_then(AudioLayout::canonical_sdp) {
        for _ in 0..2 {
            sdp.push_str(&format!("a=fmtp:97 surround-params={params}\r\n"));
        }
    }
    for layout in [AudioLayout::Surround51, AudioLayout::Surround71] {
        if layout <= max_audio
            && Some(layout) != canonical_audio
            && let Some(params) = layout.fallback_sdp()
        {
            sdp.push_str(&format!("a=fmtp:97 surround-params={params}\r\n"));
        }
    }
    sdp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_size_must_fit_the_supported_range() {
        let base = concat!(
            "a=x-nv-video[0].clientViewportWd:1920\r\n",
            "a=x-nv-video[0].clientViewportHt:1080\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-ss-general.encryptionEnabled:1\r\n",
        );
        let negotiate = |size: &str| {
            let sdp = format!("{base}a=x-nv-video[0].packetSize:{size}\r\n");
            Negotiation::parse(sdp.as_bytes())
        };
        for size in [128, 1392] {
            assert_eq!(negotiate(&size.to_string()).unwrap().mtu, size);
        }
        for size in ["0", "127", "1393", "1500", "-1", "4294967295", "4294967296"] {
            assert!(negotiate(size).is_err(), "unexpected packet size {size}");
        }
        assert!(Negotiation::parse(base.as_bytes()).is_err());
    }

    #[test]
    fn native_desktop_pointers_and_controller_touch_use_independent_bits() {
        let describe = |controller, pointers| {
            description(
                &[crate::seam::VideoFormat::H264],
                controller,
                pointers,
                false,
                crate::audio::AudioLayout::Stereo,
                None,
            )
        };
        assert!(describe(false, false).contains("a=x-ss-general.featureFlags:0\r\n"));
        assert!(describe(false, true).contains("a=x-ss-general.featureFlags:1\r\n"));
        assert!(describe(true, false).contains("a=x-ss-general.featureFlags:2\r\n"));
        assert!(describe(true, true).contains("a=x-ss-general.featureFlags:3\r\n"));
    }
    #[test]
    fn accepts_av1_sdr_without_claiming_hdr_or_chroma444() {
        let base = concat!(
            "a=x-nv-video[0].clientViewportWd:1920\r\n",
            "a=x-nv-video[0].clientViewportHt:1080\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-nv-video[0].packetSize:1200\r\n",
            "a=x-ss-general.encryptionEnabled:1\r\n",
            "a=x-nv-vqos[0].bitStreamFormat:2\r\n",
        );
        assert_eq!(
            Negotiation::parse(base.as_bytes())
                .unwrap()
                .video
                .video_format,
            crate::seam::VideoFormat::Av1
        );
        for extra in [
            "a=x-nv-video[0].dynamicRangeMode:1\r\n",
            "a=x-ss-video[0].chromaSamplingType:1\r\n",
        ] {
            assert!(Negotiation::parse(format!("{base}{extra}").as_bytes()).is_err());
        }
    }
    #[test]
    fn only_a_decoder_without_a_limit_gets_many_references() {
        let base = concat!(
            "a=x-nv-video[0].clientViewportWd:1920\r\n",
            "a=x-nv-video[0].clientViewportHt:1080\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-nv-video[0].packetSize:1200\r\n",
            "a=x-ss-general.encryptionEnabled:1\r\n",
        );
        for (sdp, many) in [
            ("a=x-nv-video[0].maxNumReferenceFrames:0\r\n", true),
            ("a=x-nv-video[0].maxNumReferenceFrames:1\r\n", false),
            ("", false),
        ] {
            let parsed = Negotiation::parse(format!("{base}{sdp}").as_bytes()).unwrap();
            assert_eq!(parsed.video.many_references, many, "{sdp}");
        }
    }
    #[test]
    fn a_priority_mark_is_what_the_client_asks_for_on_a_local_route() {
        let base = concat!(
            "a=x-nv-video[0].clientViewportWd:1920\r\n",
            "a=x-nv-video[0].clientViewportHt:1080\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-nv-video[0].packetSize:1200\r\n",
            "a=x-ss-general.encryptionEnabled:1\r\n",
        );
        let asked = |sdp: &str| {
            let parsed = Negotiation::parse(format!("{base}{sdp}").as_bytes()).unwrap();
            (parsed.video_priority, parsed.audio_priority)
        };
        // Moonlight and Rustylight on a local network, and over the internet.
        let local = "a=x-nv-vqos[0].qosTrafficType:5\r\na=x-nv-aqos.qosTrafficType:4\r\n";
        let remote = "a=x-nv-vqos[0].qosTrafficType:0\r\na=x-nv-aqos.qosTrafficType:0\r\n";
        assert_eq!(asked(local), (true, true));
        assert_eq!(asked(remote), (false, false));
        // A client that says nothing gets no mark.
        assert_eq!(asked(""), (false, false));
        assert_eq!(asked("a=x-nv-aqos.qosTrafficType:4\r\n"), (false, true));
    }
    #[test]
    fn accepts_hevc_444_only_for_sdr_hevc() {
        let base = concat!(
            "a=x-nv-video[0].clientViewportWd:1920\r\n",
            "a=x-nv-video[0].clientViewportHt:1080\r\n",
            "a=x-nv-video[0].maxFPS:60\r\n",
            "a=x-nv-video[0].packetSize:1200\r\n",
            "a=x-ss-general.encryptionEnabled:1\r\n",
            "a=x-ss-video[0].chromaSamplingType:1\r\n",
        );
        for codec in [0, 1, 2] {
            let sdp = format!("{base}a=x-nv-vqos[0].bitStreamFormat:{codec}\r\n");
            assert_eq!(Negotiation::parse(sdp.as_bytes()).is_ok(), codec == 1);
        }
    }

    #[test]
    fn accepts_hevc_main10_and_normalizes_sdr_csc_preferences_to_hdr10() {
        let base = "a=x-nv-video[0].clientViewportWd:1920\r\na=x-nv-video[0].clientViewportHt:1080\r\na=x-nv-video[0].maxFPS:60\r\na=x-nv-video[0].packetSize:1200\r\na=x-ss-general.encryptionEnabled:1\r\na=x-nv-video[0].dynamicRangeMode:1\r\na=x-nv-video[0].encoderCscMode:3\r\n";
        for codec in 0..=2 {
            let sdp = format!("{base}a=x-nv-vqos[0].bitStreamFormat:{codec}\r\n");
            let parsed = Negotiation::parse(sdp.as_bytes());
            if codec == 1 {
                let video = parsed.unwrap().video;
                assert_eq!(video.video_format, crate::seam::VideoFormat::HevcMain10);
                assert_eq!(video.color_space, crate::seam::ColorSpace::Rec2020);
                assert!(!video.full_range);
            } else {
                assert!(parsed.is_err());
            }
        }
    }

    #[test]
    fn accepts_standard_surround_counts_and_masks_only() {
        let base = "a=x-nv-video[0].clientViewportWd:1920\r\na=x-nv-video[0].clientViewportHt:1080\r\na=x-nv-video[0].maxFPS:60\r\na=x-nv-video[0].packetSize:1200\r\na=x-ss-general.encryptionEnabled:1\r\n";
        for (channels, mask, accepted) in [
            (2, 3, true),
            (6, 63, true),
            (8, 1599, true),
            (6, 3, false),
            (4, 51, false),
        ] {
            let sdp = format!(
                "{base}a=x-nv-audio.surround.numChannels:{channels}\r\na=x-nv-audio.surround.channelMask:{mask}\r\n"
            );
            assert_eq!(Negotiation::parse(sdp.as_bytes()).is_ok(), accepted);
        }
    }
    #[test]
    fn retains_requested_sdr_matrix_and_range() {
        use crate::seam::ColorSpace::*;
        let base = "a=x-nv-video[0].clientViewportWd:1920\r\na=x-nv-video[0].clientViewportHt:1080\r\na=x-nv-video[0].maxFPS:60\r\na=x-nv-video[0].packetSize:1200\r\na=x-ss-general.encryptionEnabled:1\r\n";
        for (raw, matrix) in [
            (0, Rec601),
            (1, Rec601),
            (2, Rec709),
            (3, Rec709),
            (4, Rec2020),
            (5, Rec2020),
        ] {
            let sdp = format!("{base}a=x-nv-video[0].encoderCscMode:{raw}\r\n");
            let video = Negotiation::parse(sdp.as_bytes()).unwrap().video;
            assert_eq!(video.color_space, matrix);
            assert_eq!(video.full_range, raw % 2 == 1);
        }
        let video = Negotiation::parse(base.as_bytes()).unwrap().video;
        assert_eq!((video.color_space, video.full_range), (Rec709, false));
    }
    #[test]
    fn session_ids_follow_the_moonlight_feature_flag() {
        let base = "a=x-nv-video[0].clientViewportWd:1920
a=x-nv-video[0].clientViewportHt:1080
a=x-nv-video[0].maxFPS:60
a=x-nv-video[0].packetSize:1200
a=x-ss-general.encryptionEnabled:1
";
        assert!(!Negotiation::parse(base.as_bytes()).unwrap().session_id);
        // Moonlight writes "a=x-ml-general.featureFlags:3 " with FEC status and session ids.
        let current = format!(
            "{base}a=x-ml-general.featureFlags:3 
"
        );
        assert!(Negotiation::parse(current.as_bytes()).unwrap().session_id);
        let fec_only = format!(
            "{base}a=x-ml-general.featureFlags:1
"
        );
        assert!(!Negotiation::parse(fec_only.as_bytes()).unwrap().session_id);
    }
    #[test]
    fn rustyshine_extensions_default_to_none_and_drop_unknown_bits() {
        let base = "a=x-nv-video[0].clientViewportWd:1920
a=x-nv-video[0].clientViewportHt:1080
a=x-nv-video[0].maxFPS:60
a=x-nv-video[0].packetSize:1200
a=x-ss-general.encryptionEnabled:1
";
        assert_eq!(Negotiation::parse(base.as_bytes()).unwrap().extensions, 0);
        let rustylight = format!("{base}a=x-rs-general.extensions:4294967295\n");
        assert_eq!(
            Negotiation::parse(rustylight.as_bytes())
                .unwrap()
                .extensions,
            crate::extensions::KNOWN
        );
        let invalid = format!("{base}a=x-rs-general.extensions:x\n");
        assert!(Negotiation::parse(invalid.as_bytes()).is_err());
    }
    #[test]
    fn reads_fragmented_requests() {
        struct ByteReader<'a>(&'a [u8]);
        impl Read for ByteReader<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut b[..1])
            }
        }
        let req = Request::read(&mut ByteReader(
            b"ANNOUNCE / RTSP/1.0\r\ncseq: 4\r\nContent-Length: 3\r\n\r\na=b",
        ))
        .unwrap();
        assert_eq!(req.headers["cseq"], "4");
        assert_eq!(req.body, b"a=b");
    }
    #[test]
    fn rejects_partial_bodies_and_duplicate_lengths() {
        for req in [
            b"GET / HTTP/1.1\r\nContent-Length: 1\r\n\r\n".as_slice(),
            b"GET / HTTP/1.1\r\nContent-Length: 1\r\ncontent-length: 2\r\n\r\nhi",
        ] {
            assert!(Request::read(&mut &req[..]).is_err());
        }
    }
}
