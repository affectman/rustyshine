//! Rustyshine control-channel extensions negotiated with Rustylight.
//!
//! The host lists the extensions it offers in serverinfo (`RustyshineExtensions`), the
//! client answers with the subset it enables in ANNOUNCE (`x-rs-general.extensions`).
//! Messages use the control kinds 0x5600–0x56FF; Sunshine owns 0x55xx. A client that
//! does not announce the attribute (Moonlight) gets none of them.
use crate::bytes::{le_u16, le_u32};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

pub const ADAPTIVE_BITRATE: u32 = 1 << 0;
pub const CLIPBOARD: u32 = 1 << 1;
pub const LATENCY_PROBE: u32 = 1 << 2;
pub const SESSION_TAKEOVER: u32 = 1 << 3;
pub const DISPLAY_SELECT: u32 = 1 << 4;
pub const MICROPHONE: u32 = 1 << 5;
pub const BINARY_CLIPBOARD: u32 = 1 << 6;
/// A paired device may restart the host computer with `/restart`. It is not a stream
/// feature: the request works without a session, for a desktop that cannot be reached.
pub const REMOTE_RESTART: u32 = 1 << 7;
/// The client may draw the host's pointer itself, as its own system cursor with the shape
/// the host sends. The host then leaves the pointer out of the picture.
pub const CLIENT_CURSOR: u32 = 1 << 8;
/// A paired device may hand the host its session report with `POST /rustylight/report/v1`,
/// and the host keeps it next to its logs. Like the restart it is not a stream feature: the
/// device sends its reports from the launcher, after the stream.
pub const CLIENT_REPORTS: u32 = 1 << 9;
/// A paired device may put the host computer to sleep with `/sleep`, and wake it later with
/// Wake-on-LAN. Like the restart it is not a stream feature.
pub const REMOTE_SLEEP: u32 = 1 << 10;
pub const KNOWN: u32 = 0x7ff;

pub(crate) const NETWORK_REPORT: u16 = 0x5601;
pub(crate) const BITRATE_CHANGED: u16 = 0x5602;
pub(crate) const CLIPBOARD_TEXT: u16 = 0x5610;
pub(crate) const PROBE: u16 = 0x5620;
pub(crate) const PROBE_ACK: u16 = 0x5621;
pub(crate) const SESSION_MOVED: u16 = 0x5630;
pub(crate) const DISPLAYS: u16 = 0x5640;
pub(crate) const SELECT_DISPLAY: u16 = 0x5641;
pub(crate) const MICROPHONE_AUDIO: u16 = 0x5650;
/// Host: one pointer shape in chunks, `CursorImage::encode`.
pub(crate) const CURSOR_SHAPE: u16 = 0x5660;
/// Host: `flags u8, shape u32`. Bit 0: the pointer is visible. Bit 1: the client may draw
/// it; without it the pointer is part of the picture (the sign-in screen, GDI, WGC).
pub(crate) const CURSOR_STATE: u16 = 0x5661;
/// Client: `u8`, 1 when it draws the pointer itself and the picture should leave it out.
pub(crate) const CURSOR_MODE: u16 = 0x5662;

/// Clipboard text above this size is neither sent nor accepted.
pub const CLIPBOARD_LIMIT: usize = 256 * 1024;
/// The largest pointer Windows draws is 256×256.
pub const CURSOR_SIDE_LIMIT: u16 = 256;
/// Payload bytes per application chunk. ENet may fragment an encrypted chunk at small MTUs.
pub(crate) const CHUNK: usize = 1200;

/// Messages from the client that the host application handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    Clipboard(String),
    SelectDisplay(u32),
    Microphone {
        sequence: u16,
        opus: Vec<u8>,
    },
    /// True: the client draws the pointer and the picture leaves it out.
    CursorMode(bool),
}

/// Messages from the host application to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMessage {
    Clipboard(String),
    Displays(Vec<DisplayInfo>),
    Cursor(CursorUpdate),
}

/// A pointer shape as straight-alpha RGBA. Pixels that Windows inverts are already
/// turned into black with a white outline: no system cursor can invert the screen.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CursorImage {
    /// A hash of the content: the client keeps shapes it has seen by this id.
    pub id: u32,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for CursorImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CursorImage({:08x}, {}×{}, hot {},{})",
            self.id, self.width, self.height, self.hot_x, self.hot_y
        )
    }
}

impl CursorImage {
    /// The image with its id: an FNV-1a hash of the size, hot spot and pixels.
    pub fn new(width: u16, height: u16, hot_x: u16, hot_y: u16, rgba: Vec<u8>) -> Self {
        let mut hash = 0x811c_9dc5_u32;
        let header = [width, height, hot_x, hot_y].map(u16::to_le_bytes);
        for byte in header.iter().flatten().chain(&rgba) {
            hash = (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
        }
        Self {
            id: hash,
            width,
            height,
            hot_x,
            hot_y,
            rgba,
        }
    }

    /// `id u32, width u16, height u16, hot_x u16, hot_y u16, rgba`.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.rgba.len());
        out.extend(self.id.to_le_bytes());
        for value in [self.width, self.height, self.hot_x, self.hot_y] {
            out.extend(value.to_le_bytes());
        }
        out.extend(&self.rgba);
        out
    }

    /// The largest encoded shape, as the client limits its reassembly.
    #[cfg(test)]
    pub(crate) const LIMIT: usize =
        12 + 4 * CURSOR_SIDE_LIMIT as usize * CURSOR_SIDE_LIMIT as usize;
}

/// What the client needs to draw the host's pointer. `shape` always names the current
/// one. `image` comes with every change of shape, so an update without it names the shape
/// of the previous update. The protocol relies on that: it keeps only the image of the
/// latest shape, both while an update waits for the control thread and in the queue to
/// the client.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CursorUpdate {
    pub visible: bool,
    /// The client may draw the pointer: the capture can leave it out of the picture.
    pub available: bool,
    pub shape: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<CursorImage>,
}

impl CursorUpdate {
    pub(crate) fn encode_state(&self) -> Vec<u8> {
        let flags = u8::from(self.visible) | u8::from(self.available) << 1;
        let mut out = vec![flags];
        out.extend(self.shape.to_le_bytes());
        out
    }
}

/// Pending desktop changes shared with the control loop. All are snapshots:
/// a newer value supersedes any previous value still waiting to be sent.
#[derive(Clone)]
pub struct HostUpdates {
    updates: Weak<Mutex<DesktopUpdates>>,
    /// A change leaves at once, not with the next client datagram: a new pointer shape
    /// after the mouse stopped would otherwise wait up to 25 ms.
    wake: crate::feedback::ControlWake,
}

#[derive(Default)]
pub(crate) struct HostUpdateReceiver(Arc<Mutex<DesktopUpdates>>);

#[derive(Default)]
pub(crate) struct DesktopUpdates {
    pub clipboard: Option<String>,
    pub displays: Option<Vec<u8>>,
    pub cursor: Option<CursorUpdate>,
}

/// A handle nobody listens to: what is sent through it is dropped.
impl Default for HostUpdates {
    fn default() -> Self {
        Self {
            updates: Weak::new(),
            wake: Default::default(),
        }
    }
}

impl HostUpdates {
    /// Updates for the control loop that `wake` is bound to.
    pub(crate) fn channel(wake: crate::feedback::ControlWake) -> (Self, HostUpdateReceiver) {
        let receiver = HostUpdateReceiver::default();
        let updates = Arc::downgrade(&receiver.0);
        (Self { updates, wake }, receiver)
    }

    pub fn try_send(
        &self,
        message: HostMessage,
    ) -> Result<(), crossbeam_channel::TrySendError<HostMessage>> {
        self.send(message)
            .map_err(|error| crossbeam_channel::TrySendError::Disconnected(error.0))
    }

    pub fn send(
        &self,
        message: HostMessage,
    ) -> Result<(), crossbeam_channel::SendError<HostMessage>> {
        let Some(receiver) = self.updates.upgrade() else {
            return Err(crossbeam_channel::SendError(message));
        };
        match message {
            HostMessage::Clipboard(text) if text.len() <= CLIPBOARD_LIMIT => {
                receiver.lock().unwrap().clipboard = Some(text);
            }
            HostMessage::Clipboard(_) => return Ok(()),
            HostMessage::Displays(list) => {
                let displays = encode_displays(&list);
                receiver.lock().unwrap().displays = Some(displays);
            }
            HostMessage::Cursor(mut update) => {
                let mut updates = receiver.lock().unwrap();
                // A state that only names the shape keeps the image still waiting for it.
                // An image of another shape is not needed: a change of shape brings its
                // image again (`CursorUpdate`).
                if update.image.is_none()
                    && let Some(pending) = updates.cursor.take()
                    && pending.image.as_ref().is_some_and(|i| i.id == update.shape)
                {
                    update.image = pending.image;
                }
                updates.cursor = Some(update);
            }
        }
        self.wake.wake();
        Ok(())
    }
}

impl HostUpdateReceiver {
    pub(crate) fn take(&self) -> DesktopUpdates {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub hz: u16,
    pub hdr: bool,
    pub active: bool,
    pub virtual_display: bool,
}

/// Packet loss and timing the client observed over one interval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkReport {
    pub interval_ms: u16,
    pub expected: u32,
    pub lost: u32,
    pub fec_recovered: u16,
    pub dropped: u16,
    pub rtt_us: u32,
    pub jitter_us: u32,
    /// What the client's own pipeline did over the interval. Rustylight 1.7 and later send it
    /// after the 22 bytes above; older clients do not.
    pub pipeline: Option<ClientPipeline>,
}

/// The client's video pipeline over one report interval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientPipeline {
    /// Complete frames the client stream dropped before its decoder: a full queue, or
    /// waiting for a keyframe after one.
    pub queue_drops: u16,
    /// What the client's decoder reported, when its application reports.
    pub decoder: Option<ClientDecoder>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientDecoder {
    pub decoded: u16,
    /// Frames the decoder or the display path discarded.
    pub dropped: u16,
    /// The 95th percentile of the decode times, when the client measures them.
    pub decode_p95_us: Option<u32>,
}

/// Bits of the pipeline's decoder flags.
const DECODER_COUNTS: u8 = 1;
const DECODER_TIMES: u8 = 2;
/// The report with the pipeline fields.
const PIPELINE_REPORT: usize = 33;

impl NetworkReport {
    pub(crate) fn parse(p: &[u8]) -> Option<Self> {
        Some(Self {
            interval_ms: le_u16(p, 0)?,
            expected: le_u32(p, 2)?,
            lost: le_u32(p, 6)?,
            fec_recovered: le_u16(p, 10)?,
            dropped: le_u16(p, 12)?,
            rtt_us: le_u32(p, 14)?,
            jitter_us: le_u32(p, 18)?,
            pipeline: Self::pipeline(p),
        })
    }
    fn pipeline(p: &[u8]) -> Option<ClientPipeline> {
        if p.len() < PIPELINE_REPORT {
            return None;
        }
        let flags = p[24];
        Some(ClientPipeline {
            queue_drops: le_u16(p, 22)?,
            decoder: if flags & DECODER_COUNTS == 0 {
                None
            } else {
                Some(ClientDecoder {
                    decoded: le_u16(p, 25)?,
                    dropped: le_u16(p, 27)?,
                    decode_p95_us: if flags & DECODER_TIMES == 0 {
                        None
                    } else {
                        Some(le_u32(p, 29)?)
                    },
                })
            },
        })
    }
    #[cfg(test)]
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(PIPELINE_REPORT);
        out.extend(self.interval_ms.to_le_bytes());
        out.extend(self.expected.to_le_bytes());
        out.extend(self.lost.to_le_bytes());
        out.extend(self.fec_recovered.to_le_bytes());
        out.extend(self.dropped.to_le_bytes());
        out.extend(self.rtt_us.to_le_bytes());
        out.extend(self.jitter_us.to_le_bytes());
        if let Some(pipeline) = self.pipeline {
            out.extend(pipeline.queue_drops.to_le_bytes());
            let decoder = pipeline.decoder.unwrap_or_default();
            let flags = pipeline.decoder.map_or(0, |d| {
                DECODER_COUNTS
                    | if d.decode_p95_us.is_some() {
                        DECODER_TIMES
                    } else {
                        0
                    }
            });
            out.push(flags);
            out.extend(decoder.decoded.to_le_bytes());
            out.extend(decoder.dropped.to_le_bytes());
            out.extend(decoder.decode_p95_us.unwrap_or(0).to_le_bytes());
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProbeAck {
    pub id: u32,
    pub frame: u32,
    pub input_to_capture_us: u32,
    pub capture_to_send_us: u32,
}

impl ProbeAck {
    pub(crate) fn encode(&self) -> [u8; 16] {
        let mut out = [0; 16];
        out[..4].copy_from_slice(&self.id.to_le_bytes());
        out[4..8].copy_from_slice(&self.frame.to_le_bytes());
        out[8..12].copy_from_slice(&self.input_to_capture_us.to_le_bytes());
        out[12..].copy_from_slice(&self.capture_to_send_us.to_le_bytes());
        out
    }
}

pub(crate) fn encode_displays(displays: &[DisplayInfo]) -> Vec<u8> {
    let mut out = vec![0u8];
    for display in displays.iter().take(16) {
        let name = truncate_utf8(&display.name, 64);
        out.extend(display.id.to_le_bytes());
        out.extend(display.width.to_le_bytes());
        out.extend(display.height.to_le_bytes());
        out.extend(display.hz.to_le_bytes());
        out.push(
            u8::from(display.hdr)
                | u8::from(display.active) << 1
                | u8::from(display.virtual_display) << 2,
        );
        out.push(name.len() as u8);
        out.extend(name.as_bytes());
        out[0] += 1;
    }
    out
}

fn truncate_utf8(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Splits one transfer into control messages: `transfer u16, index u16, total u16, bytes`.
#[derive(Default)]
pub(crate) struct Chunker {
    next: u16,
}

impl Chunker {
    pub(crate) fn split(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.next = self.next.wrapping_add(1);
        let total = bytes.len().div_ceil(CHUNK).max(1);
        (0..total)
            .map(|index| {
                let part = &bytes
                    [(index * CHUNK).min(bytes.len())..((index + 1) * CHUNK).min(bytes.len())];
                let mut out = Vec::with_capacity(6 + part.len());
                out.extend(self.next.to_le_bytes());
                out.extend((index as u16).to_le_bytes());
                out.extend((total as u16).to_le_bytes());
                out.extend(part);
                out
            })
            .collect()
    }
}

/// Reassembles chunks of one transfer. The reliable channel delivers them in order;
/// a gap or a new transfer discards the partial one.
pub(crate) struct Assembler {
    limit: usize,
    transfer: Option<(u16, u16)>,
    next_index: u16,
    data: Vec<u8>,
}

impl Assembler {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            transfer: None,
            next_index: 0,
            data: Vec::new(),
        }
    }
    pub(crate) fn push(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        let (transfer, index, total) = (
            le_u16(payload, 0)?,
            le_u16(payload, 2)?,
            le_u16(payload, 4)?,
        );
        let bytes = &payload[6..];
        if total == 0 || index >= total || bytes.len() > CHUNK {
            return None;
        }
        if index == 0 {
            self.transfer = Some((transfer, total));
            self.next_index = 0;
            self.data.clear();
        }
        if self.transfer != Some((transfer, total)) || index != self.next_index {
            self.transfer = None;
            return None;
        }
        if self.data.len() + bytes.len() > self.limit {
            self.transfer = None;
            self.data = Vec::new();
            return None;
        }
        self.data.extend_from_slice(bytes);
        self.next_index += 1;
        if self.next_index == total {
            self.transfer = None;
            return Some(std::mem::take(&mut self.data));
        }
        None
    }
}

/// What the controller asks the session to change after a report.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Adjustment {
    pub bitrate_kbps: Option<u32>,
    pub fec_percent: Option<u8>,
    /// The last cut was undone: the loss did not follow the bitrate.
    pub reverted: bool,
}

/// AIMD bitrate control from client loss reports. The ceiling is the negotiated
/// bitrate after the device limit; the controller never exceeds it.
///
/// Loss alone is not always congestion. Wi-Fi and a VPN on a router lose packets at
/// any bitrate, and cutting the bitrate then only blurs the picture. So a cut made
/// for loss is checked: when the share lost does not fall by a fifth after it, the
/// bitrate comes back and loss alone stops cutting for a while (`LOSS_HOLD`, doubling
/// up to `LOSS_HOLD_MAX`). Raised FEC stays: it is what recovers such loss. Growing
/// queueing delay and severe loss still cut at once.
///
/// Delay alone is not always a queue either. A Wi-Fi radio that leaves the channel to scan
/// holds every packet for a tenth of a second and then delivers them all: the smoothed round
/// trip jumps once and falls back report by report, with nothing lost. A queue the bitrate
/// fills holds its delay or grows. So a delay that is falling is the tail of such a pause:
/// it neither counts toward a cut nor clears what was counted (`RTT_FALLING`).
pub(crate) struct BitrateController {
    ceiling: u32,
    current: u32,
    base_fec: u8,
    raised_fec: bool,
    bad_reports: u8,
    clean_ms: u32,
    last_change: Option<Instant>,
    rtt_base: Option<u32>,
    /// The round trip of the previous report, to tell a delay that falls from one that holds.
    last_rtt: u32,
    /// The loss of the previous report, to average the two a cut is made on.
    last_loss: f64,
    probe: Option<LossProbe>,
    /// Loss alone does not cut until then.
    loss_hold_until: Option<Instant>,
    loss_hold: Duration,
}

/// A cut made for loss, waiting to see whether the loss followed it.
struct LossProbe {
    before: u32,
    loss_before: f64,
    drops_before: f64,
    reports: u8,
    expected: u64,
    lost: u64,
    drops: u64,
}

const MIN_KBPS: u32 = 3000;
/// Reports after a cut that may still carry packets encoded before it.
const PROBE_SETTLE: u8 = 1;
/// Reports a cut is judged on: 1.5 s at the client's 500 ms.
const PROBE_REPORTS: u8 = 3;
/// The share of the loss that must remain at most after a cut that helped.
const FOLLOWED: f64 = 0.8;
const LOSS_HOLD: Duration = Duration::from_secs(30);
const LOSS_HOLD_MAX: Duration = Duration::from_secs(300);
/// A round trip below this share of the previous report's is falling, in percent. After one
/// pause of a television's Wi-Fi the reports half a second apart read 118, 53, 24, 11 ms.
const RTT_FALLING: u64 = 90;

impl BitrateController {
    pub(crate) fn new(ceiling_kbps: u32, base_fec: u8) -> Self {
        Self {
            ceiling: ceiling_kbps.max(1),
            current: ceiling_kbps.max(1),
            base_fec,
            raised_fec: false,
            bad_reports: 0,
            clean_ms: 0,
            last_change: None,
            rtt_base: None,
            last_rtt: 0,
            last_loss: 0.0,
            probe: None,
            loss_hold_until: None,
            loss_hold: LOSS_HOLD,
        }
    }
    #[cfg(test)]
    pub(crate) fn current(&self) -> u32 {
        self.current
    }
    fn floor(&self) -> u32 {
        (self.ceiling / 4).max(MIN_KBPS).min(self.ceiling)
    }
    fn since_change(&self, now: Instant) -> Duration {
        self.last_change
            .map_or(Duration::MAX, |at| now.saturating_duration_since(at))
    }
    pub(crate) fn report(&mut self, report: &NetworkReport, now: Instant) -> Adjustment {
        let mut out = Adjustment::default();
        let loss = if report.expected == 0 {
            0.0
        } else {
            f64::from(report.lost) / f64::from(report.expected)
        };
        let rtt_high = match (self.rtt_base, report.rtt_us) {
            (_, 0) => false,
            (None, rtt) => {
                self.rtt_base = Some(rtt);
                false
            }
            (Some(base), rtt) => {
                // A slowly rising minimum follows a route change without chasing queues.
                self.rtt_base = Some(if rtt < base {
                    rtt
                } else {
                    base + (rtt - base) / 100
                });
                // The client reports the RTT, so a huge value must not overflow the sum.
                rtt > base.saturating_add(base / 2) && rtt - base > 10_000
            }
        };
        // The tail of one pause: high, but well under the report before it.
        let rtt_falling =
            rtt_high && u64::from(report.rtt_us) * 100 < u64::from(self.last_rtt) * RTT_FALLING;
        self.last_rtt = report.rtt_us;
        let queueing = rtt_high && !rtt_falling;
        let lossy = loss > 0.02 || report.dropped > 0;
        let severe = loss > 0.10;
        if self.judge_probe(report, rtt_high, now, &mut out) {
            return out;
        }
        let held = self.loss_hold_until.is_some_and(|until| now < until);
        if lossy || rtt_high {
            self.clean_ms = 0;
            // Loss the bitrate cannot avoid: FEC is what recovers it.
            if lossy && held {
                self.raise_fec(&mut out);
            }
        } else {
            self.clean_ms = self.clean_ms.saturating_add(u32::from(report.interval_ms));
        }
        let congested = queueing || severe || (lossy && !held);
        if congested {
            self.bad_reports = self.bad_reports.saturating_add(1);
            // A cut for loss waits for the verdict on the previous one. A growing queue
            // and severe loss are congestion without a test.
            let certain = queueing || severe;
            if (self.bad_reports >= 2 || severe)
                && (self.probe.is_none() || certain)
                && self.since_change(now) >= Duration::from_secs(1)
            {
                let before = self.current;
                let next = (self.current * 3 / 4).max(self.floor());
                if next != self.current {
                    self.current = next;
                    out.bitrate_kbps = Some(next);
                }
                self.last_change = Some(now);
                self.raise_fec(&mut out);
                self.probe = (!certain && next != before).then(|| LossProbe {
                    before,
                    loss_before: (loss + self.last_loss) / 2.0,
                    drops_before: f64::from(report.dropped),
                    reports: 0,
                    expected: 0,
                    lost: 0,
                    drops: 0,
                });
            }
        } else if !rtt_falling {
            self.bad_reports = 0;
            if self.clean_ms >= 5000
                && self.current < self.ceiling
                && self.since_change(now) >= Duration::from_secs(2)
            {
                self.current = (self.current + (self.ceiling / 20).max(1)).min(self.ceiling);
                out.bitrate_kbps = Some(self.current);
                self.last_change = Some(now);
            }
            if self.raised_fec && self.clean_ms >= 5000 {
                self.raised_fec = false;
                out.fec_percent = Some(self.base_fec);
            }
        }
        self.last_loss = loss;
        out
    }

    fn raise_fec(&mut self, out: &mut Adjustment) {
        if !self.raised_fec && self.base_fec > 0 {
            self.raised_fec = true;
            out.fec_percent = Some(self.base_fec.saturating_mul(2).min(50));
        }
    }

    /// Counts a report toward the verdict on the last cut made for loss. True when the
    /// cut was undone: the report is spent on that.
    fn judge_probe(
        &mut self,
        report: &NetworkReport,
        rtt_high: bool,
        now: Instant,
        out: &mut Adjustment,
    ) -> bool {
        let Some(probe) = &mut self.probe else {
            return false;
        };
        probe.reports += 1;
        if probe.reports <= PROBE_SETTLE {
            return false;
        }
        probe.expected += u64::from(report.expected);
        probe.lost += u64::from(report.lost);
        probe.drops += u64::from(report.dropped);
        if probe.reports < PROBE_SETTLE + PROBE_REPORTS {
            return false;
        }
        let probe = self.probe.take().expect("checked above");
        let loss_after = if probe.expected == 0 {
            0.0
        } else {
            probe.lost as f64 / probe.expected as f64
        };
        let drops_after = probe.drops as f64 / f64::from(PROBE_REPORTS);
        // Over capacity the share lost falls with every cut; loss of the link keeps its
        // share whatever the bitrate.
        let followed = loss_after < probe.loss_before * FOLLOWED
            && (probe.drops_before == 0.0 || drops_after < probe.drops_before * FOLLOWED);
        if followed || rtt_high {
            self.loss_hold = LOSS_HOLD;
            return false;
        }
        self.current = probe.before;
        out.bitrate_kbps = Some(probe.before);
        out.reverted = true;
        self.last_change = Some(now);
        self.bad_reports = 0;
        self.loss_hold_until = Some(now + self.loss_hold);
        self.loss_hold = (self.loss_hold * 2).min(LOSS_HOLD_MAX);
        self.raise_fec(out);
        true
    }
}

/// Matches client latency probes with the first updated frame captured after them.
#[derive(Default)]
pub(crate) struct Probes {
    pending: VecDeque<(u32, Instant)>,
}

impl Probes {
    pub(crate) fn received(&mut self, id: u32, at: Instant) {
        if self.pending.len() >= 16 {
            self.pending.pop_front();
        }
        self.pending.push_back((id, at));
    }
    pub(crate) fn frame_sent(
        &mut self,
        frame: u32,
        capture: Instant,
        updated: bool,
        sent: Instant,
    ) -> Vec<ProbeAck> {
        // A probe that never saw a changed frame is dropped rather than paired with
        // an unrelated later update.
        self.pending
            .retain(|(_, at)| sent.saturating_duration_since(*at) < Duration::from_secs(2));
        if !updated {
            return Vec::new();
        }
        let mut acks = Vec::new();
        while let Some(&(id, at)) = self.pending.front() {
            if at > capture {
                break;
            }
            self.pending.pop_front();
            acks.push(ProbeAck {
                id,
                frame,
                input_to_capture_us: micros(capture.saturating_duration_since(at)),
                capture_to_send_us: micros(sent.saturating_duration_since(capture)),
            });
        }
        acks
    }
}

fn micros(duration: Duration) -> u32 {
    duration.as_micros().min(u128::from(u32::MAX)) as u32
}

/// Decodes a client extension payload that needs no reassembly.
pub(crate) fn client_message(kind: u16, payload: &[u8]) -> Option<ClientMessage> {
    match kind {
        SELECT_DISPLAY => le_u32(payload, 0).map(ClientMessage::SelectDisplay),
        MICROPHONE_AUDIO if payload.len() > 2 && payload.len() <= 1000 => {
            Some(ClientMessage::Microphone {
                sequence: le_u16(payload, 0)?,
                opus: payload[2..].to_vec(),
            })
        }
        CURSOR_MODE if !payload.is_empty() => Some(ClientMessage::CursorMode(payload[0] & 1 != 0)),
        _ => None,
    }
}

/// The extension a client message belongs to, so a message outside the negotiated
/// mask is ignored.
pub(crate) fn required(kind: u16) -> u32 {
    match kind {
        NETWORK_REPORT => ADAPTIVE_BITRATE,
        CLIPBOARD_TEXT => CLIPBOARD,
        PROBE => LATENCY_PROBE,
        SELECT_DISPLAY => DISPLAY_SELECT,
        MICROPHONE_AUDIO => MICROPHONE,
        CURSOR_MODE => CLIENT_CURSOR,
        _ => u32::MAX,
    }
}

#[cfg(test)]
mod contract;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_updates_coalesce_before_the_control_thread_drains_them() {
        let (capture, updates) = HostUpdates::channel(Default::default());
        for id in 0..200 {
            capture
                .try_send(HostMessage::Displays(vec![DisplayInfo {
                    id,
                    ..Default::default()
                }]))
                .unwrap();
            capture
                .send(HostMessage::Clipboard(id.to_string()))
                .unwrap();
        }
        capture
            .try_send(HostMessage::Clipboard("x".repeat(CLIPBOARD_LIMIT + 1)))
            .unwrap();
        let pending = updates.take();
        assert_eq!(pending.clipboard.as_deref(), Some("199"));
        assert_eq!(
            pending.displays,
            Some(encode_displays(&[DisplayInfo {
                id: 199,
                ..Default::default()
            }]))
        );
        let empty = updates.take();
        assert!(empty.clipboard.is_none() && empty.displays.is_none());

        drop(updates);
        assert!(matches!(
            capture.try_send(HostMessage::Clipboard("old session".into())),
            Err(crossbeam_channel::TrySendError::Disconnected(_))
        ));
    }

    #[test]
    fn the_pending_pointer_update_keeps_the_image_of_its_shape() {
        let (capture, updates) = HostUpdates::channel(Default::default());
        let arrow = CursorImage::new(1, 1, 0, 0, vec![1, 2, 3, 255]);
        let beam = CursorImage::new(1, 1, 0, 0, vec![4, 5, 6, 255]);
        let update = |image: &CursorImage, with_image: bool| {
            HostMessage::Cursor(CursorUpdate {
                visible: true,
                available: true,
                shape: image.id,
                image: with_image.then(|| image.clone()),
            })
        };
        // Arrow, text beam and arrow again before the control thread drains them.
        for image in [&arrow, &beam, &arrow] {
            capture.send(update(image, true)).unwrap();
        }
        assert_eq!(updates.take().cursor.unwrap().image, Some(arrow.clone()));
        // A later state that only names the shape keeps its image.
        capture.send(update(&beam, true)).unwrap();
        capture.send(update(&beam, false)).unwrap();
        assert_eq!(updates.take().cursor.unwrap().image, Some(beam));
    }

    #[test]
    fn a_desktop_change_wakes_the_control_socket() -> std::io::Result<()> {
        use std::{
            net::{Ipv4Addr, UdpSocket},
            time::Duration,
        };
        let control = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        control.set_read_timeout(Some(Duration::from_millis(200)))?;
        let wake = crate::feedback::ControlWake::default();
        wake.bind(&control)?;
        let (capture, _updates) = HostUpdates::channel(wake);
        let mut buffer = [0; 8];
        // Text over the limit is dropped: there is nothing to send.
        capture
            .send(HostMessage::Clipboard("x".repeat(CLIPBOARD_LIMIT + 1)))
            .unwrap();
        assert!(control.recv_from(&mut buffer).is_err());
        // The pointer turned into a hand over a link while the mouse stood still.
        capture
            .send(HostMessage::Cursor(CursorUpdate {
                visible: true,
                available: true,
                shape: 7,
                image: None,
            }))
            .unwrap();
        let (length, from) = control.recv_from(&mut buffer)?;
        assert_eq!(length, 1);
        assert_ne!(from.port(), control.local_addr()?.port());
        Ok(())
    }

    #[test]
    fn chunks_round_trip_and_reject_gaps_and_oversize() {
        let text = "Буфер обмена 🎮 ".repeat(400);
        let mut chunker = Chunker::default();
        let parts = chunker.split(text.as_bytes());
        assert!(parts.len() > 1 && parts.iter().all(|p| p.len() <= CHUNK + 6));
        let mut assembler = Assembler::new(CLIPBOARD_LIMIT);
        let mut done = None;
        for part in &parts {
            assert!(done.is_none());
            done = assembler.push(part);
        }
        assert_eq!(done.as_deref(), Some(text.as_bytes()));

        let mut gap = Assembler::new(CLIPBOARD_LIMIT);
        let next = chunker.split(text.as_bytes());
        assert!(gap.push(&next[0]).is_none());
        assert!(gap.push(&next[2]).is_none());
        assert!(gap.push(&next[1]).is_none(), "a gap discards the transfer");

        let mut small = Assembler::new(1000);
        let big = chunker.split(&[b'x'; 3000]);
        assert!(big.iter().all(|p| small.push(p).is_none()));

        let empty = chunker.split(b"");
        assert_eq!(Assembler::new(10).push(&empty[0]), Some(Vec::new()));
    }

    fn lossy() -> NetworkReport {
        NetworkReport {
            interval_ms: 500,
            expected: 1000,
            lost: 50,
            rtt_us: 5000,
            ..Default::default()
        }
    }

    fn clean() -> NetworkReport {
        NetworkReport {
            interval_ms: 500,
            expected: 1000,
            rtt_us: 5000,
            ..Default::default()
        }
    }

    #[test]
    fn loss_that_follows_the_bitrate_backs_it_off_and_it_recovers_slowly() {
        let start = Instant::now();
        let mut c = BitrateController::new(60_000, 20);
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(
            c.report(&lossy(), at(0)),
            Adjustment::default(),
            "one report is noise"
        );
        let first = c.report(&lossy(), at(500));
        assert_eq!(first.bitrate_kbps, Some(45_000));
        assert_eq!(first.fec_percent, Some(40));
        // The link carries 45 Mbit/s: the loss goes with the cut, which stays.
        let mut t = 1000;
        let mut raised = Vec::new();
        for _ in 0..9 {
            let adj = c.report(&clean(), at(t));
            assert!(!adj.reverted && adj.bitrate_kbps.is_none(), "at {t}");
            t += 500;
        }
        let adj = c.report(&clean(), at(t));
        assert_eq!(adj.bitrate_kbps, Some(48_000), "five clean seconds");
        assert_eq!(adj.fec_percent, Some(20));
        while c.current() < 60_000 {
            t += 500;
            if let Some(kbps) = c.report(&clean(), at(t)).bitrate_kbps {
                raised.push(kbps);
            }
        }
        assert!(raised.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(c.report(&clean(), at(t + 5000)).bitrate_kbps, None);

        // A link that carries 20 Mbit/s loses what is sent above that. The cuts stay
        // under it, and none of them is undone.
        let mut c = BitrateController::new(60_000, 20);
        let mut t = 0;
        while t < 60_000 {
            let over = c.current().saturating_sub(20_000);
            let report = NetworkReport {
                lost: 1000 * over / c.current(),
                ..clean()
            };
            assert!(!c.report(&report, at(t)).reverted, "at {t}");
            t += 500;
        }
        assert!((15_000..=22_000).contains(&c.current()), "{}", c.current());
    }

    #[test]
    fn loss_that_ignores_the_bitrate_brings_it_back_and_holds() {
        let start = Instant::now();
        let mut c = BitrateController::new(60_000, 20);
        let at = |ms| start + Duration::from_millis(ms);
        c.report(&lossy(), at(0));
        assert_eq!(c.report(&lossy(), at(500)).bitrate_kbps, Some(45_000));
        for t in [1000, 1500, 2000] {
            assert_eq!(c.report(&lossy(), at(t)), Adjustment::default());
        }
        let back = c.report(&lossy(), at(2500));
        assert_eq!(back.bitrate_kbps, Some(60_000));
        assert!(back.reverted);
        assert_eq!(c.current(), 60_000);
        // Thirty seconds without cuts for the same loss; FEC stays raised.
        for t in (3000..32_500).step_by(500) {
            let adj = c.report(&lossy(), at(t));
            assert_eq!(adj.bitrate_kbps, None, "held at {t}");
            assert_eq!(adj.fec_percent, None, "FEC stays at 40% at {t}");
        }
        // Then one more try, undone again, and the hold doubles.
        let mut changes = Vec::new();
        for t in (32_500..40_000).step_by(500) {
            if let Some(kbps) = c.report(&lossy(), at(t)).bitrate_kbps {
                changes.push((t, kbps));
            }
        }
        assert_eq!(changes, [(33_000, 45_000), (35_000, 60_000)]);
        for t in (35_500..95_000).step_by(500) {
            assert_eq!(c.report(&lossy(), at(t)).bitrate_kbps, None, "at {t}");
        }
        // A growing queue still cuts during the hold.
        let queued = NetworkReport {
            rtt_us: 40_000,
            ..lossy()
        };
        let mut d = BitrateController::new(60_000, 20);
        d.report(&lossy(), at(0));
        d.report(&lossy(), at(500));
        for t in [1000, 1500, 2000, 2500] {
            d.report(&lossy(), at(t));
        }
        assert_eq!(d.current(), 60_000);
        d.report(&queued, at(3000));
        assert_eq!(d.report(&queued, at(3500)).bitrate_kbps, Some(45_000));
    }

    #[test]
    fn severe_loss_and_queueing_delay_count_as_congestion() {
        let now = Instant::now();
        let mut c = BitrateController::new(20_000, 0);
        let severe = NetworkReport {
            interval_ms: 500,
            expected: 100,
            lost: 30,
            ..Default::default()
        };
        assert_eq!(c.report(&severe, now).bitrate_kbps, Some(15_000));
        assert_eq!(
            c.report(&severe, now).fec_percent,
            None,
            "no FEC change at 0%"
        );

        let mut d = BitrateController::new(20_000, 10);
        let rtt = |rtt_us| NetworkReport {
            interval_ms: 500,
            expected: 100,
            rtt_us,
            ..Default::default()
        };
        d.report(&rtt(4000), now);
        d.report(&rtt(30_000), now + Duration::from_millis(500));
        let adj = d.report(&rtt(30_000), now + Duration::from_secs(1));
        assert_eq!(adj.bitrate_kbps, Some(15_000));
        assert_eq!(BitrateController::new(2000, 0).floor(), 2000);
    }

    #[test]
    fn the_tail_of_one_pause_is_not_a_queue() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let rtt = |rtt_us| NetworkReport {
            interval_ms: 500,
            expected: 400,
            rtt_us,
            ..Default::default()
        };
        let quiet = |c: &mut BitrateController, from: u64| {
            for step in 0..4 {
                c.report(&rtt(1100), at(from + step * 500));
            }
        };
        // A television whose Wi-Fi left the channel once a minute: nothing lost, the round
        // trip up once and down again report by report. Every such pause used to take a
        // quarter of the bitrate, and a stream spent a third of its time under what it asked.
        let mut c = BitrateController::new(8000, 20);
        quiet(&mut c, 0);
        let mut t = 2000;
        for us in [118_000, 53_000, 24_000, 11_500, 5_000, 3_100, 1_400, 1_100] {
            assert_eq!(c.report(&rtt(us), at(t)), Adjustment::default(), "{us}");
            t += 500;
        }
        assert_eq!(c.current(), 8000);

        // A queue holds its delay: the second report that does not fall cuts.
        let mut held = BitrateController::new(8000, 20);
        quiet(&mut held, 0);
        assert_eq!(held.report(&rtt(30_000), at(2000)), Adjustment::default());
        let cut = held.report(&rtt(31_000), at(2500));
        assert_eq!((cut.bitrate_kbps, cut.fec_percent), (Some(6000), Some(40)));

        // So does a delay that wavers: the dip between two high reports clears nothing.
        let mut wavering = BitrateController::new(8000, 20);
        quiet(&mut wavering, 0);
        assert_eq!(wavering.report(&rtt(30_000), at(2000)).bitrate_kbps, None);
        assert_eq!(wavering.report(&rtt(25_000), at(2500)).bitrate_kbps, None);
        assert_eq!(
            wavering.report(&rtt(29_000), at(3000)).bitrate_kbps,
            Some(6000)
        );
        // The cut drains the queue: while the delay falls, nothing more is taken.
        for (us, ms) in [(20_000, 4500), (14_000, 5000), (12_000, 5500)] {
            assert_eq!(wavering.report(&rtt(us), at(ms)).bitrate_kbps, None, "{us}");
        }
        assert_eq!(wavering.current(), 6000);
    }

    #[test]
    fn huge_client_rtt_is_not_congestion() {
        // Found by the `extensions` fuzz target: base + base / 2 overflowed.
        let now = Instant::now();
        let mut c = BitrateController::new(20_000, 0);
        let rtt = |rtt_us| NetworkReport {
            interval_ms: 500,
            expected: 100,
            rtt_us,
            ..Default::default()
        };
        for step in 0..4 {
            let adj = c.report(&rtt(u32::MAX - 1), now + Duration::from_secs(step));
            assert_eq!(adj.bitrate_kbps, None);
        }
        assert_eq!(c.report(&rtt(u32::MAX), now).bitrate_kbps, None);
    }

    #[test]
    fn probes_pair_with_first_updated_frame_after_input() {
        let t0 = Instant::now();
        let ms = |v| t0 + Duration::from_millis(v);
        let mut probes = Probes::default();
        probes.received(7, ms(10));
        assert!(
            probes.frame_sent(1, ms(5), true, ms(12)).is_empty(),
            "captured before input"
        );
        assert!(
            probes.frame_sent(2, ms(20), false, ms(25)).is_empty(),
            "no change"
        );
        let acks = probes.frame_sent(3, ms(30), true, ms(36));
        assert_eq!(
            acks,
            vec![ProbeAck {
                id: 7,
                frame: 3,
                input_to_capture_us: 20_000,
                capture_to_send_us: 6000
            }]
        );
        probes.received(8, ms(40));
        assert!(
            probes.frame_sent(4, ms(3000), true, ms(3001)).is_empty(),
            "expired"
        );
    }

    #[test]
    fn display_list_encoding_is_bounded() {
        let displays = vec![
            DisplayInfo {
                id: 3,
                name: "Монитор".repeat(20),
                width: 2560,
                height: 1600,
                hz: 120,
                hdr: true,
                active: true,
                virtual_display: false,
            };
            20
        ];
        let wire = encode_displays(&displays);
        assert_eq!(wire[0], 16);
        assert!(wire.len() < 1300);
        assert_eq!(&wire[1..5], &3u32.to_le_bytes());
        assert_eq!(wire[11], 0b011);
        assert!(std::str::from_utf8(&wire[13..13 + wire[12] as usize]).is_ok());
    }

    #[test]
    fn reports_and_messages_are_mask_gated_and_validated() {
        let report = NetworkReport {
            interval_ms: 500,
            expected: 9,
            lost: 1,
            fec_recovered: 2,
            dropped: 3,
            rtt_us: 4,
            jitter_us: 5,
            pipeline: None,
        };
        assert_eq!(NetworkReport::parse(&report.encode()), Some(report));
        assert_eq!(NetworkReport::parse(&[0; 21]), None);
        // Rustylight 1.7 appends its pipeline; a report from an older client stays without one.
        let piped = NetworkReport {
            pipeline: Some(ClientPipeline {
                queue_drops: 6,
                decoder: Some(ClientDecoder {
                    decoded: 58,
                    dropped: 2,
                    decode_p95_us: Some(9_500),
                }),
            }),
            ..report
        };
        let wire = piped.encode();
        assert_eq!(wire.len(), 33);
        assert_eq!(NetworkReport::parse(&wire), Some(piped));
        assert_eq!(NetworkReport::parse(&wire[..32]), Some(report));
        let untimed = NetworkReport {
            pipeline: Some(ClientPipeline {
                queue_drops: 0,
                decoder: Some(ClientDecoder {
                    decode_p95_us: None,
                    ..piped.pipeline.unwrap().decoder.unwrap()
                }),
            }),
            ..report
        };
        assert_eq!(NetworkReport::parse(&untimed.encode()), Some(untimed));
        let silent = NetworkReport {
            pipeline: Some(ClientPipeline::default()),
            ..report
        };
        assert_eq!(NetworkReport::parse(&silent.encode()), Some(silent));
        // The exact bytes Rustylight 1.7 sends for the same report.
        let mut rustylight = report.encode();
        rustylight.extend([6, 0, 3, 58, 0, 2, 0]);
        rustylight.extend(9_500u32.to_le_bytes());
        assert_eq!(NetworkReport::parse(&rustylight), Some(piped));
        assert_eq!(required(CLIPBOARD_TEXT), CLIPBOARD);
        assert_eq!(required(0x56ff), u32::MAX);
        assert_eq!(
            client_message(SELECT_DISPLAY, &5u32.to_le_bytes()),
            Some(ClientMessage::SelectDisplay(5))
        );
        assert_eq!(client_message(MICROPHONE_AUDIO, &[1, 0]), None);
    }
}
