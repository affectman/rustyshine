//! The boundary between the host and the operating system it runs on.
//!
//! [`Platform`] lists what the host needs. Each system implements it once, and [`Os`]
//! names the implementation of this build. The host and the panel call `Os::…` and
//! never ask which system they run on.
use crate::host::{
    HostStatus,
    backend::{LocalBackend, SessionBackend},
};
use crate::settings::{DeviceProfile, Settings};
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use rustyshine_protocol::{seam::*, server::ProtocolServer};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

// The encoder test and the detailed passport run on Windows only for now; the
// shared types stay compiled elsewhere so the panel API is the same everywhere.
#[cfg_attr(not(windows), allow(dead_code))]
pub mod encoder_test;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod hardware;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

/// The system this build runs on.
#[cfg(target_os = "linux")]
pub type Os = linux::Linux;
/// The system this build runs on.
#[cfg(target_os = "macos")]
pub type Os = macos::Macos;
/// The system this build runs on.
#[cfg(windows)]
pub type Os = windows::Windows;

// The service log is written before the host starts.
#[cfg(windows)]
pub(crate) use windows::service_log_root;
// The libraries of game launchers, for the catalog.
#[cfg(windows)]
pub(crate) use windows::game_sources;

/// A display prepared for one stream on this build's system.
pub type Screen = <Os as Platform>::Screen;

/// Something that stays in effect until it is dropped.
pub type Guard = Box<dyn std::any::Any>;

/// `std::thread::spawn` with a name, which profilers, ETW traces, debuggers and crash
/// dumps show. Like `spawn`, it panics when the system cannot start a thread.
pub(crate) fn spawn_named<F, T>(name: &str, work: F) -> std::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .expect("failed to spawn thread")
}

/// Serves the panel API when another process owns the HTTP panel.
pub type ExternalPanel = fn(crate::panel::Panel, &AtomicBool);

/// What the host needs from the operating system. A method with a body is something
/// only some systems have: the others keep the default.
pub trait Platform {
    /// A display prepared for one stream.
    type Screen: StreamScreen;

    /// The catalog can launch games besides the desktop.
    const GAMES: bool = false;
    /// The Rustylight extensions and Unicode text input exist on this system.
    const EXTENSIONS: bool = false;
    /// The host can restart its computer for a paired device.
    const REMOTE_RESTART: bool = false;
    /// The host can put its computer to sleep for a paired device, where the computer sleeps.
    const REMOTE_SLEEP: bool = false;
    /// The capture reports the pointer's shape apart from the picture, so a client can
    /// draw it as its own cursor.
    const CLIENT_CURSOR: bool = false;
    /// A key the host holds down does not repeat by itself: the host presses it again.
    const REPEATS_HELD_KEYS: bool = false;
    /// A client that drops gets the displays back as it found them. Otherwise the
    /// prepared screen waits for its return.
    const RESTORES_DISPLAYS_ON_DISCONNECT: bool = false;
    /// Lines `--help` adds for this system.
    const USAGE: &'static str = "";

    // The process.

    /// Runs once, before the arguments are read.
    fn boot() {}
    /// A process of the services is about to end on a panic: write the line to the
    /// host's log and to the log the system keeps of its services.
    fn report_crash(line: &str) {
        tracing::error!("{line}");
    }
    /// A subcommand only this system has. `None` hands the arguments to the host.
    fn command(_args: &[String]) -> Option<Result<()>> {
        None
    }
    /// Run the host. A system may need the calling thread for itself.
    fn run(host: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
        host()
    }
    /// Prepare the inventory before the first capability query.
    fn init() -> Result<()> {
        Ok(())
    }
    /// Set `stop` when the system asks the host to end.
    fn on_shutdown(stop: Arc<AtomicBool>) -> Result<Guard>;
    /// The system asked the host to stop by a channel other than `on_shutdown`.
    fn stopping() -> bool {
        false
    }
    /// False once the host has to end on its own.
    fn keep_running() -> bool {
        !Self::stopping()
    }

    // The profile and the panel.

    /// Make the profile folder private to its owner and return its resolved path.
    fn protect_profile(dir: &Path, default_profile: bool) -> Result<PathBuf>;
    /// Open the host's profile folder. The user's default profile may take over what
    /// an uninstalled service left behind.
    fn open_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
        crate::panel::owner::prepare(dir, default_profile)
    }
    /// The panel port when it does not follow the GameStream base port.
    fn fixed_panel_port() -> Result<Option<u16>> {
        Ok(None)
    }
    /// Set when another process owns the HTTP panel and forwards its API calls here.
    fn external_panel() -> Option<ExternalPanel> {
        None
    }
    /// Show the owner how to open the panel, for example in a tray icon.
    fn show_owner_link(_url: &str, _stop: &Arc<AtomicBool>) -> Result<Option<Guard>> {
        Ok(None)
    }
    /// A panel request only this system serves. `None` means the path is unknown.
    fn panel_action(_path: &str) -> Option<Result<()>> {
        None
    }
    /// Install the virtual microphone after the owner approves administrator rights.
    /// The panel calls this from the owner's session, on a thread of its own.
    fn install_virtual_microphone() -> Result<()> {
        anyhow::bail!("The virtual microphone is installed only on Windows")
    }

    // The inventory.

    fn read_capabilities() -> Capabilities;
    /// Width, height and refresh rate of a display. A zero rate means unknown.
    fn current_mode(display: &str) -> Result<(u32, u32, u32)>;
    fn read_hardware() -> hardware::HardwareReport;
    /// Start, stop or read the encoder test.
    fn encoder_test(_command: encoder_test::TestCommand) -> encoder_test::TestSnapshot {
        encoder_test::TestSnapshot::default()
    }

    // Sessions. The engine calls the queries from its own threads.

    /// The codecs a device may negotiate, given the host settings with its profile applied.
    fn session_formats(_settings: &Settings, _profile: &DeviceProfile) -> Vec<VideoFormat> {
        capabilities().codecs
    }
    /// Restart the computer for the paired device with this certificate fingerprint.
    fn restart_computer(_device: &str) -> Result<()> {
        anyhow::bail!("This host cannot restart its computer")
    }
    /// Whether this computer has a sleep that a program can ask for.
    fn can_sleep() -> bool {
        false
    }
    /// Put the computer to sleep for the paired device with this certificate fingerprint.
    fn sleep_computer(_device: &str) -> Result<()> {
        anyhow::bail!("This host cannot put its computer to sleep")
    }
    /// Whether a launch or a resume of this application can start now. `game` is the
    /// catalog entry of a game; the desktop has none.
    fn check_launch(
        _application: Option<i32>,
        _game: Option<&crate::settings::Game>,
    ) -> Result<()> {
        Ok(())
    }
    /// This process runs with administrator rights, which the programs it starts get too.
    fn process_elevated() -> bool {
        false
    }
    fn controller_sensors_available() -> bool {
        false
    }
    fn native_pointers_available() -> bool {
        false
    }
    /// The widest layout the audio endpoint can capture.
    fn audio_layout(_endpoint: &str) -> AudioLayout {
        AudioLayout::Stereo
    }
    /// How this process turns negotiated streams into capture. `profile` is the
    /// host's profile folder.
    fn session_backend(profile: &Path) -> Box<dyn SessionBackend> {
        Box::new(LocalBackend::new(crate::panel::approved::path(
            profile, false,
        )))
    }
    /// Prepare the display a stream will capture.
    fn prepare(
        display: &str,
        profile: &DeviceProfile,
        video: &VideoStreamContext,
        cancel: &AtomicBool,
        owner: &str,
    ) -> Result<Self::Screen>;
    /// Runs while no stream is active: release input the last stream could not.
    fn release_stuck_input() {}
    /// Share the host clipboard with the stream of this generation.
    fn share_clipboard(_engine: &ProtocolServer, _generation: u64, _cancel: Arc<AtomicBool>) {}
    /// Keep the system from sleeping while a client holds a session, including the
    /// minute the host waits for it to reconnect. Dropping the guard lets it sleep.
    fn keep_awake() -> Option<Guard> {
        None
    }

    // Displays.

    /// Put the displays back as a stream found them.
    fn recover() -> Result<()> {
        Ok(())
    }
    /// Whether a stream left displays to restore.
    fn recovery_pending() -> Result<bool> {
        Ok(false)
    }
}

/// A display prepared for one stream. Dropping it restores what `prepare` changed.
pub trait StreamScreen {
    fn name(&self) -> &str;
    /// Start capture, audio and input for a negotiated stream.
    fn start(
        &mut self,
        video: &VideoStreamContext,
        audio_output: &str,
        io: StreamIo,
    ) -> Result<Box<dyn ActiveStream>>;
    /// Put the display back and report whether that worked.
    fn restore(&mut self) -> Result<()>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct DeviceOption {
    pub id: String,
    pub name: String,
    /// The name Windows gives a display for now, such as `\\\\.\\DISPLAY1`. It moves to another
    /// monitor when the layout changes. Settings of 1.11 and earlier kept it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
}

/// The display a setting names. Windows builds the id of a monitor from its model, its
/// connector and parts that change when the GPU driver is installed again, so a monitor of
/// the same model on the same connector is still the chosen one.
pub fn find_display<'a>(displays: &'a [DeviceOption], saved: &str) -> Option<&'a DeviceOption> {
    let named = displays
        .iter()
        .find(|d| d.id == saved || !saved.is_empty() && d.output == saved);
    named.or_else(|| {
        let place = monitor_place(saved)?;
        only(displays, |id| monitor_place(id) == Some(place))
    })
}

/// The only active display with a monitor of the same model as the one a setting names. The
/// monitor has probably moved to another connector, but another of its kind looks the same.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn find_same_model<'a>(displays: &'a [DeviceOption], saved: &str) -> Option<&'a DeviceOption> {
    let (model, _) = monitor_place(saved)?;
    only(displays, |id| {
        monitor_place(id).is_some_and(|(other, _)| other == model)
    })
}

fn only(displays: &[DeviceOption], fits: impl Fn(&str) -> bool) -> Option<&DeviceOption> {
    let mut found = displays.iter().filter(|d| fits(&d.id));
    found.next().filter(|_| found.next().is_none())
}

/// The model and the connector in a monitor's device path: `DELA0B1` and `UID4352` in
/// `\\\\?\\DISPLAY#DELA0B1#5&1a2b3c&0&UID4352#{e6f07b5f-…}`.
fn monitor_place(id: &str) -> Option<(&str, &str)> {
    let mut parts = id.strip_prefix(r"\\?\DISPLAY#")?.split('#');
    let model = parts.next()?;
    let (_, connector) = parts.next()?.rsplit_once('&')?;
    Some((model, connector))
}

#[derive(Clone, Default, Serialize, serde::Deserialize)]
pub struct Capabilities {
    pub os: String,
    pub displays: Vec<DeviceOption>,
    pub audio_outputs: Vec<DeviceOption>,
    pub default_audio: String,
    pub codecs: Vec<VideoFormat>,
    #[serde(default)]
    pub encoders: Vec<String>,
    #[serde(default)]
    pub nvenc_bgra: bool,
    /// The Rustyshine virtual monitor driver is installed and running.
    pub virtual_display: Option<bool>,
    pub gamepad: Option<bool>,
    pub games: bool,
    pub match_mode: bool,
    /// The host can lock the computer behind a device that left and show the lock screen
    /// to the next stream, so a device profile may ask for it.
    #[serde(default)]
    pub lock_after_stream: bool,
    pub diagnostics: Vec<String>,
    /// The cable that carries a client's microphone to applications. `None` where the
    /// host cannot install one.
    #[serde(default)]
    pub virtual_microphone: Option<VirtualMicrophone>,
}

/// The virtual cable a client's voice reaches applications through.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct VirtualMicrophone {
    /// The cable's playback side, where the host plays the voice. Empty without a cable.
    pub output: String,
    /// The cable's recording side, as applications list it.
    pub input: String,
    /// Windows plays its own sound into the cable: the voice would carry the game.
    pub default_output: bool,
}

/// A value reused for `ttl`. The lock is held while the value is read, so callers
/// that arrive together share one read instead of starting their own.
pub(crate) struct Cached<T> {
    ttl: Duration,
    value: Mutex<Option<(Instant, T)>>,
}
impl<T: Clone> Cached<T> {
    pub(crate) const fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            value: Mutex::new(None),
        }
    }
    pub(crate) fn get(&self, read: impl FnOnce() -> T) -> T {
        let mut slot = self.value.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, value)) = slot.as_ref()
            && at.elapsed() < self.ttl
        {
            return value.clone();
        }
        let value = read();
        *slot = Some((Instant::now(), value.clone()));
        value
    }
}

/// The hardware inventory. The panel polls it every 2.5 s and validates each save
/// with it, and each read looks up the gamepad driver and opens the display driver, DXGI and WASAPI on Windows or asks
/// the native layer on macOS. It changes rarely, so a read is reused for 3 s.
pub fn capabilities() -> Capabilities {
    static CAPABILITIES: Cached<Capabilities> = Cached::new(Duration::from_secs(3));
    CAPABILITIES.get(Os::read_capabilities)
}

pub trait ActiveStream {
    fn encoder(&self) -> &str;
    fn input(&mut self, event: ReceivedInput);
    /// Called on every pass of the host loop while the stream runs.
    fn poll_display(&mut self, _screen: &Screen) {}
}

/// The audio endpoint of a device: the one its profile pins, or the host's.
// Only the Windows capture follows the choice while a stream runs.
#[cfg_attr(not(windows), allow(dead_code))]
pub struct AudioSelection {
    pub settings: Arc<Mutex<Settings>>,
    pub profiles: Arc<Mutex<crate::settings::Profiles>>,
    pub owner: String,
}
impl AudioSelection {
    pub fn current(&self) -> String {
        let pinned = self
            .profiles
            .lock()
            .unwrap()
            .devices
            .get(&self.owner)
            .and_then(|p| p.audio_output.clone());
        pinned.unwrap_or_else(|| self.settings.lock().unwrap().audio_output.clone())
    }
}

/// Everything a platform needs to run one negotiated stream.
// Each system reads the part it implements.
#[allow(dead_code)]
pub struct StreamIo {
    pub play_audio_on_host: bool,
    pub audio_layout: AudioLayout,
    pub audio_settings: AudioSelection,
    pub microphone_output: String,
    pub linux_encoder: String,
    pub audio_metrics: Arc<AudioMetrics>,
    pub feedback: GamepadFeedbackSink,
    pub virtual_gamepad: crate::settings::VirtualGamepad,
    pub video: Sender<EncodedFrame>,
    pub audio: Sender<PcmFrame>,
    pub recovery: Receiver<EncoderControl>,
    pub control: StreamControl,
    pub extensions: Extensions,
}

#[derive(Clone)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct StreamControl {
    input_epoch: Arc<std::sync::atomic::AtomicU64>,
    input_active: Arc<AtomicBool>,
    /// What capture reports about itself. The session summary shares the record.
    pub telemetry: Arc<StreamTelemetry>,
    engine: Arc<ProtocolServer>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    ready: Arc<MediaReady>,
    status: Arc<Mutex<HostStatus>>,
    streaming_status: HostStatus,
    audio_error: Arc<Mutex<Option<String>>>,
    /// The screen label the panel shows.
    screen: Arc<Mutex<String>>,
}

/// What the capture side reports while a stream runs. The panel shows it as part of
/// the session.
#[derive(Default, Serialize)]
pub struct StreamTelemetry {
    /// The encoder in use, once capture knows it.
    pub encoder: Mutex<String>,
    /// The NV12 path NVENC ended up on.
    #[cfg(windows)]
    #[serde(rename = "nvenc_nv12_actual")]
    pub nvenc_nv12: Mutex<Option<NvencNv12>>,
    #[cfg(windows)]
    pub nvenc_input: Mutex<Option<String>>,
    /// The audio endpoint being captured.
    #[cfg(windows)]
    pub audio_device: Mutex<Option<String>>,
    pub production: VideoProduction,
}

/// What a stream asked of the encoder, shown next to what capture reports.
#[derive(Default, Serialize)]
pub struct EncoderRequest {
    #[cfg(windows)]
    windows_encoder: String,
    #[cfg(windows)]
    nvenc_preset: Option<u8>,
    #[cfg(windows)]
    nvenc_nv12: Option<NvencNv12>,
    /// The AMF choices the stream asked for: unset ones are the driver's.
    #[cfg(windows)]
    amf: AmfOptions,
}
impl EncoderRequest {
    pub fn of(video: &VideoStreamContext) -> Self {
        #[cfg(not(windows))]
        let _ = video;
        Self {
            #[cfg(windows)]
            windows_encoder: video.windows_encoder.clone(),
            #[cfg(windows)]
            nvenc_preset: Some(video.nvenc.preset.unwrap_or(3)),
            #[cfg(windows)]
            nvenc_nv12: Some(video.nvenc_nv12),
            #[cfg(windows)]
            amf: video.amf,
        }
    }
}

#[derive(Default, Serialize)]
pub struct VideoProduction {
    pub skipped_before_encode: std::sync::atomic::AtomicU64,
    pub backpressure_idr: std::sync::atomic::AtomicU64,
    pub queue_drops: std::sync::atomic::AtomicU64,
    pub waiting_for_idr: std::sync::atomic::AtomicU64,
}

impl StreamControl {
    pub fn new(
        engine: Arc<ProtocolServer>,
        generation: u64,
        pipes: &MediaInput,
        status: Arc<Mutex<HostStatus>>,
        streaming_status: HostStatus,
        screen: Arc<Mutex<String>>,
    ) -> Self {
        Self {
            engine,
            input_epoch: pipes.input_epoch.clone(),
            input_active: Default::default(),
            generation,
            cancel: pipes.cancel.clone(),
            ready: pipes.ready.clone(),
            telemetry: Default::default(),
            status,
            streaming_status,
            audio_error: Default::default(),
            screen,
        }
    }

    /// Refine the screen label once capture knows what it shows.
    #[cfg(windows)]
    pub fn publish_screen(&self, label: String) {
        *self.screen.lock().unwrap() = label;
    }

    #[cfg(windows)]
    pub fn publish_hdr(&self, metadata: HdrMetadata) {
        self.ready.publish_hdr(metadata);
    }

    pub fn activate(&self) -> bool {
        let error = self.audio_error.lock().unwrap();
        let mut status = self.status.lock().unwrap();
        if self.cancel.load(Ordering::Acquire) {
            return false;
        }
        *status = self.message(&error);
        self.ready.store(true, Ordering::Release);
        true
    }

    pub fn fail(&self, msg: String) {
        self.end_with(HostStatus::CaptureInterrupted { detail: msg });
    }

    /// The application did not start. The stream ends at once: another attempt would
    /// only repeat the launch.
    // Only the Windows service launches a game after the stream has started.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn fail_launch(&self, msg: String) {
        self.end_with(HostStatus::LaunchFailed { detail: msg });
    }

    fn end_with(&self, status: HostStatus) {
        if self.cancel.load(Ordering::Acquire) {
            return;
        }
        self.engine.end_session_if_current(self.generation);
        // The log is in English; the Russian text is what the panel's `status` carries.
        tracing::warn!("{}", status.english());
        *self.status.lock().unwrap() = status;
    }

    pub fn audio_warning(&self, error: Option<String>) {
        let mut current = self.audio_error.lock().unwrap();
        *current = error;
        if self.ready.load(Ordering::Acquire) && !self.cancel.load(Ordering::Acquire) {
            *self.status.lock().unwrap() = self.message(&current);
        }
    }

    #[cfg(windows)]
    pub fn audio_capture(&self, device: Option<String>, error: Option<String>) {
        *self.telemetry.audio_device.lock().unwrap() = device;
        self.audio_warning(error);
    }

    fn message(&self, error: &Option<String>) -> HostStatus {
        match error {
            Some(detail) => HostStatus::AudioWarning {
                detail: detail.clone(),
            },
            None => self.streaming_status.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(model: &str, instance: &str, number: u8) -> DeviceOption {
        DeviceOption {
            id: format!(r"\\?\DISPLAY#{model}#{instance}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"),
            name: format!(r"{model} (\\.\DISPLAY{number})"),
            output: format!(r"\\.\DISPLAY{number}"),
        }
    }

    #[test]
    fn a_chosen_monitor_is_found_after_windows_renames_it() {
        let dell = monitor("DELA0B1", "5&1a2b3c&0&UID4352", 1);
        let tv = monitor("TCL0A01", "5&1a2b3c&0&UID4357", 2);
        let found = |displays: &[DeviceOption], saved: &str| {
            find_display(displays, saved).map(|d| d.output.clone())
        };
        let displays = [dell.clone(), tv.clone()];
        assert_eq!(found(&displays, &tv.id), Some(tv.output.clone()));
        // Settings of 1.11 and earlier kept the number.
        assert_eq!(found(&displays, &tv.output), Some(tv.output.clone()));
        assert_eq!(found(&displays, ""), None);
        assert_eq!(found(&displays, r"\\.\DISPLAY3"), None);

        // Windows swapped the numbers: the monitor stays.
        let swapped = [
            DeviceOption {
                output: r"\\.\DISPLAY1".into(),
                ..tv.clone()
            },
            DeviceOption {
                output: r"\\.\DISPLAY2".into(),
                ..dell.clone()
            },
        ];
        assert_eq!(found(&swapped, &tv.id).as_deref(), Some(r"\\.\DISPLAY1"));

        // The GPU driver was installed again: the same model on the same connector.
        let renewed = [
            monitor("DELA0B1", "5&77fe01&1&UID4352", 1),
            monitor("DELA0B1", "5&77fe01&1&UID4353", 2),
        ];
        assert_eq!(found(&renewed, &dell.id).as_deref(), Some(r"\\.\DISPLAY1"));
        assert_eq!(found(&renewed, &tv.id), None);
    }

    #[test]
    fn a_monitor_on_another_connector_is_known_by_its_model_only_when_it_is_the_only_one() {
        let saved = monitor("DELA0B1", "5&1a2b3c&0&UID4352", 1).id;
        let moved = monitor("DELA0B1", "5&1a2b3c&0&UID4360", 2);
        let twin = monitor("DELA0B1", "5&1a2b3c&0&UID4361", 3);
        let tv = monitor("TCL0A01", "5&1a2b3c&0&UID4357", 1);
        let one = [tv.clone(), moved.clone()];
        assert_eq!(find_display(&one, &saved), None);
        assert_eq!(find_same_model(&one, &saved), Some(&moved));
        assert_eq!(find_same_model(&[moved, twin, tv], &saved), None);
        // A portal or a number names no model.
        assert_eq!(find_same_model(&one, "portal"), None);
        assert_eq!(find_same_model(&one, r"\\.\DISPLAY1"), None);
    }
}
