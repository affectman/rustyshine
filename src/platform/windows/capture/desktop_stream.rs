//! The portable host's stream: capture in a child process that owns the GPU, audio
//! and input in this one.
use super::{frame_pump::FramePump, portable_capture};
use crate::platform::{
    ActiveStream, StreamControl, StreamIo, StreamScreen,
    windows::{display::Screen, extensions, input, sound},
};
use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use rustyshine_protocol::seam::*;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct DesktopStream {
    encoder: String,
    capture: Option<portable_capture::Process>,
    input: input::Input,
    activity: Option<input::activity::InputActivity>,
    stop: Arc<AtomicBool>,
    handles: Vec<thread::JoinHandle<()>>,
    control: StreamControl,
    started: Instant,
    progress: Arc<Mutex<Instant>>,
    display_ready: bool,
}
/// A capture process that delivers nothing for this long is given up.
pub(super) const CAPTURE_TIMEOUT: Duration = Duration::from_secs(12);

impl ActiveStream for DesktopStream {
    fn encoder(&self) -> &str {
        &self.encoder
    }
    fn input(&mut self, event: ReceivedInput) {
        if self.control.cancel.load(Ordering::Acquire) {
            return;
        }
        if let Some(activity) = &mut self.activity {
            activity.observe(&event.event);
        }
        self.input.deliver(event);
    }

    fn poll_display(&mut self, screen: &Screen) {
        if self.control.cancel.load(Ordering::Acquire) {
            return;
        }
        if let Err(error) = screen.check_lease() {
            self.control.fail(format!("{error:#}"));
            return;
        }
        if self.progress.lock().unwrap().elapsed() >= CAPTURE_TIMEOUT {
            self.control
                .fail("Capture stopped delivering frames".into());
            return;
        }
        if !self.display_ready {
            if self.control.ready.video_sent_since(self.started) {
                if let Err(error) = screen.engage_exclusive() {
                    self.control.fail(format!("Preparing monitors: {error:#}"));
                } else {
                    self.display_ready = true;
                    if screen.is_exclusive() {
                        self.control.ready.request_keyframe();
                    }
                }
            } else if self.started.elapsed() >= CAPTURE_TIMEOUT {
                self.control
                    .fail("The first keyframe was not sent to the client".into());
            }
        }
    }
}
impl Drop for DesktopStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.input.release_held();
        drop(self.capture.take());
        let deadline = Instant::now() + Duration::from_millis(250);
        for handle in self.handles.drain(..) {
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                if handle.join().is_err() {
                    tracing::error!("The desktop capture thread crashed");
                }
            } else {
                tracing::warn!("The desktop thread did not end before the displays were restored");
            }
        }
    }
}
impl StreamScreen for Screen {
    fn name(&self) -> &str {
        &self.name
    }
    fn restore(&mut self) -> Result<()> {
        self.restore_displays()
    }
    fn start(
        &mut self,
        video: &VideoStreamContext,
        _endpoint: &str,
        io: StreamIo,
    ) -> Result<Box<dyn ActiveStream>> {
        let started = Instant::now();
        let select_displays =
            io.extensions.mask & rustyshine_protocol::extensions::DISPLAY_SELECT != 0;
        let setup = portable_capture::Setup {
            target: self.capture_target(),
            stream: video.clone(),
            select_displays,
            exclusive: self.is_exclusive(),
            share_cursor: io.extensions.mask & rustyshine_protocol::extensions::CLIENT_CURSOR != 0,
        };
        let (process, capture, format) =
            portable_capture::Process::open(setup, &io.control.cancel)?;
        let encoder = format.encoder.clone();
        let bounds = input::Bounds::new(format.bounds()).with_frame(video.width, video.height);
        let to_client = io.extensions.to_client.clone();
        publish_format(format, &io.control, &bounds, &to_client);
        let input = input::Input::new_console(bounds.clone(), io.feedback, io.force_xbox);
        let stop = Arc::new(AtomicBool::new(false));
        let video_stop = stop.clone();
        let video = video.clone();
        let control = io.control.clone();
        let video_control = control.clone();
        let progress = Arc::new(Mutex::new(Instant::now()));
        let video_progress = progress.clone();
        let activity =
            input::activity::InputActivity::new(video.idle_policy.is_some(), &control.input_active);
        let (select_tx, select_rx) = crossbeam_channel::bounded(4);
        let (cursor_tx, cursor_rx) = crossbeam_channel::bounded(4);
        let extension_worker = extensions::serve_local(
            io.extensions,
            io.microphone_output,
            extensions::CaptureRequests {
                select_display: select_tx,
                cursor_mode: cursor_tx,
            },
            stop.clone(),
        );
        let video_worker = crate::platform::spawn_named("stream-video", move || {
            if let Err(e) = video_loop(
                capture,
                video,
                io.video,
                io.recovery,
                &video_stop,
                &video_control,
                &bounds,
                CaptureRequests {
                    select: select_rx,
                    cursor_mode: cursor_rx,
                },
                to_client,
                &video_progress,
            ) && !video_stop.load(Ordering::Acquire)
                && !video_control.cancel.load(Ordering::Acquire)
            {
                video_control.fail(format!("{e:#}"));
            }
        });
        let audio_stop = stop.clone();
        let audio_worker = crate::platform::spawn_named("stream-audio", move || {
            sound::follow_output(
                || io.audio_settings.current(),
                io.play_audio_on_host,
                io.audio_layout,
                &audio_stop,
                |bytes| sound::forward_pcm(bytes, &io.audio, &io.audio_metrics, io.audio_layout),
                |name, error| io.control.audio_capture(name, error),
            );
        });
        Ok(Box::new(DesktopStream {
            encoder,
            capture: Some(process),
            input,
            activity,
            stop,
            handles: [video_worker, audio_worker]
                .into_iter()
                .chain(extension_worker)
                .collect(),
            control,
            started,
            progress,
            display_ready: false,
        }))
    }
}

fn publish_format(
    format: portable_capture::Format,
    control: &StreamControl,
    bounds: &input::Bounds,
    to_client: &HostUpdates,
) {
    bounds.set(format.bounds());
    *control.telemetry.encoder.lock().unwrap() = format.encoder;
    *control.telemetry.nvenc_input.lock().unwrap() = format.nvenc_input;
    *control.telemetry.nvenc_nv12.lock().unwrap() = format.nvenc_nv12;
    if let Some(metadata) = format.hdr {
        control.publish_hdr(metadata);
    }
    if let Some(displays) = format.displays {
        let _ = to_client.try_send(HostMessage::Displays(displays));
    }
}

/// The client's requests to the capture loop.
struct CaptureRequests {
    select: Receiver<u32>,
    cursor_mode: Receiver<bool>,
}

#[allow(clippy::too_many_arguments)]
fn video_loop(
    mut capture: portable_capture::Connection,
    s: VideoStreamContext,
    tx: Sender<EncodedFrame>,
    control: Receiver<EncoderControl>,
    stop: &AtomicBool,
    stream: &StreamControl,
    input_bounds: &input::Bounds,
    requests: CaptureRequests,
    to_client: HostUpdates,
    progress: &Mutex<Instant>,
) -> Result<()> {
    let _raised = super::super::scheduling::raise_capture(s.experiments.realtime_threads);
    let step = Duration::from_secs_f64(1. / s.fps as f64);
    let mut next = Instant::now();
    let mut pump = FramePump::new();
    let mut last_progress = Instant::now();
    // Repeated every tick, as the service does: the capture acts on a change only.
    let mut cursor_mode = None;
    while !stop.load(Ordering::Acquire) && !stream.cancel.load(Ordering::Acquire) {
        let production = &stream.telemetry.production;
        let controls = pump.controls(&stream.ready, &control, &tx, production);
        let tick = portable_capture::Tick {
            idr: controls.idr,
            bitrate: controls.bitrate,
            references: controls.references,
            select: requests.select.try_iter().last(),
            active: !controls.skip && stream.input_active.swap(false, Ordering::Relaxed),
            skip: controls.skip,
            cursor_mode: {
                if let Some(mode) = requests.cursor_mode.try_iter().last() {
                    cursor_mode = Some(mode);
                }
                cursor_mode
            },
        };
        let (reply, frame) = capture.tick(&tick)?;
        if stop.load(Ordering::Acquire) || stream.cancel.load(Ordering::Acquire) {
            break;
        }
        if let Some(format) = reply.format {
            publish_format(format, stream, input_bounds, &to_client);
        }
        if let Some(update) = reply.cursor {
            let _ = to_client.try_send(HostMessage::Cursor(update));
        }
        pump.confirm(
            &stream.ready,
            production,
            reply.applied_bitrate,
            reply.paused,
            reply.backpressure_idr,
        );
        if reply.need_idr {
            pump.require_keyframe();
        }
        if let Some(frame) = frame {
            pump.offer(frame, &tx, stream.generation, production);
        }
        if !reply.paused && last_progress.elapsed() >= Duration::from_millis(250) {
            last_progress = Instant::now();
            *progress.lock().unwrap() = last_progress;
        }
        if reply.paced {
            next = Instant::now();
            continue;
        }
        next += step;
        let now = Instant::now();
        if next < now {
            next = now;
        } else {
            thread::sleep(next - now);
        }
    }
    Ok(())
}
