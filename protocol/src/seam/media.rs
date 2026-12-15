//! The pipes between the platform and the media senders of a stream, and what both
//! sides publish about it.
#[cfg(all(windows, feature = "nvenc-rfi"))]
use super::ReferenceStamp;
use super::{
    AudioLayout, ClientMessage, EncodedFrame, EncoderControl, GamepadFeedbackSink, HdrMetadata,
    HostUpdates,
};
use crossbeam_channel::{Receiver, Sender};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};

pub struct PcmFrame {
    pub samples: Vec<f32>,
}

/// Rustyshine extensions negotiated for this stream.
pub struct Extensions {
    /// `crate::extensions` bits both sides enabled.
    pub mask: u32,
    pub from_client: Receiver<ClientMessage>,
    pub to_client: HostUpdates,
    /// Adaptive bitrate never exceeds this; the host stores the bitrate it applied.
    pub bitrate_ceiling_kbps: std::sync::Arc<std::sync::atomic::AtomicU32>,
}
#[derive(Default, Clone, Copy, Debug, serde::Serialize)]
pub struct StreamMetrics {
    pub send_fps: f64,
    pub video_udp_bps: f64,
    /// Parity packets per 100 data packets sent within the latest sample.
    pub effective_fec_percent: Option<f64>,
    pub update_fps: f64,
    pub p95_ms: Option<f64>,
    pub source_to_ready_p95_ms: Option<f64>,
    pub ready_to_queue_p95_ms: Option<f64>,
    pub queue_p95_ms: Option<f64>,
    pub dequeue_to_first_send_p95_ms: Option<f64>,
    pub send_p95_ms: Option<f64>,
    /// How long desktop updates waited between their composition and the capture.
    /// `None` when the capture does not say when the desktop was composed.
    pub present_lag_p50_ms: Option<f64>,
    pub present_lag_p95_ms: Option<f64>,
    /// What the client reported over the same second. `None` without reports: only
    /// Rustyshine clients with adaptive bitrate send them.
    pub client: Option<ClientSample>,
    #[serde(flatten)]
    pub counters: DeliveryCounters,
}

/// What a client said about the stream in its network reports within one sample, usually
/// two reports of half a second.
#[derive(Default, Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct ClientSample {
    pub reports: u32,
    /// The time the reports cover.
    pub interval_ms: u32,
    /// Video packets the client expected, and those it never got.
    pub expected: u64,
    pub lost: u64,
    pub fec_recovered: u32,
    /// Frames the client gave up because packets were missing.
    pub network_drops: u32,
    /// The worst round trip and jitter among the reports.
    pub rtt_ms: f64,
    pub jitter_ms: f64,
    /// Frames the client stream dropped before its decoder. `None` from clients that do not
    /// report their pipeline (Rustylight before 1.7).
    pub queue_drops: Option<u32>,
    /// Frames the client's decoder produced and discarded, when its application reports them.
    pub decoded: Option<u32>,
    pub decoder_drops: Option<u32>,
    /// The worst 95th percentile of decode times among the reports, when measured.
    pub decode_p95_ms: Option<f64>,
}

impl ClientSample {
    pub(crate) fn add(&mut self, report: &crate::extensions::NetworkReport) {
        fn sum(total: &mut Option<u32>, value: u16) {
            *total = Some(total.unwrap_or(0).saturating_add(u32::from(value)));
        }
        self.reports += 1;
        self.interval_ms = self
            .interval_ms
            .saturating_add(u32::from(report.interval_ms));
        self.expected += u64::from(report.expected);
        self.lost += u64::from(report.lost);
        self.fec_recovered = self
            .fec_recovered
            .saturating_add(u32::from(report.fec_recovered));
        self.network_drops = self.network_drops.saturating_add(u32::from(report.dropped));
        self.rtt_ms = self.rtt_ms.max(f64::from(report.rtt_us) / 1000.);
        self.jitter_ms = self.jitter_ms.max(f64::from(report.jitter_us) / 1000.);
        let Some(pipeline) = report.pipeline else {
            return;
        };
        sum(&mut self.queue_drops, pipeline.queue_drops);
        let Some(decoder) = pipeline.decoder else {
            return;
        };
        sum(&mut self.decoded, decoder.decoded);
        sum(&mut self.decoder_drops, decoder.dropped);
        if let Some(us) = decoder.decode_p95_us {
            let ms = f64::from(us) / 1000.;
            self.decode_p95_ms = Some(self.decode_p95_ms.map_or(ms, |worst| worst.max(ms)));
        }
    }
}

/// The client's reports since the last sample. The control loop adds, the video sender takes.
pub(crate) type ClientReports = std::sync::Arc<Mutex<Option<ClientSample>>>;

/// One second of a stream: what the host sent and what the client said about it.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct TimelinePoint {
    /// Seconds since the stream started.
    pub t: f64,
    pub send_fps: f64,
    pub update_fps: f64,
    pub video_mbps: f64,
    /// Frame timestamp to the last datagram sent, 95th percentile.
    pub p95_ms: Option<f64>,
    pub present_lag_p95_ms: Option<f64>,
    pub client: Option<ClientSample>,
}

/// The newest points a timeline keeps: four hours at one per second.
pub const TIMELINE_POINTS: usize = 4 * 60 * 60;

/// A stream second by second, for the panel's chart and the file the host keeps of it.
#[derive(Default)]
pub struct Timeline {
    points: std::collections::VecDeque<TimelinePoint>,
    /// Points that fell off the front: an index into the timeline stays valid.
    dropped: usize,
}

impl Timeline {
    /// The video sender adds a point every second.
    pub fn push(&mut self, point: TimelinePoint) {
        if self.points.len() == TIMELINE_POINTS {
            self.points.pop_front();
            self.dropped += 1;
        }
        self.points.push_back(point);
    }

    /// The index after the newest point.
    pub fn end(&self) -> usize {
        self.dropped + self.points.len()
    }

    /// The points from index `from` on, and the index after the last of them. An index that
    /// fell off the front gives the oldest point kept.
    pub fn since(&self, from: usize) -> (Vec<TimelinePoint>, usize) {
        let skip = from.saturating_sub(self.dropped).min(self.points.len());
        (self.points.iter().skip(skip).copied().collect(), self.end())
    }
}

pub type SharedTimeline = std::sync::Arc<Mutex<Timeline>>;

/// What the media threads publish about one stream.
#[derive(Clone, Default)]
pub(crate) struct StreamStats {
    pub metrics: Metrics,
    pub client: ClientReports,
    pub timeline: SharedTimeline,
}
#[derive(Default, Clone, Copy, Debug, serde::Serialize)]
pub struct DeliveryCounters {
    pub attempted: u64,
    pub sent: u64,
    pub send_errors: u64,
    pub waiting_for_idr: u64,
    pub data_packets: u64,
    pub parity_packets: u64,
    pub wire_bytes: u64,
}
pub type Metrics = std::sync::Arc<std::sync::Mutex<Option<StreamMetrics>>>;
#[derive(Debug, Default, serde::Serialize)]
pub struct AudioMetrics {
    pub discarded_frames: std::sync::atomic::AtomicU64,
    pub capture_discarded_frames: std::sync::atomic::AtomicU64,
    pub silence_frames: std::sync::atomic::AtomicU64,
}
impl AudioMetrics {
    pub fn offer(&self, tx: &Sender<PcmFrame>, samples: usize, read: impl FnOnce() -> Vec<f32>) {
        self.offer_channels(tx, samples, AudioLayout::Stereo, read);
    }

    pub fn offer_channels(
        &self,
        tx: &Sender<PcmFrame>,
        samples: usize,
        layout: AudioLayout,
        read: impl FnOnce() -> Vec<f32>,
    ) {
        if tx.is_full() || tx.try_send(PcmFrame { samples: read() }).is_err() {
            self.discard_frames(samples / layout.channels());
            self.capture_discarded_frames.fetch_add(
                (samples / layout.channels()) as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }
    pub fn discard(&self, stereo_samples: usize) {
        self.discard_frames(stereo_samples / AudioLayout::Stereo.channels());
    }

    pub(crate) fn discard_frames(&self, frames: usize) {
        self.discarded_frames
            .fetch_add(frames as u64, std::sync::atomic::Ordering::Relaxed);
    }
}
pub struct MediaInput {
    pub input_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub video_fec_percent: std::sync::Arc<std::sync::atomic::AtomicU8>,
    pub metrics: Metrics,
    /// Every second of the stream so far.
    pub timeline: SharedTimeline,
    pub audio_metrics: std::sync::Arc<AudioMetrics>,
    pub ready: std::sync::Arc<MediaReady>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub video: Sender<EncodedFrame>,
    pub audio: Sender<PcmFrame>,
    pub recovery: Receiver<EncoderControl>,
    pub feedback: GamepadFeedbackSink,
    pub extensions: Extensions,
}
#[derive(Default)]
pub struct MediaReady {
    applied_bitrate: AtomicU32,
    ready: AtomicBool,
    hdr: Mutex<Option<HdrMetadata>>,
    last_keyframe: Mutex<Option<Instant>>,
    keyframe_requested: AtomicBool,
    first_frame_sent: std::sync::OnceLock<Instant>,
}
impl MediaReady {
    /// A whole frame left for the client. The first one ends the start of the stream.
    pub(crate) fn frame_sent(&self) {
        if self.first_frame_sent.get().is_none() {
            let _ = self.first_frame_sent.set(Instant::now());
        }
    }

    /// When the first frame of the stream had left for the client.
    pub fn first_frame_sent(&self) -> Option<Instant> {
        self.first_frame_sent.get().copied()
    }

    /// Publish the adaptive bitrate in force on the current encoder. An encoder
    /// replacement clears a previous confirmation until it reapplies the target.
    pub fn observe_bitrate(&self, applied_kbps: Option<u32>) {
        self.applied_bitrate
            .store(applied_kbps.unwrap_or(0), Ordering::Release);
    }

    pub(crate) fn applied_bitrate(&self) -> Option<u32> {
        let kbps = self.applied_bitrate.load(Ordering::Acquire);
        (kbps != 0).then_some(kbps)
    }

    /// Preserve an IDR request independently of the bounded control queue.
    pub fn request_keyframe(&self) {
        self.keyframe_requested.store(true, Ordering::Release);
    }

    pub(crate) fn take_keyframe_request(&self) -> bool {
        self.keyframe_requested.swap(false, Ordering::AcqRel)
    }

    /// Drain controls for an encoder without reference-frame invalidation.
    pub fn drain_controls(
        &self,
        controls: impl IntoIterator<Item = EncoderControl>,
    ) -> (bool, Option<u32>) {
        let (idr, bitrate) = EncoderControl::drain(controls);
        (self.take_keyframe_request() || idr, bitrate)
    }

    #[cfg(all(windows, feature = "nvenc-rfi"))]
    /// IDR takes priority over bounded RFI notifications. Several invalidations
    /// for one encoder can be satisfied starting at the earliest timestamp.
    pub fn drain_reference_frames(
        &self,
        controls: impl IntoIterator<Item = EncoderControl>,
    ) -> (bool, Option<u32>, Option<ReferenceStamp>) {
        let mut idr = false;
        let mut bitrate = None;
        let mut reference: Option<ReferenceStamp> = None;
        for control in controls {
            match control {
                EncoderControl::Idr => idr = true,
                EncoderControl::Bitrate { kbps } => bitrate = Some(kbps),
                EncoderControl::InvalidateReferences(next) => {
                    if let Some(current) = reference {
                        if current.encoder != next.encoder {
                            idr = true;
                        } else if next.timestamp < current.timestamp {
                            reference = Some(next);
                        }
                    } else {
                        reference = Some(next);
                    }
                }
            }
        }
        idr |= self.take_keyframe_request();
        (idr, bitrate, reference.filter(|_| !idr))
    }
    pub fn store(&self, ready: bool, ordering: Ordering) {
        self.ready.store(ready, ordering);
    }
    pub fn load(&self, ordering: Ordering) -> bool {
        self.ready.load(ordering)
    }
    /// Whether a complete keyframe captured at or after this time has been sent
    /// to the negotiated UDP video endpoint.
    pub fn video_sent_since(&self, captured_at: Instant) -> bool {
        self.last_keyframe
            .lock()
            .unwrap()
            .is_some_and(|last| last >= captured_at)
    }
    pub(crate) fn record_video_sent(&self, captured_at: Instant) {
        let mut last = self.last_keyframe.lock().unwrap();
        *last = (*last).max(Some(captured_at));
    }
    pub fn publish_hdr(&self, metadata: HdrMetadata) {
        *self.hdr.lock().unwrap() = Some(metadata);
    }
    pub(crate) fn hdr(&self) -> Option<HdrMetadata> {
        *self.hdr.lock().unwrap()
    }
}
