use super::{MediaGate, Options, Ping, connect_media, request_keyframe, video_pacing};
use crate::{
    extensions::{ProbeAck, Probes},
    packets::{Packetizer, Shard},
    priority,
    seam::{
        ClientReports, DeliveryCounters, EncodedFrame, EncoderControl, Metrics, SharedTimeline,
        StreamMetrics, StreamStats, TimelinePoint,
    },
};
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use std::{
    net::UdpSocket,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const VIDEO_START_TIMEOUT: Duration = Duration::from_secs(20);
const VIDEO_RECOVERY_TIMEOUT: Duration = Duration::from_secs(10);

struct VideoDeadline(Option<Instant>);

impl VideoDeadline {
    fn new(startup: Instant) -> Self {
        Self(Some(startup))
    }

    fn expired(&self, now: Instant) -> bool {
        self.0.is_some_and(|deadline| now >= deadline)
    }

    fn failed(&mut self, now: Instant) {
        self.0.get_or_insert_with(|| now + VIDEO_RECOVERY_TIMEOUT);
    }

    fn sent(&mut self) {
        self.0 = None;
    }
}

#[allow(clippy::too_many_arguments)] // Channels of one session, owned by `start`.
pub(super) fn send_video(
    socket: UdpSocket,
    opts: &Options,
    frames: Receiver<EncodedFrame>,
    idr: Sender<EncoderControl>,
    gate: &MediaGate,
    stop: &AtomicBool,
    stats: StreamStats,
    probes: Option<(Arc<Mutex<Probes>>, Sender<ProbeAck>)>,
) -> Result<()> {
    let ping = Ping {
        ip: opts.peer,
        payload: opts.session_id.then_some(opts.video_ping),
    };
    let startup = Instant::now() + VIDEO_START_TIMEOUT;
    if !connect_media(&socket, &ping, gate, stop, Some(startup))? {
        return Ok(());
    }
    // The socket is connected to the client now, which the mark needs. It lasts until
    // the stream ends.
    let _priority = priority::mark_if(opts.video_priority, &socket, priority::Traffic::Video);
    let mut sender = VideoSender::new(socket, opts, idr, gate, stats, probes, startup);
    while !stop.load(Ordering::Acquire) {
        ensure!(
            !sender.delivery.expired(Instant::now()),
            "no complete video frame was sent before the deadline"
        );
        if sender.meter.started.elapsed() >= Duration::from_secs(1) {
            sender.meter.publish();
        }
        let frame = match frames.recv_timeout(Duration::from_millis(25)) {
            Ok(f) => f,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        sender.send(&frame);
    }
    Ok(())
}

/// The video stream of one session: encoded frames become RTP datagrams for the
/// client's video port.
struct VideoSender<'a> {
    socket: UdpSocket,
    opts: &'a Options,
    idr: Sender<EncoderControl>,
    gate: &'a MediaGate,
    probes: Option<(Arc<Mutex<Probes>>, Sender<ProbeAck>)>,
    pacing: Option<video_pacing::VideoPacing>,
    /// Large segmented writes instead of one system call per datagram.
    segmented: Option<super::segmented::Segmented>,
    packets: Packetizer,
    encryption: Option<crate::encryption::VideoCipher>,
    /// RTP timestamps count from here.
    epoch: Instant,
    meter: DeliveryMeter,
    /// After a frame that did not reach the client, only a keyframe can be decoded.
    require_key: bool,
    delivery: VideoDeadline,
    // The diagnostic log: one line per 600 delivered frames.
    samples: Vec<u64>,
    /// Composition to capture, for the desktop updates among them whose composition
    /// the platform knows.
    present_lags: Vec<u64>,
    desktop_updates: u32,
    window_start: Instant,
}

impl<'a> VideoSender<'a> {
    fn new(
        socket: UdpSocket,
        opts: &'a Options,
        idr: Sender<EncoderControl>,
        gate: &'a MediaGate,
        stats: StreamStats,
        probes: Option<(Arc<Mutex<Probes>>, Sender<ProbeAck>)>,
        startup: Instant,
    ) -> Self {
        let pacing = video_pacing::VideoPacing::configured(
            opts.video_pacing,
            opts.video_fps,
            opts.video_bitrate,
            opts.mtu,
        );
        if let Err(error) = video_pacing::increase_send_buffer(&socket) {
            tracing::warn!(%error, "Could not enlarge the video UDP send buffer");
        }
        // Pacing spaces the datagrams out, which a single write cannot do.
        let segmented = (opts.segmented_send && pacing.is_none())
            .then(super::segmented::Segmented::new)
            .flatten();
        let packets = Packetizer::default();
        let encryption = opts
            .video_encrypted
            .then(|| crate::encryption::VideoCipher::new(&opts.key));
        let window_start = Instant::now();
        request_keyframe(gate, &idr);
        Self {
            socket,
            opts,
            idr,
            gate,
            probes,
            pacing,
            segmented,
            packets,
            encryption,
            epoch: window_start,
            meter: DeliveryMeter::new(stats),
            require_key: true,
            delivery: VideoDeadline::new(startup),
            samples: Vec::with_capacity(600),
            present_lags: Vec::with_capacity(600),
            desktop_updates: 0,
            window_start,
        }
    }

    /// Send one frame, or drop it while the client waits for a keyframe.
    fn send(&mut self, frame: &EncodedFrame) {
        let dequeued = Instant::now();
        self.meter.totals.attempted += 1;
        #[cfg(windows)]
        if let Some(trace) = frame.queue_trace {
            trace.record("dequeued");
        }
        if self.require_key && !frame.is_key_frame {
            self.meter.totals.waiting_for_idr += 1;
            #[cfg(windows)]
            if let Some(trace) = frame.queue_trace {
                trace.record("wait_idr");
            }
            return;
        }
        match self.transmit(frame) {
            Ok(first_send) => {
                self.gate.capture_ready.frame_sent();
                self.delivered(frame, dequeued, first_send)
            }
            Err(error) => self.failed(frame, &error),
        }
    }

    /// Packetize a frame and send its datagrams. Returns when the first one left.
    fn transmit(&mut self, frame: &EncodedFrame) -> Result<Option<Instant>> {
        let timestamp = (frame
            .capture_ts
            .saturating_duration_since(self.epoch)
            .as_micros()
            * 9
            / 100) as u32;
        let mut first_send = None;
        let mut pacer = self.pacing.map(video_pacing::VideoPacing::frame);
        let Self {
            socket,
            opts,
            packets,
            encryption,
            meter,
            segmented,
            ..
        } = self;
        let mut mark_first_send = || {
            first_send.get_or_insert_with(|| {
                #[cfg(windows)]
                if let Some(trace) = frame.queue_trace {
                    trace.record("first_send");
                }
                Instant::now()
            });
        };
        packets.send(
            frame,
            opts.mtu,
            opts.min_fec,
            opts.fec_percent.load(Ordering::Acquire).into(),
            timestamp,
            |data, shard| {
                let datagram = if let Some(cipher) = encryption.as_mut() {
                    cipher.packet(data)?
                } else {
                    data
                };
                let sent = datagram.len();
                if let Some(batch) = segmented.as_mut() {
                    if batch.push(socket, datagram)? {
                        mark_first_send();
                    }
                    // The block's data leaves before its parity is computed.
                    if shard == Shard::LastData && batch.flush(socket)? {
                        mark_first_send();
                    }
                } else {
                    if let Some(pacer) = &mut pacer {
                        pacer.wait();
                    }
                    mark_first_send();
                    super::send_datagram(socket, datagram)?;
                }
                if let Some(pacer) = &mut pacer {
                    pacer.sent(sent);
                }
                meter.totals.wire_bytes += sent as u64;
                if shard.is_parity() {
                    meter.totals.parity_packets += 1;
                } else {
                    meter.totals.data_packets += 1;
                }
                Ok(())
            },
        )?;
        if let Some(batch) = segmented.as_mut()
            && batch.flush(socket)?
        {
            mark_first_send();
        }
        Ok(first_send)
    }

    /// A frame did not leave whole. The client cannot decode what follows it, so ask
    /// the encoder for a keyframe and send nothing else until it comes.
    fn failed(&mut self, frame: &EncodedFrame, e: &anyhow::Error) {
        self.delivery.failed(Instant::now());
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        if let Some(history) = &self.gate.reference_history {
            history.lock().unwrap().clear();
        }
        self.meter.totals.send_errors += 1;
        if self.meter.totals.send_errors.is_power_of_two() {
            tracing::warn!(
                errors = self.meter.totals.send_errors,
                "Frame delivery: {e:#}"
            );
        }
        #[cfg(windows)]
        if let Some(trace) = frame.queue_trace {
            trace.record("send_error");
        }
        #[cfg(not(windows))]
        let _ = frame;
        self.require_key = true;
        request_keyframe(self.gate, &self.idr);
    }

    /// A frame left whole: tell everyone who waits for it and measure its latency.
    fn delivered(&mut self, frame: &EncodedFrame, dequeued: Instant, first_send: Option<Instant>) {
        self.delivery.sent();
        if frame.is_key_frame {
            self.gate.capture_ready.record_video_sent(frame.capture_ts);
        }
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        if let Some(history) = &self.gate.reference_history {
            history.lock().unwrap().record(
                self.packets.frame(),
                frame.reference,
                frame.is_key_frame,
            );
        }
        self.require_key = false;
        self.desktop_updates += u32::from(frame.desktop_updated);
        let sent_at = Instant::now();
        #[cfg(windows)]
        if let Some(trace) = frame.desktop_trace {
            trace.sent();
        }
        if let Some((probes, acks)) = &self.probes {
            for ack in probes.lock().unwrap().frame_sent(
                self.packets.frame(),
                frame.capture_ts,
                frame.desktop_updated,
                sent_at,
            ) {
                let _ = acks.try_send(ack);
            }
        }
        let latency = (sent_at - frame.capture_ts).as_micros() as u64;
        self.samples.push(latency);
        let present_lag = frame.present_lag.map(|lag| lag.as_micros() as u64);
        self.present_lags.extend(present_lag);
        let us =
            |end: Instant, start: Instant| end.saturating_duration_since(start).as_micros() as u64;
        self.meter.record(
            [
                latency,
                us(frame.ready_ts, frame.capture_ts),
                us(frame.queued_ts, frame.ready_ts),
                us(dequeued, frame.queued_ts),
                us(first_send.unwrap_or(dequeued), dequeued),
                us(sent_at, first_send.unwrap_or(dequeued)),
            ],
            frame.desktop_updated,
            present_lag,
        );
        #[cfg(windows)]
        if let Some(trace) = frame.queue_trace {
            trace.record("sent");
        }
        self.log_window();
    }

    fn log_window(&mut self) {
        if self.samples.len() == 600 {
            self.samples.sort_unstable();
            self.present_lags.sort_unstable();
            tracing::info!(
                frames = self.samples.len(),
                desktop_updates = self.desktop_updates,
                desktop_updates_per_second =
                    self.desktop_updates as f64 / self.window_start.elapsed().as_secs_f64(),
                p50_us = self.samples[299],
                p95_us = self.samples[569],
                p99_us = self.samples[593],
                present_lag_frames = self.present_lags.len(),
                present_lag_p50_us = nearest_rank(&self.present_lags, 50),
                present_lag_p95_us = nearest_rank(&self.present_lags, 95),
                "Backend frame timestamp to last local UDP send (delivered frames)"
            );
            self.samples.clear();
            self.present_lags.clear();
            self.desktop_updates = 0;
            self.window_start = Instant::now();
        }
    }
}

/// The `percent`th percentile of sorted `samples` by the nearest rank. `None` when empty.
fn nearest_rank(sorted: &[u64], percent: usize) -> Option<u64> {
    let rank = (percent * sorted.len()).div_ceil(100).checked_sub(1)?;
    sorted.get(rank).copied()
}

// Publish once per second, independently of the 600-frame diagnostic log.
struct DeliveryMeter {
    output: Metrics,
    /// The client's reports since the last publication, and every publication so far.
    client: ClientReports,
    timeline: SharedTimeline,
    /// When the stream started, for the timeline.
    origin: Instant,
    started: Instant,
    latencies: Vec<[u64; 6]>,
    present_lags: Vec<u64>,
    updates: usize,
    totals: DeliveryCounters,
    last_totals: DeliveryCounters,
}

impl DeliveryMeter {
    fn new(stats: StreamStats) -> Self {
        Self {
            output: stats.metrics,
            client: stats.client,
            timeline: stats.timeline,
            origin: Instant::now(),
            started: Instant::now(),
            latencies: Vec::with_capacity(128),
            present_lags: Vec::with_capacity(128),
            updates: 0,
            totals: DeliveryCounters::default(),
            last_totals: DeliveryCounters::default(),
        }
    }

    fn record(&mut self, latency: [u64; 6], updated: bool, present_lag: Option<u64>) {
        self.latencies.push(latency);
        self.present_lags.extend(present_lag);
        self.totals.sent += 1;
        self.updates += usize::from(updated);
    }

    fn publish(&mut self) {
        let count = self.latencies.len();
        let seconds = self.started.elapsed().as_secs_f64().max(f64::EPSILON);
        let data = self.totals.data_packets - self.last_totals.data_packets;
        let parity = self.totals.parity_packets - self.last_totals.parity_packets;
        let mut p95 = |stage: usize| {
            let rank = (95 * count).div_ceil(100).checked_sub(1)?;
            let (_, sample, _) = self
                .latencies
                .select_nth_unstable_by_key(rank, |s| s[stage]);
            Some(sample[stage] as f64 / 1000.)
        };
        self.present_lags.sort_unstable();
        let present_lag =
            |percent| nearest_rank(&self.present_lags, percent).map(|us| us as f64 / 1000.);
        let metrics = StreamMetrics {
            send_fps: count as f64 / seconds,
            video_udp_bps: (self.totals.wire_bytes - self.last_totals.wire_bytes) as f64 * 8.0
                / seconds,
            effective_fec_percent: (data != 0).then(|| 100.0 * parity as f64 / data as f64),
            update_fps: self.updates as f64 / seconds,
            p95_ms: p95(0),
            source_to_ready_p95_ms: p95(1),
            ready_to_queue_p95_ms: p95(2),
            queue_p95_ms: p95(3),
            dequeue_to_first_send_p95_ms: p95(4),
            send_p95_ms: p95(5),
            present_lag_p50_ms: present_lag(50),
            present_lag_p95_ms: present_lag(95),
            client: self.client.lock().unwrap().take(),
            counters: self.totals,
        };
        *self.output.lock().unwrap() = Some(metrics);
        self.timeline.lock().unwrap().push(TimelinePoint {
            t: self.origin.elapsed().as_secs_f64(),
            send_fps: metrics.send_fps,
            update_fps: metrics.update_fps,
            video_mbps: metrics.video_udp_bps / 1e6,
            p95_ms: metrics.p95_ms,
            present_lag_p95_ms: metrics.present_lag_p95_ms,
            client: metrics.client,
        });
        self.latencies.clear();
        self.present_lags.clear();
        self.last_totals = self.totals;
        self.updates = 0;
        self.started = Instant::now();
    }
}
impl Drop for DeliveryMeter {
    fn drop(&mut self) {
        // Keep a representative full window if the stream ended just after publication.
        if self.output.lock().unwrap().is_none() || self.started.elapsed() >= Duration::from_secs(1)
        {
            self.publish();
        } else if let Some(last) = self.output.lock().unwrap().as_mut() {
            last.counters = self.totals;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_deadline_covers_startup_and_one_recovery_window_but_allows_idle() {
        let now = Instant::now();
        let mut delivery = VideoDeadline::new(now + Duration::from_secs(1));
        assert!(delivery.expired(now + Duration::from_secs(1)));
        delivery.sent();
        assert!(!delivery.expired(now + Duration::from_secs(60)));

        delivery.failed(now);
        delivery.failed(now + VIDEO_RECOVERY_TIMEOUT - Duration::from_millis(1));
        assert!(delivery.expired(now + VIDEO_RECOVERY_TIMEOUT));
        delivery.sent();
        assert!(!delivery.expired(now + VIDEO_RECOVERY_TIMEOUT));
    }

    #[test]
    fn effective_fec_is_based_on_packets_sent_in_the_current_window() {
        let stats = StreamStats::default();
        let output = stats.metrics.clone();
        let mut meter = DeliveryMeter::new(stats);
        meter.totals.data_packets = 10;
        meter.totals.parity_packets = 2;
        meter.publish();
        assert_eq!(
            output.lock().unwrap().unwrap().effective_fec_percent,
            Some(20.0)
        );
        meter.totals.data_packets += 5;
        meter.totals.parity_packets += 3;
        meter.publish();
        assert_eq!(
            output.lock().unwrap().unwrap().effective_fec_percent,
            Some(60.0)
        );
        meter.publish();
        assert_eq!(output.lock().unwrap().unwrap().effective_fec_percent, None);
    }

    #[test]
    fn delivery_stats_distinguish_updates_from_duplicate_frames() {
        let stats = StreamStats::default();
        let output = stats.metrics.clone();
        let mut meter = DeliveryMeter::new(stats);
        for index in 1..=20 {
            meter.record(
                [index * 1000, 2000, 3000, 5000, 4000, 1000],
                index % 4 == 0,
                None,
            );
        }
        meter.publish();
        let snapshot = output.lock().unwrap().unwrap();
        assert_eq!(snapshot.p95_ms, Some(19.0));
        assert_eq!(snapshot.queue_p95_ms, Some(5.0));
        assert_eq!(snapshot.dequeue_to_first_send_p95_ms, Some(4.0));
        assert_eq!(snapshot.send_fps, 4.0 * snapshot.update_fps);
        meter.publish();
        let idle = output.lock().unwrap().unwrap();
        assert_eq!(idle.send_fps, 0.0);
        assert_eq!(idle.p95_ms, None);
        assert_eq!(idle.counters.sent, 20);
    }

    #[test]
    fn composition_lag_counts_only_frames_that_report_it() {
        let stats = StreamStats::default();
        let output = stats.metrics.clone();
        let mut meter = DeliveryMeter::new(stats);
        for lag in [None, Some(4_000), Some(1_000), None, Some(9_000)] {
            meter.record([0; 6], true, lag);
        }
        meter.publish();
        let snapshot = output.lock().unwrap().unwrap();
        assert_eq!(snapshot.present_lag_p50_ms, Some(4.0));
        assert_eq!(snapshot.present_lag_p95_ms, Some(9.0));
        // GDI and Windows Graphics Capture do not say when the desktop was composed.
        meter.record([0; 6], true, None);
        meter.publish();
        let unknown = output.lock().unwrap().unwrap();
        assert_eq!(unknown.present_lag_p50_ms, None);
        assert_eq!(unknown.present_lag_p95_ms, None);
    }

    #[test]
    fn nearest_rank_matches_the_fixed_window_indexes() {
        let window: Vec<u64> = (0..600).collect();
        assert_eq!(nearest_rank(&window, 50), Some(299));
        assert_eq!(nearest_rank(&window, 95), Some(569));
        assert_eq!(nearest_rank(&window, 99), Some(593));
        assert_eq!(nearest_rank(&[], 50), None);
        assert_eq!(nearest_rank(&[7], 95), Some(7));
    }

    #[test]
    fn a_second_carries_what_the_client_reported_and_joins_the_timeline() {
        use crate::extensions::{ClientDecoder, ClientPipeline, NetworkReport};
        let stats = StreamStats::default();
        let (output, client, timeline) = (
            stats.metrics.clone(),
            stats.client.clone(),
            stats.timeline.clone(),
        );
        let mut meter = DeliveryMeter::new(stats);
        meter.record([8000, 1000, 1000, 1000, 1000, 1000], true, None);
        // Two reports of half a second: an old client, then a new one that decodes slowly.
        let old = NetworkReport {
            interval_ms: 500,
            expected: 600,
            lost: 6,
            rtt_us: 4_000,
            jitter_us: 500,
            ..Default::default()
        };
        let new = NetworkReport {
            rtt_us: 9_000,
            pipeline: Some(ClientPipeline {
                queue_drops: 1,
                decoder: Some(ClientDecoder {
                    decoded: 50,
                    dropped: 4,
                    decode_p95_us: Some(12_500),
                }),
            }),
            ..old
        };
        for report in [old, new] {
            client.lock().unwrap().get_or_insert_default().add(&report);
        }
        meter.publish();
        let sample = output.lock().unwrap().unwrap().client.unwrap();
        assert_eq!(
            (
                sample.reports,
                sample.interval_ms,
                sample.expected,
                sample.lost
            ),
            (2, 1000, 1200, 12)
        );
        assert_eq!((sample.rtt_ms, sample.jitter_ms), (9.0, 0.5));
        assert_eq!(
            (sample.queue_drops, sample.decoded, sample.decoder_drops),
            (Some(1), Some(50), Some(4))
        );
        assert_eq!(sample.decode_p95_ms, Some(12.5));
        // The reports were taken: a second without any says so.
        meter.publish();
        assert_eq!(output.lock().unwrap().unwrap().client, None);
        let (points, next) = timeline.lock().unwrap().since(0);
        assert_eq!((points.len(), next), (2, 2));
        assert_eq!(points[0].client, Some(sample));
        assert_eq!(points[0].p95_ms, Some(8.0));
        assert_eq!(points[1].client, None);
        assert!(points[0].t <= points[1].t);
    }

    #[test]
    fn a_full_timeline_drops_its_oldest_second_and_keeps_its_indexes() {
        use crate::seam::{TIMELINE_POINTS, Timeline};
        let point = |t: f64| TimelinePoint {
            t,
            send_fps: 0.,
            update_fps: 0.,
            video_mbps: 0.,
            p95_ms: None,
            present_lag_p95_ms: None,
            client: None,
        };
        let mut timeline = Timeline::default();
        for second in 0..TIMELINE_POINTS + 2 {
            timeline.push(point(second as f64));
        }
        // The panel asked up to index 5 long ago: it gets the oldest second kept.
        let (points, next) = timeline.since(1);
        assert_eq!((points.len(), next), (TIMELINE_POINTS, TIMELINE_POINTS + 2));
        assert_eq!(points[0].t, 2.0);
        let (points, next) = timeline.since(TIMELINE_POINTS + 1);
        assert_eq!(
            (points.len(), points[0].t),
            (1, (TIMELINE_POINTS + 1) as f64)
        );
        assert_eq!(timeline.since(next).0.len(), 0);
    }
}
