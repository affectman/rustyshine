//! The offscreen encoder test: a synthetic moving picture through the same
//! encoder paths a stream uses, on the adapter the host prefers for NVENC or,
//! without an NVIDIA card, for AMD AMF.
//! No output, no virtual monitor: displays are never touched.
use super::{
    EncoderKind, EncoderOptions, StreamEncoder, backend, cached_probe, inventory,
    preferred_encoder_adapter, stages::StageProfiler,
};
use crate::platform::encoder_test::{
    AdapterIdentity, BENCH_VERSION, EncodePath, PlannerCaps, StepResult, StepSpec, TestEvent,
    TestOutcome, label, next_step, plan,
};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{
    AmfOptions, ColorSpace, EncodedFrame, NvencInput, NvencNv12, VideoFormat, VideoStreamContext,
};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::{Common::*, IDXGIAdapter1},
};

/// The picture pans across a larger texture, so motion search has real work.
const MARGIN: u32 = 256;
const WARMUP: usize = 8;
/// A step that takes longer is a driver in trouble, not a measurement.
const STEP_LIMIT: Duration = Duration::from_secs(6);
const FRAME_LIMIT: Duration = Duration::from_millis(150);

struct Scene {
    context: ID3D11DeviceContext,
    world: ID3D11Texture2D,
    source: ID3D11Texture2D,
    size: (u32, u32),
    frame: u32,
}

/// A desktop-and-game-like picture: smooth gradients, fine noise and hard edges.
fn world_pixels(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = vec![0u8; (width * height * 4) as usize];
    for (n, pixel) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((n as u32) % width, (n as u32) / width);
        let cell = (x >> 2).wrapping_mul(0x9e37_79b1) ^ (y >> 2).wrapping_mul(0x85eb_ca6b);
        let noise = (cell ^ (cell >> 15)).wrapping_mul(0x2c1b_3c6d) >> 26;
        let block = ((x >> 6) + (y >> 5) * 3) % 7 == 0;
        let edge = (x % 97 < 2) || (y % 61 < 2);
        let (r, g, b): (u32, u32, u32) = if block {
            (230, 196, 120)
        } else if edge {
            (24, 28, 36)
        } else {
            ((x >> 3) & 0xff, (y >> 3) & 0xff, ((x + y) >> 4) & 0xff)
        };
        *pixel = [
            (b + noise).min(255) as u8,
            (g + noise).min(255) as u8,
            (r + noise).min(255) as u8,
            255,
        ];
    }
    bytes
}

fn texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    data: Option<&[u8]>,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        ..Default::default()
    };
    let initial = data.map(|bytes| D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr().cast(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    });
    let mut texture = None;
    // SAFETY: the descriptor and the optional initial data outlive the call.
    unsafe {
        device.CreateTexture2D(
            &desc,
            initial.as_ref().map(|d| d as *const _),
            Some(&mut texture),
        )?
    };
    texture.context("Test texture")
}

impl Scene {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let pixels = world_pixels(width + MARGIN, height + MARGIN);
        Ok(Self {
            // SAFETY: the device is alive; the immediate context is reference counted.
            context: unsafe { device.GetImmediateContext()? },
            world: texture(device, width + MARGIN, height + MARGIN, Some(&pixels))?,
            source: texture(device, width, height, None)?,
            size: (width, height),
            frame: 0,
        })
    }

    /// Copy the next window of the world into the capture-sized source.
    fn advance(&mut self) {
        let (width, height) = self.size;
        let dx = (self.frame * 6) % MARGIN;
        let dy = (self.frame * 3) % MARGIN;
        let region = D3D11_BOX {
            left: dx,
            top: dy,
            front: 0,
            right: dx + width,
            bottom: dy + height,
            back: 1,
        };
        // SAFETY: both textures belong to this device and the box lies inside the world.
        unsafe {
            self.context.CopySubresourceRegion(
                &self.source,
                0,
                0,
                0,
                0,
                &self.world,
                0,
                Some(&region),
            )
        };
        self.frame = self.frame.wrapping_add(1);
    }
}

fn blank() -> EncodedFrame {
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

fn stream_for(spec: &StepSpec) -> (VideoStreamContext, EncoderOptions) {
    let stream = VideoStreamContext {
        width: spec.width,
        height: spec.height,
        fps: spec.fps,
        bitrate: spec.bitrate_kbps as usize * 1000,
        video_format: spec.codec,
        color_space: ColorSpace::Rec709,
        nvenc_input: if spec.path == EncodePath::Bgra {
            NvencInput::Bgra
        } else {
            NvencInput::Nv12
        },
        nvenc_nv12: match spec.path {
            EncodePath::Shader => NvencNv12::Shader,
            EncodePath::AsyncVideoProcessor => NvencNv12::AsyncVideoProcessor,
            _ => NvencNv12::VideoProcessor,
        },
        // Each encoder reads its own fields: NVENC the options below, AMF these.
        amf: AmfOptions {
            quality: spec.amf,
            vbaq: spec.spatial_aq.then_some(true),
        },
        ..Default::default()
    };
    let options = EncoderOptions {
        preset: u32::from(spec.preset),
        passes: spec.passes,
        spatial_aq: spec.spatial_aq.then_some(true),
        vbv_increase: 0,
    };
    (stream, options)
}

fn measure(device: &ID3D11Device, scene: &mut Scene, spec: &StepSpec) -> Result<StepResult> {
    let (stream, options) = stream_for(spec);
    let mut encoder = StreamEncoder::open(
        device,
        spec.width,
        spec.height,
        &stream,
        &options,
        spec.path != EncodePath::Sync,
    )?;
    let opened = encoder.input_name().to_owned();
    let total = spec.frames as usize + WARMUP;
    let mut latency = Vec::with_capacity(total);
    let mut bytes = 0u64;
    let started = Instant::now();
    let mut measured_from = started;
    match &mut encoder {
        StreamEncoder::Sync(encoder) => {
            for i in 0..total {
                scene.advance();
                let mut frame = blank();
                let at = Instant::now();
                encoder.encode(&scene.source, true, i == 0, &mut frame, None)?;
                let spent = at.elapsed();
                ensure!(
                    spent < FRAME_LIMIT,
                    "A frame took {} ms to encode",
                    spent.as_millis()
                );
                if i == WARMUP {
                    measured_from = at;
                }
                if i >= WARMUP {
                    latency.push(spent.as_micros() as u32);
                    bytes += frame.data.len() as u64;
                }
                ensure!(
                    started.elapsed() < STEP_LIMIT,
                    "A check step ran out of time"
                );
            }
        }
        StreamEncoder::Async(encoder) => {
            let mut profiler = StageProfiler::default();
            let (mut submitted, mut received) = (0usize, 0usize);
            while received < total {
                ensure!(
                    started.elapsed() < STEP_LIMIT,
                    "A check step ran out of time"
                );
                if submitted == total || encoder.pending() == 2 || encoder.wait_for_work()? {
                    let frame = encoder.receive(&mut profiler)?;
                    if received == WARMUP {
                        measured_from = frame.capture_ts;
                    }
                    if received >= WARMUP {
                        latency.push((frame.ready_ts - frame.capture_ts).as_micros() as u32);
                        bytes += frame.data.len() as u64;
                    }
                    received += 1;
                    continue;
                }
                encoder.advance_clock();
                scene.advance();
                encoder.submit(
                    &scene.source,
                    true,
                    submitted == 0,
                    blank(),
                    None,
                    &mut profiler,
                    "Encoder test",
                )?;
                submitted += 1;
            }
        }
    }
    ensure!(!latency.is_empty(), "The encoder returned no frames");
    let measured = latency.len();
    let span = measured_from.elapsed().as_secs_f32().max(1e-3);
    latency.sort_unstable();
    Ok(StepResult {
        spec: *spec,
        p50_us: latency[measured / 2],
        p95_us: latency[(measured * 95 / 100).min(measured - 1)],
        max_us: latency[measured - 1],
        fps: measured as f32 / span,
        mean_bytes: (bytes / measured as u64) as u32,
        opened,
        error: None,
    })
}

fn identity(adapter: &IDXGIAdapter1) -> Result<AdapterIdentity> {
    // SAFETY: the adapter is a live DXGI object.
    let desc = unsafe { adapter.GetDesc1()? };
    let name = String::from_utf16_lossy(
        &desc.Description[..desc
            .Description
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(desc.Description.len())],
    );
    Ok(AdapterIdentity {
        name: name.trim().to_owned(),
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        driver: inventory::driver(adapter).unwrap_or_default(),
    })
}

/// The whole test inside the child process. Each event goes to the host as it happens.
pub(crate) fn run(emit: impl FnMut(TestEvent) -> Result<()>) -> Result<()> {
    // The same order as `hardware::encoder_identity`, which names the tested GPU.
    let adapter = [EncoderKind::Nvenc, EncoderKind::Amf]
        .into_iter()
        .find_map(|kind| preferred_encoder_adapter(kind.name(), None).ok())
        .context("No GPU with NVIDIA NVENC or AMD AMF found")?;
    run_on(&adapter, emit)
}

/// What the planner may ask of the encoder behind an adapter.
fn planner_caps(adapter: &IDXGIAdapter1, device: &ID3D11Device) -> PlannerCaps {
    let codecs = cached_probe(adapter).unwrap_or_default();
    let common = PlannerCaps {
        h264: codecs.contains(&VideoFormat::H264),
        hevc: codecs.contains(&VideoFormat::Hevc),
        av1: codecs.contains(&VideoFormat::Av1),
        ..Default::default()
    };
    if backend(adapter) == Some(EncoderKind::Amf) {
        return PlannerCaps {
            amf: true,
            ..common
        };
    }
    let nvenc = super::Encoder::nvenc_caps(device).ok().flatten();
    let hevc = nvenc
        .as_ref()
        .and_then(|caps| caps.codecs.iter().find(|c| c.codec == VideoFormat::Hevc));
    PlannerCaps {
        yuv444: codecs.contains(&VideoFormat::Hevc444) || hevc.is_some_and(|c| c.yuv444),
        bgra: true,
        asynchronous: hevc.is_none_or(|c| c.async_encode),
        ..common
    }
}

/// The test on one adapter.
fn run_on(adapter: &IDXGIAdapter1, mut emit: impl FnMut(TestEvent) -> Result<()>) -> Result<()> {
    let adapter_identity = identity(adapter)?;
    let device = inventory::device(adapter)?;
    let caps = planner_caps(adapter, &device);
    let start = Instant::now();
    let mut done: Vec<StepResult> = Vec::new();
    emit(TestEvent::Started {
        adapter: adapter_identity.clone(),
        total: plan(&caps, &done).len() as u16,
    })?;
    let mut scene: Option<Scene> = None;
    while let Some(step) = next_step(&caps, &done, start.elapsed()) {
        let total = (plan(&caps, &done).len().max(done.len() + 1)) as u16;
        emit(TestEvent::Step {
            done: done.len() as u16,
            total,
            label: label(&step, caps.amf),
        })?;
        if scene
            .as_ref()
            .is_none_or(|s| s.size != (step.width, step.height))
        {
            // One resolution at a time: a 4K world is 40 MB of video memory.
            drop(scene.take());
            scene = Some(Scene::new(&device, step.width, step.height)?);
        }
        let result = measure(&device, scene.as_mut().unwrap(), &step).unwrap_or_else(|error| {
            tracing::warn!(step = %label(&step, caps.amf), "Encoder test step failed: {error:#}");
            StepResult {
                spec: step,
                p50_us: 0,
                p95_us: 0,
                max_us: 0,
                fps: 0.0,
                mean_bytes: 0,
                opened: String::new(),
                error: Some(format!("{error:#}")),
            }
        });
        emit(TestEvent::Result(result.clone()))?;
        done.push(result);
    }
    let complete = next_step(&caps, &done, Duration::ZERO).is_none();
    emit(TestEvent::Finished(TestOutcome {
        version: BENCH_VERSION,
        adapter: adapter_identity,
        steps: done,
        complete,
        duration_ms: start.elapsed().as_millis() as u32,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::encoder_test::{rows, summarize};

    /// Run a test, print what it measured and what the presets take from it.
    fn measured(
        amf: bool,
        test: impl FnOnce(&mut dyn FnMut(TestEvent) -> Result<()>) -> Result<()>,
    ) -> Result<TestOutcome> {
        let start = Instant::now();
        let mut outcome = None;
        test(&mut |event| {
            match event {
                TestEvent::Started { adapter, total } => {
                    println!(
                        "adapter={} driver={} planned={total}",
                        adapter.name, adapter.driver
                    )
                }
                TestEvent::Result(r) => println!(
                    "{:<40} opened={:<12} p50={:>6}us p95={:>6}us max={:>6}us fps={:>6.1} bytes={:>7} {}",
                    label(&r.spec, amf),
                    r.opened,
                    r.p50_us,
                    r.p95_us,
                    r.max_us,
                    r.fps,
                    r.mean_bytes,
                    r.error.as_deref().unwrap_or("")
                ),
                TestEvent::Finished(o) => outcome = Some(o),
                TestEvent::Failed(e) => anyhow::bail!(e),
                TestEvent::Step { .. } => {}
            }
            Ok(())
        })?;
        let outcome = outcome.context("no outcome")?;
        println!(
            "duration={}ms complete={}",
            outcome.duration_ms, outcome.complete
        );
        println!("{:?}", summarize(&outcome));
        for row in rows(&outcome) {
            println!("{row:?}");
        }
        assert!(start.elapsed() < Duration::from_secs(75));
        Ok(outcome)
    }

    #[test]
    #[ignore = "real NVIDIA GPU; prints the measurements"]
    fn encoder_test_on_this_gpu() -> Result<()> {
        let outcome = measured(false, |emit| run(emit))?;
        assert!(outcome.steps.iter().filter(|s| s.ok()).count() >= 6);
        Ok(())
    }

    #[test]
    #[ignore = "real AMD GPU; prints the measurements"]
    fn encoder_test_on_this_radeon() -> Result<()> {
        let adapter =
            preferred_encoder_adapter(EncoderKind::Amf.name(), None).context("No AMD encoder")?;
        let outcome = measured(true, |emit| run_on(&adapter, emit))?;
        assert_eq!(
            EncoderKind::from_vendor(outcome.adapter.vendor_id),
            Some(EncoderKind::Amf)
        );
        // The driver's own mode, the 1080p60 baseline and the fastest preset always run.
        assert!(outcome.steps.iter().filter(|s| s.ok()).count() >= 3);
        assert!(!rows(&outcome).is_empty());
        Ok(())
    }
}
