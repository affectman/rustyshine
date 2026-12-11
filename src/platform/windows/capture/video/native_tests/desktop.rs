#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use std::thread;
use windows::Win32::Foundation::POINT;

fn move_pointer(enc: &mut Encoder, x: i32, y: i32, visible: bool, bytes: &[u8]) -> Result<()> {
    enc.pointer(
        Some(&DXGI_OUTDUPL_POINTER_POSITION {
            Position: POINT { x, y },
            Visible: visible.into(),
        }),
        &DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: 2,
            Width: 32,
            Height: 32,
            Pitch: 128,
            ..Default::default()
        },
        bytes,
    )
}

fn query(dev: &ID3D11Device, kind: D3D11_QUERY) -> Result<ID3D11Query> {
    let mut query = None;
    unsafe {
        dev.CreateQuery(
            &D3D11_QUERY_DESC {
                Query: kind,
                MiscFlags: 0,
            },
            Some(&mut query),
        )?
    };
    query.context("D3D11 timing query")
}

fn query_result<T: Default>(ctx: &ID3D11DeviceContext, query: &ID3D11Query) -> Result<T> {
    let mut result = T::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        // windows-rs maps S_FALSE (data pending) to Ok, so inspect the HRESULT here.
        let status = unsafe {
            (ctx.vtable().GetData)(
                ctx.as_raw(),
                query.as_raw(),
                (&raw mut result).cast(),
                std::mem::size_of::<T>() as u32,
                0,
            )
        };
        status.ok()?;
        if status.0 == 0 {
            return Ok(result);
        }
        ensure!(Instant::now() < deadline, "D3D11 query timed out");
        thread::yield_now();
    }
}

#[test]
#[ignore = "requires NVIDIA hardware and the video stages ETW keyword"]
fn offscreen_stage_trace_covers_updates_and_repeats() -> Result<()> {
    let adapter = adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Nvenc))
        .context("NVENC test adapter")?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 120,
        bitrate: 4_000_000,
        video_format: VideoFormat::Hevc,
        ..Default::default()
    };
    let mut encoder = open(&dev, &stream)?;
    let source = texture(&dev, 320, 180)?;
    let captured = texture(&dev, 320, 180)?;
    let mut profiler = StageProfiler::default();
    for i in 0..64 {
        let updated = i % 3 != 1;
        let mut frame = test_frame();
        frame.desktop_updated = updated;
        let mut sample = profiler
            .begin(&ctx)
            .context("Start a video stages ETW session before running this test")?;
        if updated {
            let pixels = scene(i);
            unsafe { ctx.UpdateSubresource(&source, 0, None, pixels.as_ptr().cast(), 320 * 4, 0) };
        }
        let start = Instant::now();
        if updated {
            FrameStages::measure(Some(&mut sample), Stage::Copy, || unsafe {
                ctx.CopyResource(&captured, &source)
            });
        }
        encoder.encode(&captured, updated, i == 0, &mut frame, Some(&mut sample))?;
        let elapsed = start.elapsed();
        ensure!(
            !frame.data.is_empty() && (i != 0 || frame.is_key_frame),
            "Missing encoded test frame {i}"
        );
        assert_eq!(sample.prepared(), updated);
        profiler.finish(
            sample,
            "Offscreen",
            "NVENC",
            if updated { "updated" } else { "repeat" },
            Some(elapsed),
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows hardware encoder"]
fn stationary_cursor_updates_shader_mode_and_rebinds_after_texture_change() -> Result<()> {
    let adapter = preferred_encoder_adapter("auto", Some(VideoFormat::H264))?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 60,
        bitrate: 4_000_000,
        ..Default::default()
    };
    let mut enc = open(&dev, &stream)?;
    let first = texture(&dev, 320, 180)?;
    let second = texture(&dev, 320, 180)?;
    // Color mode writes the opaque pointer. Masked mode XORs it with the desktop.
    for (source, kind, background, expected) in [
        (&first, 2, 0x10, 0x22),
        (&first, 2, 0x20, 0x22),
        (&first, 4, 0x20, 0x02),
        (&first, 2, 0x30, 0x22),
        (&second, 2, 0x40, 0x22),
    ] {
        let desktop = vec![background; 320 * 180 * 4];
        unsafe { ctx.UpdateSubresource(source, 0, None, desktop.as_ptr().cast(), 320 * 4, 0) };
        enc.pointer(
            Some(&DXGI_OUTDUPL_POINTER_POSITION {
                Position: POINT { x: 7, y: 5 },
                Visible: true.into(),
            }),
            &DXGI_OUTDUPL_POINTER_SHAPE_INFO {
                Type: kind,
                Width: 1,
                Height: 1,
                Pitch: 4,
                ..Default::default()
            },
            &[0x22, 0x22, 0x22, 0xff],
        )?;
        let (composed, _) = enc.surfaces(source, true)?;
        let bytes = readback(&dev, &composed)?;
        let offset = (5 * 320 + 7) * 4;
        assert_eq!(
            &bytes[offset..offset + 4],
            &[expected, expected, expected, 0xff]
        );
        assert_eq!(bytes[offset + 4], background);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows hardware encoder"]
fn a_new_shape_without_a_mouse_update_is_drawn_where_the_pointer_was() -> Result<()> {
    let adapter = preferred_encoder_adapter("auto", Some(VideoFormat::H264))?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 60,
        bitrate: 4_000_000,
        ..Default::default()
    };
    let mut enc = open(&dev, &stream)?;
    let source = texture(&dev, 320, 180)?;
    let desktop = vec![0x10; 320 * 180 * 4];
    unsafe { ctx.UpdateSubresource(&source, 0, None, desktop.as_ptr().cast(), 320 * 4, 0) };
    let shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        Type: 2,
        Width: 1,
        Height: 1,
        Pitch: 4,
        ..Default::default()
    };
    let position = DXGI_OUTDUPL_POINTER_POSITION {
        Position: POINT { x: 7, y: 5 },
        Visible: true.into(),
    };
    enc.pointer(Some(&position), &shape, &[0x22, 0x22, 0x22, 0xff])?;
    // The hourglass replaces the arrow while the mouse stands still: DXGI reports the
    // shape without a position.
    enc.pointer(None, &shape, &[0x44, 0x44, 0x44, 0xff])?;
    let (composed, _) = enc.surfaces(&source, true)?;
    let bytes = readback(&dev, &composed)?;
    let offset = (5 * 320 + 7) * 4;
    assert_eq!(&bytes[offset..offset + 4], &[0x44, 0x44, 0x44, 0xff]);
    Ok(())
}

#[test]
#[ignore = "requires a Windows hardware encoder"]
fn a_pointer_the_client_draws_leaves_the_picture_and_returns_on_the_current_desktop() -> Result<()>
{
    let adapter = preferred_encoder_adapter("auto", Some(VideoFormat::H264))?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let stream = VideoStreamContext {
        width: 320,
        height: 180,
        fps: 60,
        bitrate: 4_000_000,
        ..Default::default()
    };
    let mut enc = open(&dev, &stream)?;
    let source = texture(&dev, 320, 180)?;
    let at = |x: usize| (5 * 320 + x) * 4;
    let frame = |enc: &mut Encoder, background: Option<u8>| -> Result<Vec<u8>> {
        if let Some(value) = background {
            let desktop = vec![value; 320 * 180 * 4];
            unsafe { ctx.UpdateSubresource(&source, 0, None, desktop.as_ptr().cast(), 320 * 4, 0) };
        }
        let (composed, _) = enc.surfaces(&source, background.is_some())?;
        readback(&dev, &composed)
    };
    enc.pointer(
        Some(&DXGI_OUTDUPL_POINTER_POSITION {
            Position: POINT { x: 7, y: 5 },
            Visible: true.into(),
        }),
        &DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: 2,
            Width: 1,
            Height: 1,
            Pitch: 4,
            ..Default::default()
        },
        &[0x22, 0x22, 0x22, 0xff],
    )?;
    let drawn = frame(&mut enc, Some(0x10))?;
    assert_eq!(drawn[at(7)], 0x22, "the host draws the pointer");
    // The client draws it: the picture is the desktop alone, through two desktop updates.
    enc.paint_pointer(false);
    for background in [0x30, 0x40] {
        let bytes = frame(&mut enc, Some(background))?;
        assert_eq!(bytes[at(7)], background, "no pointer in the picture");
    }
    // Back to the host on a desktop that did not change since: the pointer sits on the
    // current desktop, not on the copy composed before the client took it over.
    enc.paint_pointer(true);
    let back = frame(&mut enc, None)?;
    assert_eq!(back[at(7)], 0x22);
    assert_eq!(back[at(8)], 0x40, "stale desktop around the pointer");
    Ok(())
}

#[test]
#[ignore = "requires NVIDIA D3D11 and NVENC"]
fn static_desktop_cursor_pixels_and_gpu_time() -> Result<()> {
    let adapter = adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Nvenc))
        .context("NVIDIA adapter")?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let (w, h) = (2560, 1440);
    let stream = VideoStreamContext {
        width: w,
        height: h,
        fps: 120,
        bitrate: 30_000_000,
        ..Default::default()
    };
    let mut enc = Encoder::new(
        &dev,
        w,
        h,
        &stream,
        &EncoderOptions {
            preset: 3,
            passes: PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        },
    )?;
    let source = texture(&dev, w, h)?;
    let bg = texture(&dev, w, h)?;
    let mut pixels = vec![0x64u8; (w * h * 4) as usize];
    let shape = [0xabu8; 32 * 32 * 4];
    let positions = [
        (3, 7, true),
        (60, 60, true),
        (63, 61, true),
        (-16, -2, true),
        (2550, 1436, true),
        (2560, 1440, true),
        (80, 60, false),
        (70, 60, true),
        (4, 4, true),
    ];
    let mut reference = Vec::new();
    for full_copy in [true, false] {
        pixels.fill(0x64);
        for (i, &(x, y, visible)) in positions.iter().enumerate() {
            let changed = i == 0 || i == 6;
            if changed {
                pixels[0] = i as u8;
                unsafe {
                    ctx.UpdateSubresource(&source, 0, None, pixels.as_ptr().cast(), w * 4, 0)
                };
            }
            if changed || full_copy {
                unsafe { ctx.CopyResource(&bg, &source) };
            }
            move_pointer(&mut enc, x, y, visible, if i == 0 { &shape } else { &[] })?;
            let (composed, nv12) = enc.surfaces(&bg, changed || full_copy)?;
            let hashes: Vec<_> = [&composed, &nv12]
                .into_iter()
                .map(|t| {
                    Ok(
                        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &readback(&dev, t)?)
                            .as_ref()
                            .to_vec(),
                    )
                })
                .collect::<Result<_>>()?;
            if full_copy {
                reference.push(hashes);
            } else {
                assert_eq!(hashes, reference[i], "cursor position {i}");
            }
        }
    }
    // Replacing the capture surface must invalidate both background and conversion views.
    move_pointer(&mut enc, 0, 0, false, &[])?;
    pixels.fill(0xf0);
    unsafe { ctx.UpdateSubresource(&source, 0, None, pixels.as_ptr().cast(), w * 4, 0) };
    let (_, dark) = enc.surfaces(&bg, true)?;
    let dark_luma = readback(&dev, &dark)?[100];
    let (light, converted) = enc.surfaces(&source, false)?;
    assert_eq!(readback(&dev, &light)?[100], 0xf0);
    assert!(readback(&dev, &converted)?[100] > dark_luma + 50);
    let timing = query(&dev, D3D11_QUERY_TIMESTAMP_DISJOINT)?;
    let start = query(&dev, D3D11_QUERY_TIMESTAMP)?;
    let end = query(&dev, D3D11_QUERY_TIMESTAMP)?;
    let mut timings = [Vec::new(), Vec::new()];
    for pass in 0..10 {
        for full_copy in [pass % 2 == 0, pass % 2 != 0] {
            unsafe {
                ctx.Begin(&timing);
                ctx.End(&start);
            }
            for i in 0..100 {
                if full_copy {
                    unsafe { ctx.CopyResource(&bg, &source) };
                }
                move_pointer(&mut enc, i * 13, i * 7, true, &[])?;
                enc.surfaces(&bg, full_copy)?;
            }
            unsafe {
                ctx.End(&end);
                ctx.End(&timing);
                ctx.Flush();
            }
            let clock: D3D11_QUERY_DATA_TIMESTAMP_DISJOINT = query_result(&ctx, &timing)?;
            if !clock.Disjoint.as_bool() && pass > 0 {
                let ticks = query_result::<u64>(&ctx, &end)? - query_result::<u64>(&ctx, &start)?;
                timings[usize::from(full_copy)]
                    .push(ticks as f64 * 10_000.0 / clock.Frequency as f64);
            }
        }
    }
    for (mode, times) in ["pointer region", "full copies"]
        .into_iter()
        .zip(&mut timings)
    {
        ensure!(times.len() >= 5, "Not enough stable GPU timings");
        times.sort_by(f64::total_cmp);
        println!(
            "{mode}: median GPU {:.1} us/frame, {} batches",
            times[times.len() / 2],
            times.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "realtime idle and wake benchmark on NVIDIA hardware"]
fn desktop_idle_encoder_load_and_wake() -> Result<()> {
    let adapter = adapters()?
        .into_iter()
        .find(|a| backend(a) == Some(EncoderKind::Nvenc))
        .context("NVIDIA adapter")?;
    let dev = device(&adapter)?;
    let ctx = unsafe { dev.GetImmediateContext()? };
    let bg = texture(&dev, 320, 180)?;
    let stream = VideoStreamContext {
        width: 2560,
        height: 1440,
        fps: 120,
        bitrate: 30_000_000,
        video_format: VideoFormat::Hevc,
        color_space: Rec709,
        ..Default::default()
    };
    let wall_ms = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    };
    for adaptive in [false, true, true, false] {
        let mut encoder = open(&dev, &stream)?;
        let start = Instant::now();
        let mut cadence = IdleCadence::new(
            &rustyshine_protocol::seam::IdlePolicy::Desktop { games: vec![] },
            start,
        );
        let mut frames = 0;
        let mut bytes = 0;
        let step = Duration::from_secs_f64(1.0 / 120.0);
        let mut sample_start = 0;
        let mut sample_end = 0;
        let mut last_frame = 0;
        for tick in 0..=800 {
            thread::sleep((start + step * tick).saturating_duration_since(Instant::now()));
            let now = Instant::now();
            if tick == 120 {
                sample_start = wall_ms();
            }
            if tick == 720 {
                sample_end = wall_ms();
            }
            let changed = tick == 0 || tick == 720;
            let idr = tick == 0 || tick == 799;
            if changed {
                let data = scene(tick as usize);
                unsafe { ctx.UpdateSubresource(&bg, 0, None, data.as_ptr().cast(), 320 * 4, 0) };
            }
            if adaptive && !cadence.should_encode(now, changed, idr) {
                continue;
            }
            let mut frame = test_frame();
            frame.desktop_updated = changed;
            encoder.encode(&bg, changed, idr, &mut frame, None)?;
            ensure!(
                !frame.data.is_empty() && (!idr || frame.is_key_frame),
                "Missing frame at tick {tick}"
            );
            if (120..720).contains(&tick) {
                frames += 1;
                bytes += frame.data.len();
            }
            if tick == 799 || tick == 720 {
                println!(
                    "adaptive={adaptive} wake_tick={tick} gap_ticks={} encode_us={}",
                    tick - last_frame,
                    now.elapsed().as_micros()
                );
            }
            last_frame = tick;
        }
        if adaptive {
            ensure!(
                (20..=26).contains(&frames),
                "Unexpected idle refresh: {frames}"
            );
        } else {
            ensure!(frames == 600, "Missing control frames");
        }
        println!(
            "idle_sample adaptive={adaptive} start_ms={sample_start} end_ms={sample_end} frames={frames} payload_bytes={bytes}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires D3D11 hardware"]
fn duplicate_presents_wake_on_a_single_pixel_at_the_edge() -> Result<()> {
    for adapter in adapters()?.into_iter().filter(|a| backend(a).is_some()) {
        let dev = device(&adapter)?;
        let ctx = unsafe { dev.GetImmediateContext()? };
        let (w, h) = (257u32, 131u32);
        let tex = texture(&dev, w, h)?;
        let start = Instant::now();
        let mut probe = FrameComparison::new(&dev, &tex, start)?;
        let mut pixels = vec![0u32; (w * h) as usize];
        let upload = |data: &[u32]| unsafe {
            ctx.UpdateSubresource(&tex, 0, None, data.as_ptr().cast(), w * 4, 0)
        };
        upload(&pixels);
        assert!(probe.changed(&ctx, &tex, start)?);
        let mut cadence = IdleCadence::new(&rustyshine_protocol::seam::IdlePolicy::Game, start);
        let mut idle_frames = 0;
        for i in 1..=250 {
            let now = start + Duration::from_millis(i * 20);
            upload(&pixels);
            let changed = probe.changed(&ctx, &tex, now)?;
            assert!(!changed);
            let encoded = cadence.should_encode(now, changed, false);
            if i >= 150 && encoded {
                idle_frames += 1;
            }
        }
        assert_eq!(idle_frames, 10);
        *pixels.last_mut().unwrap() = 0x00010000;
        upload(&pixels);
        let now = start + Duration::from_millis(5020);
        let changed = probe.changed(&ctx, &tex, now)?;
        assert!(changed && cadence.should_encode(now, changed, false));
        println!(
            "{}: duplicate presents, {idle_frames} keepalives in two seconds; one RGB bit in last pixel woke capture",
            unsafe { adapter.GetDesc1()? }.VendorId
        );
    }
    Ok(())
}
