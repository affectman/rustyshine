//! Streams bridged from the network service to the active console worker.
use super::{
    LeaseReady, PipeKind, Role, Setup, access, audio, capture_pipe, connect_pipe, desktop_input,
    display,
    launch::{GameDispatch, LaunchFailed},
    native, owner_desktop, read_blob, report, send, source,
};
use crate::host::{
    backend::{Launch, SessionBackend, Started},
    games::Games,
};
use crate::panel::approved::fingerprint;
use crate::platform::windows::{
    capture::{
        frame_pump::{FramePump, TickPorts},
        tick::{self, CaptureReply},
    },
    extensions,
    input::activity,
};
use crate::platform::{ActiveStream, StreamIo};
use crate::settings::{DeviceProfile, Settings};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{ReceivedInput, VideoStreamContext};
use std::{
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SOURCE_TIMEOUT: Duration = Duration::from_secs(12);

struct CaptureProgress {
    deadline: Instant,
    established: bool,
    stalled: bool,
}

impl CaptureProgress {
    fn new(now: Instant) -> Self {
        Self {
            deadline: now + SOURCE_TIMEOUT,
            established: false,
            stalled: false,
        }
    }

    fn deadline(&self) -> Instant {
        self.deadline
    }

    fn observe(&mut self, now: Instant, desktop_ready: bool, capture_usable: bool) {
        let healthy = desktop_ready && capture_usable;
        if !self.established && !healthy {
            return;
        }
        if healthy || !self.stalled {
            self.deadline = now + SOURCE_TIMEOUT;
        }
        self.established = true;
        self.stalled = !healthy;
    }
}

struct RemoteStream {
    activity: Option<activity::InputActivity>,
    input: Arc<desktop_input::Inbox>,
    control: crate::platform::StreamControl,
    stop: Arc<AtomicBool>,
    workers: Vec<thread::JoinHandle<()>>,
}
impl ActiveStream for RemoteStream {
    fn encoder(&self) -> &str {
        ""
    }
    fn input(&mut self, event: ReceivedInput) {
        if self.control.cancel.load(Ordering::Acquire) {
            return;
        }
        if event.desktop_epoch == self.control.input_epoch.load(Ordering::Acquire)
            && let Some(activity) = &mut self.activity
        {
            activity.observe(&event.event);
        }
        if self.input.push(event).is_err() && !self.stop.swap(true, Ordering::AcqRel) {
            self.control.fail("The console input queue is full".into());
        }
    }
}
impl Drop for RemoteStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            desktop_input::join_io(worker);
        }
    }
}

struct GameRequest {
    app: (String, i32),
    dispatch: Arc<Mutex<GameDispatch>>,
    /// The catalog entry of a game that runs as administrator. The broker starts it,
    /// not the worker, and only with the owner's approval of this exact command.
    elevated: Option<crate::settings::Game>,
}

/// Streams through the capture worker of the console. The worker prepares the
/// display and launches the game, and it puts the displays back.
#[derive(Default)]
pub(in crate::platform::windows) struct ServiceBackend {
    /// Whether a worker was already asked to launch the reservation's game.
    game: Arc<Mutex<GameDispatch>>,
    /// That game, by its id and command digest, when it has commands to run after it.
    after: Option<(i32, String)>,
}

impl ServiceBackend {
    /// The session is over: have the owner's worker run the commands of its game.
    fn finish(&mut self) {
        if let Some((app, command)) = self.after.take()
            && self.game.lock().unwrap().requested()
        {
            super::console::run_after_game(app, command);
        }
    }
}

impl SessionBackend for ServiceBackend {
    fn reserve(&mut self, resumed: bool) {
        if !resumed {
            self.finish();
            self.game = Default::default();
        }
    }

    fn start(&mut self, launch: Launch<'_>) -> Result<Started> {
        let (stream, screen) = start(
            launch.settings,
            launch.profile,
            launch.owner,
            (launch.application_id, self.game.clone()),
            launch.video,
            launch.io,
        )?;
        self.after = Games::from_catalog(launch.application_id, launch.settings)?
            .filter(|game| !game.after.is_empty())
            .map(|game| Ok::<_, anyhow::Error>((launch.application_id, fingerprint(game)?)))
            .transpose()?;
        Ok(Started { stream, screen })
    }

    // The service runs outside the console session and holds no displays.
    fn displays_idle(&self) -> bool {
        true
    }

    // The worker reads the mode of its screen, which this process cannot.
    fn labels_screen(&self) -> bool {
        true
    }

    fn interrupt(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.finish();
        Ok(())
    }

    fn abandon(&mut self) {
        self.finish();
    }

    fn lock_computer(&mut self) -> Result<()> {
        super::console::lock_console()
    }
}

fn start(
    settings: &Settings,
    mut profile: DeviceProfile,
    owner: &str,
    application: (i32, Arc<Mutex<GameDispatch>>),
    video: &VideoStreamContext,
    io: StreamIo,
) -> Result<(Box<dyn ActiveStream>, String)> {
    let (app, dispatch) = application;
    let index = settings
        .apps()
        .iter()
        .position(|a| a.id() == app)
        .context("Unknown application")?;
    ensure!(
        index == 0 || owner_desktop(),
        "Only Desktop is available before Windows sign-in"
    );
    profile.display.clone_from(&settings.display);
    let stream_id = *uuid::Uuid::new_v4().as_bytes();
    let lease_client = profile
        .virtual_monitor
        .then(|| display::lease::client_id(owner));
    if lease_client.is_some() {
        display::validate_virtual_monitor(video)?;
    }
    let setup = Setup {
        desktop_id: [0; 16],
        stream_id: Some(stream_id),
        video: video.clone(),
        profile,
        lease_client,
        game: None,
        game_command: index
            .checked_sub(1)
            .map(|i| fingerprint(&settings.games[i]))
            .transpose()?,
        game_launch_id: None,
        extensions: io.extensions.mask,
        microphone_output: io.microphone_output.clone(),
        sign_in_monitor: settings.experiments.sign_in_monitor,
        monitor: None,
        layout: None,
    };
    let game = (index > 0).then(|| GameRequest {
        app: (owner.to_owned(), app),
        dispatch,
        elevated: settings.games[index - 1]
            .elevated
            .then(|| settings.games[index - 1].clone()),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let input = Arc::new(desktop_input::Inbox::new(io.control.input_epoch.clone()));
    let inbox = input.clone();
    let done = stop.clone();
    let control = io.control.clone();
    if let Some(clipboard) = control.engine.clipboard(control.generation) {
        super::clipboard::start(clipboard, stream_id, control.cancel.clone());
    }
    let admin_input = access::approved();
    let activity = activity::InputActivity::new(video.idle_policy.is_some(), &control.input_active);
    let io = Arc::new(io);
    let audio_io = io.clone();
    let audio_done = done.clone();
    let sound = crate::platform::spawn_named("stream-audio", move || {
        audio::stream(&audio_io, &audio_done)
    });
    let video = crate::platform::spawn_named("stream-video", move || {
        let result = stream_loop(setup, game, &io, &inbox, &done, admin_input);
        let stopping = done.swap(true, Ordering::AcqRel);
        if let Err(e) = result
            && !stopping
        {
            report(tracing::Level::ERROR, &format!("Console stream: {e:#}"));
            match e.downcast_ref::<LaunchFailed>() {
                Some(failed) => io.control.fail_launch(failed.0.clone()),
                None => io.control.fail(format!("{e:#}")),
            }
        }
    });
    Ok((
        Box::new(RemoteStream {
            activity,
            input,
            stop,
            control,
            workers: vec![video, sound],
        }),
        "Консоль Windows".into(),
    ))
}

/// The stream of one session as the network service runs it. It follows the console
/// from one capture worker to the next: the login desktop, the owner's session, and
/// back after a lock.
struct Bridge<'a> {
    setup: Setup,
    game: Option<GameRequest>,
    io: &'a StreamIo,
    input: &'a Arc<desktop_input::Inbox>,
    stop: &'a Arc<AtomicBool>,
    /// The owner allowed input into elevated windows.
    elevated: Arc<AtomicBool>,
    progress: CaptureProgress,
    /// The stream's monitor. It outlives the workers, so the sign-in screen, the
    /// owner's desktop and the lock screen show one monitor that is neither removed
    /// nor plugged while the console changes hands.
    lease: Option<native::RemoteLease>,
    /// Who draws the pointer, as the client last said. Every tick repeats it: a worker
    /// that takes over the console (the sign-in screen, the owner's desktop after a lock)
    /// starts with the host drawing it, and the client says it only once.
    cursor_mode: std::cell::Cell<Option<bool>>,
    /// What the last worker said when it gave up, until a frame comes again. A pipe
    /// that broke or timed out afterwards tells less, so this is the reason the stream
    /// gives when the console source stays unavailable.
    reported: Option<String>,
}

impl<'a> Bridge<'a> {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.io.control.cancel.load(Ordering::Acquire)
    }

    /// Renew the monitor's lease. One that the broker ended is forgotten, and the
    /// next worker asks for a new monitor.
    fn renew_lease(&mut self) -> Result<()> {
        let Some(lease) = &mut self.lease else {
            return Ok(());
        };
        if let Err(error) = lease.check() {
            self.lease = None;
            self.setup.monitor = None;
            self.setup.layout = None;
            return Err(error).context("The Rustyshine monitor lease was interrupted");
        }
        Ok(())
    }

    /// Renew the lease while no worker serves the stream.
    fn keep_lease(&mut self) {
        if let Err(error) = self.renew_lease() {
            tracing::warn!("{error:#}");
        }
    }

    /// Lease the monitor a worker asked for. It stays with the stream from here on.
    fn lease_monitor(
        &mut self,
        client: uuid::Uuid,
        render: Option<display::lease::Gpu>,
        original: Option<display::Journal>,
    ) -> Result<display::Target> {
        let cancel = self.io.control.cancel.clone();
        let stop = self.stop.clone();
        // The mode and identity come from this service; the worker only names its GPU.
        let lease = native::RemoteLease::open(
            display::lease::MonitorRequest::new(client, &self.setup.video, render),
            Arc::new(move || stop.load(Ordering::Acquire) || cancel.load(Ordering::Acquire)),
        )?;
        let target = lease.target;
        // The lab counts these lines: a stream that keeps its monitor has one.
        tracing::info!("Stream monitor leased, target {}", target.id);
        self.lease = Some(lease);
        self.setup.monitor = Some(target);
        self.setup.layout = original;
        Ok(target)
    }

    /// The stream ended or another worker captures the console now.
    fn left(&self, pid: u32, role: Role) -> bool {
        self.stopping() || source() != (pid, role)
    }

    /// Stream through one worker until the stream ends, the console changes hands or
    /// the worker fails.
    fn serve(&mut self, file: File, pid: u32, role: Role) -> Result<()> {
        let Some(mut connection) = Connection::open(self, file, pid, role)? else {
            return Ok(());
        };
        while connection.tick(self)? {}
        Ok(())
    }
}

/// The pipe to one capture worker and what the stream holds while that worker
/// serves it.
struct Connection<'a> {
    // The fields are dropped in this order: the pipe first, then the input route.
    // The monitor belongs to the stream and goes when the stream ends.
    file: capture_pipe::CapturePipe<'a>,
    route: Option<desktop_input::Route<'a>>,
    /// The screen bounds the input route was connected with.
    route_bounds: Option<[i32; 4]>,
    pump: FramePump,
    pid: u32,
    role: Role,
    /// The game launch this worker has not acknowledged yet.
    launch: Option<[u8; 16]>,
    capture_started: Instant,
    sent_keyframe: bool,
}

impl<'a> Connection<'a> {
    /// Hand the worker the stream's setup: with the stream's monitor, or with none
    /// yet, and then the worker says whether it wants one. `None` when the stream
    /// ended or the console changed hands meanwhile.
    fn open(bridge: &mut Bridge<'a>, file: File, pid: u32, role: Role) -> Result<Option<Self>> {
        let io = bridge.io;
        bridge.keep_lease();
        let mut file = capture_pipe::CapturePipe::new(
            file,
            bridge.progress.deadline(),
            bridge.stop,
            &io.control.cancel,
        )
        .context("Could not configure the console pipe")?;
        if bridge.left(pid, role) {
            return Ok(None);
        }
        bridge.setup.desktop_id = *uuid::Uuid::new_v4().as_bytes();
        let launch = if let Some(game) = &bridge.game {
            let mut dispatch = game.dispatch.lock().unwrap();
            if game.elevated.is_some() {
                dispatch.request_again(pid, role == Role::Owner)?
            } else {
                dispatch.request(pid, role == Role::Owner)?
            }
        } else {
            None
        };
        // A game that runs as administrator is not the worker's to start: the service
        // asks the broker once the worker's first frame shows that capture runs. The
        // commands before it are: they get no more rights than those of any other game.
        let worker_launch = launch.filter(|_| {
            bridge.game.as_ref().is_some_and(|g| {
                g.elevated
                    .as_ref()
                    .is_none_or(|record| !record.before.is_empty())
            })
        });
        bridge.setup.game =
            worker_launch.and_then(|_| bridge.game.as_ref().map(|game| game.app.clone()));
        bridge.setup.game_launch_id = worker_launch;
        let capture_started = Instant::now();
        send(&mut file, &bridge.setup).context("Could not send capture settings")?;
        if let Some(client) = bridge.setup.lease_client
            && bridge.lease.is_none()
            && let LeaseReady::JournalSaved { render, original } = monitor_request(&mut file)?
        {
            ensure!(!bridge.left(pid, role), "Connection ended");
            let target = bridge.lease_monitor(client, render, original)?;
            send(&mut file, &target)
                .context("Passing the monitor target to the capture process")?;
        }
        Ok(Some(Self {
            file,
            route: None,
            route_bounds: None,
            pump: FramePump::new(),
            pid,
            role,
            launch,
            capture_started,
            sent_keyframe: false,
        }))
    }

    /// One frame: ask the worker, queue what it captured, keep the input route and
    /// the cadence. `false` when the stream ended or the console changed hands.
    fn tick(&mut self, bridge: &mut Bridge<'a>) -> Result<bool> {
        if bridge.left(self.pid, self.role) {
            return Ok(false);
        }
        // After a lost lease the usual source loop gets the worker a new monitor.
        bridge.renew_lease()?;
        ensure!(
            Instant::now() < bridge.progress.deadline(),
            "The console does not send video or does not take input"
        );
        let input_started = self
            .route
            .as_mut()
            .map_or(Ok(false), |route| route.has_connected())?;
        let io = bridge.io;
        self.sent_keyframe =
            self.sent_keyframe || io.control.ready.video_sent_since(self.capture_started);
        let desktop_ready = input_started && self.sent_keyframe;
        self.file.deadline = bridge.progress.deadline();
        let Some((mut reply, data)) = self.exchange(bridge, desktop_ready)? else {
            return Ok(false);
        };
        bridge.reported = None;
        bridge
            .progress
            .observe(Instant::now(), desktop_ready, !reply.paused);
        if let Some(sent) = self.pump.absorb(&ports(io), &mut reply, data) {
            let screen = RouteScreen {
                bounds: reply.input_bounds,
                label: reply.screen.take(),
            };
            self.route_input(bridge, sent, screen)?;
        }
        Ok(true)
    }

    /// Ask the worker for the next frame; it answers when the frame is due. `None` when
    /// the stream ended or the console changed hands while it answered.
    fn exchange(
        &mut self,
        bridge: &Bridge<'a>,
        desktop_ready: bool,
    ) -> Result<Option<(CaptureReply, Vec<u8>)>> {
        let io = bridge.io;
        let mut cursor_mode = bridge.cursor_mode.get();
        let pending =
            extensions::Pending::drain(&io.extensions).repeat_cursor_mode(&mut cursor_mode);
        bridge.cursor_mode.set(cursor_mode);
        let request = self.pump.request(&ports(io), pending, desktop_ready);
        let answer = tick::exchange(&mut self.file, &request)?;
        // The first frame header acknowledges setup, including game launch.
        if self.launch.take().is_some()
            && let Some(game) = &bridge.game
        {
            if let Some(record) = &game.elevated {
                native::request_elevated_launch(game.app.1, record).map_err(LaunchFailed::wrap)?;
            }
            game.dispatch.lock().unwrap().confirmed(self.pid);
        }
        if bridge.left(self.pid, self.role) {
            return Ok(None);
        }
        Ok(Some(answer))
    }

    /// Keep the input route to the worker's desktop. It opens with the first frame
    /// the sender accepted.
    fn route_input(&mut self, bridge: &Bridge<'a>, sent: bool, screen: RouteScreen) -> Result<()> {
        // The elevated input helper maps absolute motion with the bounds from
        // its Hello. After a mode change, reconnect so it receives the new ones.
        // The capture worker updates its own copy in place.
        if self.route.is_some()
            && screen.bounds.is_some()
            && screen.bounds != self.route_bounds
            && bridge.elevated.load(Ordering::Acquire)
        {
            self.route = None;
        }
        if sent && self.route.is_none() {
            let io = bridge.io;
            let input: &'a Arc<desktop_input::Inbox> = bridge.input;
            let hello = desktop_input::Hello {
                desktop_id: bridge.setup.desktop_id,
                release_ack: true,
                orphaned: Default::default(),
                owner_session: None,
                pid: self.pid,
                role: self.role.code(),
                bounds: screen
                    .bounds
                    .context("No display coordinates for remote input")?,
            };
            if let Some(label) = screen.label {
                io.control.publish_screen(label);
            }
            self.route_bounds = Some(hello.bounds);
            let control = io.control.clone();
            self.route = Some(input.connect(
                hello,
                bridge.elevated.clone(),
                control.cancel.clone(),
                bridge.stop.clone(),
                move || {
                    control.activate();
                },
            )?);
        }
        Ok(())
    }
}

/// What a tick reads from the stream and where the worker's answer goes.
fn ports(io: &StreamIo) -> TickPorts<'_> {
    TickPorts {
        stream: &io.control,
        video: &io.video,
        recovery: &io.recovery,
        to_client: &io.extensions.to_client,
        feedback: Some(&io.feedback),
    }
}

/// What a keyframe header says about the screen the worker captures.
struct RouteScreen {
    bounds: Option<[i32; 4]>,
    label: Option<String>,
}

fn stream_loop(
    setup: Setup,
    game: Option<GameRequest>,
    io: &StreamIo,
    input: &Arc<desktop_input::Inbox>,
    stop: &Arc<AtomicBool>,
    admin_input: bool,
) -> Result<()> {
    let mut bridge = Bridge {
        setup,
        game,
        io,
        input,
        stop,
        elevated: Arc::new(AtomicBool::new(admin_input)),
        progress: CaptureProgress::new(Instant::now()),
        lease: None,
        cursor_mode: std::cell::Cell::new(None),
        reported: None,
    };
    let mut reason = String::new();
    let mut logged = String::new();
    while !bridge.stopping() {
        let (pid, role) = source();
        ensure!(
            role != Role::Foreign,
            "Another user signed in to the console"
        );
        ensure!(
            Instant::now() < bridge.progress.deadline(),
            "The console source is unavailable: {}",
            bridge.reported.as_deref().unwrap_or(&reason)
        );
        if pid == 0 {
            // The console is between two workers. The monitor stays.
            bridge.keep_lease();
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        let file = match connect_pipe(pid, PipeKind::Console) {
            Ok(f) => f,
            Err(e) => {
                bridge.keep_lease();
                let msg = e.to_string();
                if msg != logged {
                    tracing::warn!("Console pipe: {msg}");
                    logged = msg.clone();
                }
                reason = msg;
                thread::sleep(Duration::from_millis(40));
                continue;
            }
        };
        if let Err(e) = bridge.serve(file, pid, role) {
            if e.downcast_ref::<LaunchFailed>().is_some() {
                return Err(e);
            }
            if let Some(failure) = e.downcast_ref::<tick::CaptureFailure>() {
                if failure.launch_failed {
                    return Err(anyhow::Error::new(LaunchFailed(failure.message.clone())));
                }
                bridge.reported = Some(failure.message.clone());
            }
            // The stream is over: its wait for the worker was cancelled, and nothing
            // was interrupted that a retry would bring back.
            if bridge.stopping() {
                break;
            }
            let msg = format!("{e:#}");
            if msg != logged {
                if bridge.setup.lease_client.is_some() {
                    report(
                        tracing::Level::WARN,
                        &format!("The Rustyshine monitor session was interrupted, retrying: {msg}"),
                    );
                } else {
                    tracing::warn!("The console session was interrupted, retrying: {msg}");
                }
                logged = msg.clone();
            }
            reason = msg;
        } else {
            logged.clear();
        }
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

/// Whether the worker wants the stream's monitor on its desktop.
fn monitor_request(file: &mut impl std::io::Read) -> Result<LeaseReady> {
    tick::decode(
        &read_blob(file, 256 * 1024)
            .context("Display journal confirmation from the capture process")?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_setup_keeps_the_legacy_game_request_shape() -> Result<()> {
        let setup = Setup {
            desktop_id: [0; 16],
            stream_id: None,
            video: VideoStreamContext::default(),
            profile: DeviceProfile::default(),
            lease_client: None,
            game: Some(("owner".into(), 42)),
            game_command: None,
            game_launch_id: None,
            extensions: 0,
            microphone_output: String::new(),
            sign_in_monitor: false,
            monitor: None,
            layout: None,
        };
        let mut body = serde_json::to_value(setup)?;
        assert!(body.get("game_launch_id").is_none());
        assert!(body.get("lease_client").is_none());
        assert_eq!(body["game"], serde_json::json!(["owner", 42]));
        let legacy: Setup = serde_json::from_value(body.clone())?;
        assert!(legacy.game_launch_id.is_none());
        assert!(legacy.game_command.is_none());
        assert!(legacy.lease_client.is_none());

        body["game_launch_id"] = serde_json::to_value([21_u8; 16])?;
        body["game_command"] = serde_json::json!("reviewed command digest");
        let current: Setup = serde_json::from_value(body)?;
        assert_eq!(current.game_launch_id, Some([21; 16]));
        assert_eq!(
            current.game_command.as_deref(),
            Some("reviewed command digest")
        );
        Ok(())
    }

    #[test]
    fn a_resumed_reservation_does_not_relaunch_a_confirmed_game() -> Result<()> {
        let mut backend = ServiceBackend::default();
        backend.reserve(false);
        let old_stream = backend.game.clone();
        let attempt = old_stream.lock().unwrap().request(21, true)?.unwrap();
        old_stream.lock().unwrap().confirmed(21);

        backend.reserve(true);
        let new_stream = backend.game.clone();
        assert!(new_stream.lock().unwrap().request(42, true)?.is_none());
        assert!(new_stream.lock().unwrap().request(21, true)?.is_none());
        backend.reserve(false);
        let new_attempt = backend.game.lock().unwrap().request(42, true)?.unwrap();
        assert_ne!(new_attempt, attempt);
        Ok(())
    }

    #[test]
    fn an_unknown_launch_reuses_its_identity_on_the_same_worker_only() -> Result<()> {
        let mut backend = ServiceBackend::default();
        backend.reserve(false);
        let old_stream = backend.game.clone();
        let attempt = old_stream.lock().unwrap().request(21, true)?.unwrap();

        backend.reserve(true);
        let new_stream = backend.game.clone();
        assert_eq!(new_stream.lock().unwrap().request(21, true)?, Some(attempt));
        assert!(new_stream.lock().unwrap().request(42, true)?.is_none());
        assert!(new_stream.lock().unwrap().request(21, true)?.is_none());
        Ok(())
    }

    #[test]
    fn a_console_lease_starts_only_after_the_worker_asks_for_the_monitor() -> Result<()> {
        let gpu = display::lease::Gpu { low: 7, high: -1 };
        let asked = |message: serde_json::Value| -> Result<LeaseReady> {
            let mut ready = Vec::new();
            send(&mut ready, &message)?;
            monitor_request(&mut ready.as_slice())
        };
        let saved = serde_json::to_value(LeaseReady::JournalSaved {
            render: Some(gpu),
            original: None,
        })?;
        assert!(matches!(
            asked(saved)?,
            LeaseReady::JournalSaved { render: Some(render), original: None } if render == gpu
        ));
        // A worker that found no encoder GPU still lets the lease start.
        assert!(matches!(
            asked(serde_json::json!({"JournalSaved": {}}))?,
            LeaseReady::JournalSaved {
                render: None,
                original: None
            }
        ));
        // The sign-in screen may be streamed as Windows shows it.
        assert!(matches!(
            asked(serde_json::to_value(LeaseReady::Declined)?)?,
            LeaseReady::Declined
        ));
        let failed = asked(serde_json::json!({"error":"cannot write journal"}));
        assert_eq!(failed.err().unwrap().to_string(), "cannot write journal");
        assert!(monitor_request(&mut &[][..]).is_err());
        Ok(())
    }
    #[test]
    fn an_empty_or_paused_reply_cannot_extend_the_startup_deadline() {
        let start = Instant::now();
        let mut progress = CaptureProgress::new(start);
        progress.observe(start + Duration::from_secs(5), false, false);
        progress.observe(start + Duration::from_secs(11), false, true);
        assert_eq!(progress.deadline(), start + SOURCE_TIMEOUT);
    }

    #[test]
    fn connected_input_and_a_keyframe_allow_idle_ticks_but_not_stalled_capture() {
        let start = Instant::now();
        let mut progress = CaptureProgress::new(start);
        progress.observe(start, true, true);
        let pause = start + Duration::from_secs(30);
        progress.observe(pause, false, false);
        progress.observe(pause + Duration::from_secs(1), false, false);
        assert_eq!(progress.deadline(), pause + SOURCE_TIMEOUT);
        let recovered = pause + Duration::from_secs(2);
        progress.observe(recovered, true, true);
        assert_eq!(progress.deadline(), recovered + SOURCE_TIMEOUT);
    }
}
