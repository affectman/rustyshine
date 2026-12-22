//! The network service owns Moonlight for the lifetime of the connection. Each
//! worker serves one Windows desktop. Its pipe is local and bound to the SCM PID.
#![cfg_attr(
    test,
    expect(
        clippy::undocumented_unsafe_blocks,
        reason = "written before SAFETY comments were required"
    )
)]
use super::{
    capture::{tick, tick_server, video},
    display, input, recent, setup, sound,
};
#[cfg(test)]
use crate::platform::windows::capture::tick::{CaptureReply, CaptureTick};
use native::{PipeKind, accept_pipe, connect_pipe, source};
use role::Role;
mod access;
mod approved;
mod audio;
mod capture_pipe;
pub(super) use capture_pipe::CapturePipe;
mod clipboard;
mod console;
mod desktop_input;
mod launch;
pub(super) mod native;
#[cfg(test)]
mod native_tests;
mod panel;
mod role;
mod stream;
mod worker;
use crate::settings::DeviceProfile;
pub use access::{
    approve_elevated_game, request_session_access, session_access, session_input,
    set_session_access,
};
use anyhow::{Context, Result, ensure};
pub use console::console_formats;
pub(super) use console::{console_encoder_test, console_hardware, console_native_pointers};
pub use panel::{management, panel_port, user_panel};
use rustyshine_protocol::seam::VideoStreamContext;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
pub(super) use stream::ServiceBackend;
use worker::LoginDesktop;
#[cfg(test)]
use worker::Parked;
pub use worker::worker;

static ARGS: OnceLock<Vec<String>> = OnceLock::new();
static LOCK_WORKER: AtomicBool = AtomicBool::new(false);

fn report(level: tracing::Level, message: &str) {
    native::event(level, message)
}
pub(super) fn input_blocked() {
    let message = "Windows refused remote input. If an administrator window is active, Win+D returns to the desktop.";
    if source().0 == std::process::id() {
        report(tracing::Level::WARN, message);
    } else {
        tracing::warn!("{message}");
    }
}
pub fn network() -> bool {
    ARGS.get().is_some()
}
/// Restart the computer for a paired device. The service asks the broker, which has
/// the right to; a portable host restarts Windows with its owner's own rights.
pub fn restart_computer(device: &str) -> Result<()> {
    power(native::PowerAction::Restart, device)
}
/// Put the computer to sleep for a paired device, the same way.
pub fn sleep_computer(device: &str) -> Result<()> {
    power(native::PowerAction::Sleep, device)
}
fn power(action: native::PowerAction, device: &str) -> Result<()> {
    if network() {
        native::request_power(action, device)
    } else {
        native::power_now(action, device)
    }
}
pub(super) use native::can_sleep;
pub fn stopping() -> bool {
    network() && native::stopping()
}
pub fn dispatch(args: &[String]) -> Result<()> {
    let is_net = args[0] == "--network-service";
    let sid = if is_net {
        ARGS.set(args[1..].to_vec()).unwrap();
        // Windows marks the stream's sockets for SYSTEM, not for this service's account:
        // the broker marks them.
        rustyshine_protocol::priority::mark_through(native::request_mark);
        ""
    } else {
        args.get(1).context("Missing console owner SID")?
    };
    fn main() -> i32 {
        match crate::host::run(ARGS.get().unwrap()) {
            Ok(()) => 0,
            Err(e) => {
                report(tracing::Level::ERROR, &format!("Network service: {e:#}"));
                1
            }
        }
    }
    let code = native::dispatch(is_net, sid, main);
    ensure!(
        code == 0,
        "SCM: {}",
        std::io::Error::from_raw_os_error(code as i32)
    );
    Ok(())
}
pub fn owner_desktop() -> bool {
    matches!(source(), (1.., Role::Owner))
}
pub fn current_owner_panel() -> bool {
    native::current_owner_panel()
}

/// Whether a launch or a resume can start now, asked before any stream: the device
/// shows the reason it gets.
pub fn available(app: Option<i32>, game: Option<&crate::settings::Game>) -> Result<()> {
    authorize_launch(source(), app)?;
    match (app, game) {
        (Some(app), Some(game)) => launch::check_game(app, game),
        _ => Ok(()),
    }
}
fn authorize_launch((pid, role): (u32, Role), app: Option<i32>) -> Result<()> {
    let desktop = rustyshine_protocol::config::ApplicationConfig {
        title: "Desktop".into(),
    }
    .id();
    ensure!(
        role != Role::Locked || app == Some(desktop),
        "Only Desktop is available before Windows sign-in"
    );
    ensure!(
        pid != 0 && (role == Role::Locked || role == Role::Owner),
        "The owner's console is unavailable"
    );
    Ok(())
}
pub(super) fn require_login_desktop() -> Result<()> {
    ensure!(
        LOCK_WORKER.load(Ordering::Relaxed) && native::locked_desktop(),
        "The sign-in screen changed"
    );
    Ok(())
}
/// WTS, OpenInputDesktop and GetUserObjectInformation on every call. A success is
/// reused for 100 ms; a failure, such as a UAC prompt, is checked again each time.
pub fn check_capture_desktop() -> Result<()> {
    static DESKTOP: super::recent::RecentOk = super::recent::RecentOk::new();
    DESKTOP.check(|| {
        if LOCK_WORKER.load(Ordering::Relaxed) {
            require_login_desktop()
        } else {
            display::require_user_desktop()
        }
    })
}
fn connect_retry(pid: u32, kind: PipeKind) -> Result<File> {
    let start = Instant::now();
    loop {
        let error = match connect_pipe(pid, kind) {
            Ok(file) => return Ok(file),
            Err(error) => error,
        };
        // Each request uses a fresh pipe instance. Its predecessor may still be closing.
        if !matches!(error.raw_os_error(), Some(2 | 231))
            || start.elapsed() >= Duration::from_secs(1)
        {
            return Err(error.into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}
pub(super) fn write_blob(f: &mut impl Write, data: &[u8]) -> Result<()> {
    f.write_all(&u32::try_from(data.len())?.to_le_bytes())?;
    f.write_all(data)?;
    Ok(())
}
pub(super) fn read_blob(f: &mut impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut len = [0; 4];
    f.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= limit, "Console IPC message too large");
    // Read into spare capacity instead of zeroing a keyframe-sized buffer first.
    let mut data = Vec::with_capacity(len);
    f.take(len as u64).read_to_end(&mut data)?;
    if data.len() != len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(data)
}
pub(super) fn send<T: Serialize>(f: &mut impl Write, m: &T) -> Result<()> {
    write_blob(f, &serde_json::to_vec(m)?)
}
pub(super) fn receive<T: serde::de::DeserializeOwned>(f: &mut impl Read) -> Result<T> {
    Ok(serde_json::from_slice(&read_blob(f, 256 * 1024)?)?)
}
#[derive(Serialize, Deserialize, Clone)]
struct Setup {
    desktop_id: [u8; 16],
    #[serde(default)]
    stream_id: Option<[u8; 16]>,
    video: VideoStreamContext,
    profile: DeviceProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_client: Option<uuid::Uuid>,
    /// The owner and application id only. The worker looks the game up in the
    /// owner's approved catalog and never runs a command line from this service.
    game: Option<(String, i32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_command: Option<String>,
    /// A reservation-scoped receipt key, unchanged by reconnects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_launch_id: Option<[u8; 16]>,
    /// Negotiated Rustylight extensions the worker handles on the desktop.
    #[serde(default)]
    extensions: u32,
    #[serde(default)]
    microphone_output: String,
    /// The owner lets the monitor appear on a sign-in screen that the console leaves
    /// at sign-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sign_in_monitor: bool,
    /// The monitor the stream already holds. The worker takes it over instead of
    /// asking for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    monitor: Option<display::Target>,
    /// The display layout from before that monitor appeared, when the worker that
    /// asked for it could not keep the journal itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<display::Journal>,
}

/// What a worker answers when the stream has no monitor yet.
#[derive(Serialize, Deserialize)]
enum LeaseReady {
    /// The layout is on record and the monitor can be leased now. `render` is the GPU
    /// the worker will encode on. The sign-in screen cannot write the owner's journal
    /// and hands the layout over as `original`.
    JournalSaved {
        #[serde(default)]
        render: Option<display::lease::Gpu>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        original: Option<display::Journal>,
    },
    /// This desktop is streamed without the monitor.
    Declined,
}

pub fn import_retired_profile(dir: &Path) -> Result<()> {
    let Some(root) = std::env::var_os("ProgramFiles") else {
        return Ok(());
    };
    let install = std::path::PathBuf::from(root).join("Rustyshine");
    let Ok(retired) = std::fs::read_to_string(install.join("owner/retired")) else {
        return Ok(());
    };
    let marker = dir.join("imported-service");
    if std::fs::read_to_string(&marker).is_ok_and(|s| s == retired) {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("host.lock"))?;
    lock.try_lock().context("Profile is busy")?;
    super::setup::profile::Snapshot::read(&install.join("profile"))?.restore(dir)?;
    std::fs::write(marker, retired)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{
        fs::OpenOptions,
        io,
        os::windows::{fs::OpenOptionsExt, io::FromRawHandle},
        sync::Arc,
    };
    use windows::{
        Win32::{
            Foundation::ERROR_PIPE_CONNECTED,
            Storage::FileSystem::{
                FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
            },
            System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        },
        core::HSTRING,
    };

    /// One tick → header → frame exchange as the network service runs it, over a pipe
    /// made like the worker's: 256 KiB out, 8 KiB in, an overlapped client. Prints p50
    /// and p95 per frame for a P-frame and a keyframe.
    #[test]
    #[ignore = "timing benchmark: cargo test --release -- --ignored --nocapture frame_ipc_round_trip"]
    fn frame_ipc_round_trip() -> Result<()> {
        use windows::Win32::System::Pipes::PIPE_TYPE_BYTE;
        let name = format!(r"\\.\pipe\Rustyshine.Bench.{}", uuid::Uuid::new_v4());
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(&name),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                256 * 1024,
                8192,
                0,
                None,
            )
        };
        ensure!(!handle.is_invalid(), io::Error::last_os_error());
        let mut worker = unsafe { File::from_raw_handle(handle.0) };
        let client = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(&name)?;
        if let Err(error) = unsafe { ConnectNamedPipe(handle, None) }
            && error.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return Err(error.into());
        }
        let (stop, cancelled) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut service = capture_pipe::CapturePipe::new(
            client,
            Instant::now() + Duration::from_secs(600),
            &stop,
            &cancelled,
        )?;
        // About the size of a real header: timing, encoder, screen and a trace.
        let header = serde_json::json!({
            "timing": {"capture": 123_456_789, "ready": 123_460_000},
            "encoder": "NVENC HEVC", "nvenc_input": "NV12-shader",
            "screen": "2560×1600 · 120 Гц",
            "desktop_trace": {"worker": 32, "frame": 8, "present": 9001, "acquired": 9100,
                "accumulated": 2},
            "key": false, "updated": true, "feedback": [], "input_bounds": null,
        });
        let request = CaptureTick {
            input_active: true,
            ..Default::default()
        };
        for (size, rounds) in [(60_000usize, 3000usize), (800_000, 400)] {
            let reply: CaptureReply = serde_json::from_value(header.clone())?;
            let echo = thread::spawn(move || -> Result<File> {
                let frame = vec![7u8; size];
                for _ in 0..rounds + rounds / 10 {
                    read_blob(&mut worker, 64 * 1024)?;
                    tick::respond(&mut worker, &reply, &frame)?;
                }
                Ok(worker)
            });
            let mut times = Vec::with_capacity(rounds);
            for round in 0..rounds + rounds / 10 {
                let start = Instant::now();
                let answer = tick::exchange(&mut service, &request)?;
                std::hint::black_box(answer);
                if round >= rounds / 10 {
                    times.push(start.elapsed().as_secs_f64() * 1e6);
                }
            }
            worker = echo.join().unwrap()?;
            times.sort_by(f64::total_cmp);
            println!(
                "frame_ipc {size:>6} B: p50 {:>6.1} p95 {:>6.1} us",
                times[times.len() / 2],
                times[times.len() * 95 / 100]
            );
        }
        Ok(())
    }

    pub(super) fn pipe_pair(client_flags: u32) -> Result<(File, File)> {
        let name = format!(r"\\.\pipe\Rustyshine.Test.{}", uuid::Uuid::new_v4());
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(&name),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error().into());
        }
        let server = unsafe { File::from_raw_handle(handle.0) };
        let client = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(client_flags)
            .open(name)?;
        if let Err(error) = unsafe { ConnectNamedPipe(handle, None) }
            && error.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return Err(error.into());
        }
        Ok((server, client))
    }

    #[test]
    fn capture_deadline_interrupts_silent_partial_and_blocked_transfers() -> Result<()> {
        // The server stays open until the deadline is observed, including on test failure.
        for (prefix, writing) in [
            (&[][..], false),
            (&[3, 0], false),
            (&[3, 0, 0, 0, 1], false),
            (&[], true),
        ] {
            let (mut peer, file) = pipe_pair(FILE_FLAG_OVERLAPPED.0)?;
            peer.write_all(prefix)?;
            let (tx, rx) = crossbeam_channel::bounded(1);
            let worker = thread::spawn(move || -> Result<()> {
                let stop = AtomicBool::new(false);
                let mut file = capture_pipe::CapturePipe::new(
                    file,
                    Instant::now() + Duration::from_millis(120),
                    &stop,
                    &stop,
                )?;
                let result = if writing {
                    write_blob(&mut file, &vec![1; 512 * 1024])
                } else {
                    read_blob(&mut file, 1024).map(drop)
                };
                let error = result
                    .expect_err("peer is stalled")
                    .downcast::<io::Error>()?;
                tx.send(error.kind())?;
                Ok(())
            });
            let outcome = rx.recv_timeout(Duration::from_secs(3));
            drop(peer);
            worker.join().unwrap()?;
            assert_eq!(outcome?, io::ErrorKind::TimedOut);
        }
        Ok(())
    }

    #[test]
    fn capture_pipe_transfers_complete_records_and_observes_session_cancel() -> Result<()> {
        let (mut peer, file) = pipe_pair(FILE_FLAG_OVERLAPPED.0)?;
        let stop = AtomicBool::new(false);
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut client = capture_pipe::CapturePipe::new(
            file,
            Instant::now() + Duration::from_secs(12),
            &stop,
            &cancelled,
        )?;
        const FRAME_SIZE: usize = 512 * 1024;
        let echo = thread::spawn(move || -> Result<File> {
            for _ in 0..2 {
                let data = read_blob(&mut peer, FRAME_SIZE)?;
                write_blob(&mut peer, &data)?;
            }
            Ok(peer)
        });
        let frame = vec![42; FRAME_SIZE];
        for data in [b"header".as_slice(), &frame] {
            write_blob(&mut client, data)?;
            assert_eq!(read_blob(&mut client, FRAME_SIZE)?, data);
        }
        let _peer = echo.join().unwrap()?;
        let flag = cancelled.clone();
        let cancel = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            flag.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let error = read_blob(&mut client, 1024)
            .unwrap_err()
            .downcast::<io::Error>()?;
        cancel.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(started.elapsed() < Duration::from_secs(3));
        Ok(())
    }

    #[test]
    fn a_pipe_the_service_closed_is_the_end_of_the_stream_and_a_bad_request_is_not() -> Result<()> {
        let (mut worker_end, service_end) = pipe_pair(0)?;
        // A request the worker cannot read is an error of the stream.
        let mut service_end = service_end;
        write_blob(&mut service_end, b"not a request")?;
        let garbled = receive::<CaptureTick>(&mut worker_end)
            .err()
            .expect("a garbled request is refused");
        assert!(!worker::pipe_closed(&garbled), "{garbled:#}");
        // The service is done with the stream and closes its end.
        drop(service_end);
        let closed = receive::<CaptureTick>(&mut worker_end)
            .err()
            .expect("nothing is left to read");
        assert!(worker::pipe_closed(&closed), "{closed:#}");
        Ok(())
    }

    #[test]
    fn locked_console_only_accepts_desktop() {
        let desktop = rustyshine_protocol::config::ApplicationConfig {
            title: "Desktop".into(),
        }
        .id();
        assert!(authorize_launch((44, Role::Locked), Some(desktop)).is_ok());
        assert!(authorize_launch((44, Role::Locked), Some(7)).is_err());
        assert!(authorize_launch((44, Role::Locked), None).is_err());
        assert!(authorize_launch((44, Role::Owner), Some(7)).is_ok());
        assert!(authorize_launch((44, Role::Foreign), Some(desktop)).is_err());
        assert!(authorize_launch((0, Role::Owner), Some(desktop)).is_err());
    }
}
