#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use crate::platform::windows::capture::ports::AsyncEncoder;

#[derive(Clone, Copy, Debug)]
enum Input {
    Processor,
    Shader,
    Bgra,
}

impl Input {
    fn encoder(
        self,
        device: &ID3D11Device,
        input: (u32, u32),
        stream: &VideoStreamContext,
    ) -> Result<AsyncEncoder> {
        let (width, height) = input;
        match self {
            Self::Processor => AsyncEncoder::open(device, width, height, stream, &options()),
            Self::Shader => {
                let stream = VideoStreamContext {
                    nvenc_nv12: rustyshine_protocol::seam::NvencNv12::Shader,
                    ..stream.clone()
                };
                let StreamEncoder::Async(encoder) =
                    StreamEncoder::open(device, width, height, &stream, &options(), true)?
                else {
                    bail!("Unexpected synchronous encoder");
                };
                ensure!(
                    encoder.input_name() == "NV12-shader",
                    "Unexpected shader fallback"
                );
                Ok(*encoder)
            }
            Self::Bgra => {
                ensure!(
                    (width, height) == (stream.width, stream.height),
                    "BGRA requires matching sizes"
                );
                AsyncEncoder::open_bgra(device, stream, &options())
            }
        }
    }
}

fn output_dir() -> Result<std::path::PathBuf> {
    let path = std::path::PathBuf::from(
        std::env::var_os("RUSTYSHINE_GPU_QA_DIR").context("RUSTYSHINE_GPU_QA_DIR is missing")?,
    );
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn quantile(values: &[u128], percentage: usize) -> u128 {
    values[values.len().saturating_mul(percentage).div_ceil(100) - 1]
}

fn measure(
    scene: &Scenes,
    input: Input,
    stream: &VideoStreamContext,
    render_times: &Mutex<Vec<Duration>>,
    out: &Path,
    trial: usize,
) -> Result<()> {
    let mut encoder = input.encoder(&scene.dev, (W, H), stream)?;
    let mut profiler = StageProfiler::default();
    let mut submitted = 0;
    let mut received = 0;
    let mut samples = Vec::with_capacity(COUNT);
    let mut run_start = Instant::now();
    let mut initial_render_count = 0;
    let mut sample_stream = Vec::new();
    while received < WARM + COUNT {
        if submitted == WARM + COUNT || encoder.wait_for_work()? {
            let frame = encoder.receive(&mut profiler)?;
            ensure!(!frame.data.is_empty(), "Empty frame");
            received += 1;
            if received <= 32 {
                sample_stream.extend_from_slice(&frame.data);
            }
            if received == WARM {
                run_start = Instant::now();
                initial_render_count = render_times.lock().unwrap().len();
            } else if received > WARM {
                samples.push((frame.ready_ts - frame.capture_ts).as_micros());
            }
        } else {
            encoder.advance_clock();
            let source = &scene.bgra[submitted % scene.bgra.len()];
            let frame = test_frame();
            unsafe { scene.ctx.CopyResource(&scene.input, source) };
            encoder.submit(
                &scene.input,
                true,
                submitted == 0,
                frame,
                None,
                &mut profiler,
                "QA",
            )?;
            submitted += 1;
        }
    }
    let seconds = run_start.elapsed().as_secs_f64();
    let mut render = render_times.lock().unwrap()[initial_render_count..]
        .iter()
        .map(Duration::as_micros)
        .collect::<Vec<_>>();
    let render_fps = render.len() as f64 / seconds;
    render.sort_unstable();
    samples.sort_unstable();
    let render_p95 = if render.is_empty() {
        0
    } else {
        quantile(&render, 95)
    };
    let (width, height) = (stream.width, stream.height);
    println!(
        "shader_qa run={trial} path={input:?} width={width} height={height} contended={} frames={COUNT} fps={:.3} p50_us={} p95_us={} p99_us={} render_batches_s={render_fps:.2} render_p95_us={render_p95}",
        !render.is_empty(),
        COUNT as f64 / seconds,
        quantile(&samples, 50),
        quantile(&samples, 95),
        quantile(&samples, 99),
    );
    fs::write(
        out.join(format!("run-{trial:02}-{input:?}-{width}x{height}.hevc")),
        sample_stream,
    )?;
    Ok(())
}

#[test]
#[ignore = "physical NVIDIA GPU, serialized in release"]
fn nv12_shader_under_graphics_load() -> Result<()> {
    use Input::*;
    let out = output_dir()?;
    let scene = Scenes::new()?;
    let native = VideoStreamContext {
        full_range: true,
        ..scene.stream.clone()
    };
    let scaled = VideoStreamContext {
        width: 1920,
        height: 1200,
        ..native.clone()
    };
    let render_times = Mutex::new(Vec::new());
    let mut trial = 0;
    let mut run = |stream, modes: &[Input]| -> Result<()> {
        for &input in modes {
            trial += 1;
            measure(&scene, input, stream, &render_times, &out, trial)?;
        }
        Ok(())
    };
    run(&native, &[Processor, Shader, Bgra])?;
    run(&scaled, &[Processor, Shader])?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = scope.spawn(|| render_load(&stop, &render_times, tx));
        let result = (|| {
            rx.recv_timeout(Duration::from_secs(15))?;
            run(&native, &[Processor, Shader, Bgra, Bgra, Shader, Processor])?;
            run(&scaled, &[Processor, Shader, Shader, Processor])?;
            run(&native, &[Shader, Bgra, Processor, Processor, Bgra, Shader])?;
            run(&scaled, &[Shader, Processor, Processor, Shader])
        })();
        stop.store(true, Ordering::Relaxed);
        worker.join().expect("graphics workload panicked")?;
        result
    })
}

#[test]
#[ignore = "physical NVIDIA GPU, serialized in release"]
fn nv12_shader_scaling_idle() -> Result<()> {
    use Input::*;
    let out = output_dir()?;
    let scene = Scenes::new()?;
    let stream = VideoStreamContext {
        width: 1920,
        height: 1200,
        full_range: true,
        ..scene.stream.clone()
    };
    let render_times = Mutex::new(Vec::new());
    for (index, input) in [
        Shader, Processor, Processor, Shader, Processor, Shader, Shader, Processor,
    ]
    .into_iter()
    .enumerate()
    {
        measure(&scene, input, &stream, &render_times, &out, index + 1)?;
    }
    Ok(())
}

#[test]
#[ignore = "physical NVIDIA GPU and independent HEVC decoder"]
fn nv12_shader_color_samples() -> Result<()> {
    let out = output_dir()?;
    let dev = device(&nvidia()?)?;
    let context = unsafe { dev.GetImmediateContext()? };
    let (width, height) = (320, 180);
    let source = texture(&dev, width, height)?;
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
    let pixels = (0..width * height)
        .map(|i| colors[(i % width / (width / 8)) as usize])
        .collect::<Vec<_>>();
    unsafe { context.UpdateSubresource(&source, 0, None, pixels.as_ptr().cast(), width * 4, 0) };
    let mut profiler = StageProfiler::default();
    for color_space in [Rec601, Rec709] {
        for full_range in [false, true] {
            for (output_width, output_height) in [(width, height), (256, 144)] {
                let stream = VideoStreamContext {
                    width: output_width,
                    height: output_height,
                    fps: 120,
                    bitrate: 8_000_000,
                    video_format: VideoFormat::Hevc,
                    color_space,
                    full_range,
                    ..Default::default()
                };
                for input in [Input::Processor, Input::Shader] {
                    let mut encoder = input.encoder(&dev, (width, height), &stream)?;
                    let position = DXGI_OUTDUPL_POINTER_POSITION {
                        Position: windows::Win32::Foundation::POINT { x: 10, y: 10 },
                        Visible: true.into(),
                    };
                    let shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO {
                        Type: 2,
                        Width: 16,
                        Height: 16,
                        Pitch: 64,
                        ..Default::default()
                    };
                    encoder.pointer(Some(&position), &shape, &[255; 16 * 16 * 4])?;
                    encoder.submit(&source, true, true, test_frame(), None, &mut profiler, "QA")?;
                    let frame = encoder.receive(&mut profiler)?;
                    ensure!(
                        frame.is_key_frame && !frame.data.is_empty(),
                        "Missing palette IDR"
                    );
                    fs::write(
                        out.join(format!(
                            "palette-{input:?}-{color_space:?}-{full_range}-{output_width}.hevc"
                        )),
                        frame.data,
                    )?;
                }
            }
        }
    }
    Ok(())
}
