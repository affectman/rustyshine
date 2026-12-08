#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use crate::platform::windows::capture::ports::AsyncEncoder;

pub(super) fn options() -> EncoderOptions {
    EncoderOptions {
        preset: 3,
        passes: PassMode::Auto,
        spatial_aq: None,
        vbv_increase: 0,
    }
}
pub(super) fn nvidia() -> Result<IDXGIAdapter1> {
    adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Nvenc))
        .context("NVIDIA test adapter unavailable")
}

#[test]
#[ignore = "requires NVIDIA WDDM hardware and a directory for independent HEVC decoding"]
fn offscreen_nvenc_hevc444_preserves_single_pixel_chroma() -> Result<()> {
    use rustyshine_protocol::seam::NvencInput;

    let dir = std::path::PathBuf::from(
        std::env::var_os("RUSTYSHINE_GPU_QA_DIR").context("RUSTYSHINE_GPU_QA_DIR is missing")?,
    );
    fs::create_dir_all(&dir)?;
    let adapter = nvidia()?;
    assert!(cached_probe(&adapter)?.contains(&VideoFormat::Hevc444));
    let dev = device(&adapter)?;
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 60,
        bitrate: 10_000_000,
        video_format: VideoFormat::Hevc444,
        color_space: Rec709,
        nvenc_input: NvencInput::Bgra,
        ..Default::default()
    };
    let pixels = texture(&dev, stream.width, stream.height)?;
    let alternating: Vec<u32> = (0..stream.width * stream.height)
        .map(|i| if i % 2 == 0 { 0xffff0000 } else { 0xff0000ff })
        .collect();
    // SAFETY: The source contains a complete BGRA image with the given row stride.
    unsafe {
        dev.GetImmediateContext()?.UpdateSubresource(
            &pixels,
            0,
            None,
            alternating.as_ptr().cast(),
            stream.width * 4,
            0,
        );
    }
    let StreamEncoder::Async(mut encoder) =
        StreamEncoder::open(&dev, stream.width, stream.height, &stream, &options(), true)?
    else {
        bail!("HEVC 4:4:4 did not open the BGRA encoder");
    };
    assert_eq!(encoder.input_name(), "BGRA");
    let mut profiler = StageProfiler::default();
    let mut output = Vec::new();
    for idr in [true, false, true] {
        encoder.submit(&pixels, true, idr, test_frame(), None, &mut profiler, "QA")?;
        let frame = encoder.receive(&mut profiler)?;
        assert!(!frame.data.is_empty());
        assert_eq!(frame.is_key_frame, idr);
        output.extend_from_slice(&frame.data);
    }
    fs::write(dir.join("nvenc-hevc-444.hevc"), output)?;
    Ok(())
}

#[test]
#[ignore = "requires NVIDIA WDDM hardware and a directory for independent HEVC decoding"]
fn bgra_pilot_colour_matrix_samples() -> Result<()> {
    let dir = std::path::PathBuf::from(
        std::env::var_os("RUSTYSHINE_GPU_QA_DIR").context("RUSTYSHINE_GPU_QA_DIR is missing")?,
    );
    fs::create_dir_all(&dir)?;
    let dev = device(&nvidia()?)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let width = 2560;
    let height = 1600;
    let pixels = texture(&dev, width, height)?;
    let colors = [
        0xff000000u32,
        0xffffffff,
        0xffff0000,
        0xff00ff00,
        0xff0000ff,
        0xff00ffff,
        0xffff00ff,
        0xffffff00,
    ];
    let data: Vec<_> = (0..width * height)
        .map(|i| colors[(i % width / (width / 8)) as usize])
        .collect();
    unsafe { ctx.UpdateSubresource(&pixels, 0, None, data.as_ptr().cast(), width * 4, 0) };
    for color_space in [Rec601, Rec709] {
        for full_range in [false, true] {
            let stream = VideoStreamContext {
                width,
                height,
                fps: 120,
                bitrate: 62_000_000,
                video_format: VideoFormat::Hevc,
                full_range,
                color_space,
                ..Default::default()
            };
            for bgra in [false, true] {
                let mut encoder = if bgra {
                    AsyncEncoder::open_bgra(&dev, &stream, &options())?
                } else {
                    AsyncEncoder::open(&dev, width, height, &stream, &options())?
                };
                let mut profiler = StageProfiler::default();
                encoder.submit(&pixels, true, true, test_frame(), None, &mut profiler, "QA")?;
                let frame = encoder.receive(&mut profiler)?;
                assert!(frame.is_key_frame && !frame.data.is_empty());
                fs::write(
                    dir.join(format!(
                        "matrix-{color_space:?}-{full_range}-{}.hevc",
                        encoder.input_name()
                    )),
                    frame.data,
                )?;
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires NVIDIA WDDM hardware with HEVC BGRA support"]
fn bgra_pilot_registers_distinct_surfaces_and_preserves_idr_order() -> Result<()> {
    use rustyshine_protocol::seam::{NvencInput, NvencNv12};

    let dev = device(&nvidia()?)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let pixels = texture(&dev, 2560, 1600)?;
    let stream = VideoStreamContext {
        width: 2560,
        height: 1600,
        fps: 120,
        bitrate: 62_000_000,
        video_format: VideoFormat::Hevc,
        nvenc_input: NvencInput::Bgra,
        ..Default::default()
    };
    for (path, name, asynchronous) in [
        (NvencNv12::VideoProcessor, "NV12", false),
        (NvencNv12::AsyncVideoProcessor, "NV12", true),
        (NvencNv12::Shader, "NV12-shader", true),
    ] {
        let nv12 = StreamEncoder::open(
            &dev,
            stream.width,
            stream.height,
            &VideoStreamContext {
                nvenc_input: NvencInput::Nv12,
                nvenc_nv12: path,
                ..stream.clone()
            },
            &options(),
            true,
        )?;
        assert_eq!(nv12.input_name(), name, "{path:?}");
        assert_eq!(
            matches!(nv12, StreamEncoder::Async(_)),
            asynchronous,
            "{path:?}"
        );
    }
    let StreamEncoder::Async(mut encoder) =
        StreamEncoder::open(&dev, stream.width, stream.height, &stream, &options(), true)?
    else {
        bail!("Expected asynchronous NVIDIA encoder");
    };
    assert_eq!(encoder.input_name(), "BGRA");
    let fallback = StreamEncoder::open(
        &dev,
        stream.width,
        stream.height,
        &VideoStreamContext {
            width: 1920,
            height: 1080,
            ..stream.clone()
        },
        &options(),
        true,
    )?;
    assert_eq!(fallback.input_name(), "NV12");
    drop(fallback);
    // A scaled stream cannot use BGRA; the fallback follows the NV12 setting.
    let fallback = StreamEncoder::open(
        &dev,
        stream.width,
        stream.height,
        &VideoStreamContext {
            width: 1920,
            height: 1080,
            nvenc_nv12: NvencNv12::Shader,
            ..stream.clone()
        },
        &options(),
        true,
    )?;
    assert_eq!(fallback.input_name(), "NV12-shader");
    drop(fallback);

    let mut profiler = StageProfiler::default();
    let mut output = Vec::new();
    let mut pending = std::collections::VecDeque::new();
    let colors = [
        0xff000000, 0xffffffff, 0xffff0000, 0xff00ff00, 0xff0000ff, 0xff00ffff, 0xffff00ff,
        0xffffff00,
    ];
    let mut data = vec![0u32; (stream.width * stream.height) as usize];
    for i in 0..32 {
        let changed = i % 3 != 1;
        if changed {
            for (index, pixel) in data.iter_mut().enumerate() {
                let x = index % stream.width as usize;
                *pixel = colors[(x / 320 + i) % colors.len()];
            }
            unsafe {
                ctx.UpdateSubresource(&pixels, 0, None, data.as_ptr().cast(), stream.width * 4, 0)
            };
        }
        let idr = i == 0 || i == 16;
        let mut frame = test_frame();
        frame.desktop_updated = changed;
        pending.push_back((frame.capture_ts, changed, idr));
        encoder.submit(&pixels, changed, idr, frame, None, &mut profiler, "QA")?;
        if encoder.pending() == 2 || i == 31 {
            let frame = encoder.receive(&mut profiler)?;
            assert_eq!(
                Some((frame.capture_ts, frame.desktop_updated, frame.is_key_frame)),
                pending.pop_front()
            );
            ensure!(!frame.data.is_empty(), "Empty BGRA frame");
            output.extend_from_slice(&frame.data);
        }
    }
    while encoder.pending() != 0 {
        let frame = encoder.receive(&mut profiler)?;
        assert_eq!(
            Some((frame.capture_ts, frame.desktop_updated, frame.is_key_frame)),
            pending.pop_front()
        );
        ensure!(!frame.data.is_empty(), "Empty BGRA frame");
        output.extend_from_slice(&frame.data);
    }
    assert!(pending.is_empty());
    if let Some(dir) = std::env::var_os("RUSTYSHINE_GPU_QA_DIR") {
        let dir = std::path::PathBuf::from(dir);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("bgra-pilot.hevc"), output)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires Windows WDDM and NVIDIA asynchronous encoding"]
fn async_nvenc_parity_and_teardown() -> Result<()> {
    let adapter = nvidia()?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let tex = texture(&dev, 320, 180)?;
    let mut profiler = StageProfiler::default();
    let qa = std::env::var_os("RUSTYSHINE_GPU_QA_DIR").map(std::path::PathBuf::from);
    for (format, suffix) in [(VideoFormat::H264, "h264"), (VideoFormat::Hevc, "hevc")] {
        let stream = VideoStreamContext {
            width: 320,
            height: 180,
            fps: 120,
            bitrate: 4_000_000,
            video_format: format,
            ..Default::default()
        };
        let mut control = open(&dev, &stream)?;
        let mut candidate = AsyncEncoder::open(&dev, 320, 180, &stream, &options())?;
        let mut expected = std::collections::VecDeque::new();
        let mut outputs = [Vec::new(), Vec::new()];
        let mut collect =
            |candidate: &mut AsyncEncoder,
             expected: &mut std::collections::VecDeque<(Instant, bool, bool, Vec<u8>)>,
             profiler: &mut StageProfiler|
             -> Result<()> {
                let frame = candidate.receive(profiler)?;
                let (ts, desktop, key, bytes) = expected.pop_front().unwrap();
                assert_eq!(
                    (frame.capture_ts, frame.desktop_updated, frame.is_key_frame),
                    (ts, desktop, key)
                );
                assert!(frame.ready_ts >= ts && !frame.data.is_empty());
                ensure!(
                    frame.data == bytes,
                    "Encoded frame differs from synchronous control at source timestamp {ts:?}"
                );
                outputs[0].extend(bytes);
                outputs[1].extend(frame.data);
                Ok(())
            };
        for i in 0..60 {
            let desktop = i % 8 == 0;
            let pointer = i % 8 < 5;
            if desktop {
                unsafe {
                    ctx.UpdateSubresource(&tex, 0, None, scene(i).as_ptr().cast(), 320 * 4, 0)
                };
            }
            if pointer {
                let pos = DXGI_OUTDUPL_POINTER_POSITION {
                    Position: windows::Win32::Foundation::POINT {
                        x: [8, -4, 312, 110, 0][i % 8],
                        y: if i % 8 == 2 { 175 } else { 12 },
                    },
                    Visible: (i % 8 != 4).into(),
                };
                let shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
                    Type: 2,
                    Width: 16,
                    Height: 16,
                    Pitch: 64,
                    ..Default::default()
                };
                let pixels = [0xce; 16 * 16 * 4];
                control.pointer(Some(&pos), &shape, &pixels)?;
                candidate.pointer(Some(&pos), &shape, &pixels)?;
            }
            let idr = i == 0 || i == 25;
            let mut reference = test_frame();
            reference.desktop_updated = desktop;
            let mut frame = test_frame();
            frame.desktop_updated = desktop;
            let ts = frame.capture_ts;
            control.encode(&tex, desktop || pointer, idr, &mut reference, None)?;
            ensure!(!idr || reference.is_key_frame, "Missing reference IDR");
            candidate.submit(
                &tex,
                desktop || pointer,
                idr,
                frame,
                profiler.begin(&ctx),
                &mut profiler,
                "QA",
            )?;
            expected.push_back((ts, desktop, reference.is_key_frame, reference.data));
            if candidate.pending() == 2 {
                collect(&mut candidate, &mut expected, &mut profiler)?;
            }
        }
        while candidate.pending() > 0 {
            collect(&mut candidate, &mut expected, &mut profiler)?;
        }
        assert!(expected.is_empty());
        if let Some(dir) = &qa {
            fs::create_dir_all(dir)?;
            for (mode, bytes) in ["sync", "async"].into_iter().zip(outputs) {
                fs::write(dir.join(format!("{mode}.{suffix}")), bytes)?;
            }
        }
    }
    let usage = adapter.cast::<IDXGIAdapter3>()?;
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 120,
        bitrate: 2_000_000,
        ..Default::default()
    };
    let mut baseline = None;
    for cycle in 0..26 {
        let mut candidate = AsyncEncoder::open(&dev, 320, 180, &stream, &options())?;
        for i in 0..2 {
            candidate.submit(&tex, true, i == 0, test_frame(), None, &mut profiler, "QA")?;
        }
        candidate.mark_backpressure();
        assert!(
            candidate.take_discontinuity().is_none(),
            "a fresh picture must stay in the pipeline"
        );
        drop(candidate);
        unsafe { ctx.Flush() };
        if cycle == 0 || cycle == 25 {
            let current = resources(&usage)?;
            println!(
                "cancel cycle={cycle} handles={} gpu_bytes={}",
                current.0, current.1
            );
            if let Some((handles, bytes)) = baseline {
                ensure!(
                    current.0 <= handles + 8 && current.1 <= bytes + 8 * 1024 * 1024,
                    "Resources grew across 25 cancellations"
                );
            }
            baseline = Some(current);
        }
    }
    let mut stale = AsyncEncoder::open(&dev, 320, 180, &stream, &options())?;
    stale.submit(&tex, true, true, test_frame(), None, &mut profiler, "QA")?;
    let budget = stale.period() * 3 + Duration::from_millis(5);
    let started = Instant::now();
    while started.elapsed() <= budget {
        std::thread::sleep(Duration::from_millis(1));
    }
    stale.mark_backpressure();
    assert!(
        stale.take_discontinuity().is_some(),
        "a picture older than three periods requires an IDR"
    );
    assert!(stale.take_discontinuity().is_none());
    drop(stale);
    Ok(())
}

// Both paths use the same changing BGRA texture, P3, bitrate and NV12 output size.
// Saturated runs expose throughput and the latency cost of allowing two outstanding inputs.
#[test]
#[ignore = "RTX throughput and latency measurement; run serialized in release"]
fn async_nvenc_benchmark() -> Result<()> {
    const COUNT: usize = 360;
    let dev = device(&nvidia()?)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let tex = texture(&dev, 320, 180)?;
    let scenes: Vec<_> = (0..32).map(scene).collect();
    for (width, height) in [(2560, 1600), (3840, 2160)] {
        let stream = VideoStreamContext {
            width,
            height,
            fps: 120,
            bitrate: 62_000_000,
            video_format: VideoFormat::Hevc,
            ..Default::default()
        };
        let mut profiler = StageProfiler::default();
        for paced in [false, true] {
            for asynchronous in [false, true, true, false] {
                // The asynchronous video processor is a setting since the presets.
                let stream = VideoStreamContext {
                    nvenc_nv12: if asynchronous {
                        rustyshine_protocol::seam::NvencNv12::AsyncVideoProcessor
                    } else {
                        rustyshine_protocol::seam::NvencNv12::VideoProcessor
                    },
                    ..stream.clone()
                };
                let mut encoder =
                    StreamEncoder::open(&dev, 320, 180, &stream, &options(), asynchronous)?;
                assert_eq!(
                    matches!(encoder, StreamEncoder::Async(_)),
                    asynchronous,
                    "Unexpected synchronous fallback"
                );
                let start = Instant::now();
                let mut submitted = 0;
                let mut latency = Vec::new();
                let mut overlap = 0;
                while latency.len() < COUNT {
                    if let StreamEncoder::Async(enc) = &mut encoder {
                        if submitted == COUNT
                            || enc.pending() == 2
                            || (paced && enc.wait_for_work()?)
                        {
                            let frame = enc.receive(&mut profiler)?;
                            latency.push((frame.ready_ts - frame.capture_ts).as_micros());
                            continue;
                        }
                        if paced {
                            enc.advance_clock();
                        }
                        overlap += usize::from(enc.pending() > 0);
                    } else if paced {
                        let due = start + Duration::from_secs_f64(submitted as f64 / 120.0);
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                    let mut frame = test_frame();
                    unsafe {
                        ctx.UpdateSubresource(
                            &tex,
                            0,
                            None,
                            scenes[submitted % scenes.len()].as_ptr().cast(),
                            320 * 4,
                            0,
                        )
                    };
                    match &mut encoder {
                        StreamEncoder::Sync(enc) => {
                            enc.encode(&tex, true, submitted == 0, &mut frame, None)?;
                            latency.push(frame.capture_ts.elapsed().as_micros());
                        }
                        StreamEncoder::Async(enc) => enc.submit(
                            &tex,
                            true,
                            submitted == 0,
                            frame,
                            None,
                            &mut profiler,
                            "QA",
                        )?,
                    }
                    submitted += 1;
                }
                let fps = COUNT as f64 / start.elapsed().as_secs_f64();
                latency.sort_unstable();
                println!(
                    "size={width}x{height} paced={paced} async={asynchronous} frames={COUNT} overlap={overlap} fps={fps:.2} p50_us={} p95_us={}",
                    latency[COUNT / 2],
                    latency[COUNT * 95 / 100]
                );
            }
        }
    }
    Ok(())
}
