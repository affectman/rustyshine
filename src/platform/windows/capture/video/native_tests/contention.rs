//! Release-only paired measurement on the physical RTX, independent of the desktop.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::asynchronous::{nvidia, options};
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile},
    core::{PCSTR, s},
};

mod nv12_shader;

const W: u32 = 2560;
const H: u32 = 1600;
const WARM: usize = 60;
const COUNT: usize = 600;

fn shader(entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>> {
    let src = include_bytes!("contention.hlsl");
    unsafe {
        let mut blob = None;
        D3DCompile(
            src.as_ptr().cast(),
            src.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            profile,
            0,
            0,
            &mut blob,
            None,
        )?;
        let blob = blob.context("load shader")?;
        Ok(
            std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())
                .to_vec(),
        )
    }
}

// One batch followed by a one-pixel readback bounds work in flight. Each counted
// batch has completed on the GPU. The producer runs on its own D3D device/thread.
fn render_load(
    stop: &AtomicBool,
    render_times: &Mutex<Vec<Duration>>,
    ready: std::sync::mpsc::Sender<()>,
) -> Result<()> {
    let dev = device(&nvidia()?)?;
    let target = texture(&dev, W, H)?;
    unsafe {
        let ctx = dev.GetImmediateContext()?;
        let (mut vs, mut ps, mut rtv) = (None, None, None);
        dev.CreateVertexShader(
            &shader(s!("vertex"), s!("vs_5_0")).context("compile vertex shader")?,
            None,
            Some(&mut vs),
        )
        .context("create vertex shader")?;
        dev.CreatePixelShader(
            &shader(s!("pixel"), s!("ps_5_0")).context("compile pixel shader")?,
            None,
            Some(&mut ps),
        )
        .context("create pixel shader")?;
        dev.CreateRenderTargetView(&target, None, Some(&mut rtv))?;
        ctx.VSSetShader(vs.as_ref(), None);
        ctx.PSSetShader(ps.as_ref(), None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.OMSetRenderTargets(Some(&[rtv]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            Width: W as f32,
            Height: H as f32,
            MaxDepth: 1.,
            ..Default::default()
        }]));
        let mut desc = Default::default();
        target.GetDesc(&mut desc);
        desc.Width = 1;
        desc.Height = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut readback = None;
        dev.CreateTexture2D(&desc, None, Some(&mut readback))?;
        let readback = readback.context("load staging pixel")?;
        let pixel = D3D11_BOX {
            right: 1,
            bottom: 1,
            back: 1,
            ..Default::default()
        };
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            for _ in 0..32 {
                ctx.Draw(3, 0);
            }
            ctx.CopySubresourceRegion(&readback, 0, 0, 0, 0, &target, 0, Some(&pixel));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("wait for render readback")?;
            let painted = *mapped.pData.cast::<u32>() >> 24 == 255;
            ctx.Unmap(&readback, 0);
            ensure!(painted, "Load triangle failed to cover the target");
            let mut completed = render_times.lock().unwrap();
            completed.push(start.elapsed());
            if completed.len() == 1 {
                ready.send(())?;
            }
        }
    }
    Ok(())
}

struct Scenes {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    input: ID3D11Texture2D,
    bgra: Vec<ID3D11Texture2D>,
    nv12: Vec<ID3D11Texture2D>,
    stream: VideoStreamContext,
}

impl Scenes {
    fn new() -> Result<Self> {
        let dev = device(&nvidia()?)?;
        let ctx = unsafe { dev.GetImmediateContext()? };
        let input = texture(&dev, W, H)?;
        let stream = VideoStreamContext {
            width: W,
            height: H,
            fps: 120,
            bitrate: 62_000_000,
            video_format: VideoFormat::Hevc,
            color_space: Rec709,
            ..Default::default()
        };
        let mut converter = Encoder::new(&dev, W, H, &stream, &options())?;
        let mut bgra = Vec::new();
        let mut nv12 = Vec::new();
        let mut pixels = vec![0u32; (W * H) as usize];
        for t in 0..32 {
            for (index, p) in pixels.iter_mut().enumerate() {
                let x = index as u32 % W + t * 5;
                let y = index as u32 / W;
                let tile = ((x / 32) ^ (y / 32)) & 31;
                *p = 0xff000000
                    | (((x / 4 + tile * 4) & 255) << 16)
                    | (((y / 4 + tile * 3) & 255) << 8)
                    | ((x / 8 + y / 8 + tile) & 255);
            }
            let rgb = texture(&dev, W, H)?;
            unsafe {
                ctx.UpdateSubresource(&rgb, 0, None, pixels.as_ptr().cast(), W * 4, 0);
            }
            let (_, converted) = converter.surfaces(&rgb, true)?;
            let mut desc = Default::default();
            let mut out = None;
            unsafe {
                converted.GetDesc(&mut desc);
                dev.CreateTexture2D(&desc, None, Some(&mut out))?;
            }
            let out = out.context("preconverted scene")?;
            unsafe {
                ctx.CopyResource(&out, &converted);
            }
            nv12.push(out);
            bgra.push(rgb);
        }
        Ok(Self {
            dev,
            ctx,
            input,
            bgra,
            nv12,
            stream,
        })
    }

    fn run(
        &self,
        asynchronous: bool,
        preconverted: bool,
        priority: i32,
        render_times: &Mutex<Vec<Duration>>,
    ) -> Result<f64> {
        super::super::gpu_priority::apply(&self.dev, priority)?;
        let mut stream = self.stream.clone();
        if asynchronous {
            stream.nvenc_nv12 = rustyshine_protocol::seam::NvencNv12::AsyncVideoProcessor;
        }
        let mut enc = StreamEncoder::open(&self.dev, W, H, &stream, &options(), asynchronous)?;
        ensure!(
            matches!(enc, StreamEncoder::Async(_)) == asynchronous,
            "Unexpected encoder fallback"
        );
        let direct = if preconverted {
            let StreamEncoder::Sync(e) = &mut enc else {
                bail!("NV12 control requires synchronous mode")
            };
            Some(e.surfaces(&self.bgra[0], true)?.1)
        } else {
            None
        };
        let mut profiler = StageProfiler::default();
        let mut submitted = 0;
        let mut received = 0;
        let mut latency = Vec::new();
        let mut due = Instant::now();
        let mut start = due;
        let mut initial_draws = 0;
        let period = Duration::from_secs_f64(1. / 120.);
        while received < WARM + COUNT {
            let frame = if let StreamEncoder::Async(e) = &mut enc
                && (submitted == WARM + COUNT || e.wait_for_work()?)
            {
                e.receive(&mut profiler)?
            } else {
                if let StreamEncoder::Async(e) = &mut enc {
                    e.advance_clock();
                } else {
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    let now = Instant::now();
                    due = if due + period <= now {
                        now + period
                    } else {
                        due + period
                    };
                }
                let frame_index = submitted % self.bgra.len();
                let mut frame = test_frame();
                let idr = submitted == 0;
                submitted += 1;
                if let Some(surface) = &direct {
                    unsafe {
                        self.ctx.CopyResource(surface, &self.nv12[frame_index]);
                    }
                } else {
                    unsafe {
                        self.ctx.CopyResource(&self.input, &self.bgra[frame_index]);
                    }
                }
                match &mut enc {
                    StreamEncoder::Sync(e) => {
                        e.encode(&self.input, !preconverted, idr, &mut frame, None)?;
                        frame.ready_ts = Instant::now();
                        frame
                    }
                    StreamEncoder::Async(e) => {
                        e.submit(&self.input, true, idr, frame, None, &mut profiler, "QA")?;
                        continue;
                    }
                }
            };
            ensure!(!frame.data.is_empty(), "Empty frame");
            received += 1;
            if received == WARM {
                start = Instant::now();
                initial_draws = render_times.lock().unwrap().len();
            }
            if received > WARM {
                latency.push((frame.ready_ts - frame.capture_ts).as_micros());
            }
        }
        let seconds = start.elapsed().as_secs_f64();
        let mut periods = render_times.lock().unwrap()[initial_draws..].to_vec();
        let render_fps = periods.len() as f64 / seconds;
        periods.sort_unstable();
        let render_p95 = periods
            .get(
                periods
                    .len()
                    .saturating_mul(95)
                    .div_ceil(100)
                    .saturating_sub(1),
            )
            .map_or(0, Duration::as_micros);
        latency.sort_unstable();
        let fps = COUNT as f64 / seconds;
        println!(
            "contended async={asynchronous} nv12_input={preconverted} priority={priority} frames={COUNT} fps={fps:.3} render_batches_s={render_fps:.2} render_p95_us={render_p95} p50_us={} p95_us={} p99_us={}",
            latency[COUNT / 2 - 1],
            latency[COUNT * 95 / 100 - 1],
            latency[COUNT * 99 / 100 - 1]
        );
        Ok(fps)
    }
}

#[test]
#[ignore = "physical RTX graphics contention; run serialized in release"]
fn async_nvenc_under_graphics_load() -> Result<()> {
    let scene = Scenes::new()?;
    let render_times = Mutex::new(Vec::new());
    for _ in 0..2 {
        scene.run(false, false, 0, &render_times)?;
    }
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = scope.spawn(|| render_load(&stop, &render_times, tx));
        let result = (|| -> Result<()> {
            rx.recv_timeout(Duration::from_secs(15))?;
            for asynchronous in [false, false, false, true, true, false] {
                scene.run(asynchronous, false, 0, &render_times)?;
            }
            // Same sequence of input pictures, conversion moved entirely before timing.
            for direct in [false, true, true, false] {
                scene.run(false, direct, 0, &render_times)?;
            }
            for asynchronous in [false, true] {
                for priority in [0, 1, 1, 0] {
                    scene.run(asynchronous, false, priority, &render_times)?;
                }
            }
            Ok(())
        })();
        stop.store(true, Ordering::Relaxed);
        worker.join().expect("graphics workload panicked")?;
        result
    })
}

/// Device GPU priority 0 against 7 for the stream's device under the same 3D load,
/// in ABBA order so drift in the load does not favour either side. The process
/// scheduling class cannot be compared here: the load runs in this process too.
#[test]
#[ignore = "physical RTX graphics contention; run serialized in release"]
fn gpu_priority_under_graphics_load() -> Result<()> {
    let scene = Scenes::new()?;
    let render_times = Mutex::new(Vec::new());
    scene.run(false, false, 0, &render_times)?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = scope.spawn(|| render_load(&stop, &render_times, tx));
        let result = (|| -> Result<()> {
            rx.recv_timeout(Duration::from_secs(15))?;
            for asynchronous in [false, true] {
                for priority in [0, 7, 7, 0, 0, 7, 7, 0] {
                    scene.run(asynchronous, false, priority, &render_times)?;
                }
            }
            Ok(())
        })();
        stop.store(true, Ordering::Relaxed);
        worker.join().expect("graphics workload panicked")?;
        result
    })
}

const LOAD_CHILD: &str = "RUSTYSHINE_QA_GRAPHICS_LOAD_SECONDS";

/// The 3D load of `process_scheduling_class_under_external_load`, in its own process
/// like a game. Does nothing unless the parent sets the duration.
#[test]
#[ignore = "child of process_scheduling_class_under_external_load"]
fn graphics_load_child() -> Result<()> {
    let Some(seconds) = std::env::var(LOAD_CHILD).ok() else {
        return Ok(());
    };
    let deadline = Instant::now() + Duration::from_secs(seconds.parse()?);
    let stop = AtomicBool::new(false);
    let render_times = Mutex::new(Vec::new());
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = scope.spawn(|| render_load(&stop, &render_times, tx));
        rx.recv_timeout(Duration::from_secs(15))?;
        println!("graphics load ready");
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().expect("graphics workload panicked")
    })
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTSetProcessSchedulingPriorityClass(process: isize, class: i32) -> i32;
}
const SCHEDULING_NORMAL: i32 = 2;
const SCHEDULING_HIGH: i32 = 4;

/// NORMAL against HIGH GPU scheduling class for the encoding process while another
/// process keeps the GPU busy, as a running game does. ABBA order.
#[test]
#[ignore = "physical RTX graphics contention; run serialized in release"]
fn process_scheduling_class_under_external_load() -> Result<()> {
    let scene = Scenes::new()?;
    let render_times = Mutex::new(Vec::new());
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "--nocapture",
            "platform::windows::capture::video::native_tests::contention::graphics_load_child",
        ])
        .env(LOAD_CHILD, "200")
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let result = (|| -> Result<()> {
        let mut lines = std::io::BufRead::lines(std::io::BufReader::new(
            child.stdout.take().context("child output")?,
        ));
        ensure!(
            lines.any(|line| line.is_ok_and(|line| line.contains("graphics load ready"))),
            "The graphics load did not start"
        );
        // SAFETY: the pseudo handle of this process; the class is a documented value.
        let set = |class| unsafe {
            D3DKMTSetProcessSchedulingPriorityClass(
                windows::Win32::System::Threading::GetCurrentProcess().0 as isize,
                class,
            )
        };
        for asynchronous in [false, true] {
            for class in [
                SCHEDULING_NORMAL,
                SCHEDULING_HIGH,
                SCHEDULING_HIGH,
                SCHEDULING_NORMAL,
                SCHEDULING_NORMAL,
                SCHEDULING_HIGH,
                SCHEDULING_HIGH,
                SCHEDULING_NORMAL,
            ] {
                let status = set(class);
                println!("scheduling class={class} status={status:#x}");
                ensure!(
                    status == 0,
                    "D3DKMTSetProcessSchedulingPriorityClass failed"
                );
                scene.run(asynchronous, false, 0, &render_times)?;
            }
        }
        set(SCHEDULING_NORMAL);
        Ok(())
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}
