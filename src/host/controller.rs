//! The session state machine: what the host does for each event of the GameStream engine.
use super::{
    HostStatus, SessionSummary,
    backend::{Launch, SessionBackend, Started},
    session::mode_label,
    settings::{DeviceProfile, Settings, StreamSettings},
    shared::Shared,
};
use crate::{
    panel::RestoreRequest,
    platform::{
        ActiveStream, EncoderRequest, Os, Platform, StreamControl, StreamIo,
        encoder_test::TestCommand,
    },
};
use anyhow::Result;
use crossbeam_channel::{Receiver, RecvError};
use rustyshine_protocol::{seam::*, server::ProtocolServer};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

pub(super) struct SessionController {
    engine: Arc<ProtocolServer>,
    shared: Shared,
    // The stream is declared before the backend: capture stops before the displays return.
    running: Option<Box<dyn ActiveStream>>,
    backend: Box<dyn SessionBackend>,
    /// The generation the engine reserved. The backend holds what was prepared for it.
    reserved: Option<u64>,
    /// Input of the running stream.
    pub(super) input: Receiver<ReceivedInput>,
    /// Which input the device of the running stream may send.
    policy: StreamSettings,
    next_recovery: Instant,
    /// Keeps the system awake while a client holds a reservation.
    awake: Option<crate::platform::Guard>,
    /// When the running stream started, for the line the log gets at its end.
    started: Option<Instant>,
    /// Where a stream's timeline is kept when it ends. Tests keep none.
    timelines: Option<PathBuf>,
    /// When the client asked to launch, until the stream it asked for starts.
    launched: Option<Instant>,
    /// The start of the running stream, until its first frame has left.
    starting: Option<(super::session::Starting, Arc<MediaReady>)>,
}

/// A stream the engine negotiated: the fields of `SessionEvent::StreamsStarted`.
struct Negotiated {
    generation: u64,
    owner: String,
    application_id: i32,
    play_audio_on_host: bool,
    audio_layout: AudioLayout,
    video: VideoStreamContext,
    pipes: MediaInput,
    input: Receiver<ReceivedInput>,
}

impl SessionController {
    pub(super) fn new(
        engine: Arc<ProtocolServer>,
        shared: Shared,
        backend: Box<dyn SessionBackend>,
    ) -> Self {
        Self {
            engine,
            shared,
            running: None,
            backend,
            reserved: None,
            input: crossbeam_channel::never(),
            policy: StreamSettings::default(),
            next_recovery: Instant::now(),
            awake: None,
            started: None,
            timelines: None,
            launched: None,
            starting: None,
        }
    }

    /// Keep the timeline of every stream that ends in `dir`.
    pub(super) fn keep_timelines(&mut self, dir: PathBuf) {
        self.timelines = Some(dir);
    }

    /// One pass of the host loop: watch the running stream, and while the displays
    /// are free apply a journal an earlier stream could not.
    pub(super) fn tick(&mut self) {
        self.keep_awake_while_reserved();
        self.note_first_frame();
        match self.running.as_deref_mut() {
            Some(stream) => self.backend.poll(stream),
            None => Os::release_stuck_input(),
        }
        let displays_idle = self.reserved.is_none() || self.backend.displays_idle();
        if displays_idle && Instant::now() >= self.next_recovery {
            self.next_recovery = Instant::now() + Duration::from_secs(5);
            background_restore(&self.shared.status, Os::recovery_pending(), Os::recover);
        }
    }

    /// The client finished its handshake: the stream it asked to launch begins to start.
    fn note_negotiated(&mut self, ready: &Arc<MediaReady>) {
        let now = Instant::now();
        let starting = super::session::Starting {
            launched: self.launched.take(),
            negotiated: now,
            captured: now,
        };
        self.starting = Some((starting, ready.clone()));
    }

    /// The screen is prepared and capture was asked to start.
    fn note_captured(&mut self) {
        if let Some((starting, _)) = &mut self.starting {
            starting.captured = Instant::now();
        }
    }

    /// Once the first frame of a stream has left: how long its start took and where the
    /// time went, for the log, the panel and the line the log gets when the stream ends.
    fn note_first_frame(&mut self) {
        let Some(first_frame) = self
            .starting
            .as_ref()
            .and_then(|(_, ready)| ready.first_frame_sent())
        else {
            return;
        };
        let Some((starting, _)) = self.starting.take() else {
            return;
        };
        let startup = starting.finished(first_frame);
        tracing::info!(
            total_ms = startup.total_ms,
            negotiation_ms = startup.negotiation_ms,
            capture_ms = startup.capture_ms,
            first_frame_ms = startup.first_frame_ms,
            "Stream start: the first frame left for the client"
        );
        self.shared.session.lock().unwrap().startup = Some(startup);
    }

    /// A client that only watches sends no input, and the system would sleep mid-stream
    /// or during the minute the reservation waits for the client to reconnect.
    fn keep_awake_while_reserved(&mut self) {
        match (self.reserved.is_some(), self.awake.is_some()) {
            (true, false) => self.awake = Os::keep_awake(),
            (false, true) => self.awake = None,
            _ => {}
        }
    }

    /// Pass an input event, and the ones already queued behind it, to the running
    /// stream. A burst of mouse motion goes through in one pass of the host loop, without
    /// the loop's housekeeping between events.
    pub(super) fn deliver_burst(&mut self, first: Result<ReceivedInput, RecvError>) {
        const BURST: usize = 64;
        self.deliver(first);
        for _ in 1..BURST {
            match self.input.try_recv() {
                Ok(event) => self.deliver(Ok(event)),
                Err(_) => break,
            }
        }
    }

    /// Pass one input event to the running stream, if its device may send it.
    pub(super) fn deliver(&mut self, event: Result<ReceivedInput, RecvError>) {
        match event {
            Ok(event) => {
                if let Some(stream) = self.running.as_mut()
                    && self.policy.allows(&event.event)
                {
                    stream.input(event);
                }
            }
            Err(_) => self.input = crossbeam_channel::never(),
        }
    }

    pub(super) fn handle(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Reserved {
                generation,
                previous,
            } => self.reserve(generation, previous),
            SessionEvent::StreamsStarted {
                generation,
                owner,
                application_id,
                play_audio_on_host,
                audio_layout,
                video,
                pipes,
                input,
            } => self.start(Negotiated {
                generation,
                owner,
                application_id,
                play_audio_on_host,
                audio_layout,
                video,
                pipes,
                input,
            }),
            SessionEvent::OwnerChanged { generation, .. } => self.moving(generation),
            SessionEvent::Interrupted {
                generation,
                resuming,
            } => self.end(generation, false, resuming),
            SessionEvent::Stopped { generation } => self.end(generation, true, false),
        }
    }

    /// The owner asked the panel to put the displays back now.
    pub(super) fn restore(&mut self, request: RestoreRequest) {
        let Some(reply) = request.claim(Instant::now()) else {
            return;
        };
        tracing::info!("The owner asked to put the displays back: the session ends");
        self.engine.end_session();
        self.end_stream();
        self.reserved = None;
        self.backend.abandon();
        self.shared.screen.lock().unwrap().clear();
        let result = Os::recover().map_err(|e| format!("{e:#}"));
        *self.shared.status.lock().unwrap() = match &result {
            Ok(()) => HostStatus::Waiting,
            Err(detail) => HostStatus::RestoringDisplays {
                detail: detail.clone(),
            },
        };
        let _ = reply.send(result);
    }

    fn reserve(&mut self, generation: u64, previous: Option<u64>) {
        // A stream needs the encoder: stop a running encoder test without
        // holding up the reservation.
        crate::platform::spawn_named("encoder-test-cancel", || {
            Os::encoder_test(TestCommand::Cancel);
        });
        self.backend.reserve(resumes(self.reserved, previous));
        self.reserved = Some(generation);
        self.launched = Some(Instant::now());
    }

    fn start(&mut self, stream: Negotiated) {
        let Negotiated {
            generation,
            owner,
            application_id,
            play_audio_on_host,
            audio_layout,
            video,
            pipes,
            input,
        } = stream;
        if self.reserved != Some(generation) || pipes.cancel.load(Ordering::Acquire) {
            return;
        }
        self.note_negotiated(&pipes.ready);
        let profile = match self.shared.session_profile(&owner) {
            Ok(profile) => profile,
            Err(error) => return self.fail_launch(generation, error.to_string()),
        };
        let cfg = self.shared.settings_for(&profile);
        let extensions = pipes.extensions.mask;
        let profile_overrides = profile.session_overrides();
        let inherited_clipboard_generation = profile.clipboard.is_none().then_some(generation);
        self.shared
            .session
            .lock()
            .unwrap()
            .inherited_clipboard_generation = inherited_clipboard_generation;
        if inherited_clipboard_generation.is_some() {
            // PLAY may have negotiated before a concurrent global change, when
            // the panel had no generation to restrict yet.
            let mask = self.shared.settings.lock().unwrap().extensions.mask();
            self.engine.refresh_clipboard_policy(generation, mask);
        }
        let requested_bitrate = video.bitrate;
        let video = plan_video(video, &cfg, &profile, application_id);
        // The panel shows all of this while the stream runs. A log read on another
        // day has only these lines to tell what the client asked for.
        tracing::info!(
            device = %owner,
            application = application_id,
            color = ?video.color_space,
            full_range = video.full_range,
            "Stream negotiated: {}×{} at {} FPS, {:?}, {} kbit/s (the client asked for {}), FEC {} %",
            video.width,
            video.height,
            video.fps,
            video.video_format,
            video.bitrate / 1000,
            requested_bitrate / 1000,
            cfg.stream.fec_percent
        );
        pipes
            .video_fec_percent
            .store(cfg.stream.fec_percent, Ordering::Release);
        pipes
            .extensions
            .bitrate_ceiling_kbps
            .store((video.bitrate / 1000) as u32, Ordering::Release);
        let control = StreamControl::new(
            self.engine.clone(),
            generation,
            &pipes,
            self.shared.status.clone(),
            HostStatus::Streaming {
                width: video.width,
                height: video.height,
                fps: video.fps,
                codec: format!("{:?}", video.video_format),
            },
            self.shared.screen.clone(),
        );
        *self.shared.status.lock().unwrap() = HostStatus::Preparing;
        let cancel = pipes.cancel.clone();
        let io = StreamIo {
            play_audio_on_host,
            audio_layout,
            audio_settings: self.shared.audio_selection(&owner),
            microphone_output: cfg.extensions.microphone_output.clone(),
            linux_encoder: cfg.stream.linux_encoder.clone(),
            audio_metrics: pipes.audio_metrics.clone(),
            feedback: pipes.feedback,
            virtual_gamepad: profile.virtual_gamepad,
            video: pipes.video,
            audio: pipes.audio,
            recovery: pipes.recovery,
            control: control.clone(),
            extensions: pipes.extensions,
        };
        let started = self.backend.start(Launch {
            settings: &cfg,
            profile,
            owner: &owner,
            application_id,
            video: &video,
            io,
            cancel: &cancel,
        });
        let Started { stream, screen } = match started {
            Ok(started) => started,
            Err(error) => return self.fail_launch(generation, format!("{error:#}")),
        };
        if cancel.load(Ordering::Acquire) {
            return;
        }
        Os::share_clipboard(&self.engine, generation, cancel);
        if !stream.encoder().is_empty() {
            *control.telemetry.encoder.lock().unwrap() = stream.encoder().to_owned();
        }
        // A service learns its encoder from capture later: the line at the end names it.
        match stream.encoder() {
            "" => tracing::info!(screen = %screen, "Stream started"),
            encoder => tracing::info!(screen = %screen, encoder, "Stream started"),
        }
        self.started = Some(Instant::now());
        self.note_captured();
        self.policy = cfg.stream.clone();
        self.running = Some(stream);
        self.input = input;
        *self.shared.screen.lock().unwrap() = screen.clone();
        *self.shared.session.lock().unwrap() = SessionSummary {
            active: true,
            inherited_clipboard_generation,
            client: owner,
            application: cfg
                .apps()
                .into_iter()
                .find(|a| a.id() == application_id)
                .map(|a| a.title)
                .unwrap_or_default(),
            width: video.width,
            height: video.height,
            fps: video.fps,
            bitrate: video.bitrate,
            requested_bitrate,
            requested: EncoderRequest::of(&video),
            extensions,
            profile_overrides,
            fec_percent: self.policy.fec_percent,
            bitrate_limit_mbps: self.policy.bitrate_limit_mbps,
            codec: video.video_format,
            screen: mode_label(&screen).unwrap_or(screen),
            metrics: pipes.metrics,
            audio_metrics: pipes.audio_metrics,
            timeline: pipes.timeline,
            telemetry: control.telemetry.clone(),
            startup: None,
        };
    }

    fn moving(&mut self, generation: u64) {
        // The game keeps running; the next stream applies the new device's profile.
        if self.reserved == Some(generation) {
            self.shared.session.lock().unwrap().active = false;
            *self.shared.status.lock().unwrap() = HostStatus::Moving;
        }
    }

    /// The stream of this generation ended: for good (`stopped`) or until its
    /// client reconnects. `resuming`: it ended for a reservation that takes the session
    /// on at once, so nobody left.
    fn end(&mut self, generation: u64, stopped: bool, resuming: bool) {
        if self.reserved != Some(generation) {
            return;
        }
        tracing::info!(
            "{}",
            if stopped {
                "The client ended the session"
            } else {
                "The stream was interrupted: the session waits for its client"
            }
        );
        // A device that left its stream leaves a desktop behind it, whether it said
        // goodbye or its connection broke. A session that ends a minute after its
        // stream did has no stream to lock behind: that was done when the stream went.
        let lock = self.running.is_some() && !resuming && self.locks_behind();
        self.end_stream();
        if stopped {
            self.reserved = None;
            let result = self.backend.stop();
            self.shared.screen.lock().unwrap().clear();
            self.shared.status.lock().unwrap().stopped(result);
        } else {
            match self.backend.interrupt() {
                Ok(()) => *self.shared.status.lock().unwrap() = HostStatus::Reconnecting,
                Err(error) => {
                    tracing::warn!("Restoring displays: {error:#}");
                    self.shared.status.lock().unwrap().stopped(Err(error));
                }
            }
        }
        if lock {
            match self.backend.lock_computer() {
                Ok(()) => tracing::info!("The computer is locked behind the device that left"),
                Err(error) => tracing::warn!("The computer was not locked: {error:#}"),
            }
        }
    }

    /// Stop capture and input. Every path that ends a stream goes through here, so
    /// the stream is gone before the backend touches the displays.
    fn end_stream(&mut self) {
        self.input = crossbeam_channel::never();
        self.note_first_frame();
        self.starting = None;
        {
            let mut summary = self.shared.session.lock().unwrap();
            if let Some(started) = self.started.take() {
                // What the panel showed about the stream, its last second of
                // measurements included, in one line.
                tracing::info!(
                    seconds = started.elapsed().as_secs(),
                    "Stream ended: {}",
                    serde_json::to_string(&*summary).unwrap_or_default()
                );
                if let Some(dir) = &self.timelines {
                    keep_timeline(dir.clone(), &summary, started);
                }
            }
            summary.active = false;
            summary.inherited_clipboard_generation = None;
        }
        drop(self.running.take());
    }

    /// Whether the device of the running stream asks for the computer to be locked when
    /// it leaves. Its profile is read when it leaves and not when its stream started: the
    /// owner at the other end may change their mind in the panel while the stream runs.
    fn locks_behind(&self) -> bool {
        let device = self.shared.session.lock().unwrap().client.clone();
        self.shared
            .session_profile(&device)
            .is_ok_and(|profile| profile.lock_after_stream)
    }

    fn fail_launch(&self, generation: u64, detail: String) {
        tracing::warn!("Stream not started: {detail}");
        *self.shared.status.lock().unwrap() = HostStatus::LaunchFailed { detail };
        self.engine.end_session_if_current(generation);
    }
}

/// Write the timeline of a stream that ended on a thread of its own: hours of a stream make
/// megabytes, and the host loop does not wait for the disk.
fn keep_timeline(dir: PathBuf, summary: &SessionSummary, started: Instant) {
    let points = summary.timeline.lock().unwrap().since(0).0;
    if points.is_empty() {
        return;
    }
    let header = SessionSummary {
        client: summary.client.clone(),
        application: summary.application.clone(),
        screen: summary.screen.clone(),
        width: summary.width,
        height: summary.height,
        fps: summary.fps,
        codec: summary.codec,
        bitrate: summary.bitrate,
        ..Default::default()
    };
    let started = std::time::SystemTime::now() - started.elapsed();
    crate::platform::spawn_named(
        "stream-timeline",
        move || match super::stream_timeline::save(&dir, &header, &points, started) {
            Ok(file) => tracing::info!(file, seconds = points.len(), "Stream timeline saved"),
            Err(error) => tracing::warn!("Stream timeline not saved: {error:#}"),
        },
    );
}

/// Whether a reservation continues the one the backend already holds.
fn resumes(held: Option<u64>, previous: Option<u64>) -> bool {
    held.is_some() && held == previous
}

/// The stream the encoder is asked for: what the client negotiated, within the
/// limits and choices of the host and of the device.
fn plan_video(
    mut video: VideoStreamContext,
    cfg: &Settings,
    profile: &DeviceProfile,
    application_id: i32,
) -> VideoStreamContext {
    let policy = &cfg.stream;
    if policy.bitrate_limit_mbps > 0 {
        video.bitrate = video
            .bitrate
            .min(usize::from(policy.bitrate_limit_mbps) * 1_000_000);
    }
    video.nvenc = policy.nvenc;
    video.nvenc_input = cfg.nvenc_input;
    video.nvenc_nv12 = cfg.nvenc_nv12;
    video.amf = cfg.amf;
    video.experiments = cfg.experiments.encoder();
    video.windows_encoder.clone_from(&policy.windows_encoder);
    video.idle_policy = profile.desktop_idle.then(|| {
        Box::new(
            if cfg
                .apps()
                .first()
                .is_some_and(|app| app.id() == application_id)
            {
                IdlePolicy::Desktop {
                    games: cfg
                        .games
                        .iter()
                        .map(|game| game.executable.clone())
                        .collect(),
                }
            } else {
                IdlePolicy::Game
            },
        )
    });
    video
}

fn background_restore(
    status: &Mutex<HostStatus>,
    pending: Result<bool>,
    recover: impl FnOnce() -> Result<()>,
) {
    let result = match pending {
        Ok(false) => return,
        Ok(true) => recover(),
        Err(error) => Err(error),
    };
    status.lock().unwrap().retry_restore(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Game;

    #[test]
    fn only_the_reservation_the_backend_holds_is_resumed() {
        assert!(resumes(Some(10), Some(10)));
        assert!(!resumes(Some(10), None));
        assert!(!resumes(Some(10), Some(9)));
        assert!(!resumes(None, Some(10)));
        assert!(!resumes(None, None));
    }

    #[test]
    fn the_host_limit_caps_the_bitrate_and_zero_means_no_limit() {
        let requested = VideoStreamContext {
            bitrate: 80_000_000,
            ..Default::default()
        };
        let mut cfg = Settings::default();
        let profile = DeviceProfile::default();
        assert_eq!(
            plan_video(requested.clone(), &cfg, &profile, 1).bitrate,
            80_000_000
        );
        cfg.stream.bitrate_limit_mbps = 50;
        assert_eq!(
            plan_video(requested.clone(), &cfg, &profile, 1).bitrate,
            50_000_000
        );
        cfg.stream.bitrate_limit_mbps = 150;
        assert_eq!(plan_video(requested, &cfg, &profile, 1).bitrate, 80_000_000);
    }

    #[test]
    fn the_encoder_choices_come_from_the_effective_settings() {
        let mut cfg = Settings {
            nvenc_input: NvencInput::Bgra,
            nvenc_nv12: NvencNv12::Shader,
            ..Default::default()
        };
        cfg.stream.windows_encoder = "NVENC".into();
        cfg.stream.nvenc.preset = Some(5);
        let video = plan_video(
            VideoStreamContext::default(),
            &cfg,
            &DeviceProfile::default(),
            1,
        );
        assert_eq!(video.nvenc_input, NvencInput::Bgra);
        assert_eq!(video.nvenc_nv12, NvencNv12::Shader);
        assert_eq!(video.windows_encoder, "NVENC");
        assert_eq!(video.nvenc.preset, Some(5));
        assert!(video.idle_policy.is_none());
    }

    #[test]
    fn idle_saving_tells_the_desktop_from_a_game() {
        let executable = std::path::PathBuf::from("game.exe");
        let cfg = Settings {
            games: vec![Game {
                name: "Game".into(),
                executable: executable.clone(),
                args: Vec::new(),
                working_directory: None,
                elevated: false,
            }],
            ..Default::default()
        };
        let profile = DeviceProfile {
            desktop_idle: true,
            ..Default::default()
        };
        let desktop = cfg.apps()[0].id();
        let plan = |app| plan_video(VideoStreamContext::default(), &cfg, &profile, app);
        match plan(desktop).idle_policy.as_deref() {
            Some(IdlePolicy::Desktop { games }) => assert_eq!(games, &[executable]),
            other => panic!("expected the desktop policy, got {other:?}"),
        }
        assert!(matches!(
            plan(desktop.wrapping_add(1)).idle_policy.as_deref(),
            Some(IdlePolicy::Game)
        ));
    }

    #[test]
    fn unreadable_display_journal_is_reported_and_retried() {
        let status = Mutex::new(HostStatus::Waiting);
        background_restore(
            &status,
            Err(anyhow::anyhow!("journal directory denied")),
            || panic!("must not change displays when the journal cannot be checked"),
        );
        assert_eq!(
            status.lock().unwrap().to_string(),
            "Восстановление экранов: journal directory denied"
        );
        background_restore(&status, Ok(false), || panic!("no recovery requested"));
        assert!(matches!(
            *status.lock().unwrap(),
            HostStatus::RestoringDisplays { .. }
        ));
        background_restore(&status, Ok(true), || Ok(()));
        assert_eq!(*status.lock().unwrap(), HostStatus::Waiting);
    }
}
/// The state machine against a backend that only records what it is asked to do.
#[cfg(test)]
mod session_tests {
    use super::*;
    use crate::{
        host::{network::NetworkState, testing::loopback_engine},
        settings::Profiles,
    };
    use anyhow::{bail, ensure};
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<&'static str>>>);
    impl Log {
        fn push(&self, entry: &'static str) {
            self.0.lock().unwrap().push(entry);
        }
        fn take(&self) -> Vec<&'static str> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    struct FakeStream {
        log: Log,
        inputs: Arc<AtomicUsize>,
    }
    impl ActiveStream for FakeStream {
        fn encoder(&self) -> &str {
            "fake encoder"
        }
        fn input(&mut self, _event: ReceivedInput) {
            self.inputs.fetch_add(1, Ordering::Relaxed);
        }
    }
    impl Drop for FakeStream {
        fn drop(&mut self) {
            self.log.push("stream dropped");
        }
    }

    #[derive(Default)]
    struct FakeBackend {
        log: Log,
        inputs: Arc<AtomicUsize>,
        fail: Option<&'static str>,
        /// The client leaves while capture starts.
        lose_client: bool,
    }
    impl SessionBackend for FakeBackend {
        fn reserve(&mut self, resumed: bool) {
            self.log.push(if resumed {
                "reserve resumed"
            } else {
                "reserve fresh"
            });
        }
        fn start(&mut self, launch: Launch<'_>) -> Result<Started> {
            self.log.push("start");
            if let Some(reason) = self.fail {
                bail!(reason);
            }
            if self.lose_client {
                launch.cancel.store(true, Ordering::Release);
            } else {
                ensure!(launch.io.control.activate(), "cancelled");
            }
            Ok(Started {
                stream: Box::new(FakeStream {
                    log: self.log.clone(),
                    inputs: self.inputs.clone(),
                }),
                screen: "Fake".into(),
            })
        }
        fn displays_idle(&self) -> bool {
            true
        }
        fn interrupt(&mut self) -> Result<()> {
            self.log.push("interrupt");
            Ok(())
        }
        fn stop(&mut self) -> Result<()> {
            self.log.push("stop");
            Ok(())
        }
        fn abandon(&mut self) {
            self.log.push("abandon");
        }
        fn lock_computer(&mut self) -> Result<()> {
            self.log.push("lock");
            Ok(())
        }
    }

    struct Fixture {
        controller: SessionController,
        shared: Shared,
        log: Log,
        inputs: Arc<AtomicUsize>,
        // The engine listens until the fixture goes.
        _network: NetworkState,
        _dir: tempfile::TempDir,
    }

    const DEVICE: &str = "device";

    fn fixture(configure: impl FnOnce(&mut FakeBackend)) -> Result<Fixture> {
        let dir = tempfile::tempdir()?;
        let (network, engine) = loopback_engine(dir.path())?;
        let shared = Shared {
            settings: Default::default(),
            profiles: Arc::new(Mutex::new(Profiles::default())),
            status: Arc::new(Mutex::new(HostStatus::Waiting)),
            screen: Default::default(),
            session: Default::default(),
        };
        let mut backend = FakeBackend::default();
        configure(&mut backend);
        let (log, inputs) = (backend.log.clone(), backend.inputs.clone());
        Ok(Fixture {
            controller: SessionController::new(engine, shared.clone(), Box::new(backend)),
            shared,
            log,
            inputs,
            _network: network,
            _dir: dir,
        })
    }

    impl Fixture {
        fn status(&self) -> HostStatus {
            self.shared.status.lock().unwrap().clone()
        }
        fn reserve(&mut self, generation: u64, previous: Option<u64>) {
            self.controller.handle(SessionEvent::Reserved {
                generation,
                previous,
            });
        }
        /// The engine negotiated a 1080p60 desktop stream. Returns its cancel flag.
        fn negotiate(&mut self, generation: u64) -> Arc<AtomicBool> {
            let cancel = Arc::new(AtomicBool::new(false));
            self.negotiate_with(generation, cancel.clone());
            cancel
        }
        fn negotiate_with(&mut self, generation: u64, cancel: Arc<AtomicBool>) {
            let desktop = self.shared.settings.lock().unwrap().apps()[0].id();
            self.controller.handle(SessionEvent::StreamsStarted {
                generation,
                owner: DEVICE.into(),
                application_id: desktop,
                play_audio_on_host: false,
                audio_layout: AudioLayout::Stereo,
                video: VideoStreamContext {
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate: 20_000_000,
                    ..Default::default()
                },
                pipes: MediaInput {
                    input_epoch: Default::default(),
                    video_fec_percent: Default::default(),
                    metrics: Default::default(),
                    timeline: Default::default(),
                    audio_metrics: Default::default(),
                    ready: Default::default(),
                    cancel,
                    video: crossbeam_channel::bounded(2).0,
                    audio: crossbeam_channel::bounded(8).0,
                    recovery: crossbeam_channel::bounded(4).1,
                    feedback: Default::default(),
                    extensions: Extensions {
                        mask: 0,
                        from_client: crossbeam_channel::bounded(1).1,
                        to_client: Default::default(),
                        bitrate_ceiling_kbps: Default::default(),
                    },
                },
                input: crossbeam_channel::never(),
            });
        }
        fn send(&mut self, event: InputEvent) {
            self.controller
                .deliver(Ok(ReceivedInput::received(event, 1, 0, 0)));
        }
    }

    #[test]
    fn a_stream_starts_reports_itself_and_ends() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.reserve(1, None);
        host.negotiate(1);
        assert_eq!(host.log.take(), ["reserve fresh", "start"]);
        assert_eq!(
            host.status().to_string(),
            "Трансляция 1920×1080 · 60 FPS · H264"
        );
        assert_eq!(*host.shared.screen.lock().unwrap(), "Fake");
        {
            let summary = host.shared.session.lock().unwrap();
            assert!(summary.active);
            assert_eq!(summary.client, DEVICE);
            assert_eq!(summary.application, "Desktop");
            assert_eq!(
                (summary.width, summary.height, summary.fps),
                (1920, 1080, 60)
            );
            assert_eq!(summary.bitrate, 20_000_000);
            assert_eq!(summary.screen, "Fake");
            assert_eq!(*summary.telemetry.encoder.lock().unwrap(), "fake encoder");
        }
        host.send(InputEvent::KeyDown { keycode: 65 });
        assert_eq!(host.inputs.load(Ordering::Relaxed), 1);

        host.controller
            .handle(SessionEvent::Stopped { generation: 1 });
        // Capture stops before the backend puts the displays back.
        assert_eq!(host.log.take(), ["stream dropped", "stop"]);
        assert_eq!(host.status(), HostStatus::Waiting);
        assert!(!host.shared.session.lock().unwrap().active);
        assert!(host.shared.screen.lock().unwrap().is_empty());
        host.send(InputEvent::KeyDown { keycode: 65 });
        assert_eq!(host.inputs.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn a_reservation_keeps_the_system_awake_until_it_ends() -> Result<()> {
        // A platform without power requests returns None; the rule is the same.
        let available = Os::keep_awake().is_some();
        let mut host = fixture(|_| {})?;
        host.controller.tick();
        assert!(host.controller.awake.is_none());
        host.reserve(1, None);
        host.controller.tick();
        assert_eq!(host.controller.awake.is_some(), available);
        host.controller
            .handle(SessionEvent::Stopped { generation: 1 });
        host.controller.tick();
        assert!(host.controller.awake.is_none());
        Ok(())
    }

    #[test]
    fn a_dropped_client_resumes_what_the_backend_holds() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.reserve(1, None);
        host.negotiate(1);
        host.controller.handle(SessionEvent::Interrupted {
            generation: 1,
            resuming: false,
        });
        assert_eq!(
            host.log.take(),
            ["reserve fresh", "start", "stream dropped", "interrupt"]
        );
        assert_eq!(host.status(), HostStatus::Reconnecting);
        assert!(!host.shared.session.lock().unwrap().active);
        // The label stays while the client may return.
        assert_eq!(*host.shared.screen.lock().unwrap(), "Fake");

        host.reserve(2, Some(1));
        host.negotiate(2);
        assert_eq!(host.log.take(), ["reserve resumed", "start"]);
        assert!(host.shared.session.lock().unwrap().active);

        // A launch that is not a resume starts from nothing.
        host.controller
            .handle(SessionEvent::Stopped { generation: 2 });
        host.reserve(3, Some(1));
        assert_eq!(host.log.take(), ["stream dropped", "stop", "reserve fresh"]);
        Ok(())
    }

    #[test]
    fn events_of_another_generation_change_nothing() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.reserve(1, None);
        host.negotiate(5);
        host.controller
            .handle(SessionEvent::Stopped { generation: 9 });
        host.controller.handle(SessionEvent::Interrupted {
            generation: 9,
            resuming: false,
        });
        host.controller.handle(SessionEvent::OwnerChanged {
            generation: 9,
            from: DEVICE.into(),
            to: "other".into(),
        });
        assert_eq!(host.log.take(), ["reserve fresh"]);
        assert_eq!(host.status(), HostStatus::Waiting);
        Ok(())
    }

    #[test]
    fn a_failed_start_is_reported_with_its_reason() -> Result<()> {
        let mut host = fixture(|backend| backend.fail = Some("no encoder"))?;
        host.reserve(1, None);
        host.negotiate(1);
        assert_eq!(host.log.take(), ["reserve fresh", "start"]);
        assert_eq!(host.status().to_string(), "Ошибка запуска: no encoder");
        assert!(!host.shared.session.lock().unwrap().active);
        // The end of the refused session keeps the reason on screen.
        host.controller
            .handle(SessionEvent::Stopped { generation: 1 });
        assert_eq!(host.log.take(), ["stop"]);
        assert_eq!(host.status().to_string(), "Ошибка запуска: no encoder");
        Ok(())
    }

    #[test]
    fn a_client_that_left_gets_no_stream() -> Result<()> {
        // Gone before the host got to it: capture is not started.
        let mut host = fixture(|_| {})?;
        host.reserve(1, None);
        host.negotiate_with(1, Arc::new(AtomicBool::new(true)));
        assert_eq!(host.log.take(), ["reserve fresh"]);
        assert_eq!(host.status(), HostStatus::Waiting);

        // Gone while capture started: the stream is dropped and nothing is reported.
        let mut host = fixture(|backend| backend.lose_client = true)?;
        host.reserve(1, None);
        host.negotiate(1);
        assert_eq!(
            host.log.take(),
            ["reserve fresh", "start", "stream dropped"]
        );
        assert!(!host.shared.session.lock().unwrap().active);
        assert!(host.shared.screen.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn input_follows_the_host_settings_and_the_device_profile() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.shared.settings.lock().unwrap().stream.mouse = false;
        host.shared.profiles.lock().unwrap().insert(
            DEVICE.into(),
            DeviceProfile {
                gamepad: Some(false),
                ..Default::default()
            },
        )?;
        host.reserve(1, None);
        host.negotiate(1);
        host.send(InputEvent::MouseMoveRelative { dx: 1, dy: 1 });
        host.send(InputEvent::GamepadDisconnected { index: 0 });
        assert_eq!(host.inputs.load(Ordering::Relaxed), 0);
        host.send(InputEvent::KeyDown { keycode: 65 });
        assert_eq!(host.inputs.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn a_profile_that_failed_validation_refuses_the_session() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.shared
            .profiles
            .lock()
            .unwrap()
            .errors
            .insert(DEVICE.into(), "FEC out of range".into());
        host.reserve(1, None);
        host.negotiate(1);
        assert_eq!(host.log.take(), ["reserve fresh"]);
        assert_eq!(
            host.status().to_string(),
            "Ошибка запуска: Device profile device: FEC out of range"
        );
        Ok(())
    }

    /// A host whose device asked for the computer to be locked when it leaves.
    fn locking_host() -> Result<Fixture> {
        let host = fixture(|_| {})?;
        host.shared.profiles.lock().unwrap().insert(
            DEVICE.into(),
            DeviceProfile {
                lock_after_stream: true,
                ..Default::default()
            },
        )?;
        Ok(host)
    }

    #[test]
    fn the_computer_is_locked_behind_a_device_that_asked_for_it() -> Result<()> {
        // The device disconnects, or its connection breaks: the displays first, then
        // the lock, and nothing more when the session ends a minute later.
        let mut host = locking_host()?;
        host.reserve(1, None);
        host.negotiate(1);
        host.controller.handle(SessionEvent::Interrupted {
            generation: 1,
            resuming: false,
        });
        assert_eq!(
            host.log.take(),
            [
                "reserve fresh",
                "start",
                "stream dropped",
                "interrupt",
                "lock"
            ]
        );
        host.controller
            .handle(SessionEvent::Stopped { generation: 1 });
        assert_eq!(host.log.take(), ["stop"]);

        // The device quits its application: the session ends with the stream.
        host.reserve(2, None);
        host.negotiate(2);
        host.controller
            .handle(SessionEvent::Stopped { generation: 2 });
        assert_eq!(
            host.log.take(),
            ["reserve fresh", "start", "stream dropped", "stop", "lock"]
        );

        // The owner took the wish back while the stream ran: the profile is read when
        // the device leaves.
        host.reserve(3, None);
        host.negotiate(3);
        host.shared
            .profiles
            .lock()
            .unwrap()
            .insert(DEVICE.into(), DeviceProfile::default())?;
        host.controller.handle(SessionEvent::Interrupted {
            generation: 3,
            resuming: false,
        });
        assert_eq!(
            host.log.take(),
            ["reserve fresh", "start", "stream dropped", "interrupt"]
        );

        // Another device has no such wish.
        let mut plain = fixture(|_| {})?;
        plain.reserve(1, None);
        plain.negotiate(1);
        plain.controller.handle(SessionEvent::Interrupted {
            generation: 1,
            resuming: false,
        });
        assert_eq!(
            plain.log.take(),
            ["reserve fresh", "start", "stream dropped", "interrupt"]
        );
        Ok(())
    }

    #[test]
    fn a_stream_that_ends_for_its_successor_locks_nothing() -> Result<()> {
        // The device comes back before the host has noticed that it was gone, or another
        // device takes the session over: the stream ends, and nobody left.
        let mut host = locking_host()?;
        host.reserve(1, None);
        host.negotiate(1);
        host.controller.handle(SessionEvent::Interrupted {
            generation: 1,
            resuming: true,
        });
        host.reserve(2, Some(1));
        host.negotiate(2);
        assert_eq!(
            host.log.take(),
            [
                "reserve fresh",
                "start",
                "stream dropped",
                "interrupt",
                "reserve resumed",
                "start"
            ]
        );
        // The successor is the same device with the same wish: it locks when it leaves.
        host.controller.handle(SessionEvent::Interrupted {
            generation: 2,
            resuming: false,
        });
        assert_eq!(host.log.take(), ["stream dropped", "interrupt", "lock"]);
        Ok(())
    }

    #[test]
    fn a_session_taken_over_waits_for_its_new_device() -> Result<()> {
        let mut host = fixture(|_| {})?;
        host.reserve(1, None);
        host.negotiate(1);
        host.controller.handle(SessionEvent::OwnerChanged {
            generation: 1,
            from: DEVICE.into(),
            to: "other".into(),
        });
        assert_eq!(host.status(), HostStatus::Moving);
        assert!(!host.shared.session.lock().unwrap().active);
        // The stream itself ends with its own event.
        assert_eq!(host.log.take(), ["reserve fresh", "start"]);
        Ok(())
    }
}
