use crate::{
    clipboard::{self, ClipboardSession},
    config::{ApplicationConfig, Config},
    identity::{Identity, fingerprint},
    media,
    seam::{AudioLayout, SessionEvent, VideoFormat},
    wire::{self, Negotiation, Request, RequestHead},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use crossbeam_channel::{Receiver, Sender};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use rustls::{ServerConnection, StreamOwned};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct WrongOwner;
impl std::fmt::Display for WrongOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("session belongs to another client")
    }
}
impl std::error::Error for WrongOwner {}

struct Session {
    generation: u64,
    owner: String,
    peer: IpAddr,
    app: i32,
    play_audio_on_host: bool,
    audio: AudioOffer,
    hdr: Option<bool>,
    native_pointers: bool,
    key: [u8; 16],
    key_id: u32,
    token: String,
    /// Sunshine's UDP session binding: ping payloads and the control connect data.
    video_ping: [u8; 16],
    audio_ping: [u8; 16],
    connect_data: u32,
    sockets: Option<media::Sockets>,
    negotiated: Option<Negotiation>,
    rtsp_sequence: u32,
    created: Instant,
    setup: u8,
    closing: bool,
    resuming: bool,
    suspended_until: Option<Instant>,
    stop: Arc<AtomicBool>,
    /// Set when another paired device takes the session over; the stream ending now
    /// tells its client so instead of inviting a reconnect.
    moved: Arc<AtomicBool>,
    clipboard: ClipboardSession,
}
/// 16 printable characters. Moonlight echoes them in every UDP ping.
fn ping_payload() -> [u8; 16] {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    hex.as_bytes()[..16].try_into().unwrap()
}
fn ping_header(payload: &[u8; 16]) -> String {
    format!(
        "X-SS-Ping-Payload: {}\r\n",
        String::from_utf8_lossy(payload)
    )
}
struct LaunchOptions {
    app: i32,
    key: [u8; 16],
    key_id: u32,
    play_audio_on_host: Option<bool>,
    audio: AudioOffer,
    hdr: Option<bool>,
}
struct AudioOffer {
    max: AudioLayout,
    requested: Option<AudioLayout>,
    canonical: Option<AudioLayout>,
}

impl AudioOffer {
    fn parse(params: &HashMap<String, String>, max: AudioLayout) -> Result<Self> {
        let requested = params
            .get("surroundAudioInfo")
            .map(|value| {
                let combined: u32 = value.parse()?;
                let layout = AudioLayout::from_channels(combined & 0xff)
                    .context("unsupported audio channel count")?;
                ensure!(
                    combined >> 16 == layout.mask(),
                    "unsupported audio channel mask"
                );
                Ok::<_, anyhow::Error>(layout)
            })
            .transpose()?;
        let canonical = params
            .get("surroundParams")
            .map(|value| {
                [AudioLayout::Surround51, AudioLayout::Surround71]
                    .into_iter()
                    .find(|layout| layout.canonical_sdp() == Some(value.as_str()))
                    .context("unsupported surround channel mapping")
            })
            .transpose()?;
        ensure!(
            requested.is_none() || canonical.is_none() || requested == canonical,
            "surround channel mapping does not match launch layout"
        );
        let requested = requested.or(canonical);
        ensure!(
            requested.is_none_or(|layout| layout <= max),
            "selected audio output does not support the requested layout"
        );
        Ok(Self {
            max,
            requested,
            canonical,
        })
    }
}

type Codecs = dyn Fn(Option<&str>) -> Vec<VideoFormat> + Send + Sync;
type AudioCapabilities = dyn Fn(&str) -> AudioLayout + Send + Sync;
type PointerCapabilities = dyn Fn(&str) -> bool + Send + Sync;
type ExtensionPolicy = dyn Fn(&str) -> u32 + Send + Sync;
type RestartHandler = dyn Fn(&str) -> Result<()> + Send + Sync;
struct State {
    name: String,
    bind: IpAddr,
    /// The VPN address whose CGNAT peers count as private. 0 means none: the host can
    /// start before the VPN interface exists and enable it later.
    vpn: AtomicU32,
    direct: bool,
    base: u16,
    identity: Identity,
    apps: RwLock<Vec<ApplicationConfig>>,
    cover_dir: PathBuf,
    codecs: Box<Codecs>,
    audio_capabilities: RwLock<Box<AudioCapabilities>>,
    controller_sensors: fn() -> bool,
    pointer_capabilities: RwLock<Box<PointerCapabilities>>,
    unicode_input: AtomicBool,
    key_repeat: AtomicBool,
    /// Rustyshine extensions offered to paired clients (`crate::extensions`).
    extension_policy: RwLock<Arc<ExtensionPolicy>>,
    /// Whether another paired device may take over a running session.
    takeover: AtomicBool,
    /// Restarts the host computer for the paired device that asks, where the host can.
    restart: RwLock<Option<Arc<RestartHandler>>>,
    sleep: RwLock<Option<Arc<RestartHandler>>>,
    /// Keeps the session report a paired device sends, where the host can.
    report: RwLock<Option<Arc<report::ReportHandler>>>,
    /// HTTPS authority of the remote panel, offered to unpaired LAN/VPN clients for QR pairing.
    panel: RwLock<Option<(String, Instant)>>,
    check_session: Box<dyn Fn(Option<i32>) -> Result<()> + Send + Sync>,
    session: Mutex<Option<Session>>,
    changed: Condvar,
    generation: AtomicU64,
    notify: Box<dyn Fn(String) + Send + Sync>,
    events: Sender<SessionEvent>,
    stopped: AtomicBool,
    listener_errors: Mutex<BTreeMap<u16, String>>,
    refusals: http::RefusalLog,
    experiments: RwLock<StreamExperiments>,
}
/// Stream features still being measured, set from the host settings. Each one also
/// turns on through its environment variable, which lab tools keep using.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamExperiments {
    /// Offer reference frame invalidation: after a loss the encoder goes on from a frame
    /// the client still has. On from the start, so it has no variable; without it a
    /// keyframe answers every loss.
    pub reference_invalidation: bool,
    /// Spread each video frame's datagrams over a short window and enlarge the send buffer.
    pub video_pacing: bool,
    /// Run the video and audio send threads above normal priority.
    pub realtime_threads: bool,
    /// Send each frame's datagrams in large segmented writes.
    pub segmented_send: bool,
    /// Mark the video and audio datagrams with a priority class for a client that asks.
    pub traffic_priority: bool,
}
impl Default for StreamExperiments {
    fn default() -> Self {
        Self {
            reference_invalidation: true,
            video_pacing: false,
            realtime_threads: false,
            segmented_send: false,
            traffic_priority: false,
        }
    }
}
pub struct ProtocolServer {
    state: Arc<State>,
    events: Receiver<SessionEvent>,
    listeners: Vec<thread::JoinHandle<()>>,
    listener_wakers: Vec<mio::Waker>,
    active: Vec<Arc<Mutex<HashMap<u64, TcpStream>>>>,
    mdns: Option<ServiceDaemon>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Http,
    Https,
    Rtsp,
}
const CONNECTIONS_PER_IP: usize = 4;
const CONNECTIONS_PER_ENDPOINT: usize = 32;
const RTSP_RESERVED: usize = 2;
impl ProtocolServer {
    /// Bind the GameStream ports and serve them. `codecs` and `check_session` are asked
    /// per request: for the paired device that asks, and for the application it wants
    /// to launch.
    pub fn start_with_network(
        cfg: Config<impl Into<IpAddr>>,
        codecs: impl Fn(Option<&str>) -> Vec<VideoFormat> + Send + Sync + 'static,
        controller_sensors: fn() -> bool,
        check_session: impl Fn(Option<i32>) -> Result<()> + Send + Sync + 'static,
        on_pair: impl Fn(String) + Send + Sync + 'static,
        vpn: Option<Ipv4Addr>,
        direct: bool,
    ) -> Result<Self> {
        ensure!((1029..=65514).contains(&cfg.base), "invalid base port");
        let address = cfg.address.into();
        ensure!(
            address == address.to_canonical(),
            "IPv4-mapped IPv6 binding is unsupported"
        );
        let endpoints = [
            (Endpoint::Http, cfg.base),
            (Endpoint::Https, cfg.base - 5),
            (Endpoint::Rtsp, cfg.base + 21),
        ];
        let mut sockets = Vec::new();
        for (kind, port) in endpoints {
            let socket = crate::net::tcp_listener(address, port).with_context(|| {
                format!("TCP port {port} unavailable, check Sunshine or select another base port")
            })?;
            sockets.push((kind, port, socket));
        }
        let identity = Identity::open(&cfg.dir)?;
        let (event_tx, events) = crossbeam_channel::unbounded();
        let state = Arc::new(State {
            name: cfg.name,
            bind: address,
            vpn: AtomicU32::new(vpn.map_or(0, u32::from)),
            direct,
            base: cfg.base,
            identity,
            apps: RwLock::new(cfg.applications),
            cover_dir: cfg.dir.join("covers"),
            codecs: Box::new(codecs),
            audio_capabilities: RwLock::new(Box::new(|_| AudioLayout::Stereo)),
            controller_sensors,
            pointer_capabilities: RwLock::new(Box::new(|_| false)),
            unicode_input: AtomicBool::new(false),
            key_repeat: AtomicBool::new(false),
            extension_policy: RwLock::new(Arc::new(|_| 0)),
            takeover: AtomicBool::new(true),
            restart: RwLock::new(None),
            sleep: RwLock::new(None),
            report: RwLock::new(None),
            panel: RwLock::new(None),
            check_session: Box::new(check_session),
            session: Mutex::new(None),
            changed: Condvar::new(),
            generation: AtomicU64::new(1),
            notify: Box::new(on_pair),
            events: event_tx,
            stopped: AtomicBool::new(false),
            listener_errors: Mutex::default(),
            refusals: http::RefusalLog::default(),
            experiments: RwLock::default(),
        });
        let ids = Arc::new(AtomicU64::new(0));
        let mut engine = Self {
            state: state.clone(),
            events,
            listeners: Vec::new(),
            listener_wakers: Vec::new(),
            active: Vec::new(),
            mdns: None,
        };
        for (kind, port, socket) in sockets {
            let (listener, waker) = listener::WakeableListener::new(socket)?;
            let state = state.clone();
            let active = Arc::new(Mutex::new(HashMap::new()));
            engine.active.push(active.clone());
            let ids = ids.clone();
            let thread = thread::Builder::new()
                .name("gamestream-listener".into())
                .spawn(move || accept_connections(kind, port, listener, state, active, ids))?;
            engine.listeners.push(thread);
            engine.listener_wakers.push(waker);
        }
        {
            let state = state.clone();
            let watchdog = thread::Builder::new()
                .name("rtsp-handshake-timeout".into())
                .spawn(move || state.expire_abandoned_handshakes())?;
            engine.listeners.push(watchdog);
        }
        if !state.bind.is_loopback() {
            match advertise(&state) {
                Ok(daemon) => engine.mdns = Some(daemon),
                Err(e) => tracing::warn!("Discovery unavailable: {e}"),
            }
        }
        Ok(engine)
    }
    pub fn session_event_receiver(&self) -> Receiver<SessionEvent> {
        self.events.clone()
    }
    pub fn listener_diagnostics(&self) -> Vec<String> {
        self.state
            .listener_errors
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }
    /// Classify CGNAT peers on this local address as VPN clients from now on.
    pub fn set_vpn(&self, vpn: Option<Ipv4Addr>) {
        self.state
            .vpn
            .store(vpn.map_or(0, u32::from), Ordering::Release);
    }
    pub fn set_unicode_input_supported(&self, supported: bool) {
        self.state.unicode_input.store(supported, Ordering::Release);
    }
    /// Press a held key again while it is down, from the next stream on: for a platform
    /// that does not repeat a key software holds.
    pub fn set_key_repeat(&self, repeat: bool) {
        self.state.key_repeat.store(repeat, Ordering::Release);
    }
    /// Offer these Rustyshine extensions to paired clients from the next launch.
    pub fn set_extensions(&self, mask: u32) {
        self.set_extension_policy(move |_| mask);
        self.restrict_clipboard(None, mask);
    }
    /// How the host restarts its computer for a paired device, named by certificate
    /// fingerprint. Only devices that are offered `extensions::REMOTE_RESTART` reach it.
    pub fn set_restart_handler(
        &self,
        restart: impl Fn(&str) -> Result<()> + Send + Sync + 'static,
    ) {
        *self.state.restart.write().unwrap() = Some(Arc::new(restart));
    }
    /// How the host puts its computer to sleep for a paired device, named by certificate
    /// fingerprint. Only devices that are offered `extensions::REMOTE_SLEEP` reach it, and
    /// their own session has ended by then.
    pub fn set_sleep_handler(&self, sleep: impl Fn(&str) -> Result<()> + Send + Sync + 'static) {
        *self.state.sleep.write().unwrap() = Some(Arc::new(sleep));
    }
    /// Where the host keeps a paired device's session report, named by certificate
    /// fingerprint. The report reaches it validated, from devices that are offered
    /// `extensions::CLIENT_REPORTS` only.
    pub fn set_report_handler(
        &self,
        keep: impl Fn(&str, &[u8]) -> Result<()> + Send + Sync + 'static,
    ) {
        *self.state.report.write().unwrap() = Some(Arc::new(keep));
    }
    /// Resolve offers by paired certificate fingerprint. Running streams keep
    /// their negotiated masks when the policy changes.
    pub fn set_extension_policy(&self, policy: impl Fn(&str) -> u32 + Send + Sync + 'static) {
        *self.state.extension_policy.write().unwrap() = Arc::new(policy);
    }
    /// Apply a global clipboard restriction to the specified running stream.
    /// Newly enabled formats are negotiated when the client next connects.
    pub fn refresh_clipboard_policy(&self, generation: u64, mask: u32) {
        self.restrict_clipboard(Some(generation), mask);
    }
    fn restrict_clipboard(&self, generation: Option<u64>, mask: u32) {
        use crate::extensions::{BINARY_CLIPBOARD, CLIPBOARD};

        if mask & (BINARY_CLIPBOARD | CLIPBOARD) == (BINARY_CLIPBOARD | CLIPBOARD) {
            return;
        }
        let clipboard = self
            .state
            .session
            .lock()
            .unwrap()
            .as_ref()
            .filter(|session| generation.is_none_or(|id| session.generation == id))
            .map(|session| session.clipboard.clone());
        if let Some(clipboard) = clipboard {
            if mask & BINARY_CLIPBOARD == 0 {
                clipboard.invalidate();
            } else {
                clipboard.disable_png();
            }
        }
    }
    /// Obtain the clipboard channel of the current negotiated stream generation.
    pub fn clipboard(&self, generation: u64) -> Option<ClipboardSession> {
        self.state
            .session
            .lock()
            .unwrap()
            .as_ref()
            .filter(|session| session.generation == generation && session.clipboard.is_enabled())
            .map(|session| session.clipboard.clone())
    }
    pub fn set_session_takeover(&self, allowed: bool) {
        self.state.takeover.store(allowed, Ordering::Release);
    }
    /// Applies from the next DESCRIBE and the next stream.
    pub fn set_stream_experiments(&self, experiments: StreamExperiments) {
        *self.state.experiments.write().unwrap() = experiments;
    }
    /// Renewed by the process holding the HTTPS listener. Expiration also handles a
    /// tray process that was terminated without sending its shutdown notification.
    pub fn set_panel_authority(&self, authority: Option<String>) {
        *self.state.panel.write().unwrap() =
            authority.map(|address| (address, Instant::now() + Duration::from_secs(6)));
    }
    pub fn set_pointer_capabilities(
        &self,
        supported: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) {
        *self.state.pointer_capabilities.write().unwrap() = Box::new(supported);
    }
    pub fn set_audio_capabilities(
        &self,
        supported: impl Fn(&str) -> AudioLayout + Send + Sync + 'static,
    ) {
        *self.state.audio_capabilities.write().unwrap() = Box::new(supported);
    }
    /// The active local approval ID and its human-readable device label.
    pub fn pending_pairing(&self) -> Option<(String, String)> {
        self.state.identity.pending_request()
    }
    pub fn register_pin(&self, id: &str, pin: &str) -> Result<()> {
        self.state.identity.pin(id, pin)
    }
    pub fn reject_pairing(&self, id: &str) -> Result<()> {
        self.state.identity.reject_pending(id)
    }
    pub fn clients(&self) -> Vec<String> {
        self.state.identity.clients()
    }
    /// The names paired devices gave themselves, by fingerprint.
    pub fn client_names(&self) -> std::collections::BTreeMap<String, String> {
        self.state.identity.client_names()
    }
    pub fn host_id(&self) -> String {
        self.state.identity.uuid()
    }
    pub fn revoke(&self, fp: &str) -> Result<bool> {
        self.state.revoke(fp)
    }
    pub fn set_applications(&self, apps: Vec<ApplicationConfig>) {
        *self.state.apps.write().unwrap() = apps;
    }
    pub fn end_session_if_current(&self, generation: u64) {
        self.state.stop(generation);
    }
    pub fn end_session(&self) {
        let id = self
            .state
            .session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.generation);
        if let Some(id) = id {
            self.state.stop(id);
        }
    }
}
impl Drop for ProtocolServer {
    fn drop(&mut self) {
        let generation = {
            let slot = self.state.session.lock().unwrap();
            self.state.stopped.store(true, Ordering::Release);
            self.state.changed.notify_all();
            slot.as_ref().map(|session| session.generation)
        };
        if let Some(generation) = generation {
            self.state.stop(generation);
            if let Err(e) = self.state.wait_for_end(generation) {
                tracing::warn!("Media shutdown timed out: {e}");
            }
        }
        if let Some(m) = self.mdns.take() {
            let _ = m.shutdown();
        }
        for waker in &self.listener_wakers {
            if let Err(error) = waker.wake() {
                tracing::debug!(%error, "Could not wake a listener during shutdown");
            }
        }
        for listener in self.listeners.drain(..) {
            let _ = listener.join();
        }
        // Wake reads and any PIN wait. Bound shutdown if a peer disappeared.
        let limit = Instant::now() + Duration::from_secs(3);
        loop {
            let busy = self
                .active
                .iter()
                .any(|set| !set.lock().unwrap().is_empty());
            if !busy || Instant::now() >= limit {
                break;
            }
            for set in &self.active {
                for stream in set.lock().unwrap().values() {
                    let _ = stream.shutdown(Shutdown::Both);
                }
            }
            self.state.identity.cancel_pending();
            thread::sleep(Duration::from_millis(10));
        }
    }
}

mod http;
mod listener;
mod report;
mod rtsp;
mod session;
#[cfg(fuzzing)]
pub(crate) use session::check_launch_fields;
#[cfg(test)]
mod tests;

use listener::{accept_connections, advertise};
