//! The host side of a capture tick.
//!
//! Capture runs in another process: the GPU child of the portable host or the capture
//! worker of the console. Either way the host asks for one frame at a time, and what
//! it asks and what it does with the answer is the same.
use super::tick::{CaptureReply, CaptureTick};
use crate::platform::{StreamControl, VideoProduction, windows::extensions};
use crossbeam_channel::{Receiver, Sender};
use rustyshine_protocol::seam::*;
use std::{sync::atomic::Ordering, time::Instant};

/// What a tick reads from the stream and where its answer goes.
pub(in crate::platform::windows) struct TickPorts<'a> {
    pub stream: &'a StreamControl,
    pub video: &'a Sender<EncodedFrame>,
    pub recovery: &'a Receiver<EncoderControl>,
    pub to_client: &'a HostUpdates,
    /// Where the console worker's gamepad effects go. The portable host's input runs in
    /// this process and reports them itself.
    pub feedback: Option<&'a GamepadFeedbackSink>,
}

/// What the next tick asks of the capture process.
struct TickControls {
    /// The next frame must be a keyframe.
    pub idr: bool,
    /// Adaptive bitrate requested by the client, in kbit/s.
    pub bitrate: Option<u32>,
    /// Reference frames to invalidate instead of a keyframe.
    pub references: Option<ReferenceStamp>,
    /// The sender is behind: capture nothing this tick.
    pub skip: bool,
}

pub(in crate::platform::windows) struct FramePump {
    queue: VideoQueue,
}

impl FramePump {
    pub(in crate::platform::windows) fn new() -> Self {
        Self {
            queue: VideoQueue::new(),
        }
    }

    /// The next tick: what the client and the sender asked since the last one, and what
    /// the client asked of the desktop (`pending`).
    pub(in crate::platform::windows) fn request(
        &mut self,
        ports: &TickPorts<'_>,
        pending: extensions::Pending,
        desktop_ready: bool,
    ) -> CaptureTick {
        let production = &ports.stream.telemetry.production;
        let controls = self.controls(&ports.stream.ready, ports.recovery, ports.video, production);
        CaptureTick {
            idr: controls.idr,
            desktop_ready,
            references: controls.references,
            skip_video: controls.skip,
            input_active: ports.stream.input_active.swap(false, Ordering::Relaxed),
            bitrate: controls.bitrate,
            pending,
        }
    }

    /// Take in the answer to a tick: the bitrate and recovery counters, what changed on
    /// the host desktop for the client, the encoder with a keyframe, gamepad effects,
    /// and the frame. Returns whether the sender accepted a frame, `None` without one.
    pub(in crate::platform::windows) fn absorb(
        &mut self,
        ports: &TickPorts<'_>,
        reply: &mut CaptureReply,
        data: Vec<u8>,
    ) -> Option<bool> {
        let stream = ports.stream;
        let production = &stream.telemetry.production;
        self.confirm(
            &stream.ready,
            production,
            reply.applied_bitrate,
            reply.paused,
            reply.backpressure_idr,
        );
        extensions::forward(
            ports.to_client,
            reply.clipboard.take(),
            reply.displays.take(),
            reply.cursor.take(),
        );
        if reply.key {
            if let Some(encoder) = &reply.encoder {
                encoder.clone_into(&mut stream.telemetry.encoder.lock().unwrap());
            }
            *stream.telemetry.nvenc_input.lock().unwrap() = reply.nvenc_input.take();
            *stream.telemetry.nvenc_nv12.lock().unwrap() = reply.nvenc_nv12;
            if let Some(metadata) = reply.hdr {
                stream.publish_hdr(metadata);
            }
        }
        if let Some(feedback) = ports.feedback {
            for effect in reply.feedback.drain(..) {
                feedback.send(effect);
            }
        }
        (!data.is_empty()).then(|| {
            let frame = reply.frame(data);
            self.offer(frame, ports.video, stream.generation, production)
        })
    }

    /// Collect what the client and the sender asked since the last tick. A frame
    /// that cannot be queued is not captured, and a recovery request that arrives
    /// meanwhile becomes a keyframe: its reference frames will be stale.
    fn controls(
        &mut self,
        ready: &MediaReady,
        recovery: &Receiver<EncoderControl>,
        output: &Sender<EncodedFrame>,
        production: &VideoProduction,
    ) -> TickControls {
        let (idr, bitrate, references) = ready.drain_reference_frames(recovery.try_iter());
        let skip = output.is_full();
        self.queue.need_idr |= idr || (skip && references.is_some());
        if skip {
            production
                .skipped_before_encode
                .fetch_add(1, Ordering::Relaxed);
        }
        TickControls {
            idr: self.queue.need_idr,
            bitrate,
            references: references.filter(|_| !self.queue.need_idr),
            skip,
        }
    }

    /// Record what the capture process reported with its answer.
    fn confirm(
        &mut self,
        ready: &MediaReady,
        production: &VideoProduction,
        applied_bitrate: Option<u32>,
        paused: bool,
        backpressure_idr: bool,
    ) {
        if !paused {
            ready.observe_bitrate(applied_bitrate);
        }
        if backpressure_idr {
            production.backpressure_idr.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Queue a frame for the sender. Returns whether it was accepted.
    fn offer(
        &mut self,
        frame: EncodedFrame,
        output: &Sender<EncodedFrame>,
        generation: u64,
        production: &VideoProduction,
    ) -> bool {
        self.queue.offer(frame, output, generation, production)
    }
}

/// Frames reach the sender in an order it can decode: after a dropped frame nothing
/// goes out until the next keyframe.
struct VideoQueue {
    need_idr: bool,
}
impl VideoQueue {
    fn new() -> Self {
        Self { need_idr: true }
    }
    fn offer(
        &mut self,
        mut frame: EncodedFrame,
        output: &Sender<EncodedFrame>,
        generation: u64,
        production: &VideoProduction,
    ) -> bool {
        if self.need_idr && !frame.is_key_frame {
            production.waiting_for_idr.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        frame.queued_ts = Instant::now();
        let trace = VideoQueueTrace::begin(generation, &frame, output.len());
        frame.queue_trace = trace;
        let result = output.try_send(frame);
        if let Some(trace) = trace {
            trace.record(match &result {
                Ok(()) => "queued",
                Err(crossbeam_channel::TrySendError::Full(_)) => "queue_full",
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => "closed",
            });
        }
        self.need_idr = result.is_err();
        if self.need_idr {
            production.queue_drops.fetch_add(1, Ordering::Relaxed);
        }
        result.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    #[test]
    fn full_queue_recovers_only_after_an_encoded_keyframe_is_accepted() -> Result<()> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut queue = VideoQueue::new();
        let production = VideoProduction::default();
        let offer = |queue: &mut VideoQueue, key| {
            let now = Instant::now();
            queue.offer(
                EncodedFrame {
                    reference: None,
                    data: vec![1],
                    is_key_frame: key,
                    capture_ts: now,
                    ready_ts: now,
                    queued_ts: now,
                    desktop_updated: true,
                    queue_trace: None,
                    desktop_trace: None,
                    present_lag: None,
                },
                &tx,
                1,
                &production,
            )
        };
        assert!(!offer(&mut queue, false));
        assert!(offer(&mut queue, true));
        assert!(!offer(&mut queue, false));
        assert!(tx.is_full());
        assert!(!offer(&mut queue, true));
        assert!(rx.recv()?.is_key_frame);
        assert!(!offer(&mut queue, false));
        assert!(rx.is_empty());
        assert!(offer(&mut queue, true));
        assert!(rx.recv()?.is_key_frame);
        assert!(offer(&mut queue, false));
        assert_eq!(production.waiting_for_idr.load(Ordering::Relaxed), 2);
        assert_eq!(production.queue_drops.load(Ordering::Relaxed), 2);
        Ok(())
    }

    fn frame(key: bool) -> EncodedFrame {
        let now = Instant::now();
        EncodedFrame {
            reference: None,
            data: vec![1],
            is_key_frame: key,
            capture_ts: now,
            ready_ts: now,
            queued_ts: now,
            desktop_updated: true,
            queue_trace: None,
            desktop_trace: None,
            present_lag: None,
        }
    }

    const STAMP: ReferenceStamp = ReferenceStamp {
        encoder: 7,
        timestamp: 100,
    };

    #[test]
    fn a_stream_starts_with_a_keyframe_and_then_follows_the_client() -> Result<()> {
        let (output, _sender) = crossbeam_channel::bounded(2);
        let (requests, recovery) = crossbeam_channel::bounded(4);
        let (ready, production) = (MediaReady::default(), VideoProduction::default());
        let mut pump = FramePump::new();

        let first = pump.controls(&ready, &recovery, &output, &production);
        assert!(first.idr && !first.skip && first.references.is_none());
        assert!(pump.offer(frame(true), &output, 1, &production));

        // With the keyframe queued the client's requests pass through as they are.
        requests.send(EncoderControl::Bitrate { kbps: 12_000 })?;
        requests.send(EncoderControl::InvalidateReferences(STAMP))?;
        let next = pump.controls(&ready, &recovery, &output, &production);
        assert!(!next.idr && !next.skip);
        assert_eq!(next.bitrate, Some(12_000));
        assert_eq!(next.references, Some(STAMP));

        requests.send(EncoderControl::Idr)?;
        let keyframe = pump.controls(&ready, &recovery, &output, &production);
        assert!(keyframe.idr && keyframe.references.is_none());
        Ok(())
    }

    #[test]
    fn a_full_output_skips_capture_and_turns_recovery_into_a_keyframe() -> Result<()> {
        let (output, sender) = crossbeam_channel::bounded(1);
        let (requests, recovery) = crossbeam_channel::bounded(4);
        let (ready, production) = (MediaReady::default(), VideoProduction::default());
        let mut pump = FramePump::new();
        pump.controls(&ready, &recovery, &output, &production);
        assert!(pump.offer(frame(true), &output, 1, &production));

        // The sender has not taken the keyframe yet.
        let waiting = pump.controls(&ready, &recovery, &output, &production);
        assert!(waiting.skip && !waiting.idr);
        requests.send(EncoderControl::InvalidateReferences(STAMP))?;
        let stale = pump.controls(&ready, &recovery, &output, &production);
        assert!(stale.skip && stale.idr && stale.references.is_none());
        assert_eq!(production.skipped_before_encode.load(Ordering::Relaxed), 2);

        // The keyframe stays owed after the output drains.
        assert!(sender.recv()?.is_key_frame);
        let recovered = pump.controls(&ready, &recovery, &output, &production);
        assert!(!recovered.skip && recovered.idr);
        Ok(())
    }

    #[test]
    fn the_answer_updates_the_bitrate_only_while_capture_runs() {
        let (ready, production) = (MediaReady::default(), VideoProduction::default());
        let mut pump = FramePump::new();
        pump.confirm(&ready, &production, Some(15_000), false, false);
        // A paused capture has no encoder to report for.
        pump.confirm(&ready, &production, None, true, true);
        assert_eq!(production.backpressure_idr.load(Ordering::Relaxed), 1);
        // The first frame a capture process delivers is a keyframe.
        let (output, _sender) = crossbeam_channel::bounded(1);
        assert!(!pump.offer(frame(false), &output, 1, &production));
        assert!(pump.offer(frame(true), &output, 1, &production));
    }
}
