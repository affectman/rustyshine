//! Reference frame invalidation on the physical NVENC, checked by an independent decoder.
//!
//! The encoder stream loses three frames as a lossy network would. The host then
//! invalidates them, and the next frame must decode from the frames before the loss
//! alone. `scripts/fixtures/verify_rfi.py` decodes the stream twice, with and without
//! the lost frames: after recovery both decodes must be pixel-identical. A control
//! stream that skips the invalidation must differ, which shows the check can fail.
use super::asynchronous::{nvidia, options};
use super::*;

const W: u32 = 640;
const H: u32 = 360;
const FRAMES: usize = 90;
/// Frames the client never receives.
const LOST: std::ops::RangeInclusive<usize> = 40..=42;

/// The picture as a desktop in HDR gives it: linear scRGB in half floats, up to 400 nits.
fn hdr(pixels: &[u32]) -> Vec<u16> {
    let half = |code: u32| {
        let bits = ((code & 255) as f32 / 51.0).to_bits();
        if bits == 0 {
            0
        } else {
            (((bits >> 23) - 112) << 10 | (bits >> 13) & 0x3ff) as u16
        }
    };
    pixels
        .iter()
        .flat_map(|&p| [half(p >> 16), half(p >> 8), half(p), 0x3c00])
        .collect()
}

fn picture(index: usize) -> Vec<u32> {
    (0..W * H)
        .map(|i| {
            let (x, y) = ((i % W) as usize + index * 7, (i / W) as usize);
            let tile = ((x / 16) ^ (y / 16)) & 31;
            let block = (x / 64 + index).is_multiple_of(5) && (y / 48) % 3 == 1;
            let (r, g, b) = if block {
                (240, 40, 90)
            } else {
                (
                    (x + tile * 4) & 255,
                    (y * 2 + tile * 3) & 255,
                    (x / 2 + y / 3) & 255,
                )
            };
            0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32
        })
        .collect()
}

#[derive(serde::Serialize)]
struct Unit {
    index: usize,
    offset: usize,
    len: usize,
    key: bool,
    lost: bool,
}

#[derive(serde::Serialize)]
struct Manifest {
    codec: &'static str,
    width: u32,
    height: u32,
    ten_bits: bool,
    invalidated: bool,
    first_after_loss: usize,
    units: Vec<Unit>,
}

fn encode(dev: &ID3D11Device, format: VideoFormat, invalidate: bool, dir: &Path) -> Result<()> {
    // SAFETY: the device is alive; the immediate context is reference counted.
    let ctx = unsafe { dev.GetImmediateContext()? };
    let ten_bits = format == VideoFormat::HevcMain10;
    let (input, _) = open::create_frame_texture(dev, W, H, ten_bits)?;
    let stream = VideoStreamContext {
        width: W,
        height: H,
        fps: 60,
        bitrate: 8_000_000,
        video_format: format,
        color_space: if ten_bits { Rec2020 } else { Rec709 },
        many_references: true,
        ..Default::default()
    };
    let mut encoder = StreamEncoder::open(dev, W, H, &stream, &options(), false)?;
    ensure!(
        matches!(encoder, StreamEncoder::Sync(_)),
        "Expected the synchronous encoder"
    );
    let mut bitstream = Vec::new();
    let mut units = Vec::new();
    let mut first_lost = None;
    for index in 0..FRAMES {
        let StreamEncoder::Sync(sync) = &mut encoder else {
            bail!("Expected the synchronous encoder");
        };
        if index == LOST.end() + 1 && invalidate {
            let stamp = first_lost.context("No reference stamp for the lost frame")?;
            ensure!(
                sync.invalidate_references(stamp)?,
                "NVENC refused to invalidate the lost frames"
            );
        }
        let pixels = picture(index);
        let deep = ten_bits.then(|| hdr(&pixels));
        let (data, stride) = match &deep {
            Some(deep) => (deep.as_ptr().cast(), W * 8),
            None => (pixels.as_ptr().cast(), W * 4),
        };
        // SAFETY: The source holds a complete image in the texture's format with the given
        // row stride.
        unsafe { ctx.UpdateSubresource(&input, 0, None, data, stride, 0) };
        let mut frame = test_frame();
        sync.encode(&input, true, index == 0, &mut frame, None)?;
        ensure!(!frame.data.is_empty(), "Empty frame {index}");
        if index == *LOST.start() {
            first_lost = Some(
                frame
                    .reference
                    .context("NVENC returned no reference stamp")?
                    .stamp,
            );
        }
        if index > 0 {
            // Recovery must not cost an IDR: that is the point of the feature.
            ensure!(!frame.is_key_frame, "Frame {index} became a keyframe");
        }
        units.push(Unit {
            index,
            offset: bitstream.len(),
            len: frame.data.len(),
            key: frame.is_key_frame,
            lost: LOST.contains(&index),
        });
        bitstream.extend_from_slice(&frame.data);
    }
    let codec = if format == VideoFormat::H264 {
        "h264"
    } else {
        "hevc"
    };
    let name = format!(
        "rfi-{codec}{}-{}",
        if ten_bits { "-main10" } else { "" },
        if invalidate { "invalidated" } else { "control" }
    );
    fs::write(dir.join(format!("{name}.bin")), &bitstream)?;
    fs::write(
        dir.join(format!("{name}.json")),
        serde_json::to_vec_pretty(&Manifest {
            codec,
            width: W,
            height: H,
            ten_bits,
            invalidated: invalidate,
            first_after_loss: LOST.end() + 1,
            units,
        })?,
    )?;
    Ok(())
}

#[test]
#[ignore = "requires NVIDIA WDDM hardware and a directory for independent decoding"]
fn nvenc_reference_invalidation_recovers_without_lost_frames() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("RUSTYSHINE_GPU_QA_DIR").context("RUSTYSHINE_GPU_QA_DIR is missing")?,
    );
    fs::create_dir_all(&dir)?;
    let dev = device(&nvidia()?)?;
    for format in [
        VideoFormat::H264,
        VideoFormat::Hevc,
        VideoFormat::HevcMain10,
    ] {
        for invalidate in [true, false] {
            encode(&dev, format, invalidate, &dir)?;
        }
    }
    Ok(())
}
