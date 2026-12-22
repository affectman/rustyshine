//! Portable GPU calls run in a child process. The parent retains the display
//! journal and input state, so it can retire a stalled driver and restore both.
use super::{
    display::CaptureTarget,
    service,
    service::native as service_native,
    tick::{self, CaptureTick},
    tick_server::{ServeOptions, TickServer},
    video,
};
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

/// The pipes to the child: capture ticks go down its stdin, answers come up its stdout.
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

impl io::Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// The child: open the capture the parent asks for, then serve its ticks until it
/// closes the pipes.
pub fn worker() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
    let setup: Setup = service::receive(&mut input)?;
    let capture = match setup.target.open_capture(&setup.stream) {
        Ok(capture) => capture,
        Err(error) => {
            service::send(&mut output, &Err::<Format, _>(format!("{error:#}")))?;
            output.flush()?;
            return Ok(());
        }
    };
    tracing::info!(backend=capture.backend.name(), adapter_luid=%capture.adapter_id(), source=capture.source_name(),
        input=capture.nvenc_input_name(), rfi=capture.keeps_references(), "Portable video capture opened");
    service::send(
        &mut output,
        &Ok::<_, String>(Format::read(&capture, &setup)),
    )?;
    output.flush()?;
    let mut server = TickServer::new(
        capture,
        &setup.stream,
        ServeOptions {
            select_displays: setup.select_displays,
            share_cursor: setup.share_cursor,
            exclusive: setup.exclusive,
            fatal_errors: false,
            label: None,
        },
    )?;
    let _raised =
        super::super::scheduling::raise_capture(setup.stream.experiments.realtime_threads);
    let served = serve_ticks(&mut input, &mut output, &mut server);
    if let Err(error) = &served {
        // The parent hears why, unless it closed the pipes first. The portable host
        // starts games itself, so a failure here is never the game's launch.
        let _ = tick::fail(&mut output, error, false);
    }
    served
}

fn serve_ticks(
    input: &mut impl io::Read,
    output: &mut impl Write,
    server: &mut TickServer,
) -> Result<()> {
    loop {
        let mut request: CaptureTick = service::receive(input)?;
        server.apply(&mut request);
        // If the owner's desktop never comes back, the parent's capture deadline retires
        // this process.
        if let Err(error) = service::check_capture_desktop() {
            let reply = server.pause(&request, error, None)?;
            tick::respond(output, &reply, &[])?;
            continue;
        }
        server.resume();
        let (reply, frame) = server.serve(&request, None)?;
        if let Some(mode) = server.mode_change() {
            tracing::info!("Portable capture: {mode}");
        }
        tick::respond(
            output,
            &reply,
            frame.as_ref().map_or(&[], |frame| frame.data.as_slice()),
        )?;
    }
}

#[cfg(test)]
mod tests;
