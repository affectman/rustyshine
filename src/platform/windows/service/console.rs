//! Console-side capability probes and the corresponding capture worker endpoint.
use super::{
    PipeKind, Role, accept_pipe, capture_pipe, connect_retry, native, read_blob, receive, send,
    source, video,
};
use crate::host::commands;
use rustyshine_protocol::seam::VideoFormat;
use serde::{Deserialize, Serialize};
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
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
    /// Run the commands that come after this catalog game, once the capture session of this
    /// worker is over. Taken from the owner's approvals, as the game itself.
    AfterGame {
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

/// How often the commands after a session look for the owner's desktop.
const OWNER_CHECK: Duration = Duration::from_secs(2);
/// How many times the owner's worker may leave them without an answer.
const UNANSWERED: u32 = 5;

/// Run the commands that come after a game whose session is over. The owner's worker does
/// it. Behind a lock screen there is none, and the commands wait for the owner to sign in.
pub(super) fn run_after_game(app: i32, command: String) {
    // Before the caller asks for a lock, which ends the worker.
    if after_game_handed_over(app, &command) {
        return;
    }
    crate::platform::spawn_named("after-game", move || {
        let mut unanswered = 0;
        while unanswered < UNANSWERED {
            thread::sleep(OWNER_CHECK);
            if after_game_handed_over(app, &command) {
                return;
            }
            unanswered += u32::from(source().1 == Role::Owner);
        }
        tracing::warn!("The commands after the session did not run: the owner's worker is silent");
    });
}

/// Whether nothing is left to ask of the owner's worker: it took the commands or refused.
fn after_game_handed_over(app: i32, command: &str) -> bool {
    if source().1 != Role::Owner {
        return false;
    }
    let query = ConsoleQuery::AfterGame {
        app,
        command: command.to_owned(),
    };
    let answer = query_console::<Result<(), String>>(query);
    if let Some(Err(error)) = &answer {
        tracing::warn!("The commands after the session did not run: {error}");
    }
    answer.is_some()
}

/// Counts the capture sessions of this worker, one for each beginning and one for each end:
/// odd while a session runs.
pub(super) static CAPTURES: AtomicU64 = AtomicU64::new(0);
/// How long what follows a session waits for it to give the displays back.
const LOCK_AFTER_CAPTURE: Duration = Duration::from_secs(10);

/// The session that runs now.
fn running_capture() -> Option<u64> {
    let count = CAPTURES.load(Ordering::Acquire);
    (count % 2 == 1).then_some(count)
}

/// The service asks for what follows a session right after it closed the stream, while this
/// worker may still be putting the displays back. The next session can begin the moment that
/// is done, so this waits for the end of one session and not for a time without any.
fn wait_for_capture_to_end(capture: Option<u64>, until: Instant) {
    while capture.is_some() && running_capture() == capture && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn LockWorkStation() -> i32;
}

/// The worker's side of `lock_console`. The answer does not wait for the lock: a lock while
/// the displays are being put back would leave the layout for the next sign-in to repair.
/// So the lock waits for the session to end, on its own thread. It waits for the commands
/// after the session as well: the lock ends this worker, and with it those not started yet.
fn lock_when_capture_ends() {
    let capture = running_capture();
    crate::platform::spawn_named("lock-after-stream", move || {
        let until = Instant::now() + LOCK_AFTER_CAPTURE;
        wait_for_capture_to_end(capture, until);
        commands::finished(until);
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
            // Windows was locked while the service asked. It gets no answer and asks again
            // once the owner is back.
            Ok(ConsoleQuery::AfterGame { .. }) if locked => {}
            Ok(ConsoleQuery::AfterGame { app, command }) => {
                let answer = super::approved::launch(app, Some(command.as_str()), |game| {
                    Ok(game.after.clone())
                })
                .map(|lines| {
                    let capture = running_capture();
                    commands::after(lines, move || {
                        wait_for_capture_to_end(capture, Instant::now() + LOCK_AFTER_CAPTURE);
                    });
                })
                .map_err(|error| format!("{error:#}"));
                let _ = send(&mut file, &answer);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A client that quits one game and starts another at once: the next session is there
    /// before anybody could notice that the last one had ended.
    #[test]
    fn what_follows_a_session_does_not_wait_for_the_next_one() {
        let step = || CAPTURES.fetch_add(1, Ordering::Release);
        let wait = |capture| {
            let started = Instant::now();
            wait_for_capture_to_end(capture, started + Duration::from_secs(10));
            started.elapsed() < Duration::from_secs(5)
        };
        assert!(wait(running_capture()));
        step();
        let first = running_capture();
        assert!(first.is_some());
        thread::scope(|scope| {
            let waiting = scope.spawn(|| wait(first));
            thread::sleep(Duration::from_millis(100));
            assert!(!waiting.is_finished());
            step();
            step();
            assert!(waiting.join().unwrap());
        });
        assert!(running_capture().is_some_and(|next| Some(next) != first));
        step();
        assert_eq!(running_capture(), None);
    }
}
