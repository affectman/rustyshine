//! Capture worker registration, per-desktop capture and resource lifetime.
use super::{
    Frame, LOCK_WORKER, LeaseReady, PipeKind, Role, Setup, Tick, accept_pipe, approved, audio,
    check_capture_desktop, console, desktop_input, display, input,
    launch::{LaunchFailed, WorkerGames},
    native, receive, report, require_login_desktop, send, send_with_blob, source, video,
    write_blob,
};
use crate::platform::windows::extensions;
use crate::settings::DeviceProfile;
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::{FrameClock, GamepadFeedbackSink};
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
        thread::spawn(move || {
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

const REOPEN_RETRY: Duration = Duration::from_millis(200);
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

/// Retry state after a capture error. Each distinct failure is logged once.
#[derive(Default)]
struct Reopen {
    retry_at: Option<Instant>,
    failures: u32,
    logged: String,
}
impl Reopen {
    fn pending(&self) -> bool {
        self.retry_at.is_some()
    }
    fn due(&self) -> bool {
        self.retry_at.is_some_and(|at| Instant::now() >= at)
    }
    /// Record a reopen result. Return true once capture works again.
    fn attempt(&mut self, result: Result<()>) -> bool {
        match result {
            Ok(()) => {
                if self.failures > 0 {
                    tracing::info!("Capture recovered after failed attempts: {}", self.failures);
                }
                *self = Self::default();
                true
            }
            Err(e) => {
                self.failures += 1;
                let message = format!("{e:#}");
                if message != self.logged {
                    tracing::warn!("Capture retry failed: {message}");
                    self.logged = message;
                }
                self.retry_at = Some(Instant::now() + REOPEN_RETRY);
                false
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
    let label = format!("Экран входа Windows · {}×{}", rect.right, rect.bottom);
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

/// The capture source, backend, pacing and encoder input of a session, logged when
/// any of them changes.
type CaptureMode = (&'static str, &'static str, bool, &'static str);

/// One capture session of a console worker, from the setup the network service sends
/// until its pipe closes.
struct Session<'a> {
    // The fields are dropped in this order: the desktop features and the input route
    // go first, then capture, and the screen is restored or parked last.
    _binary_clipboard: Option<super::clipboard::OwnerGuard>,
    desktop: extensions::Desktop,
    _input_context: desktop_input::Published<'a>,
    input_bounds: input::Bounds,
    feedback: GamepadFeedbackSink,
    label: String,
    capture: video::Capture,
    owner_screen: Option<ScreenHold<'a>>,
    setup: &'a Setup,
    locked: bool,
    select_displays: bool,
    /// The client may draw the pointer itself.
    share_cursor: bool,
    exclusive: bool,
    // What the session remembers between ticks.
    /// The client has not been told the current list of displays.
    displays_changed: bool,
    /// The next frame must be a keyframe.
    first: bool,
    last_capture: Option<CaptureMode>,
    /// Why capture is paused, as last logged. Empty while it runs.
    pause_logged: String,
    reopen: Reopen,
    desktop_ready: bool,
    /// Capture was interrupted: frames are reported as paused until a keyframe.
    awaiting_recovery_frame: bool,
}

/// What one tick captured.
struct Captured {
    frame: Option<rustyshine_protocol::seam::EncodedFrame>,
    /// Capture was tried this tick. Without an attempt the host paces the ticks.
    attempted: bool,
    backpressure_idr: bool,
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
        let feedback = GamepadFeedbackSink::default();
        report(
            tracing::Level::INFO,
            &format!(
                "Console capture opened: {label}, {}, {}, adapter LUID {}, async={}, input={}, nvenc_preset={:?}, nvenc_nv12={:?}, extensions={}, color={:?}, full_range={}",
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
                setup.video.full_range
            ),
        );
        let input_bounds =
            input::Bounds::new(capture.bounds()).with_frame(setup.video.width, setup.video.height);
        let input_context = inputs.publish(
            setup.desktop_id,
            input_bounds.clone(),
            feedback.clone(),
            setup.profile.force_xbox,
        );
        if let Some((_owner, app)) = &setup.game {
            games
                .launch_once(setup.game_launch_id, |games| {
                    approved::launch(*app, setup.game_command.as_deref(), |game| {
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
        let select_displays =
            setup.extensions & rustyshine_protocol::extensions::DISPLAY_SELECT != 0;
        Ok(Self {
            _binary_clipboard: binary_clipboard,
            desktop,
            _input_context: input_context,
            input_bounds,
            feedback,
            label,
            capture,
            owner_screen,
            setup,
            locked,
            select_displays,
            share_cursor: setup.extensions & rustyshine_protocol::extensions::CLIENT_CURSOR != 0,
            exclusive: setup.profile.exclusive && setup.profile.virtual_monitor,
            displays_changed: select_displays,
            first: true,
            last_capture: None,
            pause_logged: String::new(),
            reopen: Reopen::default(),
            desktop_ready: false,
            awaiting_recovery_frame: false,
        })
    }

    /// Serve one request of the network service: apply what it asks, capture a
    /// frame, and answer with a header and the frame's bytes.
    fn tick(&mut self, f: &mut File, mut request: Tick) -> Result<()> {
        self.select_display(&mut request);
        if let Some(client_draws) = request.pending.cursor_mode.take()
            && self.share_cursor
        {
            self.capture.set_client_cursor(client_draws);
        }
        self.desktop.apply(std::mem::take(&mut request.pending));
        if let Err(error) = check_capture_desktop().and(display::require_local_console()) {
            return self.pause(f, &request, error);
        }
        if !self.pause_logged.is_empty() {
            tracing::info!("Capture resumed");
            self.pause_logged.clear();
            self.first = true;
        }
        self.engage_when_ready(&request)?;
        if request.input_active {
            self.capture.input_activity();
        }
        if let Some(kbps) = request.bitrate {
            self.capture.set_bitrate(kbps);
        }
        let captured = self.capture_frame(&request)?;
        self.log_capture_mode();
        let header = self.header(&captured, &request);
        if header.key {
            self.first = false;
            self.awaiting_recovery_frame = false;
        }
        send_with_blob(
            f,
            &header,
            captured.frame.as_ref().map_or(&[], |v| v.data.as_slice()),
        )?;
        Ok(())
    }

    /// The client chose another display to watch.
    fn select_display(&mut self, request: &mut Tick) {
        if let Some(id) = request.pending.display.take()
            && self.select_displays
            && !self.exclusive
        {
            match video::display_by_id(id)
                .map(|name| self.capture.switch_output(&name, &self.setup.video))
            {
                Some(Ok(())) => {
                    self.input_bounds.set(self.capture.bounds());
                    self.first = true;
                }
                Some(Err(error)) => tracing::warn!("Switching the display: {error:#}"),
                None => tracing::warn!("Display {id} is no longer connected"),
            }
            self.displays_changed = true;
        }
    }

    /// The desktop cannot be captured now, for example behind a UAC prompt. The
    /// owner's session waits and says so; the login desktop ends the session.
    fn pause(&mut self, f: &mut File, request: &Tick, error: anyhow::Error) -> Result<()> {
        if self.locked {
            return Err(error);
        }
        let message = format!("{error:#}");
        if message != self.pause_logged {
            tracing::warn!("Capture paused: {message}");
            self.pause_logged = message;
        }
        self.first |= request.idr || request.references.is_some();
        self.awaiting_recovery_frame = true;
        send(f, &Frame::paused())?;
        write_blob(f, &[])?;
        thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    /// The client shows the stream and its input arrives: the other displays may go
    /// dark now.
    fn engage_when_ready(&mut self, request: &Tick) -> Result<()> {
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
                self.first = true;
                self.awaiting_recovery_frame = true;
                self.displays_changed = self.select_displays;
            }
        }
        Ok(())
    }

    fn capture_frame(&mut self, request: &Tick) -> Result<Captured> {
        let mut attempted = true;
        let mut backpressure_idr = false;
        let frame = if request.skip_video {
            self.capture.backpressured();
            None
        } else if self.reopen.pending() {
            // Keep the selected monitor, running game and input route alive across a
            // mode switch or a lost duplication. Retry at most every 200 ms.
            attempted = self.reopen.due();
            if attempted && self.reopen.attempt(self.capture.reopen(&self.setup.video)) {
                self.input_bounds.set(self.capture.bounds());
                self.first = true;
            }
            None
        } else {
            self.first = self.first
                || request.idr
                || request
                    .references
                    .is_some_and(|stamp| !self.capture.invalidate_references(stamp));
            match self.capture.next(self.first) {
                Ok(frame) => frame,
                Err(error) if self.locked => return Err(error),
                Err(error) => {
                    tracing::warn!("Capture: {error:#}");
                    self.awaiting_recovery_frame = true;
                    backpressure_idr = self.capture.take_backpressure_idr();
                    if self.reopen.attempt(self.capture.reopen(&self.setup.video)) {
                        self.input_bounds.set(self.capture.bounds());
                        self.first = true;
                    }
                    None
                }
            }
        };
        backpressure_idr |= self.capture.take_backpressure_idr();
        Ok(Captured {
            frame,
            attempted,
            backpressure_idr,
        })
    }

    fn log_capture_mode(&mut self) {
        let source = self.capture.source_name();
        let input = self.capture.encoder_input_name();
        let asynchronous = self.capture.internally_paced();
        let mode = (source, self.capture.backend.name(), asynchronous, input);
        if self.last_capture != Some(mode) {
            report(
                tracing::Level::INFO,
                &format!(
                    "Console capture: {}, {source}, {}, async={asynchronous}, input={input}",
                    self.label, self.capture.backend
                ),
            );
            self.last_capture = Some(mode);
        }
    }

    /// The answer to a tick. What changes rarely travels only with a keyframe.
    fn header(&mut self, captured: &Captured, request: &Tick) -> Frame {
        let frame = captured.frame.as_ref();
        let key = frame.is_some_and(|v| v.is_key_frame);
        Frame {
            applied_bitrate: self.capture.applied_bitrate(),
            reference: frame.and_then(|f| f.reference),
            desktop_trace: frame.and_then(|f| f.desktop_trace),
            // Without a capture attempt the host must pace the ticks itself.
            internally_paced: self.capture.internally_paced()
                && !request.skip_video
                && captured.attempted
                && !self.reopen.pending(),
            timing: frame.map(FrameClock::sample),
            encoder: key.then(|| self.capture.backend.name().to_owned()),
            nvenc_input: self
                .capture
                .nvenc_input_name()
                .filter(|_| key)
                .map(str::to_owned),
            nvenc_nv12: self.capture.nvenc_nv12_path().filter(|_| key),
            present_lag_us: frame
                .and_then(|frame| self.capture.present_lag(frame))
                .map(|lag| lag.as_micros().min(u128::from(u32::MAX)) as u32),
            screen: key.then(|| self.label.clone()),
            input_bounds: key.then(|| {
                let r = self.capture.bounds();
                [r.left, r.top, r.right, r.bottom]
            }),
            key,
            hdr: self.capture.hdr_metadata().filter(|_| key),
            updated: frame.is_some_and(|v| v.desktop_updated),
            backpressure_idr: captured.backpressure_idr,
            paused: self.reopen.pending() || (self.awaiting_recovery_frame && !key),
            feedback: std::iter::from_fn(|| self.feedback.pop()).collect(),
            clipboard: self.desktop.copied(),
            displays: std::mem::take(&mut self.displays_changed)
                .then(|| video::stream_displays(self.capture.output_name(), self.exclusive)),
            cursor: self
                .share_cursor
                .then(|| self.capture.take_cursor_update())
                .flatten(),
        }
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
        session.tick(f, request?)?;
    }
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
    thread::spawn(move || WorkDeadline::supervise(&watchdog, &recovery_watch));
    let inputs = Arc::new(desktop_input::CaptureInputs::default());
    let listener = inputs.clone();
    thread::spawn(move || listener.serve(locked));
    thread::spawn(move || console::serve_queries(locked));
    if !locked {
        thread::spawn(audio::serve);
        thread::spawn(move || recover_displays(&recovery));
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
        let result = worker_session(
            &mut file,
            locked,
            &mut games,
            &inputs,
            &mut parked_screen,
            &deadline,
        );
        if let Err(e) = result
            && !native::capture_retired()
        {
            let msg = format!("Console capture ({role}): {e:#}");
            if msg != last {
                report(tracing::Level::ERROR, &msg);
                last = msg;
            }
            // Send diagnostics, never request bodies (which can contain keyboard input).
            // A game that did not start ends the stream: the service does not retry it.
            let reply = serde_json::json!({
                "error": format!("{e:#}"),
                "launch_failed": e.downcast_ref::<LaunchFailed>().is_some(),
            });
            if let Err(error) = send(&mut file, &reply) {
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
