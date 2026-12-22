//! Desktop capture from a consented GNOME Wayland session. The portal handle lives
//! while its helper can confirm the previous capture was stopped.
mod bridge;
mod grant;
mod power;

use super::{
    ActiveStream, Capabilities, DeviceOption, Guard, Platform, StreamControl, StreamIo,
    StreamScreen,
};
use crate::settings::DeviceProfile;
use anyhow::{Context, Result, bail, ensure};
use bridge::Bridge;
use crossbeam_channel::{Sender, bounded};
use rustyshine_protocol::seam::{
    ColorSpace, InputEvent, ReceivedInput, VideoFormat, VideoStreamContext,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

fn helper_files() -> Result<tempfile::TempDir> {
    let files = tempfile::tempdir()?;
    for (name, source) in [
        ("desktop.py", include_str!("desktop.py")),
        ("portal.py", include_str!("portal.py")),
        ("media.py", include_str!("media.py")),
        ("h264.py", include_str!("h264.py")),
        ("sound.py", include_str!("sound.py")),
        ("probe.py", include_str!("probe.py")),
    ] {
        fs::write(files.path().join(name), source)?;
    }
    Ok(files)
}

#[derive(Clone, Default, Deserialize)]
struct Output {
    id: String,
    name: String,
}

#[derive(Clone, Default, Deserialize)]
struct Inventory {
    h264: bool,
    #[serde(default)]
    encoders: Vec<String>,
    portal: bool,
    audio: Vec<Output>,
    default: String,
    messages: Vec<String>,
}

fn inspect() -> Result<Inventory> {
    let files = helper_files()?;
    let mut command = Command::new("/usr/bin/python3");
    command.arg("-B").arg(files.path().join("probe.py"));
    Ok(serde_json::from_slice(&probe_output(
        &mut command,
        Duration::from_secs(8),
    )?)?)
}

fn probe_output(command: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let deadline = Instant::now() + timeout;
    let mut child = command
        .process_group(0)
        .stdout(Stdio::piped())
        .spawn()
        .context("Could not start the Linux check")?;
    let result = (|| {
        let mut pipe = child
            .stdout
            .take()
            .context("No output from the Linux helper")?;
        let fd = pipe.as_raw_fd();
        // SAFETY: the pipe is a new read-only descriptor owned exclusively by this invocation.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut output = Vec::new();
        let mut buf = [0; 8192];
        loop {
            ensure!(
                Instant::now() < deadline,
                "The portal and GStreamer check timed out"
            );
            match pipe.read(&mut buf) {
                Ok(0) => {
                    if let Some(status) = child.try_wait()? {
                        return Ok((status, output));
                    }
                }
                Ok(n) => {
                    ensure!(
                        output.len() + n <= 4 * 1024 * 1024,
                        "The Linux check reply is too large"
                    );
                    output.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    match result {
        Ok((status, output)) => {
            ensure!(status.success(), "The Linux check failed: {status}");
            Ok(output)
        }
        Err(error) => {
            // SAFETY: the child has not been reaped, so its process group ID cannot be reused.
            if unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) } < 0 {
                let kill_error = std::io::Error::last_os_error();
                if kill_error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.context(kill_error));
                }
            }
            child.wait()?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn drains_large_output_and_reaps_stalled_probe() -> Result<()> {
        let python = |code| {
            let mut command = Command::new("/usr/bin/python3");
            command.args(["-c", code]);
            command
        };
        let large = probe_output(&mut python("print('a'*524288)"), Duration::from_secs(5))?;
        assert_eq!(large.len(), 524289);
        let dir = tempfile::tempdir()?;
        let pid_file = dir.path().join("child.pid");
        let mut hung = python(
            "import subprocess,sys,time; p=subprocess.Popen(['sleep','60']); open(sys.argv[1],'w').write(str(p.pid)); time.sleep(60)",
        );
        hung.arg(&pid_file);
        let error = probe_output(&mut hung, Duration::from_secs(1)).unwrap_err();
        assert!(error.to_string().contains("timed out"));
        let pid: u32 = std::fs::read_to_string(pid_file)?.parse()?;
        let exited = || match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            Ok(stat) => stat.split_whitespace().nth(2) == Some("Z"),
        };
        let until = Instant::now() + Duration::from_secs(1);
        while !exited() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(exited(), "probe subprocess is still running");
        Ok(())
    }
}

#[derive(Default)]
struct Cached {
    inventory: Inventory,
    when: Option<Instant>,
    checking: bool,
}

fn cache() -> &'static Mutex<Cached> {
    static CACHE: OnceLock<Mutex<Cached>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn refresh() {
    let inventory = inspect().unwrap_or_else(|e| Inventory {
        messages: vec![e.to_string()],
        ..Inventory::default()
    });
    *cache().lock().unwrap() = Cached {
        inventory,
        when: Some(Instant::now()),
        checking: false,
    };
}

fn read_capabilities() -> Capabilities {
    let mut cache = cache().lock().unwrap();
    if !cache.checking
        && cache
            .when
            .is_none_or(|t| t.elapsed() > Duration::from_secs(20))
    {
        cache.checking = true;
        thread::spawn(refresh);
    }
    let found = &cache.inventory;
    let mut diagnostics = found.messages.clone();
    diagnostics.extend(grant::status());
    Capabilities {
        os: "Linux".to_owned(),
        displays: if found.portal {
            vec![DeviceOption {
                id: "portal".into(),
                name: "Выбрать монитор в GNOME".into(),
                ..DeviceOption::default()
            }]
        } else {
            Vec::new()
        },
        audio_outputs: found
            .audio
            .iter()
            .map(|d| DeviceOption {
                id: d.id.clone(),
                name: d.name.clone(),
                ..DeviceOption::default()
            })
            .collect(),
        default_audio: found.default.clone(),
        encoders: found.encoders.clone(),
        codecs: if found.h264 {
            vec![VideoFormat::H264]
        } else {
            Vec::new()
        },
        diagnostics,
        ..Capabilities::default()
    }
}

/// Desktop capture from a consented GNOME Wayland session.
pub struct Linux;

impl Platform for Linux {
    type Screen = Screen;

    fn init() -> Result<()> {
        refresh();
        Ok(())
    }
    fn on_shutdown(stop: Arc<AtomicBool>) -> Result<Guard> {
        Ok(Box::new(super::unix::Shutdown::register(stop)?))
    }
    fn keep_awake() -> Option<Guard> {
        power::KeepAwake::new().map(|awake| Box::new(awake) as Guard)
    }
    fn protect_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
        super::unix::private_profile(dir, default_profile)
    }
    fn panel_action(path: &str) -> Option<Result<()>> {
        (path == "/authorize-display").then(grant::authorize_display)
    }
    fn read_capabilities() -> Capabilities {
        read_capabilities()
    }
    fn read_hardware() -> super::hardware::HardwareReport {
        super::hardware::portable_report()
    }
    fn current_mode(_display: &str) -> Result<(u32, u32, u32)> {
        current_mode()
    }
    fn prepare(
        display: &str,
        profile: &DeviceProfile,
        video: &VideoStreamContext,
        cancel: &AtomicBool,
        _owner: &str,
    ) -> Result<Screen> {
        prepare(display, profile, video, cancel)
    }
}

type Mode = (u32, u32, u32);
static CURRENT: Mutex<Option<Mode>> = Mutex::new(None);

fn current_mode() -> Result<Mode> {
    CURRENT
        .lock()
        .unwrap()
        .context("The portal does not report the physical mode of the selected monitor")
}

pub struct Screen {
    name: String,
    bridge: Option<Arc<Bridge>>,
}

fn stream_color(video: &VideoStreamContext) -> Result<&'static str> {
    ensure!(
        video.video_format == VideoFormat::H264,
        "Choose H.264 on Linux"
    );
    match video.color_space {
        ColorSpace::Rec601 => Ok("bt601"),
        ColorSpace::Rec709 => Ok("bt709"),
        ColorSpace::Rec2020 => {
            bail!("On Linux use SDR BT.601 or BT.709: BT.2020 is not available yet")
        }
    }
}

fn prepare(
    display: &str,
    profile: &DeviceProfile,
    video: &VideoStreamContext,
    cancel: &AtomicBool,
) -> Result<Screen> {
    ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
    ensure!(
        !profile.virtual_monitor && !profile.match_mode && !profile.exclusive,
        "On Linux choose a physical display in its current mode"
    );
    ensure!(
        display.is_empty() || display == "portal",
        "Choose the display through the GNOME portal"
    );
    stream_color(video)?;
    Screen::select(cancel)
}

impl Screen {
    fn select(cancel: &AtomicBool) -> Result<Self> {
        let selected = grant::take(cancel)?;
        *CURRENT.lock().unwrap() = selected.mode;
        Ok(Self {
            name: selected.name,
            bridge: Some(Arc::new(selected.bridge)),
        })
    }

    fn reusable_bridge(&mut self, select: impl FnOnce() -> Result<Self>) -> Result<Arc<Bridge>> {
        if let Some(bridge) = &self.bridge
            && bridge.is_reusable()
        {
            return Ok(bridge.clone());
        }
        // A disconnected client preserves the reservation. If stop was not acknowledged,
        // discard the helper and its portal session before waiting for a new selection.
        self.restore()?;
        *self = select()?;
        Ok(self
            .bridge
            .as_ref()
            .context("The portal session ended")?
            .clone())
    }
}

impl StreamScreen for Screen {
    fn name(&self) -> &str {
        &self.name
    }

    fn start(
        &mut self,
        video: &VideoStreamContext,
        audio: &str,
        io: StreamIo,
    ) -> Result<Box<dyn ActiveStream>> {
        let color = stream_color(video)?;
        let bridge = self.reusable_bridge(|| Self::select(&io.control.cancel))?;
        bridge.attach(&io);
        let started = bridge.start_capture(
            json!([
                "start",
                video.width,
                video.height,
                video.fps,
                video.bitrate,
                video.full_range,
                audio,
                color,
                io.linux_encoder
            ]),
            &io.control.cancel,
        );
        let encoder = match started {
            Ok(encoder) => encoder,
            Err(err) => {
                bridge.detach();
                if let Err(stop_error) = bridge.stop_capture(Duration::from_secs(2)) {
                    tracing::warn!("Stopping Linux capture: {stop_error:#}");
                }
                return Err(err);
            }
        };
        let (stop, stopped) = bounded::<()>(1);
        let recovery_bridge = bridge.clone();
        let recovery = io.recovery;
        let ready = io.control.ready.clone();
        let worker = thread::spawn(move || {
            loop {
                crossbeam_channel::select! {
                    recv(stopped) -> _ => break,
                    recv(recovery) -> event => {
                        let Ok(event) = event else { break };
                        let (idr, _) = ready.drain_controls(std::iter::once(event).chain(recovery.try_iter()));
                        if idr && !recovery_bridge.request_idr() { break; }
                    }
                }
            }
        });
        Ok(Box::new(Running {
            encoder,
            bridge,
            stop,
            worker: Some(worker),
            control: io.control,
        }))
    }

    fn restore(&mut self) -> Result<()> {
        if self.bridge.take().is_some() {
            *CURRENT.lock().unwrap() = None;
            grant::release();
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

struct Running {
    encoder: String,
    bridge: Arc<Bridge>,
    stop: Sender<()>,
    worker: Option<JoinHandle<()>>,
    control: StreamControl,
}

impl ActiveStream for Running {
    fn encoder(&self) -> &str {
        &self.encoder
    }
    fn input(&mut self, event: ReceivedInput) {
        if let Some(command) = input_command(event.event)
            && let Err(error) = self.bridge.send(command)
        {
            self.control.fail(error.to_string());
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.bridge.detach();
        let _ = self.stop.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Err(error) = self.bridge.stop_capture(Duration::from_secs(2)) {
            tracing::warn!("Stopping Linux capture: {error:#}");
        }
    }
}

fn input_command(event: InputEvent) -> Option<Value> {
    use InputEvent::*;
    Some(match event {
        KeyDown { keycode } => json!(["key", keycode, 1]),
        KeyUp { keycode } => json!(["key", keycode, 0]),
        MouseButtonDown { button } => json!(["button", button, 1]),
        MouseButtonUp { button } => json!(["button", button, 0]),
        MouseMoveRelative { dx, dy } => json!(["rel", dx, dy]),
        MouseMoveAbsolute {
            x,
            y,
            screen_width,
            screen_height,
        } => json!(["abs", x, y, screen_width, screen_height]),
        ScrollHorizontal { amount } => json!(["wheel", true, amount]),
        ScrollVertical { amount } => json!(["wheel", false, amount]),
        Text { .. }
        | GamepadUpdate(_)
        | GamepadDisconnected { .. }
        | GamepadArrival { .. }
        | GamepadMotion { .. }
        | GamepadTouch { .. }
        | GamepadBattery { .. }
        | Pen { .. }
        | Touch { .. }
        | RefreshPointers => return None,
    })
}
