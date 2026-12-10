//! Portable GPU calls run in a child process. The parent retains the display
//! journal and input state, so it can retire a stalled driver and restore both.
use super::{display::CaptureTarget, service, service::native as service_native, video};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::*;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufReader, BufWriter, Write},
    os::windows::{
        io::{AsHandle, AsRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::RECT;
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
};

#[derive(Serialize, Deserialize)]
pub(in crate::platform::windows) struct Setup {
    pub target: CaptureTarget,
    pub stream: VideoStreamContext,
    pub select_displays: bool,
    pub exclusive: bool,
    /// The client may draw the pointer itself.
    #[serde(default)]
    pub share_cursor: bool,
}

#[derive(Serialize, Deserialize)]
pub(in crate::platform::windows) struct Format {
    pub encoder: String,
    pub nvenc_input: Option<String>,
    pub nvenc_nv12: Option<NvencNv12>,
    pub hdr: Option<HdrMetadata>,
    bounds: [i32; 4],
    pub displays: Option<Vec<DisplayInfo>>,
}

impl Format {
    fn read(capture: &video::Capture, setup: &Setup) -> Self {
        let rect = capture.bounds();
        Self {
            encoder: capture.backend.name().into(),
            nvenc_input: capture.nvenc_input_name().map(str::to_owned),
            nvenc_nv12: capture.nvenc_nv12_path(),
            hdr: capture.hdr_metadata(),
            bounds: [rect.left, rect.top, rect.right, rect.bottom],
            displays: setup
                .select_displays
                .then(|| video::stream_displays(capture.output_name(), setup.exclusive)),
        }
    }

    pub fn bounds(&self) -> RECT {
        let [left, top, right, bottom] = self.bounds;
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(in crate::platform::windows) struct Tick {
    pub idr: bool,
    pub bitrate: Option<u32>,
    pub references: Option<ReferenceStamp>,
    pub select: Option<u32>,
    pub active: bool,
    pub skip: bool,
    /// The client draws the pointer itself (true) or watches it in the picture.
    #[serde(default)]
    pub cursor_mode: Option<bool>,
}

#[derive(Default, Serialize, Deserialize)]
pub(in crate::platform::windows) struct Reply {
    pub format: Option<Format>,
    pub applied_bitrate: Option<u32>,
    pub backpressure_idr: bool,
    pub paced: bool,
    pub need_idr: bool,
    pub paused: bool,
    #[serde(default)]
    pub cursor: Option<CursorUpdate>,
    frame: Option<FrameHeader>,
}

#[derive(Serialize, Deserialize)]
struct FrameHeader {
    key: bool,
    updated: bool,
    timing: FrameClock,
    reference: Option<ReferenceFrame>,
    trace: Option<DesktopUpdateTrace>,
    /// Microseconds the desktop update waited between its composition and the capture.
    #[serde(default)]
    present_lag_us: Option<u32>,
}

pub(in crate::platform::windows) struct Connection {
    output: ChildStdin,
    input: BufReader<ChildStdout>,
}

pub(in crate::platform::windows) struct Process {
    child: Child,
    // Closing this job also terminates the child if the host itself exits.
    job: Option<OwnedHandle>,
}

#[derive(Default)]
struct Manager {
    // Keep the kernel object even if the bounded wait in Process::drop expired.
    // A PID or a boolean cannot distinguish a delayed exit from a live GPU owner.
    previous: Mutex<Option<OwnedHandle>>,
}

static MANAGER: Manager = Manager {
    previous: Mutex::new(None),
};

impl Manager {
    fn available(&self) -> Result<std::sync::MutexGuard<'_, Option<OwnedHandle>>> {
        let mut previous = self.previous.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = previous.as_ref() {
            // SAFETY: this guard owns the handle across the nonblocking wait.
            match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => *previous = None,
                WAIT_TIMEOUT => {
                    anyhow::bail!("The previous capture process is still releasing the GPU")
                }
                _ => {
                    return Err(io::Error::last_os_error())
                        .context("Checking the previous capture process");
                }
            }
        }
        Ok(previous)
    }

    fn spawn(&self, command: &mut Command) -> Result<(Process, Connection)> {
        let mut previous = self.available()?;
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Starting a separate capture process")?;
        let connection = Connection {
            output: child.stdin.take().context("Missing capture stdin")?,
            input: BufReader::new(child.stdout.take().context("Missing capture stdout")?),
        };
        let mut process = Process { child, job: None };
        *previous = Some(process.child.as_handle().try_clone_to_owned()?);
        process.job = Some(
            service_native::contain_capture_child(&process.child)
                .context("Could not tie the capture process to the host")?,
        );
        Ok((process, connection))
    }
}

pub(in crate::platform::windows) fn require_available() -> Result<()> {
    drop(MANAGER.available()?);
    Ok(())
}

impl Process {
    pub fn open(setup: Setup, cancel: &AtomicBool) -> Result<(Self, Connection, Format)> {
        ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("--portable-capture");
        let (process, connection) = MANAGER.spawn(&mut command)?;
        Self::await_open(process, connection, setup, cancel, super::CAPTURE_TIMEOUT)
    }

    fn await_open(
        process: Self,
        mut connection: Connection,
        setup: Setup,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<(Self, Connection, Format)> {
        let (sender, result) = crossbeam_channel::bounded(1);
        thread::Builder::new()
            .name("Portable capture setup".into())
            .spawn(move || {
                let open = (|| {
                    service::send(&mut connection.output, &setup)?;
                    let reply: Result<Format, String> = service::receive(&mut connection.input)?;
                    Ok::<_, anyhow::Error>((connection, reply.map_err(anyhow::Error::msg)?))
                })();
                let _ = sender.send(open);
            })?;
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Timed out waiting for the desktop capture to open"
            );
            match result.recv_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(open) => {
                    ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
                    let (connection, format) = open?;
                    return Ok((process, connection, format));
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(error) => {
                    return Err(error).context("The capture process did not open the desktop");
                }
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Closing the job terminates the process. An assignment failure leaves
        // only the child handle, while the child is still waiting for setup.
        if self.job.take().is_none()
            && let Err(error) = self.child.kill()
        {
            tracing::warn!("Stopping the capture process: {error}");
        }
        // SAFETY: Child owns the process handle throughout this bounded wait.
        if unsafe { WaitForSingleObject(self.child.as_raw_handle(), 1500) } != WAIT_OBJECT_0 {
            tracing::error!("Windows did not confirm that the capture process ended");
        }
    }
}

impl Connection {
    pub fn tick(&mut self, tick: &Tick) -> Result<(Reply, Option<EncodedFrame>)> {
        service::send(&mut self.output, tick)?;
        let mut reply: Reply = service::receive(&mut self.input)?;
        let frame = if let Some(header) = reply.frame.take() {
            let data = service::read_blob(&mut self.input, 16 * 1024 * 1024)?;
            let (capture_ts, ready_ts) = header.timing.instants();
            Some(EncodedFrame {
                reference: header.reference,
                data,
                is_key_frame: header.key,
                desktop_updated: header.updated,
                capture_ts,
                ready_ts,
                queued_ts: Instant::now(),
                queue_trace: None,
                desktop_trace: header.trace,
                present_lag: header
                    .present_lag_us
                    .map(|lag| Duration::from_micros(lag.into())),
            })
        } else {
            None
        };
        Ok((reply, frame))
    }
}

pub fn worker() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
    let setup: Setup = service::receive(&mut input)?;
    let mut capture = match setup.target.open_capture(&setup.stream) {
        Ok(capture) => capture,
        Err(error) => {
            service::send(&mut output, &Err::<Format, _>(format!("{error:#}")))?;
            output.flush()?;
            return Ok(());
        }
    };
    tracing::info!(backend=capture.backend.name(), adapter_luid=%capture.adapter_id(), source=capture.source_name(),
        input=capture.nvenc_input_name(), "Portable video capture opened");
    service::send(
        &mut output,
        &Ok::<_, String>(Format::read(&capture, &setup)),
    )?;
    output.flush()?;
    let mut recovering = false;
    loop {
        let tick: Tick = service::receive(&mut input)?;
        let mut reply = Reply::default();
        while service::check_capture_desktop().is_err() {
            recovering = true;
            // Keep this tick's controls for the owner's desktop. If it never
            // becomes available the parent's capture deadline retires us.
            thread::sleep(Duration::from_millis(100));
        }
        if setup.select_displays
            && !setup.exclusive
            && let Some(id) = tick.select
        {
            match video::display_by_id(id).map(|name| capture.switch_output(&name, &setup.stream)) {
                Some(Ok(())) => reply.need_idr = true,
                Some(Err(error)) => tracing::warn!("Switching the display: {error:#}"),
                None => tracing::warn!("Display {id} is no longer connected"),
            }
            reply.format = Some(Format::read(&capture, &setup));
        }
        if let Some(kbps) = tick.bitrate {
            capture.set_bitrate(kbps);
        }
        if let Some(client_draws) = tick.cursor_mode
            && setup.share_cursor
        {
            capture.set_client_cursor(client_draws);
        }
        let idr = tick.idr
            || reply.need_idr
            || recovering
            || tick
                .references
                .is_some_and(|reference| tick.skip || !capture.invalidate_references(reference));
        reply.need_idr |= idr;
        let frame = if tick.skip {
            capture.backpressured();
            None
        } else {
            if tick.active {
                capture.input_activity()
            }
            match capture.next(idr) {
                Ok(frame) => frame,
                Err(error) => {
                    tracing::warn!("DXGI: {error:#}");
                    recovering = true;
                    reply.backpressure_idr = capture.take_backpressure_idr();
                    let mut previous = String::new();
                    loop {
                        thread::sleep(Duration::from_millis(200));
                        match capture.reopen(&setup.stream) {
                            Ok(()) => break,
                            Err(error) => {
                                let reason = format!("{error:#}");
                                if reason != previous {
                                    tracing::warn!("Capture retry failed: {reason}");
                                    previous = reason;
                                }
                            }
                        }
                    }
                    reply.format = Some(Format::read(&capture, &setup));
                    reply.need_idr = true;
                    None
                }
            }
        };
        if frame.as_ref().is_some_and(|f| f.is_key_frame) {
            recovering = false;
        }
        reply.paused = recovering;
        reply.paced = !tick.skip && capture.internally_paced();
        reply.backpressure_idr |= capture.take_backpressure_idr();
        reply.applied_bitrate = capture.applied_bitrate();
        if setup.share_cursor {
            reply.cursor = capture.take_cursor_update();
        }
        reply.frame = frame.as_ref().map(|f| FrameHeader {
            key: f.is_key_frame,
            updated: f.desktop_updated,
            timing: FrameClock::sample(f),
            reference: f.reference,
            trace: f.desktop_trace,
            present_lag_us: f
                .present_lag
                .map(|lag| lag.as_micros().min(u128::from(u32::MAX)) as u32),
        });
        service::send(&mut output, &reply)?;
        if let Some(frame) = frame {
            service::write_blob(&mut output, &frame.data)?;
        }
        output.flush()?;
    }
}

#[cfg(test)]
mod tests;
