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
    #[serde(flatten)]
    pub counters: DeliveryCounters,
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
}
impl MediaReady {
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
