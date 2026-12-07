//! `rustyshine probe`: capture and encode this computer's desktop for three seconds and
//! print how long a frame takes from capture to bitstream. No client, no network.
use super::video::{self, EncoderKind};
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::{VideoFormat, VideoStreamContext};
use std::{
    io::Write,
    time::{Duration, Instant},
};

/// The arguments of the command, shared with the host's `--help`.
macro_rules! usage {
    () => {
        "probe <h264|hevc|av1> <1080p60|1440p120|2160p60|WIDTHxHEIGHT@FPS> [--virtual|--virtual-only] [--output FILE] [--encoder NVENC|AMF|QSV] [--bitrate MBPS] [--amf-query-ms 0..20]"
    };
}
pub(in crate::platform::windows) use usage;
const USAGE: &str = usage!();

/// `1080p60`, `1440p120`, `2160p60`, or an explicit `2560x1600@120`.
fn parse_mode(text: &str) -> Result<(u32, u32, u32)> {
    let mode = if let Some((size, fps)) = text.split_once('@') {
        let (width, height) = size.split_once('x').context("WIDTHxHEIGHT@FPS")?;
        (width.parse()?, height.parse()?, fps.parse()?)
    } else {
        let (height, fps) = text.split_once('p').context("unknown mode")?;
        let (width, height) = match height {
            "720" => (1280, 720),
            "1080" => (1920, 1080),
            "1440" => (2560, 1440),
            "2160" => (3840, 2160),
            _ => bail!("unknown mode {text}"),
        };
        (width, height, fps.parse()?)
    };
    Ok(mode)
}

/// What a probe was asked to measure.
struct Request {
    stream: VideoStreamContext,
    profile: crate::settings::DeviceProfile,
    output: Option<std::io::BufWriter<std::fs::File>>,
    amf_wait: Option<u8>,
}

fn parse(args: &[String]) -> Result<Request> {
    ensure!(args.len() >= 2, "{USAGE}");
    let (width, height, fps) = parse_mode(&args[1]).with_context(|| USAGE.to_owned())?;
    let codec = match args[0].as_str() {
        "h264" => VideoFormat::H264,
        "hevc" => VideoFormat::Hevc,
        "av1" => VideoFormat::Av1,
        _ => bail!("unknown codec"),
    };
    let mut stream = VideoStreamContext {
        width,
        height,
        fps,
        bitrate: 30_000_000,
        video_format: codec,
        ..Default::default()
    };
    video::validate_stream_mode(&stream)?;
    let mut profile = crate::settings::DeviceProfile::default();
    let mut output = None;
    let mut amf_wait = None;
    let mut bitrate = false;
    let mut options = args[2..].iter();
    while let Some(option) = options.next() {
        match option.as_str() {
            "--encoder" if stream.windows_encoder.is_empty() => {
                let kind = match options.next().map(String::as_str) {
                    Some("NVENC") => EncoderKind::Nvenc,
                    Some("AMF") => EncoderKind::Amf,
                    Some("QSV") => EncoderKind::QuickSync,
                    _ => bail!("--encoder requires NVENC, AMF or QSV"),
                };
                stream.windows_encoder = kind.name().to_owned();
            }
            "--amf-query-ms" if amf_wait.is_none() => {
                let value: u8 = options
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing AMF timeout"))?
                    .parse()?;
                ensure!(value <= 20, "AMF probe timeout must be 0..20 ms");
                amf_wait = Some(value);
            }
            "--bitrate" if !bitrate => {
                let mbps: usize = options
                    .next()
                    .context("--bitrate requires megabits per second")?
                    .parse()?;
                ensure!((1..=250).contains(&mbps), "--bitrate must be 1..250 Mbps");
                stream.bitrate = mbps * 1_000_000;
                bitrate = true;
            }
            "--virtual" | "--virtual-only" if !profile.virtual_monitor => {
                profile.virtual_monitor = true;
                profile.exclusive = option == "--virtual-only";
            }
            "--output" if output.is_none() => {
                let path = options
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--output requires a new file path"))?;
                output = Some(std::io::BufWriter::new(std::fs::File::create_new(path)?));
            }
            _ => bail!("unknown or repeated option {option}"),
        }
    }
    if amf_wait.is_some() {
        ensure!(
            stream.windows_encoder.is_empty() || stream.windows_encoder == EncoderKind::Amf.name(),
            "--amf-query-ms requires AMF"
        );
        stream.windows_encoder = EncoderKind::Amf.name().into();
    }
    Ok(Request {
        stream,
        profile,
        output,
        amf_wait,
    })
}

pub fn run(args: &[String]) -> Result<()> {
    let Request {
        stream,
        profile,
        mut output,
        amf_wait,
    } = parse(args)?;
    let fps = stream.fps;
    print_hardware();
    let mut screen = if profile.virtual_monitor {
        // An elevated probe leases a Rustyshine monitor of its own for the run.
        let client = uuid::Uuid::new_v4();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        super::display::Screen::prepare_session("", &profile, &stream, client, &cancel)?
    } else {
        super::display::Screen::prepare("", &profile, &stream)?
    };
    let mut cap = screen.open_capture(&stream)?;
    if profile.exclusive {
        drop(cap);
        screen.engage_exclusive()?;
        cap = screen.open_capture(&stream)?;
    }
    if cap.backend == EncoderKind::Amf {
        if let Some(actual) = cap.probe_amf_timeout(amf_wait)? {
            println!("AMF QueryTimeout={actual} ms");
            ensure!(
                amf_wait.is_none_or(|ms| i64::from(ms) == actual),
                "Driver did not apply the requested timeout"
            );
        } else {
            println!("AMF QueryTimeout capability unavailable");
            ensure!(
                amf_wait.is_none(),
                "Driver did not advertise AMF QueryTimeout support"
            );
        }
    }
    println!(
        "display={} mode={:?} capture={} encoder={} adapter_luid={} async={} input={}",
        screen.name,
        super::display::current_mode(&screen.name)?,
        cap.source_name(),
        cap.backend,
        cap.adapter_id(),
        cap.internally_paced(),
        cap.encoder_input_name()
    );
    let start = Instant::now();
    let mut elapsed = Vec::new();
    let mut bytes = 0;
    let mut updates = 0;
    while elapsed.len() < fps as usize * 3 && start.elapsed() < Duration::from_secs(10) {
        if let Some(f) = cap.next(elapsed.is_empty())? {
            ensure!(!f.data.is_empty(), "empty encoded frame");
            if elapsed.is_empty() {
                ensure!(f.is_key_frame, "first frame must be IDR");
            }
            updates += u32::from(f.desktop_updated);
            if let Some(output) = output.as_mut() {
                output.write_all(&f.data)?;
            }
            bytes += f.data.len();
            elapsed.push((f.ready_ts - f.capture_ts).as_micros());
        }
        let target = start + Duration::from_secs_f64(elapsed.len() as f64 / fps as f64);
        if !cap.internally_paced() {
            std::thread::sleep(target.saturating_duration_since(Instant::now()));
        }
    }
    ensure!(elapsed.len() == fps as usize * 3, "capture timed out");
    elapsed.sort_unstable();
    println!(
        "{} {} frames={} desktop_updates={updates} bytes={} wall_ms={} capture_to_bitstream_us p50={} p95={} p99={} capture={}",
        args[0],
        args[1],
        elapsed.len(),
        bytes,
        start.elapsed().as_millis(),
        elapsed[elapsed.len() / 2],
        elapsed[elapsed.len() * 95 / 100],
        elapsed[elapsed.len() * 99 / 100],
        cap.source_name()
    );
    if let Some(mut output) = output {
        output.flush()?;
    }
    drop(cap);
    screen.restore_displays()?;
    Ok(())
}

/// The host version and every GPU with its driver: what a report about a probe needs first.
fn print_hardware() {
    println!("rustyshine {}", env!("CARGO_PKG_VERSION"));
    let mut diagnostics = Vec::new();
    for gpu in video::inventory::gpus(&mut diagnostics) {
        println!(
            "gpu={:?} driver={} encoder={} codecs={:?} preferred={}",
            gpu.name,
            gpu.driver.as_deref().unwrap_or("?"),
            gpu.encoder.as_deref().unwrap_or("-"),
            gpu.codecs,
            gpu.preferred
        );
    }
    for line in diagnostics {
        println!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::parse_mode;

    #[test]
    fn modes_are_named_or_spelled_out() {
        assert_eq!(parse_mode("1080p60").unwrap(), (1920, 1080, 60));
        assert_eq!(parse_mode("1440p120").unwrap(), (2560, 1440, 120));
        assert_eq!(parse_mode("2160p120").unwrap(), (3840, 2160, 120));
        assert_eq!(parse_mode("2560x1600@120").unwrap(), (2560, 1600, 120));
        for bad in ["", "1080", "900p60", "1080p", "x@", "2560x@60", "1440pfast"] {
            assert!(parse_mode(bad).is_err(), "{bad}");
        }
    }
}
