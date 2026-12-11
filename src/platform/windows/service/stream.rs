//! Streams bridged from the network service to the active console worker.
use super::{
    Frame, LeaseReady, PipeKind, Role, Setup, Tick, access, audio, capture_pipe, connect_pipe,
    desktop_input, display,
    launch::{GameDispatch, LaunchFailed},
    native, owner_desktop, read_blob, receive_frame, report, request_frame, send, source,
};
use crate::host::backend::{Launch, SessionBackend, Started};
use crate::platform::windows::{
    capture::{frame_pump::FramePump, phase},
    extensions,
    input::activity,
};
use crate::platform::{ActiveStream, StreamIo};
use crate::settings::{DeviceProfile, Settings};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{EncodedFrame, FrameClock, ReceivedInput, VideoStreamContext};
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
}

impl SessionBackend for ServiceBackend {
    fn reserve(&mut self, resumed: bool) {
        if !resumed {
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
        Ok(())
    }

    fn abandon(&mut self) {}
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
            .map(|i| crate::panel::approved::fingerprint(&settings.games[i]))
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
    let sound = thread::spawn(move || audio::stream(&audio_io, &audio_done));
    let video = thread::spawn(move || {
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
    period: Duration,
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
    next_frame: Instant,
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
        // asks the broker once the worker's first frame shows that capture runs.
        let worker_launch =
            launch.filter(|_| bridge.game.as_ref().is_some_and(|g| g.elevated.is_none()));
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
            next_frame: Instant::now(),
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
        let start = Instant::now();
        ensure!(
            start < bridge.progress.deadline(),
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
        let Some((header, data)) = self.exchange(bridge, desktop_ready)? else {
            return Ok(false);
        };
        bridge.reported = None;
        let production = &io.control.telemetry.production;
        self.pump.confirm(
            &io.control.ready,
            production,
            header.applied_bitrate,
            header.paused,
            header.backpressure_idr,
        );
        bridge
            .progress
            .observe(Instant::now(), desktop_ready, !header.paused);
        extensions::forward(
            &io.extensions,
            header.clipboard,
            header.displays,
            header.cursor,
        );
        if header.key {
            *io.control.telemetry.nvenc_input.lock().unwrap() = header.nvenc_input;
            *io.control.telemetry.nvenc_nv12.lock().unwrap() = header.nvenc_nv12;
            if let Some(metadata) = header.hdr {
                io.control.publish_hdr(metadata);
            }
        }
        if !data.is_empty() {
            let (capture_ts, ready_ts) = header
                .timing
                .map(FrameClock::instants)
                .unwrap_or_else(|| (start, Instant::now()));
            let frame = EncodedFrame {
                reference: header.reference,
                data,
                is_key_frame: header.key,
                desktop_updated: header.updated,
                capture_ts,
                ready_ts,
                queued_ts: Instant::now(),
                queue_trace: None,
                desktop_trace: header.desktop_trace,
            };
            let sent = self
                .pump
                .offer(frame, &io.video, io.control.generation, production);
            let screen = RouteScreen {
                bounds: header.input_bounds,
                encoder: header.encoder,
                label: header.screen,
            };
            self.route_input(bridge, sent, screen)?;
        }
        for effect in header.feedback {
            io.feedback.send(effect);
        }
        if let Some(lag) = header.present_lag_us {
            self.align_to_present(Duration::from_micros(lag.into()), bridge.period);
        }
        self.pace(bridge.period, header.internally_paced);
        Ok(true)
    }

    /// The worker captured right when this tick was due, and the desktop update it took
    /// was composed `lag` before. Move the tick clock toward just after each composition.
    fn align_to_present(&mut self, lag: Duration, period: Duration) {
        let tick = self.next_frame;
        if let Some(presented) = tick.checked_sub(lag) {
            let next = phase::phase_corrected(tick + period, tick, presented, period);
            self.next_frame = next.checked_sub(period).unwrap_or(tick);
        }
    }

    /// Ask the worker for the next frame. `None` when the stream ended or the console
    /// changed hands while it answered.
    fn exchange(
        &mut self,
        bridge: &Bridge<'a>,
        desktop_ready: bool,
    ) -> Result<Option<(Frame, Vec<u8>)>> {
        let io = bridge.io;
        let production = &io.control.telemetry.production;
        let controls = self
            .pump
            .controls(&io.control.ready, &io.recovery, &io.video, production);
        let mut pending = extensions::Pending::drain(&io.extensions);
        if pending.cursor_mode.is_some() {
            bridge.cursor_mode.set(pending.cursor_mode);
        }
        pending.cursor_mode = bridge.cursor_mode.get();
        let tick = Tick {
            idr: controls.idr,
            desktop_ready,
            references: controls.references,
            skip_video: controls.skip,
            input_active: io.control.input_active.swap(false, Ordering::Relaxed),
            bitrate: controls.bitrate,
            pending,
        };
        request_frame(&mut self.file, &tick)?;
        let (header, data) = receive_frame(&mut self.file, decode_worker_response::<Frame>)?;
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
        Ok(Some((header, data)))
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
            if let Some(encoder) = screen.encoder {
                *io.control.telemetry.encoder.lock().unwrap() = encoder;
            }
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

    /// A worker that paces itself answers when a frame is due. Otherwise the tick
    /// rate is kept here.
    fn pace(&mut self, period: Duration, internally_paced: bool) {
        let now = Instant::now();
        if internally_paced {
            self.next_frame = now;
        } else {
            self.next_frame = next_deadline(self.next_frame, period, now);
            // A late tick goes at once: sleeping zero is Sleep(0), which hands the core
            // to any ready thread of the game.
            let wait = self.next_frame - now;
            if !wait.is_zero() {
                thread::sleep(wait);
            }
        }
    }
}

/// The next tick on a fixed clock. A sleep that overshoots does not push later ticks
/// back, so the rate stays at the stream's FPS. After a long stall the clock restarts
/// from now instead of sending a burst of catch-up frames.
fn next_deadline(previous: Instant, period: Duration, now: Instant) -> Instant {
    (previous + period).max(now)
}

/// What a keyframe header says about the screen the worker captures.
struct RouteScreen {
    bounds: Option<[i32; 4]>,
    encoder: Option<String>,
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
        period: Duration::from_secs_f64(1.0 / setup.video.fps as f64),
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
            if let Some(report) = e.downcast_ref::<WorkerReport>() {
                if report.launch_failed {
                    return Err(anyhow::Error::new(LaunchFailed(report.message.clone())));
                }
                bridge.reported = Some(report.message.clone());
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
    decode_worker_response(
        &read_blob(file, 256 * 1024)
            .context("Display journal confirmation from the capture process")?,
    )
}

/// What a capture worker said instead of a frame: why it could not serve the stream.
#[derive(Debug)]
struct WorkerReport {
    message: String,
    /// The game did not start. Another try would repeat the same launch.
    launch_failed: bool,
}

impl std::fmt::Display for WorkerReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WorkerReport {}

fn decode_worker_response<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T> {
    #[derive(serde::Deserialize)]
    struct WorkerError {
        error: String,
        /// Sent by workers since the launch failure ends the stream; an older worker
        /// sends none, and its stream is retried as before.
        #[serde(default)]
        launch_failed: bool,
    }

    match serde_json::from_slice(raw) {
        Ok(frame) => Ok(frame),
        Err(error) => match serde_json::from_slice::<WorkerError>(raw) {
            Ok(reply) => Err(anyhow::Error::new(WorkerReport {
                message: reply.error,
                launch_failed: reply.launch_failed,
            })),
            Err(_) => Err(error).context("Invalid capture worker response"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpaced_ticks_keep_absolute_cadence() {
        let period = Duration::from_micros(8_333);
        let start = Instant::now();
        // The previous sleep overshot by 1 ms and the tick took 3 ms more.
        let late = start + period + Duration::from_millis(4);
        assert_eq!(
            next_deadline(start + period, period, late),
            start + period * 2
        );
        // A stall longer than a frame restarts the clock instead of bursting.
        let stalled = start + period * 5;
        assert_eq!(next_deadline(start + period, period, stalled), stalled);
    }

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
    fn capture_reply_preserves_worker_errors_and_parse_errors() {
        let worker_error = decode_worker_response::<Frame>(br#"{"error":"Display unavailable"}"#)
            .err()
            .unwrap();
        assert_eq!(worker_error.to_string(), "Display unavailable");
        let parse_error = decode_worker_response::<Frame>(b"not json").err().unwrap();
        assert!(parse_error.downcast_ref::<serde_json::Error>().is_some());
    }

    #[test]
    fn a_worker_that_gave_up_is_heard_although_no_frame_follows() -> Result<()> {
        // What a worker sends when the game did not start, then it closes the pipe.
        let mut wire = Vec::new();
        send(
            &mut wire,
            &serde_json::json!({"error": "The game needs administrator rights", "launch_failed": true}),
        )?;
        let error = receive_frame(&mut wire.as_slice(), decode_worker_response::<Frame>)
            .err()
            .unwrap();
        let report = error.downcast_ref::<WorkerReport>().unwrap();
        assert_eq!(report.message, "The game needs administrator rights");
        assert!(report.launch_failed);
        // An older worker says nothing about the launch: its stream is retried.
        let mut wire = Vec::new();
        send(
            &mut wire,
            &serde_json::json!({"error": "Display unavailable"}),
        )?;
        let error = receive_frame(&mut wire.as_slice(), decode_worker_response::<Frame>)
            .err()
            .unwrap();
        assert!(!error.downcast_ref::<WorkerReport>().unwrap().launch_failed);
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
