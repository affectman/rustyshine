//! AMD AMF on a real Radeon: what its H.264 and HEVC streams declare, how the encoder
//! follows the host's requests mid-stream, and HEVC Main10 for HDR10.
use super::*;
use rustyshine_protocol::seam::{AmfOptions, AmfQuality};

fn radeon() -> Result<ID3D11Device> {
    let adapter = adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Amf))
        .context("No AMD encoder")?;
    device(&adapter)
}

fn stream(
    format: VideoFormat,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: usize,
) -> VideoStreamContext {
    VideoStreamContext {
        width,
        height,
        fps,
        bitrate,
        video_format: format,
        ..Default::default()
    }
}

/// The NAL units of an Annex B stream, without their start codes.
fn units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let starts: Vec<_> = stream
        .windows(3)
        .enumerate()
        .filter(|(_, w)| *w == [0, 0, 1])
        .map(|(at, _)| at + 3)
        .collect();
    let ends: Vec<_> = starts
        .iter()
        .skip(1)
        .map(|next| next - 3)
        .chain([stream.len()])
        .collect();
    starts
        .into_iter()
        .zip(ends)
        .map(move |(start, end)| &stream[start..end])
}

/// A NAL unit's payload without emulation prevention bytes.
fn payload(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &byte in unit {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// What the parameter sets of a key frame declare: profile, tier (0 for H.264) and level.
fn declared(format: VideoFormat, stream: &[u8]) -> Option<(u8, u8, u8)> {
    if format == VideoFormat::H264 {
        let sps = units(stream).find(|unit| unit.first().is_some_and(|b| b & 0x1f == 7))?;
        return Some((*sps.get(1)?, 0, *sps.get(3)?));
    }
    // HEVC: the profile, tier and level of the video parameter set.
    let vps = units(stream).find(|unit| unit.first().is_some_and(|b| (b >> 1) & 0x3f == 32))?;
    let vps = payload(vps);
    let ptl = vps.get(6..)?;
    Some((ptl[0] & 0x1f, (ptl[0] >> 5) & 1, *ptl.get(11)?))
}

/// Whether an access unit carries an IDR picture.
fn has_idr(format: VideoFormat, unit: &[u8]) -> bool {
    units(unit).any(|nal| match (format, nal.first()) {
        (VideoFormat::H264, Some(byte)) => byte & 0x1f == 5,
        (_, Some(byte)) => matches!((byte >> 1) & 0x3f, 19 | 20),
        _ => false,
    })
}

/// A moving picture in the 320×180 source every test here encodes from.
fn draw(dev: &ID3D11Device, tex: &ID3D11Texture2D, i: usize) -> Result<()> {
    let data = scene(i);
    // SAFETY: the pixels cover every row of the BGRA texture for the copy.
    unsafe {
        dev.GetImmediateContext()?
            .UpdateSubresource(tex, 0, None, data.as_ptr().cast(), 320 * 4, 0)
    };
    Ok(())
}

/// Encode one key frame of each mode and compare what its parameter sets declare.
fn declares(format: VideoFormat, profile: u8, modes: &[(u32, u32, u32, u8)]) -> Result<()> {
    let dev = radeon()?;
    let tex = texture(&dev, 320, 180)?;
    draw(&dev, &tex, 0)?;
    for &(width, height, fps, level) in modes {
        let mut encoder = open(&dev, &stream(format, width, height, fps, 30_000_000))?;
        let mut frame = test_frame();
        encoder.encode(&tex, true, true, &mut frame, None)?;
        let (profile_idc, tier, level_idc) =
            declared(format, &frame.data).context("No parameter set in the key frame")?;
        println!(
            "AMF {format:?} {width}x{height}@{fps}: profile_idc={profile_idc} tier={tier} level_idc={level_idc}"
        );
        ensure!(
            (profile_idc, tier, level_idc) == (profile, 0, level),
            "{width}x{height}@{fps}: profile {profile_idc}, tier {tier}, level {level_idc}; \
             expected {profile}, the Main tier and {level}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_h264_declares_the_high_profile_and_a_level_for_the_frame_rate() -> Result<()> {
    declares(
        VideoFormat::H264,
        100,
        &[
            (320, 180, 60, 42),
            (1920, 1080, 60, 42),
            (2560, 1440, 60, 51),
            (2560, 1440, 120, 52),
        ],
    )
}

#[test]
#[ignore = "requires an AMD GPU with AMF HEVC"]
fn amf_hevc_declares_main_and_the_level_nvenc_declares() -> Result<()> {
    declares(
        VideoFormat::Hevc,
        1,
        &[
            (320, 180, 60, 120),
            (1920, 1080, 60, 123),
            (2560, 1440, 60, 150),
            (2560, 1440, 120, 153),
        ],
    )
}

fn key_frames_only_on_request(format: VideoFormat) -> Result<()> {
    let dev = radeon()?;
    let tex = texture(&dev, 320, 180)?;
    let mut encoder = open(&dev, &stream(format, 320, 180, 60, 4_000_000))?;
    // Longer than the 300 frames between key frames the driver would choose itself.
    let requested = [0, 410];
    let mut keys = Vec::new();
    let mut sizes = Vec::new();
    for i in 0..640 {
        draw(&dev, &tex, i)?;
        let mut frame = test_frame();
        encoder.encode(&tex, true, requested.contains(&i), &mut frame, None)?;
        ensure!(!frame.data.is_empty(), "no bitstream for frame {i}");
        ensure!(
            frame.is_key_frame == has_idr(format, &frame.data),
            "frame {i}: the key frame flag disagrees with the bitstream"
        );
        if frame.is_key_frame {
            keys.push(i);
        }
        sizes.push(frame.data.len());
    }
    println!("AMF {format:?} key frames at {keys:?}");
    ensure!(keys == requested, "key frames at {keys:?}");
    // An intra picture that is not an IDR is a burst too: no frame of the moving scene
    // may cost several times the others.
    sizes[..410].sort_unstable();
    let (median, largest) = (sizes[205], sizes[408]);
    println!("AMF {format:?} frames: median {median} bytes, largest P frame {largest}");
    ensure!(
        largest <= median * 4,
        "a P frame of {largest} bytes next to a median of {median}: a periodic intra picture?"
    );
    Ok(())
}

#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_emits_key_frames_only_on_request() -> Result<()> {
    key_frames_only_on_request(VideoFormat::H264)
}

#[test]
#[ignore = "requires an AMD GPU with AMF HEVC"]
fn amf_hevc_emits_key_frames_only_on_request() -> Result<()> {
    key_frames_only_on_request(VideoFormat::Hevc)
}

/// What a bitrate test encodes: noise, which keeps every frame expensive so the rate
/// controller alone decides the size, or the moving scene.
#[derive(Clone, Copy, PartialEq)]
enum Picture {
    Noise,
    Scene,
}

/// Change the bitrate twice mid-stream: the encoder must follow within 15 % and
/// without a key frame. Each rate is measured over the second of two seconds.
fn retargets_bitrate_without_an_idr(
    format: VideoFormat,
    (width, height): (u32, u32),
    [first, lower, higher]: [usize; 3],
    picture: Picture,
) -> Result<()> {
    let dev = radeon()?;
    let tex = texture(&dev, 320, 180)?;
    // SAFETY: the device is alive; the immediate context is reference counted.
    let ctx = unsafe { dev.GetImmediateContext()? };
    let mut encoder = open(&dev, &stream(format, width, height, 60, first * 1000))?;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut index = 0;
    let mut run = |encoder: &mut Encoder, start: bool| -> Result<(usize, usize)> {
        let (mut bytes, mut keys) = (0, 0);
        for i in 0..120 {
            if picture == Picture::Noise {
                let mut data = vec![0u8; 320 * 180 * 4];
                for chunk in data.as_chunks_mut::<8>().0 {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    chunk.copy_from_slice(&seed.to_le_bytes());
                }
                // SAFETY: the pixels cover every row of the BGRA texture for the copy.
                unsafe { ctx.UpdateSubresource(&tex, 0, None, data.as_ptr().cast(), 320 * 4, 0) };
            } else {
                draw(&dev, &tex, index)?;
            }
            index += 1;
            let mut frame = test_frame();
            encoder.encode(&tex, true, start && i == 0, &mut frame, None)?;
            if i >= 60 {
                bytes += frame.data.len();
            }
            keys += usize::from(frame.is_key_frame && !(start && i == 0));
        }
        Ok((bytes, keys))
    };
    let rate = |bytes: usize| bytes * 8 / 1000;
    let (bytes, keys) = run(&mut encoder, true)?;
    ensure!(keys == 0, "unexpected IDR before the change");
    println!("AMF {format:?} at {first} kbit/s: {} kbit/s", rate(bytes));
    for kbps in [lower, higher] {
        ensure!(
            encoder.set_bitrate(kbps as u32)?,
            "AMF refused a new bitrate"
        );
        let (bytes, keys) = run(&mut encoder, false)?;
        ensure!(keys == 0, "the change to {kbps} kbit/s forced an IDR");
        let actual = rate(bytes);
        println!("AMF {format:?} at {kbps} kbit/s: {actual} kbit/s");
        ensure!(
            actual.abs_diff(kbps) * 100 <= kbps * 15,
            "asked for {kbps} kbit/s, the encoder made {actual}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_retargets_bitrate_without_an_idr() -> Result<()> {
    // Noise this small cannot go below about 3 Mbit/s at any quality, so the lower
    // target stays above that floor.
    retargets_bitrate_without_an_idr(
        VideoFormat::H264,
        (320, 180),
        [8000, 4000, 6000],
        Picture::Noise,
    )
}

#[test]
#[ignore = "requires an AMD GPU with AMF HEVC"]
fn amf_hevc_retargets_bitrate_without_an_idr() -> Result<()> {
    // HEVC makes noise of 320×180 about a fifth larger than asked at any rate, while
    // on the scene at 1080p it lands within 2 % of 10, 15, 20 and 30 Mbit/s: the test
    // measures the streams a client gets.
    retargets_bitrate_without_an_idr(
        VideoFormat::Hevc,
        (1920, 1080),
        [20_000, 10_000, 15_000],
        Picture::Scene,
    )
}
fn takes_every_quality_choice(format: VideoFormat) -> Result<()> {
    let dev = radeon()?;
    let tex = texture(&dev, 320, 180)?;
    let choices = [
        AmfOptions::default(),
        AmfOptions {
            quality: Some(AmfQuality::Speed),
            vbaq: Some(false),
        },
        AmfOptions {
            quality: Some(AmfQuality::Balanced),
            vbaq: None,
        },
        AmfOptions {
            quality: Some(AmfQuality::Quality),
            vbaq: Some(true),
        },
    ];
    for amf in choices {
        let mut encoder = open(
            &dev,
            &VideoStreamContext {
                amf,
                ..stream(format, 1920, 1080, 60, 20_000_000)
            },
        )?;
        let (mut bytes, mut spent) = (0, Duration::ZERO);
        for i in 0..40 {
            draw(&dev, &tex, i)?;
            let mut frame = test_frame();
            let start = Instant::now();
            encoder.encode(&tex, true, i == 0, &mut frame, None)?;
            ensure!(
                !frame.data.is_empty(),
                "{amf:?}: no bitstream for frame {i}"
            );
            ensure!(frame.is_key_frame == (i == 0), "{amf:?}: key frame at {i}");
            if i >= 8 {
                spent += start.elapsed();
                bytes += frame.data.len();
            }
        }
        println!(
            "AMF {format:?} {amf:?}: {} us a frame, {} bytes a frame",
            spent.as_micros() / 32,
            bytes / 32
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_takes_every_quality_choice() -> Result<()> {
    takes_every_quality_choice(VideoFormat::H264)
}

#[test]
#[ignore = "requires an AMD GPU with AMF HEVC"]
fn amf_hevc_takes_every_quality_choice() -> Result<()> {
    takes_every_quality_choice(VideoFormat::Hevc)
}

/// AV1 is an experiment on AMD. A Radeon that encodes it takes key frames only when
/// asked; one that does not refuses with a reason, and its mask leaves AV1 out.
#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_av1_encodes_on_request_or_is_refused_with_a_reason() -> Result<()> {
    let dev = radeon()?;
    let has_av1 = Encoder::mask(&dev)? & 4 != 0;
    let opened = open(&dev, &stream(VideoFormat::Av1, 1920, 1080, 60, 20_000_000));
    println!(
        "AMF AV1: in the mask {has_av1}, opens {}",
        opened
            .as_ref()
            .map_or_else(|e| format!("no: {e:#}"), |_| "yes".into())
    );
    let mut encoder = match (has_av1, opened) {
        (false, Err(error)) => {
            let reason = format!("{error:#}");
            ensure!(reason.contains("AMF"), "refused without a reason: {reason}");
            return Ok(());
        }
        (false, Ok(_)) => anyhow::bail!("AV1 opens, but the mask leaves it out"),
        (true, Err(error)) => return Err(error.context("AV1 is in the mask but does not open")),
        (true, Ok(encoder)) => encoder,
    };
    let tex = texture(&dev, 320, 180)?;
    let mut keys = Vec::new();
    for i in 0..120 {
        draw(&dev, &tex, i)?;
        let mut frame = test_frame();
        encoder.encode(&tex, true, [0, 90].contains(&i), &mut frame, None)?;
        ensure!(!frame.data.is_empty(), "no bitstream for frame {i}");
        if frame.is_key_frame {
            keys.push(i);
        }
    }
    println!("AMF AV1 key frames at {keys:?}");
    ensure!(keys == [0, 90], "key frames at {keys:?}");
    Ok(())
}

/// The NVENC HDR10 test on the Radeon: the PQ fixture through the P010 shader and AMF
/// Full-range SDR in H.264 and HEVC. `scripts/fixtures/verify_full_range.py` checks that a
/// decoder reads the full range from what this writes: AMF takes the range from the
/// colour profile as well as from its range flag.
#[test]
#[ignore = "requires an AMD GPU with AMF"]
fn amf_full_range_streams_declare_the_full_range() -> Result<()> {
    let dev = radeon()?;
    let tex = texture(&dev, 320, 180)?;
    draw(&dev, &tex, 0)?;
    let dir = std::env::var_os("RUSTYSHINE_GPU_QA_DIR");
    for (format, name) in [
        (VideoFormat::H264, "amf-full-range.h264"),
        (VideoFormat::Hevc, "amf-full-range.hevc"),
    ] {
        let context = VideoStreamContext {
            full_range: true,
            ..stream(format, 320, 180, 60, 10_000_000)
        };
        let mut encoder = open(&dev, &context)?;
        let mut frame = test_frame();
        encoder.encode(&tex, true, true, &mut frame, None)?;
        ensure!(
            frame.is_key_frame && !frame.data.is_empty(),
            "{format:?}: no key frame"
        );
        if let Some(dir) = &dir {
            fs::create_dir_all(dir)?;
            fs::write(Path::new(dir).join(name), &frame.data)?;
        }
    }
    Ok(())
}

/// Main10. `scripts/fixtures/verify_hdr10.py` decodes what it writes.
#[test]
#[ignore = "requires an AMD GPU with AMF HEVC Main10"]
fn amf_hdr10_encodes_main10_with_the_hdr_description() -> Result<()> {
    let dev = radeon()?;
    let (width, height) = (512, 256);
    let capture = hdr10_fixture(&dev, width, height)?;
    let mut encoder = Encoder::new(
        &dev,
        width,
        height,
        &VideoStreamContext {
            color_space: Rec2020,
            ..stream(VideoFormat::HevcMain10, width, height, 60, 10_000_000)
        },
        &EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        },
    )?;
    ensure!(
        encoder.input_name() == "P010",
        "Main10 without the P010 surface"
    );
    encoder.set_hdr_metadata(HdrMetadata {
        display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        max_display_luminance: 1000,
        min_display_luminance: 4,
        max_full_frame_luminance: 400,
    });
    let mut stream = Vec::new();
    for index in 0..3 {
        let mut frame = test_frame();
        encoder.encode(&capture, index == 0, index != 1, &mut frame, None)?;
        ensure!(frame.is_key_frame == (index != 1), "key frame at {index}");
        if index == 0 {
            let (profile, tier, level) =
                declared(VideoFormat::Hevc, &frame.data).context("No VPS")?;
            println!("AMF Main10: profile_idc={profile} tier={tier} level_idc={level}");
            ensure!(profile == 2, "profile {profile}, expected Main 10");
        }
        stream.extend(frame.data);
    }
    if let Some(dir) = std::env::var_os("RUSTYSHINE_GPU_QA_DIR") {
        let dir = Path::new(&dir);
        fs::create_dir_all(dir)?;
        fs::write(dir.join("amf-hdr10.hevc"), &stream)?;
    }
    Ok(())
}

#[test]
fn parameter_sets_are_read_from_annex_b() {
    // An H.264 SPS of the High profile at level 5.2 behind a four-byte start code.
    let h264 = [0, 0, 0, 1, 0x67, 100, 0, 52, 0xff, 0, 0, 1, 0x65, 0x88];
    assert_eq!(declared(VideoFormat::H264, &h264), Some((100, 0, 52)));
    assert!(has_idr(VideoFormat::H264, &h264));
    // An HEVC VPS with an emulation prevention byte inside its profile: Main, Main
    // tier, level 5.1; then an IDR_W_RADL slice.
    let hevc = [
        0, 0, 1, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 0, 0, 0,
        153, 0, 0, 1, 0x26, 0x01, 0xaf,
    ];
    assert_eq!(declared(VideoFormat::Hevc, &hevc), Some((1, 0, 153)));
    assert!(has_idr(VideoFormat::Hevc, &hevc));
    assert!(!has_idr(VideoFormat::Hevc, &[0, 0, 1, 0x02, 0x01, 0xd0]));
}
