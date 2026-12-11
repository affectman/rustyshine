//! The sockets and channels in this module belong to exactly one authenticated launch.
use crate::{
    extensions::{self as ext, HostUpdateReceiver, ProbeAck, Probes},
    feedback::ControlWake,
    seam::{
        AudioLayout, AudioMetrics, ClientMessage, ClientReports, Extensions, GamepadFeedbackSink,
        HostUpdates, MediaInput, MediaReady, ReceivedInput, StreamStats,
    },
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::{
    io,
    net::{IpAddr, UdpSocket},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

mod audio;
mod control_loop;
mod video;

use audio::{AudioEncoder, send_audio};
#[cfg(all(test, windows, feature = "nvenc-rfi"))]
use control_loop::reference_recovery;
use control_loop::{request_keyframe, run_control};
use video::send_video;

pub(crate) struct Sockets {
    video: UdpSocket,
    control: UdpSocket,
    audio: UdpSocket,
}

#[cfg(test)]
mod gamepad_tests;
mod segmented;
#[cfg(test)]
mod test_client;
mod video_pacing;
#[cfg(test)]
mod video_recovery_tests;

impl Sockets {
    pub fn bind(address: impl Into<IpAddr>, base: u16) -> Result<Self> {
        let address = address.into();
        let bind = |offset| -> Result<UdpSocket> {
            let port = base.checked_add(offset).context("UDP port overflow")?;
            let socket = crate::net::udp_socket(address, port)
                .with_context(|| format!("bind UDP {address}:{port}"))?;
            socket.set_read_timeout(Some(Duration::from_millis(25)))?;
            socket.set_write_timeout(Some(Duration::from_millis(100)))?;
            Ok(socket)
        };
        Ok(Self {
            video: bind(9)?,
            control: bind(10)?,
            audio: bind(11)?,
        })
    }
}

/// `RUSTYSHINE_VIDEO_PACING=1` turns pacing on for lab runs, whatever the settings say.
pub(crate) fn video_pacing_from_environment() -> bool {
    std::env::var_os("RUSTYSHINE_VIDEO_PACING").is_some_and(|value| value == "1")
}

/// `RUSTYSHINE_VIDEO_SEGMENTED=1` turns segmented sends on for lab runs.
pub(crate) fn segmented_send_from_environment() -> bool {
    std::env::var_os("RUSTYSHINE_VIDEO_SEGMENTED").is_some_and(|value| value == "1")
}

/// `RUSTYSHINE_TRAFFIC_PRIORITY=1` marks the media datagrams for a client that asks.
pub(crate) fn traffic_priority_from_environment() -> bool {
    std::env::var_os("RUSTYSHINE_TRAFFIC_PRIORITY").is_some_and(|value| value == "1")
}

pub(crate) struct Options {
    pub generation: u64,
    pub input_epoch: Arc<std::sync::atomic::AtomicU64>,
    pub peer: IpAddr,
    pub key: [u8; 16],
    pub key_id: u32,
    pub mtu: usize,
    /// Negotiated video cadence and target bits per second for optional send pacing.
    pub video_fps: u32,
    pub video_bitrate: usize,
    pub min_fec: usize,
    pub fec_percent: Arc<std::sync::atomic::AtomicU8>,
    pub audio_ms: u32,
    pub audio_layout: AudioLayout,
    pub canonical_audio: bool,
    pub audio_encrypted: bool,
    pub video_encrypted: bool,
    /// Sunshine's X-SS-Ping-Payload for each stream, sent in the SETUP reply.
    pub video_ping: [u8; 16],
    pub audio_ping: [u8; 16],
    /// Sunshine's X-SS-Connect-Data, carried in the ENet CONNECT of the control stream.
    pub connect_data: u32,
    /// The client announced support for both. Otherwise it is an older Moonlight that
    /// sends a 4-byte PING and no connect data, and the streams bind by IP as before.
    pub session_id: bool,
    pub hdr: bool,
    pub native_pointers: bool,
    /// The host presses a held key again: the platform does not repeat it by itself.
    pub key_repeat: bool,
    /// Negotiated `crate::extensions` bits.
    pub extensions: u32,
    /// Set when another device took the session over.
    pub moved: Arc<AtomicBool>,
    /// Keep the frame history that maps a client's loss report to encoder references.
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    pub reference_invalidation: bool,
    pub video_pacing: bool,
    /// Run the video and audio send threads above normal priority.
    pub realtime_threads: bool,
    /// Send each frame's datagrams in large segmented writes.
    pub segmented_send: bool,
    /// The client asked for a priority mark on this stream's datagrams and the owner
    /// allows it.
    pub video_priority: bool,
    pub audio_priority: bool,
}

/// Control-thread ends of the extension channels.
struct ExtensionPipes {
    from_client: Sender<ClientMessage>,
    to_client: HostUpdateReceiver,
    probes: Arc<Mutex<Probes>>,
    probe_acks: Receiver<ProbeAck>,
    bitrate_ceiling: Arc<AtomicU32>,
    /// What gamepad effects and `to_client` use to wake the control loop.
    wake: ControlWake,
    /// The client's network reports, for the video sender's next sample.
    client: ClientReports,
}

#[cfg(test)]
impl ExtensionPipes {
    fn idle() -> Self {
        Self {
            from_client: bounded(64).0,
            to_client: HostUpdateReceiver::default(),
            probes: Default::default(),
            probe_acks: bounded(1).1,
            bitrate_ceiling: Default::default(),
            wake: Default::default(),
            client: Default::default(),
        }
    }
}

/// The source a media endpoint accepts its first ping from.
pub(crate) struct Ping {
    pub ip: IpAddr,
    /// None for a client without session ids, which sends the legacy 4-byte PING.
    pub payload: Option<[u8; 16]>,
}

struct MediaGate {
    authenticated: AtomicBool,
    capture_ready: Arc<MediaReady>,
    hdr_pending: AtomicBool,
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    reference_history: Option<Mutex<crate::reference_frames::History>>,
}
impl MediaGate {
    fn capture_authenticated(&self) -> bool {
        self.authenticated.load(Ordering::Acquire) && self.capture_ready.load(Ordering::Acquire)
    }
    fn open(&self) -> bool {
        self.capture_authenticated() && !self.hdr_pending.load(Ordering::Acquire)
    }
}

pub(crate) struct OnDrop<F: FnOnce()>(pub Option<F>);

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(finish) = self.0.take() {
            finish();
        }
    }
}

pub(crate) fn start(
    sockets: Sockets,
    options: Options,
    input: Sender<ReceivedInput>,
    stop: Arc<AtomicBool>,
    ended: impl FnOnce() + Send + 'static,
) -> Result<MediaInput> {
    ensure!((128..=1500).contains(&options.mtu), "unsupported MTU");
    ensure!(
        matches!(options.audio_ms, 5 | 10 | 20),
        "unsupported Opus duration"
    );
    let (video, frames) = bounded(2);
    let (audio, samples) = bounded(8);
    // Consumers drain bitrate and RFI notifications. A separate flag preserves
    // keyframe requests when a full queue cannot accept another notification.
    let (idr, recovery) = bounded(4);
    let (from_client_tx, from_client) = bounded(64);
    // Gamepad effects and desktop changes wake the control loop to leave at once.
    let wake = ControlWake::default();
    let (to_client, to_client_rx) = HostUpdates::channel(wake.clone());
    let (probe_tx, probe_acks) = bounded(32);
    let probes = Arc::new(Mutex::new(Probes::default()));
    let bitrate_ceiling = Arc::new(AtomicU32::new(0));
    let stats = StreamStats::default();
    let pipes_ext = ExtensionPipes {
        from_client: from_client_tx,
        to_client: to_client_rx,
        probes: probes.clone(),
        probe_acks,
        bitrate_ceiling: bitrate_ceiling.clone(),
        wake: wake.clone(),
        client: stats.client.clone(),
    };
    let extensions = Extensions {
        mask: options.extensions,
        from_client,
        to_client,
        bitrate_ceiling_kbps: bitrate_ceiling,
    };
    let feedback = GamepadFeedbackSink::waking(wake);
    let control_feedback = feedback.clone();
    let audio_encoder = AudioEncoder::new(&options)?;
    let cancel = stop.clone();
    let input_epoch = options.input_epoch.clone();
    let ready = Arc::new(MediaReady::default());
    let video_fec_percent = options.fec_percent.clone();
    let (metrics, timeline) = (stats.metrics.clone(), stats.timeline.clone());
    let live_stats = stats.clone();
    let audio_metrics = Arc::<AudioMetrics>::default();
    let audio_stats = audio_metrics.clone();
    let gate = MediaGate {
        authenticated: AtomicBool::new(false),
        capture_ready: ready.clone(),
        hdr_pending: AtomicBool::new(options.hdr),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_history: options.reference_invalidation.then(Mutex::default),
    };
    thread::Builder::new()
        .name("GameStream session".into())
        .spawn(move || {
            // catch_unwind, not a drop guard: input must close before the host
            // reports FREE, and panic=abort in release never runs destructors.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                thread::scope(|scope| {
                    let running = &stop;
                    let gate = &gate;
                    let opts = &options;
                    let video_idr = idr.clone();
                    let video_probes =
                        (opts.extensions & ext::LATENCY_PROBE != 0).then_some((probes, probe_tx));
                    // Named threads: a profiler or a crash dump shows which stream is which.
                    let named = |name: &str| thread::Builder::new().name(name.into());
                    let spawned = "failed to spawn thread";
                    named("video-send")
                        .spawn_scoped(scope, move || {
                            crate::scheduling::raise_current_thread(opts.realtime_threads);
                            let result = send_video(
                                sockets.video,
                                opts,
                                frames,
                                video_idr,
                                gate,
                                running,
                                live_stats,
                                video_probes,
                            );
                            if let Err(e) = result {
                                tracing::warn!("Video sender: {e:#}");
                            }
                            running.store(true, Ordering::Release);
                        })
                        .expect(spawned);
                    named("audio-send")
                        .spawn_scoped(scope, move || {
                            crate::scheduling::raise_current_thread(opts.realtime_threads);
                            let result = send_audio(
                                sockets.audio,
                                &Ping {
                                    ip: opts.peer,
                                    payload: opts.session_id.then_some(opts.audio_ping),
                                },
                                opts.audio_priority,
                                audio_encoder,
                                samples,
                                gate,
                                running,
                                &audio_stats,
                            );
                            if let Err(e) = result {
                                tracing::warn!("Audio sender: {e:#}");
                            }
                            running.store(true, Ordering::Release);
                        })
                        .expect(spawned);
                    let result = run_control(
                        sockets.control,
                        &options,
                        &input,
                        &idr,
                        &control_feedback,
                        &pipes_ext,
                        gate,
                        running,
                    );
                    if let Err(e) = result {
                        tracing::warn!("Control stream: {e:#}");
                    }
                    running.store(true, Ordering::Release);
                });
            }));
            // The callback can expose FREE and allow a new launch immediately.
            drop(input);
            ended();
            if let Err(payload) = panicked {
                std::panic::resume_unwind(payload);
            }
        })?;
    Ok(MediaInput {
        input_epoch,
        video_fec_percent,
        metrics,
        timeline,
        audio_metrics,
        ready,
        cancel,
        video,
        audio,
        recovery,
        feedback,
        extensions,
    })
}

/// An error that ends one datagram, not the stream. A client that is gone for good is
/// noticed by the control loop when its messages stop.
fn transient_udp(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::Interrupted
            // The client's network dropped for a moment: Wi-Fi power saving, roaming.
            // On a connected socket Linux and macOS report it to the sender.
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::NetworkDown
    ) || no_buffer_space(error)
        || host_down(error)
}

/// `EHOSTDOWN` has no `ErrorKind` of its own.
fn host_down(error: &io::Error) -> bool {
    #[cfg(unix)]
    const EHOSTDOWN: i32 = libc::EHOSTDOWN;
    #[cfg(windows)]
    const EHOSTDOWN: i32 = windows_sys::Win32::Networking::WinSock::WSAEHOSTDOWN;
    error.raw_os_error() == Some(EHOSTDOWN)
}

/// The adapter's queue is full. macOS returns this instead of blocking when a keyframe
/// burst outruns Wi-Fi; the datagram can go again a moment later.
fn no_buffer_space(error: &io::Error) -> bool {
    #[cfg(unix)]
    const ENOBUFS: i32 = libc::ENOBUFS;
    #[cfg(windows)]
    const ENOBUFS: i32 = windows_sys::Win32::Networking::WinSock::WSAENOBUFS;
    error.raw_os_error() == Some(ENOBUFS)
}

/// How long one video datagram may wait for room in a full adapter queue.
const FULL_QUEUE_PATIENCE: Duration = Duration::from_millis(4);

/// Send a whole datagram, or a segmented batch of them. A full adapter queue is waited
/// out for a few milliseconds instead of failing the frame, which would cost a keyframe:
/// a bigger burst for the same congested link.
fn send_datagram(socket: &UdpSocket, bytes: &[u8]) -> io::Result<()> {
    let mut deadline = None;
    loop {
        match socket.send(bytes) {
            Ok(sent) if sent == bytes.len() => return Ok(()),
            Ok(_) => return Err(io::Error::other("Incomplete UDP send")),
            Err(error) if no_buffer_space(&error) => {
                let now = Instant::now();
                if now >= *deadline.get_or_insert(now + FULL_QUEUE_PATIENCE) {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// A media endpoint is pinned to the source port of the client's first PING.
/// Until encrypted START-B proves possession of the launch key, no desktop data leaves the host.
fn connect_media(
    socket: &UdpSocket,
    ping: &Ping,
    gate: &MediaGate,
    stop: &AtomicBool,
    deadline: Option<Instant>,
) -> Result<bool> {
    let mut probe = [0; 128];
    let mut destination = None;
    let mut legacy_logged = false;
    while !stop.load(Ordering::Acquire) {
        ensure!(
            deadline.is_none_or(|deadline| Instant::now() < deadline),
            "video UDP endpoint or capture was not ready before the deadline"
        );
        if let Some(addr) = destination
            && gate.open()
        {
            socket.connect(addr)?;
            return Ok(true);
        }
        match socket.recv_from(&mut probe) {
            // A 20-byte ping carries the session payload and a sequence number.
            // Only it can move the stream: a forged ping from the client's IP cannot.
            Ok((20, addr))
                if ping.payload.is_some_and(|p| probe[..16] == p) && addr.ip() == ping.ip =>
            {
                destination.get_or_insert(addr);
            }
            Ok((4, addr)) if &probe[..4] == b"PING" && addr.ip() == ping.ip => {
                if ping.payload.is_none() {
                    destination.get_or_insert(addr);
                } else if !legacy_logged {
                    tracing::warn!(
                        "The client sent PING without the X-SS-Ping-Payload it announced"
                    );
                    legacy_logged = true;
                }
            }
            Ok(_) => {}
            Err(error) if transient_udp(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod transient_udp_tests {
    use super::transient_udp;

    #[test]
    fn a_full_adapter_queue_is_transient() {
        #[cfg(unix)]
        let code = libc::ENOBUFS;
        #[cfg(windows)]
        let code = windows_sys::Win32::Networking::WinSock::WSAENOBUFS;
        assert!(transient_udp(&std::io::Error::from_raw_os_error(code)));
    }

    #[test]
    fn resets_and_timeouts_do_not_count_as_a_dead_socket() {
        for kind in [
            std::io::ErrorKind::WouldBlock,
            std::io::ErrorKind::TimedOut,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::ConnectionRefused,
            std::io::ErrorKind::Interrupted,
        ] {
            assert!(transient_udp(&std::io::Error::new(kind, "udp")));
        }
        assert!(!transient_udp(&std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "udp"
        )));
    }

    #[test]
    fn a_client_network_that_drops_for_a_moment_is_transient() {
        #[cfg(unix)]
        let codes = [
            libc::EHOSTUNREACH,
            libc::ENETUNREACH,
            libc::ENETDOWN,
            libc::EHOSTDOWN,
        ];
        #[cfg(windows)]
        let codes = {
            use windows_sys::Win32::Networking::WinSock as ws;
            [
                ws::WSAEHOSTUNREACH,
                ws::WSAENETUNREACH,
                ws::WSAENETDOWN,
                ws::WSAEHOSTDOWN,
            ]
        };
        for code in codes {
            let error = std::io::Error::from_raw_os_error(code);
            assert!(transient_udp(&error), "{error}");
        }
    }
}
