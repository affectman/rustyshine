//! Capture worker registration, per-desktop capture and resource lifetime.
use super::{
    LOCK_WORKER, LeaseReady, PipeKind, Role, Setup, accept_pipe, approved, audio,
    check_capture_desktop, console, desktop_input, display, input,
    launch::{LaunchFailed, WorkerGames},
    native, receive, report, require_login_desktop, send, source,
    tick::{self, CaptureTick},
    tick_server::{FeedbackWake, ServeOptions, TickServer},
    video,
};
use crate::host::commands;
use crate::platform::{spawn_named, windows::extensions};
use crate::settings::DeviceProfile;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

pub(super) struct LoginDesktop;
impl LoginDesktop {
    pub(super) fn attach(locked: bool) -> Result<Option<Self>> {
        if !locked {
            return Ok(None);
        }
        ensure!(native::attach_login(), "Windows login desktop unavailable");
        Ok(Some(Self))
    }
}
impl Drop for LoginDesktop {
    fn drop(&mut self) {
        native::detach_login()
    }
}

const SCREEN_GRACE: Duration = Duration::from_secs(2);

pub(super) struct Parked<T> {
    stream: [u8; 16],
    slot: Arc<Mutex<Option<T>>>,
}

impl<T: Send + 'static> Parked<T> {
    pub(super) fn hold(stream: [u8; 16], value: T, grace: Duration) -> Self {
        let slot = Arc::new(Mutex::new(Some(value)));
        let expire = Arc::clone(&slot);
        spawn_named("parked-expiry", move || {
            thread::sleep(grace);
            drop(expire.lock().unwrap().take());
        });
        Self { stream, slot }
    }

    pub(super) fn reclaim(self, stream: [u8; 16]) -> Option<T> {
        self.slot
            .lock()
            .unwrap()
            .take()
            .filter(|_| self.stream == stream)
    }

    fn restore_now(self) {
        let stream = self.stream;
        drop(self.reclaim(stream));
    }
}

struct ScreenHold<'a> {
    screen: Option<display::Screen>,
    parked: &'a mut Option<Parked<display::Screen>>,
    stream: [u8; 16],
    keep_screen: bool,
}

impl Drop for ScreenHold<'_> {
    fn drop(&mut self) {
        let Some(screen) = self.screen.take() else {
            return;
        };
        let retired = native::retired();
        if retired && screen.holds_stream_monitor() {
            // The console changed hands and the stream's monitor goes on to the worker
            // of the next desktop: after Win+L to the lock screen and back. Restoring
            // the layout here would turn the monitor off under the stream.
            screen.leave();
        } else if !self.keep_screen || retired {
            // A retired worker is terminated 1.2 s later, before the grace would end,
            // and a parked screen would never restore the layout. Restore it now.
            drop(screen);
        } else {
            *self.parked = Some(Parked::hold(self.stream, screen, SCREEN_GRACE));
        }
    }
}

/// Apply a journal left by a stream that could not restore the displays, for example
/// because Windows was locked, as soon as the owner's desktop is usable again.
fn recover_displays(deadline: &WorkDeadline) {
    let mut last = String::new();
    let mut displays = String::new();
    loop {
        deadline.arm();
        // The log keeps every change of the console's displays: the stream's monitor
        // coming and going, and whether a display is left after it.
        if display::local_console() {
            display::watch_layout();
            let now = display::describe_displays();
            if now != displays {
                tracing::info!("Console displays: {now}");
                displays = now;
            }
        }
        let message = match display::recover_idle() {
            Ok(false) => None,
            Ok(true) => Some("The previous display layout was restored".to_owned()),
            Err(e) => Some(format!("Restoring displays: {e:#}")),
        };
        if let Some(message) = message
            && message != last
        {
            report(tracing::Level::WARN, &message);
            last = message;
        }
        deadline.disarm();
        thread::sleep(Duration::from_secs(5));
    }
}

const BLOCKED_WORK_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
struct WorkDeadline(Mutex<Option<Instant>>);

impl WorkDeadline {
    fn arm(&self) {
        *self.0.lock().unwrap() = Some(Instant::now() + BLOCKED_WORK_TIMEOUT);
    }

    fn disarm(&self) {
        *self.0.lock().unwrap() = None;
    }

    fn supervise(capture: &Self, recovery: &Self) {
        loop {
            thread::sleep(Duration::from_millis(250));
            for work in [capture, recovery] {
                let deadline = work.0.lock().unwrap();
                if deadline.is_some_and(|until| Instant::now() >= until) {
                    // The broker restarts the worker. Termination releases the display lock.
                    native::terminate_stalled_capture();
                }
            }
        }
    }
}

/// What a capture session opened before its first tick.
struct Opened<'a> {
    capture: video::Capture,
    /// The screen as the panel and the log name it.
    label: String,
    /// The owner's screen, held until the session ends. The login desktop has none.
    owner_screen: Option<ScreenHold<'a>>,
}

/// Show this sign-in or lock screen on the stream's monitor: the one the stream
/// already holds, or a new one if this screen may get it. A stream without a
/// monitor waits for the answer either way.
fn sign_in_monitor(f: &mut File, setup: &Setup, client: uuid::Uuid) -> Result<()> {
    let target = match setup.monitor {
        Some(target) => target,
        None => {
            let wanted =
                display::sign_in_monitor_wanted(client, &setup.video, setup.sign_in_monitor);
            let Ok(Some(original)) = wanted else {
                send(f, &LeaseReady::Declined)?;
                return wanted.map(drop);
            };
            send(
                f,
                &LeaseReady::JournalSaved {
                    render: display::lease::encoder_gpu(&setup.video),
                    original: Some(original),
                },
            )?;
            receive(f)?
        }
    };
    display::show_sign_in_monitor(target, &setup.video)
}

/// Capture the Windows login desktop. Only the desktop itself can be streamed there,
/// with the default profile.
fn open_login_desktop(f: &mut File, setup: &mut Setup) -> Result<Opened<'static>> {
    ensure!(setup.game.is_none(), "Desktop only");
    // What the console shows before sign-in tells whether the owner's session will
    // come back to a display.
    report(
        tracing::Level::INFO,
        &format!(
            "Displays at the sign-in screen: {}",
            display::describe_displays()
        ),
    );
    if let Some(client) = setup.lease_client
        && let Err(e) = sign_in_monitor(f, setup, client)
    {
        report(
            tracing::Level::WARN,
            &format!("Windows sign-in screen: the current mode is used ({e:#})"),
        );
    }
    setup.profile = DeviceProfile::default();
    display::require_local_console()?;
    require_login_desktop()?;
    let capture = video::Capture::login_desktop(&setup.video)?;
    let rect = capture.bounds();
    let label = format!("Windows sign-in screen · {}×{}", rect.right, rect.bottom);
    Ok(Opened {
        capture,
        label,
        owner_screen: None,
    })
}

/// Capture the owner's desktop: take back the screen a dropped stream left parked,
/// take over the monitor the stream already holds, or prepare a screen.
fn open_owner_desktop<'a>(
    f: &mut File,
    setup: &Setup,
    parked: &'a mut Option<Parked<display::Screen>>,
) -> Result<Opened<'a>> {
    let stream = setup.stream_id.unwrap_or(setup.desktop_id);
    let screen = match parked.take().and_then(|slot| slot.reclaim(stream)) {
        Some(screen) => screen,
        None => {
            check_capture_desktop()?;
            report(
                tracing::Level::INFO,
                &format!(
                    "Displays of the desktop before the stream: {}",
                    display::describe_displays()
                ),
            );
            if setup.profile.virtual_monitor {
                let client = setup.lease_client.context("No monitor client ID")?;
                match setup.monitor {
                    Some(target) => display::Screen::adopt_remote(
                        &setup.profile,
                        &setup.video,
                        target,
                        setup.layout.clone(),
                    )?,
                    None => display::Screen::prepare_remote(
                        &setup.profile.display,
                        &setup.profile,
                        &setup.video,
                        client,
                        |request| {
                            send(
                                f,
                                &LeaseReady::JournalSaved {
                                    render: request.render,
                                    original: None,
                                },
                            )?;
                            receive(f)
                        },
                    )?,
                }
            } else {
                display::Screen::prepare(&setup.profile.display, &setup.profile, &setup.video)?
            }
        }
    };
    let hold = ScreenHold {
        screen: Some(screen),
        parked,
        stream,
        keep_screen: false,
    };
    let capture = hold.screen.as_ref().unwrap().open_capture(&setup.video)?;
    let name = hold.screen.as_ref().unwrap().name.clone();
    // The label is for the panel and the log: capture runs without it.
    let label = crate::host::mode_label(&name).unwrap_or(name);
    Ok(Opened {
        capture,
        label,
        owner_screen: Some(hold),
    })
}

/// One capture session of a console worker, from the setup the network service sends
/// until its pipe closes.
struct Session<'a> {
    // The fields are dropped in this order: the desktop features and the input route
    // go first, then capture, and the screen is restored or parked last.
    _binary_clipboard: Option<super::clipboard::OwnerGuard>,
    desktop: extensions::Desktop,
    _input_context: desktop_input::Published<'a>,
    input_bounds: input::Bounds,
    feedback: FeedbackWake,
    label: String,
    server: TickServer,
    owner_screen: Option<ScreenHold<'a>>,
    setup: &'a Setup,
    exclusive: bool,
    desktop_ready: bool,
}

impl<'a> Session<'a> {
    /// Announce the capture, publish the input route, launch the game and start the
    /// desktop features, in this order.
    fn start(
        opened: Opened<'a>,
        setup: &'a Setup,
        locked: bool,
        inputs: &'a desktop_input::CaptureInputs,
        games: &mut WorkerGames,
    ) -> Result<Self> {
        // Declared so that a failure below closes capture before the screen goes.
        let owner_screen = opened.owner_screen;
        let capture = opened.capture;
        let label = opened.label;
        let feedback = FeedbackWake::new()?;
        report(
            tracing::Level::INFO,
            &format!(
                "Console capture opened: {label}, {}, {}, adapter LUID {}, async={}, input={}, nvenc_preset={:?}, nvenc_nv12={:?}, extensions={}, color={:?}, full_range={}, rfi={}",
                capture.source_name(),
                capture.backend,
                capture.adapter_id(),
                capture.internally_paced(),
                capture.encoder_input_name(),
                capture
                    .nvenc_input_name()
                    .map(|_| setup.video.nvenc.preset.unwrap_or(3)),
                capture.nvenc_nv12_path(),
                setup.extensions,
                setup.video.color_space,
                setup.video.full_range,
                capture.keeps_references()
            ),
        );
        let input_bounds =
            input::Bounds::new(capture.bounds()).with_frame(setup.video.width, setup.video.height);
        let input_context = inputs.publish(
            setup.desktop_id,
            input_bounds.clone(),
            feedback.sink(),
            setup.profile.virtual_gamepad,
        );
        if let Some((_owner, app)) = &setup.game {
            games
                .launch_once(setup.game_launch_id, |games| {
                    approved::launch(*app, setup.game_command.as_deref(), |game| {
                        if game.elevated {
                            // The broker starts it, once the first frame is there.
                            commands::before(&game.before);
                            return Ok(());
                        }
                        games.launch_game(*app, Some(game))
                    })
                })
                .map_err(LaunchFailed::wrap)?;
        }
        let desktop =
            extensions::Desktop::start(setup.extensions, &setup.microphone_output, locked);
        let binary_clipboard = if !locked
            && setup.extensions & rustyshine_protocol::extensions::BINARY_CLIPBOARD != 0
        {
            setup.stream_id.and_then(|key| {
                super::clipboard::register_owner(
                    key,
                    setup.extensions & rustyshine_protocol::extensions::CLIPBOARD != 0,
                )
            })
        } else {
            None
        };
        let exclusive = setup.profile.exclusive && setup.profile.virtual_monitor;
        let server = TickServer::new(
            capture,
            &setup.video,
            ServeOptions {
                select_displays: setup.extensions & rustyshine_protocol::extensions::DISPLAY_SELECT
                    != 0,
                share_cursor: setup.extensions & rustyshine_protocol::extensions::CLIENT_CURSOR
                    != 0,
                exclusive,
                fatal_errors: locked,
                label: Some(label.clone()),
            },
        )?;
        Ok(Self {
            _binary_clipboard: binary_clipboard,
            desktop,
            _input_context: input_context,
            input_bounds,
            feedback,
            label,
            server,
            owner_screen,
            setup,
            exclusive,
            desktop_ready: false,
        })
    }

    /// Serve one request of the network service: apply what it asks, capture a frame
    /// when it is due, and answer with a header and the frame's bytes.
    fn tick(&mut self, f: &mut File, mut request: CaptureTick) -> Result<()> {
        self.server.apply(&mut request);
        self.follow_bounds();
        self.desktop.apply(std::mem::take(&mut request.pending));
        if let Err(error) = check_capture_desktop().and(display::require_local_console()) {
            let reply = self.server.pause(&request, error, Some(&self.feedback))?;
            return tick::respond(f, &reply, &[]);
        }
        self.server.resume();
        self.engage_when_ready(&request)?;
        let (mut reply, frame) = self.server.serve(&request, Some(&self.feedback))?;
        self.follow_bounds();
        if let Some(mode) = self.server.mode_change() {
            report(
                tracing::Level::INFO,
                &format!("Console capture: {}, {mode}", self.label),
            );
        }
        reply.clipboard = self.desktop.copied();
        tick::respond(f, &reply, frame.as_ref().map_or(&[], |v| v.data.as_slice()))
    }

    /// Input on this desktop follows the captured display after a switch or a reopen.
    fn follow_bounds(&self) {
        let rect = self.server.capture.bounds();
        if self.input_bounds.get() != rect {
            self.input_bounds.set(rect);
        }
    }

    /// The client shows the stream and its input arrives: the other displays may go
    /// dark now.
    fn engage_when_ready(&mut self, request: &CaptureTick) -> Result<()> {
        if request.desktop_ready
            && !self.desktop_ready
            && let Some(hold) = &mut self.owner_screen
        {
            let screen = hold.screen.as_ref().unwrap();
            // The other displays go dark with a layout change. It waits until Windows
            // has finished attaching the session; the stream runs meanwhile.
            if screen.is_exclusive() && !display::console_attachment_settled()? {
                return Ok(());
            }
            screen.engage_exclusive()?;
            // Only a screen that made no topology changes can wait for a reconnect.
            hold.keep_screen =
                !self.setup.profile.virtual_monitor && !self.setup.profile.match_mode;
            self.desktop_ready = true;
            if self.exclusive {
                self.server.displays_rearranged();
            }
        }
        Ok(())
    }
}

fn worker_session(
    f: &mut File,
    locked: bool,
    games: &mut WorkerGames,
    inputs: &desktop_input::CaptureInputs,
    parked: &mut Option<Parked<display::Screen>>,
    deadline: &WorkDeadline,
) -> Result<()> {
    let mut setup: Setup = receive(f)?;
    let _attachment = LoginDesktop::attach(locked)?;
    display::require_local_console()?;
    if locked {
        check_capture_desktop()?;
    }
    let opened = if locked {
        open_login_desktop(f, &mut setup)?
    } else {
        open_owner_desktop(f, &setup, parked)?
    };
    let mut session = Session::start(opened, &setup, locked, inputs, games)?;
    let _raised = crate::platform::windows::scheduling::raise_capture(
        setup.video.experiments.realtime_threads,
    );
    loop {
        if native::capture_retired() {
            return Ok(());
        }
        deadline.disarm();
        let request = receive(f);
        deadline.arm();
        match request {
            Ok(request) => session.tick(f, request)?,
            // The service closed the pipe instead of asking for the next frame: the
            // stream ended. That is how every stream ends, not an error of capture.
            Err(error) if pipe_closed(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

/// The other end of the pipe is gone: a read found its end where a message should begin.
pub(super) fn pipe_closed(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::UnexpectedEof)
}
pub fn worker(args: &[String]) -> Result<()> {
    let [role] = args else {
        bail!("Missing worker role")
    };
    ensure!(role == "locked" || role == "owner", "Unknown worker role");
    let locked = role == "locked";
    LOCK_WORKER.store(locked, Ordering::Relaxed);
    let role_id = if locked { Role::Locked } else { Role::Owner };
    let start = Instant::now();
    loop {
        let (pid, role) = source();
        if pid == std::process::id() && role == role_id {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "The capture process is not registered with the Rustyshine service"
        );
        thread::sleep(Duration::from_millis(40));
    }
    native::arm_capture_stop();
    let deadline = Arc::new(WorkDeadline::default());
    let recovery = Arc::new(WorkDeadline::default());
    let watchdog = deadline.clone();
    let recovery_watch = recovery.clone();
    spawn_named("worker-watchdog", move || {
        WorkDeadline::supervise(&watchdog, &recovery_watch)
    });
    let inputs = Arc::new(desktop_input::CaptureInputs::default());
    let listener = inputs.clone();
    spawn_named("worker-input", move || listener.serve(locked));
    spawn_named("worker-queries", move || console::serve_queries(locked));
    if !locked {
        spawn_named("worker-audio", audio::serve);
        spawn_named("display-recovery", move || recover_displays(&recovery));
        super::clipboard::serve_owner();
    }
    let mut games = WorkerGames::default();
    let mut parked_screen = None;
    let mut last = String::new();
    loop {
        if native::capture_retired() {
            break;
        }
        let mut file = match accept_pipe(PipeKind::Console) {
            Ok(f) => f,
            Err(e) => {
                if native::capture_retired() {
                    break;
                }
                let msg = e.to_string();
                if msg != last {
                    report(tracing::Level::WARN, &msg);
                    last = msg;
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        deadline.arm();
        // What follows this session, commands or a lock, waits until its displays are back.
        console::CAPTURES.fetch_add(1, Ordering::Release);
        let result = worker_session(
            &mut file,
            locked,
            &mut games,
            &inputs,
            &mut parked_screen,
            &deadline,
        );
        console::CAPTURES.fetch_add(1, Ordering::Release);
        if let Err(e) = result
            && !native::capture_retired()
        {
            let msg = format!("Console capture ({role}): {e:#}");
            if msg != last {
                report(tracing::Level::ERROR, &msg);
                last = msg;
            }
            // A game that did not start ends the stream: the service does not retry it.
            let launch_failed = e.downcast_ref::<LaunchFailed>().is_some();
            if let Err(error) = tick::fail(&mut file, &e, launch_failed) {
                tracing::debug!("Could not send the console capture diagnostic: {error:#}");
            }
        }
        deadline.disarm();
    }
    deadline.arm();
    if let Some(parked) = parked_screen.take() {
        parked.restore_now();
    }
    Ok(())
}
