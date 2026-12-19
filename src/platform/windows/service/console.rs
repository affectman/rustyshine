//! Console-side capability probes and the corresponding capture worker endpoint.
use super::{
    PipeKind, Role, accept_pipe, capture_pipe, connect_retry, native, read_blob, receive, send,
    source, video,
};
use rustyshine_protocol::seam::VideoFormat;
use serde::{Deserialize, Serialize};
use std::{
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
enum ConsoleQuery {
    /// Codecs for a display, or for a new virtual monitor without one.
    Formats {
        display: Option<String>,
        kind: String,
        /// Offer AV1 of AMD's encoder, an experiment (Settings::amf_av1). A worker of an
        /// older version ignores it and offers what it always did.
        #[serde(default)]
        amf_av1: bool,
    },
    Capabilities,
    NativePointers,
    /// GPUs, monitors and virtual display drivers for the hardware passport.
    Hardware,
    /// The encoder test, run by the worker that owns the GPU session.
    EncoderTest(crate::platform::encoder_test::TestCommand),
    /// Whether a catalog game would start: approved with this command digest, its
    /// file there, and no administrator rights asked for. Answered by the owner's
    /// worker, which launches games and sees the owner's approvals and settings.
    LaunchCheck {
        app: i32,
        command: String,
    },
    /// Lock Windows once the capture session of this worker is over: a device that
    /// asked for it in its profile has left.
    Lock,
}

/// A worker stuck in a GPU driver must not hang /serverinfo for every client.
const QUERY_DEADLINE: Duration = Duration::from_secs(2);

fn query_console<T: serde::de::DeserializeOwned>(query: ConsoleQuery) -> Option<T> {
    // The Codecs pipe has one instance. Concurrent callers queue here instead of
    // timing out on the pipe and falling back to a session-0 probe.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (pid, role) = source();
    if pid == 0 || !matches!(role, Role::Locked | Role::Owner) {
        return None;
    }
    let file = connect_retry(pid, PipeKind::Codecs).ok()?;
    let never = AtomicBool::new(false);
    let mut pipe =
        capture_pipe::CapturePipe::new(file, Instant::now() + QUERY_DEADLINE, &never, &never)
            .ok()?;
    send(&mut pipe, &query).ok()?;
    let reply = read_blob(&mut pipe, 256 * 1024)
        .inspect_err(|e| tracing::warn!("Request to the capture process: {e:#}"))
        .ok()?;
    serde_json::from_slice(&reply).ok()
}

/// Codec mask for /serverinfo, which any client may poll without pairing.
/// Each answer is reused for 5 s per display and encoder choice.
pub fn console_formats(
    display: Option<&str>,
    kind: &str,
    amf_av1: bool,
) -> Option<Vec<VideoFormat>> {
    type Key = (Option<String>, String, bool, u32, u32);
    type Entry = (Instant, Option<Vec<VideoFormat>>);
    static FORMATS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<Key, Entry>>> =
        std::sync::LazyLock::new(Default::default);
    let (pid, role) = source();
    let key = (
        display.map(str::to_owned),
        kind.to_owned(),
        amf_av1,
        pid,
        role.code(),
    );
    let mut formats = FORMATS.lock().unwrap_or_else(|e| e.into_inner());
    formats.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(5));
    if let Some((_, value)) = formats.get(&key) {
        return value.clone();
    }
    let value = query_console(ConsoleQuery::Formats {
        display: key.0.clone(),
        kind: key.1.clone(),
        amf_av1,
    });
    formats.insert(key, (Instant::now(), value.clone()));
    value
}

pub(super) fn console_capabilities() -> crate::platform::Capabilities {
    static CONSOLE: crate::platform::Cached<crate::platform::Capabilities> =
        crate::platform::Cached::new(Duration::from_secs(3));
    CONSOLE.get(|| {
        let mut caps = query_console(ConsoleQuery::Capabilities).unwrap_or_else(|| {
            let mut caps = super::super::hardware_capabilities();
            caps.diagnostics
                .push("The hardware of the physical console is unavailable right now".into());
            caps
        });
        // The service follows the console to the lock screen and streams it, so a device
        // that locks the computer behind it can still sign in the next time.
        caps.lock_after_stream = true;
        caps
    })
}

/// Lock Windows behind a device that left. The owner's worker does it, once its capture
/// session is over and the displays are back: it runs on the owner's desktop, which
/// this process does not. A console that already shows the lock screen needs nothing.
pub(super) fn lock_console() -> anyhow::Result<()> {
    match source().1 {
        Role::Locked => Ok(()),
        Role::Owner => match query_console::<Result<(), String>>(ConsoleQuery::Lock) {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => anyhow::bail!(error),
            None => anyhow::bail!("The capture process of the owner's desktop did not answer"),
        },
        role => anyhow::bail!("The owner's desktop is not on the console ({role:?})"),
    }
}

/// Whether a capture session of this worker runs. The worker sets it around each one.
pub(super) static CAPTURING: AtomicBool = AtomicBool::new(false);
/// How long a lock waits for the session that just ended to give the displays back.
const LOCK_AFTER_CAPTURE: Duration = Duration::from_secs(10);

#[link(name = "user32")]
unsafe extern "system" {
    fn LockWorkStation() -> i32;
}

/// The worker's side of `lock_console`. The answer does not wait for the lock: the
/// service asks right after it closed the stream, while this worker may still be putting
/// the displays back, and a lock in the middle of that would leave the layout for the
/// next sign-in to repair. So the lock waits for the session to end, on its own thread.
fn lock_when_capture_ends() {
    crate::platform::spawn_named("lock-after-stream", || {
        let waited = Instant::now();
        while CAPTURING.load(std::sync::atomic::Ordering::Acquire)
            && waited.elapsed() < LOCK_AFTER_CAPTURE
        {
            thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: takes no arguments; fails with an error code when the desktop is not
        // the interactive one or is already locked.
        if unsafe { LockWorkStation() } == 0 {
            super::report(
                tracing::Level::WARN,
                &format!(
                    "Windows was not locked after the stream: {}",
                    std::io::Error::last_os_error()
                ),
            );
        } else {
            super::report(
                tracing::Level::INFO,
                "Windows is locked: the device that left asked for it in its profile",
            );
        }
    });
}

/// The console's GPUs and monitors. An older worker that does not know the
/// query closes the pipe, which reads as `None`.
pub(in crate::platform::windows) fn console_hardware()
-> Option<crate::platform::hardware::HardwareReport> {
    query_console(ConsoleQuery::Hardware)
}

/// Answered from the worker's memory: starting only spawns the test process.
pub(in crate::platform::windows) fn console_encoder_test(
    command: crate::platform::encoder_test::TestCommand,
) -> Option<crate::platform::encoder_test::TestSnapshot> {
    query_console(ConsoleQuery::EncoderTest(command))
}

/// Why the owner's worker would not start this game, asked before the stream. `None`
/// when no owner's worker answers, an older one included: the launch itself tells then.
pub(super) fn console_launch_check(app: i32, command: String) -> Option<Result<(), String>> {
    if source().1 != Role::Owner {
        return None;
    }
    query_console(ConsoleQuery::LaunchCheck { app, command })
}

pub(in crate::platform::windows) fn console_native_pointers() -> bool {
    source().1 == Role::Owner && query_console(ConsoleQuery::NativePointers) == Some(true)
}

pub(super) fn serve_queries(locked: bool) {
    loop {
        if native::capture_retired() {
            break;
        }
        let Ok(mut file) = accept_pipe(PipeKind::Codecs) else {
            if native::capture_retired() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        match receive(&mut file) {
            Ok(ConsoleQuery::Formats {
                display,
                kind,
                amf_av1,
            }) => {
                // No display means a new virtual monitor for the session.
                let mut formats = match display.as_deref() {
                    Some(name) => video::supported_codecs(Some(name), &kind, amf_av1),
                    None if locked => video::supported_codecs(None, &kind, amf_av1),
                    None => video::virtual_codecs(&kind, amf_av1),
                };
                if locked && display.is_some() {
                    let login = video::supported_codecs(None, &kind, amf_av1);
                    formats.retain(|format| login.contains(format));
                }
                let _ = send(&mut file, &formats);
            }
            Ok(ConsoleQuery::Capabilities) => {
                let _ = send(&mut file, &crate::platform::capabilities());
            }
            Ok(ConsoleQuery::Hardware) => {
                // NVENC capabilities are cached per GPU and driver, so this stays
                // well inside the query deadline after the first read.
                let _ = send(&mut file, &super::super::hardware::local_devices());
            }
            Ok(ConsoleQuery::EncoderTest(command)) => {
                let _ = send(
                    &mut file,
                    &super::super::capture::encoder_test::local(command),
                );
            }
            Ok(ConsoleQuery::LaunchCheck { app, command }) => {
                let verdict = if locked {
                    Err("Launching a game requires the owner to be signed in".to_owned())
                } else {
                    super::approved::launch(app, Some(command.as_str()), super::super::check_game)
                        .map_err(|error| format!("{error:#}"))
                };
                let _ = send(&mut file, &verdict);
            }
            Ok(ConsoleQuery::NativePointers) => {
                let _ = send(
                    &mut file,
                    &(!locked && super::super::input::pointer::supported()),
                );
            }
            Ok(ConsoleQuery::Lock) => {
                // The lock screen's own worker has nothing left to lock.
                if !locked {
                    lock_when_capture_ends();
                }
                let _ = send(&mut file, &Ok::<(), String>(()));
            }
            Err(_) => {}
        }
    }
}
