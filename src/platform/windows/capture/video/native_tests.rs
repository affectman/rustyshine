//! Offscreen GPU tests use the same encoder as Capture. Desktop capture has separate checks.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use rustyshine_protocol::seam::ColorSpace::{Rec601, Rec709, Rec2020};
use std::{fs, io::Write, path::Path};
mod amf;
mod asynchronous;
mod contention;
mod desktop;
mod reference_invalidation;

#[test]
#[ignore = "requires Windows hardware encoders"]
fn virtual_monitor_uses_preferred_compatible_gpu() -> Result<()> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory1()? };
    let mut candidates = Vec::new();
    for i in 0.. {
        let adapter: IDXGIAdapter1 = match unsafe {
            factory.EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
        } {
            Ok(adapter) => adapter,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(e.into()),
        };
        if let Some(kind) = backend(&adapter) {
            let formats = cached_probe(&adapter)?;
            let desc = unsafe { adapter.GetDesc1()? };
            candidates.push((kind, formats, desc));
        }
    }
    ensure!(
        candidates.iter().any(|(_, formats, _)| !formats.is_empty()),
        "No test encoder"
    );
    for kind in ["auto", "NVENC", "AMF", "Quick Sync"] {
        for format in [
            VideoFormat::H264,
            VideoFormat::Hevc,
            VideoFormat::HevcMain10,
            VideoFormat::Hevc444,
            VideoFormat::Av1,
        ] {
            let expected = candidates.iter().find(|(vendor, formats, _)| {
                (kind == "auto" || kind == vendor.name()) && formats.contains(&format)
            });
            let selected = preferred_encoder_adapter(kind, Some(format));
            if let Some((_, _, expected)) = expected {
                let desc = unsafe { selected?.GetDesc1()? };
                assert_eq!(desc.AdapterLuid, expected.AdapterLuid);
                let name = String::from_utf16_lossy(&desc.Description);
                println!("{kind} {format:?} -> {}", name.trim_end_matches('\0'));
            } else {
                assert!(selected.is_err());
            }
        }
        let formats = supported_codecs(None, kind, false);
        for format in formats {
            preferred_encoder_adapter(kind, Some(format))?;
        }
    }
    Ok(())
}

fn device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> {
    unsafe {
        let mut dev = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        dev.context("D3D11 device")
    }
}
pub(in crate::platform::windows) fn texture(
    dev: &ID3D11Device,
    w: u32,
    h: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let mut tex = None;
        dev.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut tex),
        )?;
        tex.context("QA texture")
    }
}
pub(in crate::platform::windows) fn readback(
    dev: &ID3D11Device,
    tex: &ID3D11Texture2D,
) -> Result<Vec<u8>> {
    unsafe {
        let mut desc = Default::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging = None;
        dev.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.context("QA staging texture")?;
        let ctx = dev.GetImmediateContext()?;
        ctx.CopyResource(&staging, tex);
        let (rows, width) = match desc.Format {
            DXGI_FORMAT_NV12 => (desc.Height + desc.Height / 2, desc.Width),
            DXGI_FORMAT_P010 => (desc.Height + desc.Height / 2, desc.Width * 2),
            DXGI_FORMAT_B8G8R8A8_UNORM => (desc.Height, desc.Width * 4),
            _ => bail!("unexpected test texture format"),
        };
        let mut map = Default::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut bytes = Vec::with_capacity((rows * width) as usize);
        if !map.pData.is_null() && map.RowPitch >= width {
            for row in 0..rows as usize {
                bytes.extend_from_slice(std::slice::from_raw_parts(
                    map.pData.cast::<u8>().add(row * map.RowPitch as usize),
                    width as usize,
                ));
            }
        }
        ctx.Unmap(&staging, 0);
        ensure!(!bytes.is_empty(), "Empty staging texture");
        Ok(bytes)
    }
}
fn open(dev: &ID3D11Device, stream: &VideoStreamContext) -> Result<Encoder> {
    Encoder::new(
        dev,
        320,
        180,
        stream,
        &EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        },
    )
}
fn test_frame() -> EncodedFrame {
    let now = Instant::now();
    EncodedFrame {
        reference: None,
        queue_trace: None,
        desktop_trace: None,
        data: Vec::new(),
        is_key_frame: false,
        capture_ts: now,
        ready_ts: now,
        queued_ts: now,
        desktop_updated: true,
        present_lag: None,
    }
}

fn resources(adapter: &IDXGIAdapter3) -> Result<(u32, u64)> {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut handles = 0;
    let mut memory = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    unsafe {
        GetProcessHandleCount(GetCurrentProcess(), &mut handles)?;
        adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut memory)?;
    }
    Ok((handles, memory.CurrentUsage))
}

#[test]
#[ignore = "requires a Windows D3D11 video processor and hardware encoder"]
fn offscreen_rec2020_matches_driver_capability() -> Result<()> {
    let adapters = adapters()?;
    ensure!(!adapters.is_empty(), "No hardware encoder exercised");
    for adapter in adapters {
        let dev = device(&adapter)?;
        let video = dev.cast::<ID3D11VideoDevice>()?;
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let formats = unsafe {
            video.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                OutputFrameRate: rate,
                InputWidth: 320,
                InputHeight: 180,
                OutputWidth: 320,
                OutputHeight: 180,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            })?
        };
        for full in [false, true] {
            let yuv = if full {
                DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020
            } else {
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020
            };
            let supports = match formats.cast::<ID3D11VideoProcessorEnumerator1>() {
                Ok(formats) => unsafe {
                    formats
                        .CheckVideoProcessorFormatConversion(
                            DXGI_FORMAT_B8G8R8A8_UNORM,
                            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                            DXGI_FORMAT_NV12,
                            yuv,
                        )?
                        .as_bool()
                },
                Err(_) => false,
            };
            let stream = VideoStreamContext {
                width: 320,
                height: 180,
                fps: 60,
                bitrate: 2_000_000,
                video_format: VideoFormat::H264,
                color_space: Rec2020,
                full_range: full,
                ..Default::default()
            };
            let name = format!("{} BT.2020 SDR full={full}", backend(&adapter).unwrap());
            // First verify H.264 on the device, so an unrelated missing driver cannot masquerade as a color rejection.
            ensure!(Encoder::mask(&dev)? & 1 != 0, "missing H.264 on {name}");
            if supports {
                profile(&dev, &stream, None, &name)?;
            } else {
                ensure!(
                    open(&dev, &stream).is_err(),
                    "{name} accepted an unsupported conversion"
                );
            }
            println!("{name} supported={supports}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires an actual Windows GPU and hardware encoder"]
fn offscreen_encoder_reopens() -> Result<()> {
    let mut vendors = std::collections::HashSet::new();
    for adapter in adapters()? {
        let vendor = backend(&adapter).context("Unknown encoder")?;
        if !vendors.insert(vendor) {
            continue;
        }
        let dev = device(&adapter)?;
        let usage = adapter.cast::<IDXGIAdapter3>()?;
        let tex = texture(&dev, 320, 180)?;
        let ctx = unsafe { dev.GetImmediateContext()? };
        let data = scene(0);
        unsafe { ctx.UpdateSubresource(&tex, 0, None, data.as_ptr().cast(), 320 * 4, 0) };
        let mask = Encoder::mask(&dev)?;
        for cycle in 0..=100 {
            let stream = VideoStreamContext {
                width: 320,
                height: 180,
                fps: 60,
                bitrate: 2_000_000,
                video_format: if cycle % 2 == 1 && mask & 2 != 0 {
                    VideoFormat::Hevc
                } else {
                    VideoFormat::H264
                },
                ..Default::default()
            };
            let mut encoder = open(&dev, &stream)?;
            let invalid = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
                Type: 2,
                Width: 16,
                Height: 16,
                Pitch: 1,
                ..Default::default()
            };
            ensure!(
                encoder
                    .pointer(
                        Some(&DXGI_OUTDUPL_POINTER_POSITION::default()),
                        &invalid,
                        &[0; 16]
                    )
                    .is_err(),
                "Accepted invalid cursor pitch on {vendor}"
            );
            let mut frame = test_frame();
            encoder.encode(&tex, true, true, &mut frame, None)?;
            ensure!(
                frame.is_key_frame && !frame.data.is_empty(),
                "Lost IDR on cycle {cycle}"
            );
            drop(encoder);
            if cycle % 25 == 0 {
                unsafe { ctx.Flush() };
                let (handles, local_bytes) = resources(&usage)?;
                println!("{vendor} cycles={cycle} handles={handles} local_gpu_bytes={local_bytes}");
            }
        }
    }
    ensure!(!vendors.is_empty(), "No hardware encoder exercised");
    Ok(())
}
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC"]
fn nvenc_retargets_bitrate_without_an_idr() -> Result<()> {
    let adapter = adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Nvenc))
        .context("No NVIDIA encoder")?;
    let dev = device(&adapter)?;
    let tex = texture(&dev, 320, 180)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 60,
        bitrate: 8_000_000,
        video_format: VideoFormat::H264,
        ..Default::default()
    };
    let mut encoder = open(&dev, &stream)?;
    // Noise keeps every frame expensive, so the rate controller decides the size.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut run = |encoder: &mut Encoder, frames: usize, first: bool| -> Result<(usize, usize)> {
        let (mut bytes, mut keys) = (0, 0);
        for i in 0..frames {
            let mut data = vec![0u8; 320 * 180 * 4];
            for chunk in data.as_chunks_mut::<8>().0 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                chunk.copy_from_slice(&seed.to_le_bytes());
            }
            unsafe { ctx.UpdateSubresource(&tex, 0, None, data.as_ptr().cast(), 320 * 4, 0) };
            let mut frame = test_frame();
            encoder.encode(&tex, true, first && i == 0, &mut frame, None)?;
            if i >= frames / 2 {
                bytes += frame.data.len();
            }
            keys += usize::from(frame.is_key_frame && !(first && i == 0));
        }
        Ok((bytes, keys))
    };
    let (high, keys) = run(&mut encoder, 60, true)?;
    ensure!(keys == 0, "unexpected IDR before the change");
    ensure!(encoder.set_bitrate(1000)?, "NVENC refused a new bitrate");
    let (low, keys) = run(&mut encoder, 60, false)?;
    ensure!(keys == 0, "the bitrate change forced an IDR");
    println!(
        "NVENC bytes in the last 30 frames: {high} at 8 Mbit/s, {low} at 1 Mbit/s ({:.2}×)",
        low as f64 / high as f64
    );
    ensure!(
        low * 3 < high,
        "bitrate change had no effect: {high} → {low}"
    );
    Ok(())
}

fn scene(i: usize) -> Vec<u8> {
    let mut bytes = vec![0; 320 * 180 * 4];
    for (n, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (n % 320, n / 320);
        *pixel = [
            (x + i * 3) as u8,
            (y + i * 5) as u8,
            ((x ^ y) + i) as u8,
            255,
        ];
    }
    bytes
}
fn profile(
    dev: &ID3D11Device,
    stream: &VideoStreamContext,
    dir: Option<&Path>,
    name: &str,
) -> Result<()> {
    let mut enc = open(dev, stream)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let tex = texture(dev, 320, 180)?;
    let mut frames = Vec::new();
    let mut surface_hashes = Vec::new();
    let mut states = Vec::new();
    let mut timings = Vec::new();
    for i in 0..36 {
        let data = scene(i);
        unsafe {
            ctx.UpdateSubresource(&tex, 0, None, data.as_ptr().cast(), 320 * 4, 0);
        }
        let kind = [1, 2, 4][i / 12];
        let visible = i % 6 != 0;
        let (w, h, pitch) = if kind == 1 { (16, 32, 2) } else { (16, 16, 64) };
        let bytes: Vec<_> = (0..h * pitch).map(|j| (j * 17 + 3) as u8).collect();
        let (x, y) = match i % 6 {
            0 => (0, 0),
            1 => (20, 20),
            2 => (-3, 4),
            3 => (310, 175),
            4 => (350, 180),
            _ => (80, 70),
        };
        let p = DXGI_OUTDUPL_POINTER_POSITION {
            Position: windows::Win32::Foundation::POINT { x, y },
            Visible: visible.into(),
        };
        let shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: kind,
            Width: w,
            Height: h,
            Pitch: pitch,
            ..Default::default()
        };
        enc.pointer(Some(&p), &shape, &bytes)?;
        if i % 12 < 6 {
            let (composed, nv12) = enc.surfaces(&tex, true)?;
            let hash = |t: &ID3D11Texture2D| -> Result<String> {
                Ok(hex::encode(
                    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &readback(dev, t)?)
                        .as_ref(),
                ))
            };
            surface_hashes.push((i, hash(&composed)?, hash(&nv12)?));
        }
        let idr = i == 0 || i == 18;
        let mut frame = test_frame();
        let start = Instant::now();
        enc.encode(&tex, i % 12 != 10, idr, &mut frame, None)?;
        timings.push(start.elapsed().as_micros() as u64);
        ensure!(
            !frame.data.is_empty() && (!idr || frame.is_key_frame),
            "missing bitstream or requested keyframe for {name} at {i}"
        );
        states.push(frame.is_key_frame);
        frames.extend_from_slice(&frame.data);
    }
    if let Some(dir) = dir {
        let suffix = match stream.video_format {
            VideoFormat::H264 => "h264",
            VideoFormat::Hevc | VideoFormat::HevcMain10 | VideoFormat::Hevc444 => "hevc",
            VideoFormat::Av1 => "obu",
        };
        fs::write(dir.join(format!("{name}.{suffix}")), frames)?;
        fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_vec_pretty(
                &serde_json::json!({"surfaces":surface_hashes,"idr":states,"encode_us":timings,"modules":crate::platform::windows::NATIVE_MODULES}),
            )?,
        )?;
    }
    Ok(())
}

#[test]
#[ignore = "requires an NVIDIA GPU with AV1 encoding and NV12 support"]
fn offscreen_nvenc_av1_encodes_forced_keyframes() -> Result<()> {
    let adapter = preferred_encoder_adapter("NVENC", Some(VideoFormat::Av1))?;
    let stream = VideoStreamContext {
        width: 1280,
        height: 720,
        fps: 60,
        bitrate: 10_000_000,
        video_format: VideoFormat::Av1,
        color_space: Rec709,
        ..Default::default()
    };
    let dir = std::env::var_os("RUSTYSHINE_GPU_QA_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        fs::create_dir_all(dir)?;
    }
    profile(
        &device(&adapter)?,
        &stream,
        dir.as_deref(),
        "nvenc-av1-main8",
    )
}

/// An FP16 frame of six grey patches from black to 1000 nits, a red and a green
/// patch, and a small field that alternates 80 and 200 nits.
fn hdr10_fixture(dev: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    let patches = [0, 0x3c00_u16, 0x4100, 0x4a40, 0x5240, 0x57d0];
    let data: Vec<_> = (0..width * height)
        .flat_map(|p| {
            let x = p % width;
            let y = p / width;
            if (16..32).contains(&x) && (16..24).contains(&y) {
                // Alternate 80 and 200 nits within each derivative quad.
                [patches[1 + (x % 2) as usize]; 3]
            } else {
                match x / 64 {
                    i @ 0..=5 => [patches[i as usize]; 3],
                    6 => [0x3c00, 0, 0],
                    _ => [0, 0x3c00, 0],
                }
            }
            .into_iter()
            .chain([0x3c00])
        })
        .collect();
    let mut capture = None;
    // SAFETY: The initialization buffer contains width*height FP16 RGBA pixels.
    unsafe {
        dev.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            },
            Some(&D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                SysMemPitch: width * 8,
                ..Default::default()
            }),
            Some(&mut capture),
        )?;
    }
    capture.context("FP16 HDR10 fixture texture")
}

#[test]
#[ignore = "requires an NVIDIA GPU with P010 and HEVC Main10"]
fn offscreen_nvenc_hdr10_preserves_pq_luminance_and_chroma() -> Result<()> {
    let adapter = preferred_encoder_adapter("NVENC", Some(VideoFormat::HevcMain10))?;
    let desc = unsafe { adapter.GetDesc1()? };
    println!(
        "{name}",
        name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0')
    );
    match displays() {
        Ok(outputs) => println!(
            "Active HDR10 outputs: {}",
            outputs
                .iter()
                .filter(|display| output_hdr(&display.output).is_ok())
                .count()
        ),
        Err(error) => println!("Active HDR10 outputs unavailable: {error:#}"),
    }
    let dev = device(&adapter)?;
    let (width, height) = (512, 256);
    let capture = hdr10_fixture(&dev, width, height)?;
    let stream = VideoStreamContext {
        width,
        height,
        fps: 60,
        bitrate: 10_000_000,
        video_format: VideoFormat::HevcMain10,
        color_space: Rec2020,
        ..Default::default()
    };
    let mut enc = Encoder::new(
        &dev,
        width,
        height,
        &stream,
        &EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        },
    )?;
    enc.set_hdr_metadata(HdrMetadata {
        display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        max_display_luminance: 1000,
        min_display_luminance: 4,
        max_full_frame_luminance: 400,
    });
    let (_, converted) = enc.surfaces(&capture, true)?;
    let p010 = readback(&dev, &converted)?;
    let word = |data: &[u8], i: u32| {
        let first = i as usize * 2;
        u16::from_le_bytes(data[first..first + 2].try_into().unwrap())
    };
    for (patch, expected) in [64_u16, 490, 571, 723, 855, 940].into_iter().enumerate() {
        let center = patch as u32 * 64 + 32;
        let y = word(&p010, width * height / 2 + center);
        let cb = word(&p010, width * height + width * height / 4 + center);
        let cr = word(&p010, width * height + width * height / 4 + center + 1);
        assert_eq!((y & 63, cb & 63, cr & 63), (0, 0, 0));
        assert!(
            (y >> 6).abs_diff(expected) <= 1,
            "patch {patch}: {} versus {expected}",
            y >> 6
        );
        assert_eq!((cb >> 6, cr >> 6), (512, 512));
    }
    // For the constant 80-nit patch, an ideal 10-bit PQ code is 489.61.
    // A full dither tile must retain that fractional level on average.
    let mut lower_codes = 0;
    for y in 32..36 {
        for x in 80..84 {
            let code = word(&p010, y * width + x);
            assert_eq!(code & 63, 0);
            match code >> 6 {
                489 => lower_codes += 1,
                490 => {}
                value => panic!("Unexpected HDR dither code {value}"),
            }
        }
    }
    assert_eq!(lower_codes, 6);
    // The steep 80/200-nit edge rounds to the original codes without dither.
    for y in 16..24 {
        for x in 16..32 {
            assert_eq!(
                word(&p010, y * width + x) >> 6,
                if x % 2 == 0 { 490 } else { 571 }
            );
        }
    }
    let mut pointer = DXGI_OUTDUPL_POINTER_POSITION {
        Position: windows::Win32::Foundation::POINT { x: 348, y: 64 },
        Visible: true.into(),
    };
    let shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        Type: 1,
        Width: 2,
        Height: 2,
        Pitch: 1,
        ..Default::default()
    };
    enc.pointer(Some(&pointer), &shape, &[128, 0])?;
    let (_, with_cursor) = enc.surfaces(&capture, true)?;
    let cursor = readback(&dev, &with_cursor)?;
    assert_eq!(
        word(&cursor, width * 64 + 348) >> 6,
        940,
        "transparent cursor changed HDR luminance"
    );
    assert_eq!(
        word(&cursor, width * 64 + 349) >> 6,
        64,
        "black cursor was not composed"
    );
    pointer.Visible = false.into();
    enc.pointer(Some(&pointer), &shape, &[])?;
    let mut stream = Vec::new();
    for index in 0..3 {
        let mut frame = test_frame();
        enc.encode(&capture, index == 0, index != 1, &mut frame, None)?;
        assert_eq!(frame.is_key_frame, index != 1);
        assert!(!frame.data.is_empty());
        stream.extend(frame.data);
    }
    if let Some(dir) = std::env::var_os("RUSTYSHINE_GPU_QA_DIR") {
        let dir = Path::new(&dir);
        fs::create_dir_all(dir)?;
        fs::write(dir.join("nvenc-hdr10.hevc"), &stream)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires an active HDR10 display on the NVIDIA adapter"]
fn desktop_hdr10_uses_fp16_and_produces_an_idr() -> Result<()> {
    let (display, metadata) = displays()?
        .into_iter()
        .filter(|display| backend(&display.adapter) == Some(EncoderKind::Nvenc))
        .find_map(|display| {
            output_hdr(&display.output)
                .ok()
                .map(|metadata| (display, metadata))
        })
        .context("No active HDR10 output on the NVIDIA adapter")?;
    let options = VideoStreamContext {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate: 18_000_000,
        video_format: VideoFormat::HevcMain10,
        color_space: Rec2020,
        windows_encoder: "NVENC".into(),
        ..Default::default()
    };
    let mut capture = Capture::new(&display.name, &options, false)?;
    let source = capture.source_name();
    assert!(matches!(source, "DXGI" | "Windows Graphics Capture"));
    assert_eq!(capture.hdr_metadata(), Some(metadata));
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Some(frame) = capture.next(true)? {
            ensure!(
                frame.is_key_frame && !frame.data.is_empty(),
                "HDR capture did not produce an IDR"
            );
            // The host validates the source at startup and transfers it to the video worker.
            let worker_frame = std::thread::spawn(move || capture.next(true))
                .join()
                .map_err(|_| anyhow::anyhow!("HDR video worker panicked"))??
                .context("HDR video worker did not encode a frame")?;
            ensure!(
                worker_frame.is_key_frame && !worker_frame.data.is_empty(),
                "HDR video worker did not produce an IDR"
            );
            println!(
                "Captured HDR10 through {source} and encoded IDRs with NVENC before and after the video worker handoff"
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    anyhow::bail!("No frame from the active HDR10 output")
}
#[test]
#[ignore = "requires an actual Windows GPU and hardware encoder"]
fn offscreen_hardware_parity() -> Result<()> {
    let dir = std::env::var_os("RUSTYSHINE_GPU_QA_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        fs::create_dir_all(dir)?;
    }
    let mut tested = 0;
    for (i, adapter) in adapters()?.iter().enumerate() {
        let vendor = backend(adapter).unwrap();
        let dev = device(adapter)?;
        let mask = Encoder::mask(&dev)?;
        ensure!(mask & 1 != 0, "missing H.264 on {vendor}");
        for (codec, w, h, fps, full, matrix) in [
            (VideoFormat::H264, 320, 180, 60, false, Rec601),
            (VideoFormat::H264, 1920, 1080, 60, true, Rec709),
            (VideoFormat::H264, 2560, 1440, 120, false, Rec709),
            (VideoFormat::Hevc, 2560, 1440, 120, false, Rec709),
        ] {
            if codec == VideoFormat::Hevc && mask & 2 == 0 {
                continue;
            }
            let stream = VideoStreamContext {
                width: w,
                height: h,
                fps,
                bitrate: 30_000_000,
                video_format: codec,
                full_range: full,
                color_space: matrix,
                ..Default::default()
            };
            let name = format!("{i}-{vendor}-{codec:?}-{w}x{h}-{fps}");
            profile(&dev, &stream, dir.as_deref(), &name).with_context(|| name.clone())?;
            tested += 1;
            writeln!(std::io::stdout(), "passed {name}")?;
        }
    }
    ensure!(tested > 0, "No hardware encoder exercised");
    Ok(())
}
