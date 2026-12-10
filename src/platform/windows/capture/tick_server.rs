//! The capture process's side of a tick, for the console worker and for the portable
//! host's GPU child alike: apply what the host asks, capture when the frame is due, and
//! answer.
//!
//! The stream's clock lives here. An encoder that paces itself (asynchronous NVENC)
//! waits for its own tick; every other tick waits for [`TickClock`]. The host sends the
//! next request as soon as it has an answer, so no wake-up of another process stands
//! between the tick and the capture.
use super::{
    phase,
    tick::{CaptureReply, CaptureTick, lag_micros},
    video,
};
use anyhow::{Result, bail};
use rustyshine_protocol::seam::{
    EncodedFrame, FrameClock, GamepadFeedback, GamepadFeedbackSink, VideoStreamContext,
};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, SetEvent,
        SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
    },
};

const REOPEN_RETRY: Duration = Duration::from_millis(200);
/// How often a paused capture checks the desktop again.
const PAUSE_RECHECK: Duration = Duration::from_millis(200);
/// A wait longer than any tick means the timer is broken.
const WAIT_LIMIT_MS: u32 = 2_000;

/// Gamepad effects the console worker hands to the network service. An effect wakes a
/// tick that waits for its clock, so it leaves at once instead of with the next frame.
pub(in crate::platform::windows) struct FeedbackWake {
    sink: GamepadFeedbackSink,
    event: Arc<OwnedHandle>,
}

impl FeedbackWake {
    pub fn new() -> Result<Self> {
        // SAFETY: an unnamed auto-reset event; OwnedHandle closes it.
        let event = Arc::new(unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0)
        });
        let signal = Arc::clone(&event);
        let sink = GamepadFeedbackSink::notifying(move || {
            // SAFETY: the closure keeps the event alive.
            if let Err(error) = unsafe { SetEvent(HANDLE(signal.as_raw_handle())) } {
                tracing::debug!("Gamepad feedback will wait for the next frame: {error}");
            }
        });
        Ok(Self { sink, event })
    }

    /// The sink the desktop's gamepads report their effects to.
    pub fn sink(&self) -> GamepadFeedbackSink {
        self.sink.clone()
    }

    fn pending(&self) -> bool {
        !self.sink.is_empty()
    }

    fn take(&self) -> Vec<GamepadFeedback> {
        std::iter::from_fn(|| self.sink.pop()).collect()
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }
}

/// The stream's clock for the ticks the encoder does not pace itself: a synchronous
/// encoder, a skipped tick, a capture being opened again.
struct TickClock {
    period: Duration,
    due: Instant,
    timer: OwnedHandle,
}

impl TickClock {
    fn new(fps: u32) -> Result<Self> {
        // SAFETY: an unnamed high-resolution timer; OwnedHandle closes it.
        let timer = unsafe {
            OwnedHandle::from_raw_handle(
                CreateWaitableTimerExW(
                    None,
                    None,
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS.0,
                )?
                .0,
            )
        };
        Ok(Self {
            period: Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
            due: Instant::now(),
            timer,
        })
    }

    /// Wait until the tick is due. `true` when an effect for the client came first.
    fn wait(&self, wake: Option<&FeedbackWake>) -> Result<bool> {
        self.wait_until(self.due, wake)
    }

    /// A tick that is due goes now, and its answer takes the waiting effects along.
    fn wait_until(&self, until: Instant, wake: Option<&FeedbackWake>) -> Result<bool> {
        let timer = HANDLE(self.timer.as_raw_handle());
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            if wake.is_some_and(FeedbackWake::pending) {
                return Ok(true);
            }
            let ticks = -(left.as_nanos().div_ceil(100) as i64);
            // SAFETY: the timer and the event stay owned for the whole wait.
            let result = unsafe {
                SetWaitableTimer(timer, &ticks, 0, None, None, false)?;
                match wake {
                    Some(wake) => {
                        WaitForMultipleObjects(&[timer, wake.handle()], false, WAIT_LIMIT_MS)
                    }
                    None => WaitForSingleObject(timer, WAIT_LIMIT_MS),
                }
            };
            match result {
                WAIT_OBJECT_0 => return Ok(false),
                // The event: the loop looks whether an effect is still waiting. One that
                // already left with the last answer leaves the tick to its clock.
                result if wake.is_some() && result.0 == WAIT_OBJECT_0.0 + 1 => {}
                WAIT_TIMEOUT => bail!("The capture clock stopped"),
                _ => return Err(windows::core::Error::from_thread().into()),
            }
        }
    }

    /// The tick that ran sets when the next one is due. After a tick the encoder paced
    /// itself the next may go at once. Otherwise the clock keeps the stream's FPS: a late
    /// tick does not push the next ones back, and after a stall the clock restarts from
    /// now instead of catching up with a burst. `presented` is when DWM composed the
    /// update the tick took, for "capture by composition": the clock moves toward just
    /// after each composition.
    /// Encode on arrival: the next tick starts waiting for the desktop update 7/8 of a period
    /// after this frame. The frame rate stays the stream's, the phase follows the game.
    fn after_arrival(&mut self, now: Instant) {
        self.due = now + self.period - self.period / 8;
    }

    /// How long a tick that encodes on arrival waits for the update: until one and a half
    /// periods after the last frame, then the frame repeats. A still desktop sends two
    /// frames in three periods, a game that renders at the stream's rate every one.
    fn arrival_window(&self) -> Duration {
        self.period * 5 / 8
    }

    fn advance(&mut self, now: Instant, paced_by_encoder: bool, presented: Option<Instant>) {
        if paced_by_encoder {
            self.due = now;
            return;
        }
        let mut next = self.due + self.period;
        if let Some(presented) = presented {
            next = phase::phase_corrected(next, self.due, presented, self.period);
        }
        self.due = next.max(now);
    }
}

/// Retry state after a capture error. Each distinct failure is logged once.
#[derive(Default)]
struct Reopen {
    retry_at: Option<Instant>,
    failures: u32,
    logged: String,
}

impl Reopen {
    fn pending(&self) -> bool {
        self.retry_at.is_some()
    }
    fn due(&self) -> bool {
        self.retry_at.is_some_and(|at| Instant::now() >= at)
    }
    /// Record a reopen result. Return true once capture works again.
    fn attempt(&mut self, result: Result<()>) -> bool {
        match result {
            Ok(()) => {
                if self.failures > 0 {
                    tracing::info!("Capture recovered after failed attempts: {}", self.failures);
                }
                *self = Self::default();
                true
            }
            Err(e) => {
                self.failures += 1;
                let message = format!("{e:#}");
                if message != self.logged {
                    tracing::warn!("Capture retry failed: {message}");
                    self.logged = message;
                }
                self.retry_at = Some(Instant::now() + REOPEN_RETRY);
                false
            }
        }
    }
}

/// What one tick captured.
#[derive(Default)]
struct Captured {
    frame: Option<EncodedFrame>,
    /// Capture was tried this tick.
    attempted: bool,
    backpressure_idr: bool,
}

/// What the stream allows the capture process to do.
pub(in crate::platform::windows) struct ServeOptions {
    /// The client may pick the display it watches.
    pub select_displays: bool,
    /// The client may draw the pointer itself.
    pub share_cursor: bool,
    /// Only the stream's monitor is on, so there is no other display to pick.
    pub exclusive: bool,
    /// A capture that fails or cannot run ends the session instead of waiting: the
    /// login desktop.
    pub fatal_errors: bool,
    /// The screen as the panel and the log name it, sent with each keyframe.
    pub label: Option<String>,
}

/// The capture source, backend, pacing and encoder input, logged when any changes.
type CaptureMode = (&'static str, &'static str, bool, bool, &'static str);

pub(in crate::platform::windows) struct TickServer {
    pub capture: video::Capture,
    stream: VideoStreamContext,
    options: ServeOptions,
    clock: TickClock,
    /// The client has not been told the current list of displays.
    displays_changed: bool,
    /// The next frame must be a keyframe.
    first: bool,
    /// Capture was interrupted: answers say paused until a keyframe.
    awaiting_recovery_frame: bool,
    /// Why capture is paused, as last logged. Empty while it runs.
    pause_logged: String,
    reopen: Reopen,
    last_mode: Option<CaptureMode>,
    /// This frame period already answered an effect early. More effects wait for the
    /// frame, so a game that rumbles without pause cannot crowd out capture.
    answered_early: bool,
}

impl TickServer {
    pub fn new(
        capture: video::Capture,
        stream: &VideoStreamContext,
        options: ServeOptions,
    ) -> Result<Self> {
        Ok(Self {
            capture,
            stream: stream.clone(),
            clock: TickClock::new(stream.fps)?,
            displays_changed: options.select_displays,
            options,
            first: true,
            awaiting_recovery_frame: false,
            pause_logged: String::new(),
            reopen: Reopen::default(),
            last_mode: None,
            answered_early: false,
        })
    }

    /// Apply what the tick asks besides a frame: the display to watch, who draws the
    /// pointer, input activity and the bitrate.
    pub fn apply(&mut self, tick: &mut CaptureTick) {
        if let Some(id) = tick.pending.display.take()
            && self.options.select_displays
            && !self.options.exclusive
        {
            match video::display_by_id(id)
                .map(|name| self.capture.switch_output(&name, &self.stream))
            {
                Some(Ok(())) => self.first = true,
                Some(Err(error)) => tracing::warn!("Switching the display: {error:#}"),
                None => tracing::warn!("Display {id} is no longer connected"),
            }
            self.displays_changed = true;
        }
        if let Some(client_draws) = tick.pending.cursor_mode.take()
            && self.options.share_cursor
        {
            self.capture.set_client_cursor(client_draws);
        }
        if tick.input_active {
            self.capture.input_activity();
        }
        if let Some(kbps) = tick.bitrate {
            self.capture.set_bitrate(kbps);
        }
    }

    /// The displays around the stream changed, for example the others went dark: start
    /// the picture over and tell the client the new list.
    pub fn displays_rearranged(&mut self) {
        self.first = true;
        self.awaiting_recovery_frame = true;
        self.displays_changed = self.options.select_displays;
    }

    /// The desktop cannot be captured now, for example behind a UAC prompt. The owner's
    /// desktop waits and says so; the login desktop ends the session. Gamepad effects
    /// still leave at once.
    pub fn pause(
        &mut self,
        tick: &CaptureTick,
        error: anyhow::Error,
        wake: Option<&FeedbackWake>,
    ) -> Result<CaptureReply> {
        if self.options.fatal_errors {
            return Err(error);
        }
        let message = format!("{error:#}");
        if message != self.pause_logged {
            tracing::warn!("Capture paused: {message}");
            self.pause_logged = message;
        }
        self.first |= tick.idr || tick.references.is_some();
        self.awaiting_recovery_frame = true;
        self.clock
            .wait_until(Instant::now() + PAUSE_RECHECK, wake)?;
        Ok(CaptureReply {
            feedback: wake.map(FeedbackWake::take).unwrap_or_default(),
            ..CaptureReply::paused()
        })
    }

    /// The desktop can be captured: say so once after a pause.
    pub fn resume(&mut self) {
        if !self.pause_logged.is_empty() {
            tracing::info!("Capture resumed");
            self.pause_logged.clear();
            self.first = true;
        }
    }

    /// Capture the frame the tick asks for when it is due, and the answer to send with
    /// it. A gamepad effect that comes while the tick waits for its clock is answered at
    /// once, without a frame, once per frame period; the host asks again right away. An
    /// encoder that paces itself takes the effects along with its frames.
    pub fn serve(
        &mut self,
        tick: &CaptureTick,
        wake: Option<&FeedbackWake>,
    ) -> Result<(CaptureReply, Option<EncodedFrame>)> {
        let capturing = !tick.skip_video && !self.reopen.pending();
        if capturing {
            // Taken before the wait, so an answer cut short keeps the client's request.
            self.first = self.first
                || tick.idr
                || tick
                    .references
                    .is_some_and(|stamp| !self.capture.invalidate_references(stamp));
        }
        let paced_by_encoder = capturing && self.capture.internally_paced();
        if !paced_by_encoder && self.clock.wait(wake.filter(|_| !self.answered_early))? {
            self.answered_early = true;
            let reply = self.reply(&Captured::default(), wake);
            return Ok((reply, None));
        }
        self.answered_early = false;
        let on_arrival = capturing && self.capture.encodes_on_arrival();
        if on_arrival {
            self.capture.wait_for_frame(self.clock.arrival_window());
        }
        let captured = self.capture_frame(tick)?;
        let reply = self.reply(&captured, wake);
        if reply.key {
            self.first = false;
            self.awaiting_recovery_frame = false;
        }
        let presented = captured
            .frame
            .as_ref()
            .filter(|_| self.capture.follows_present())
            .and_then(|frame| frame.capture_ts.checked_sub(frame.present_lag?));
        if on_arrival && captured.attempted {
            self.clock.after_arrival(Instant::now());
        } else {
            self.clock.advance(
                Instant::now(),
                paced_by_encoder && captured.attempted && !self.reopen.pending(),
                presented,
            );
        }
        Ok((reply, captured.frame))
    }

    /// The capture source, backend, pacing and encoder input, once each time they change.
    pub fn mode_change(&mut self) -> Option<String> {
        let source = self.capture.source_name();
        let input = self.capture.encoder_input_name();
        let asynchronous = self.capture.internally_paced();
        let arrival = self.capture.encodes_on_arrival();
        let mode = (
            source,
            self.capture.backend.name(),
            asynchronous,
            arrival,
            input,
        );
        if self.last_mode == Some(mode) {
            return None;
        }
        self.last_mode = Some(mode);
        let arrival = if arrival { ", on arrival" } else { "" };
        Some(format!(
            "{source}, {}, async={asynchronous}{arrival}, input={input}",
            self.capture.backend
        ))
    }

    fn capture_frame(&mut self, tick: &CaptureTick) -> Result<Captured> {
        let mut attempted = true;
        let mut backpressure_idr = false;
        let frame = if tick.skip_video {
            self.capture.backpressured();
            None
        } else if self.reopen.pending() {
            // Keep the selected monitor, running game and input route alive across a
            // mode switch or a lost duplication. Retry at most every 200 ms.
            attempted = self.reopen.due();
            if attempted && self.reopen.attempt(self.capture.reopen(&self.stream)) {
                self.reopened();
            }
            None
        } else {
            match self.capture.next(self.first) {
                Ok(frame) => frame,
                Err(error) if self.options.fatal_errors => return Err(error),
                Err(error) => {
                    tracing::warn!("Capture: {error:#}");
                    self.awaiting_recovery_frame = true;
                    backpressure_idr = self.capture.take_backpressure_idr();
                    if self.reopen.attempt(self.capture.reopen(&self.stream)) {
                        self.reopened();
                    }
                    None
                }
            }
        };
        backpressure_idr |= self.capture.take_backpressure_idr();
        Ok(Captured {
            frame,
            attempted,
            backpressure_idr,
        })
    }

    /// A capture opened again may show another mode: a keyframe and the display list.
    fn reopened(&mut self) {
        self.first = true;
        self.displays_changed = self.options.select_displays;
    }

    /// The answer to a tick. What changes rarely travels only with a keyframe.
    fn reply(&mut self, captured: &Captured, wake: Option<&FeedbackWake>) -> CaptureReply {
        let frame = captured.frame.as_ref();
        let key = frame.is_some_and(|f| f.is_key_frame);
        CaptureReply {
            applied_bitrate: self.capture.applied_bitrate(),
            reference: frame.and_then(|f| f.reference),
            desktop_trace: frame.and_then(|f| f.desktop_trace),
            timing: frame.map(FrameClock::sample),
            encoder: key.then(|| self.capture.backend.name().to_owned()),
            nvenc_input: self
                .capture
                .nvenc_input_name()
                .filter(|_| key)
                .map(str::to_owned),
            nvenc_nv12: self.capture.nvenc_nv12_path().filter(|_| key),
            present_lag_us: frame.and_then(|f| f.present_lag).map(lag_micros),
            hdr: self.capture.hdr_metadata().filter(|_| key),
            screen: key.then(|| self.options.label.clone()).flatten(),
            input_bounds: key.then(|| {
                let r = self.capture.bounds();
                [r.left, r.top, r.right, r.bottom]
            }),
            key,
            updated: frame.is_some_and(|f| f.desktop_updated),
            backpressure_idr: captured.backpressure_idr,
            paused: self.reopen.pending() || (self.awaiting_recovery_frame && !key),
            feedback: wake.map(FeedbackWake::take).unwrap_or_default(),
            clipboard: None,
            displays: std::mem::take(&mut self.displays_changed).then(|| {
                video::stream_displays(self.capture.output_name(), self.options.exclusive)
            }),
            cursor: self
                .options
                .share_cursor
                .then(|| self.capture.take_cursor_update())
                .flatten(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(due: Instant) -> Result<TickClock> {
        let mut clock = TickClock::new(120)?;
        clock.due = due;
        Ok(clock)
    }

    #[test]
    fn the_clock_keeps_an_absolute_cadence_and_restarts_after_a_stall() -> Result<()> {
        let start = Instant::now();
        let mut clock = clock(start)?;
        let period = clock.period;
        clock.due = start + period;
        // The tick ran 4 ms late: the next one is still a period after it was due.
        clock.advance(start + period + Duration::from_millis(4), false, None);
        assert_eq!(clock.due, start + period * 2);
        // A stall longer than a frame restarts the clock instead of bursting.
        let stalled = start + period * 5;
        clock.advance(stalled, false, None);
        assert_eq!(clock.due, stalled);
        // After a tick the encoder paced, the next may go at once.
        let paced = stalled + Duration::from_millis(1);
        clock.advance(paced, true, None);
        assert_eq!(clock.due, paced);
        Ok(())
    }

    #[test]
    fn the_clock_moves_toward_the_composition() -> Result<()> {
        let start = Instant::now();
        let mut clock = clock(start)?;
        // Composed 4 ms before the tick: the next one comes a quarter of 3.5 ms earlier.
        clock.advance(start, false, Some(start - Duration::from_millis(4)));
        assert_eq!(start + clock.period - clock.due, Duration::from_micros(875));
        Ok(())
    }

    #[test]
    fn a_clock_that_encodes_on_arrival_follows_the_frames() -> Result<()> {
        let start = Instant::now();
        let mut clock = clock(start)?;
        clock.after_arrival(start);
        let wait_from = clock.due - start;
        assert_eq!(wait_from, clock.period - clock.period / 8);
        // The update is waited for until one and a half periods after the last frame.
        let wait_until = wait_from + clock.arrival_window();
        let half_more = clock.period * 3 / 2;
        assert!(wait_until.abs_diff(half_more) < Duration::from_micros(1));
        Ok(())
    }

    #[test]
    fn a_waiting_tick_ends_when_due_or_when_an_effect_comes() -> Result<()> {
        let wake = FeedbackWake::new()?;
        let start = Instant::now();
        let clock = clock(start + Duration::from_millis(5))?;
        assert!(!clock.wait(Some(&wake))?);
        assert!(start.elapsed() >= Duration::from_millis(5));

        let clock = self::clock(Instant::now() + Duration::from_secs(1))?;
        let sink = wake.sink();
        let effect = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            sink.send(GamepadFeedback::Rumble {
                index: 0,
                low: 9,
                high: 0,
            });
        });
        let waited = Instant::now();
        assert!(clock.wait(Some(&wake))?);
        assert!(waited.elapsed() < Duration::from_millis(500));
        effect.join().unwrap();
        assert_eq!(wake.take().len(), 1);
        // The event of an effect that already left with an answer does not cut the
        // next wait short.
        wake.sink().send(GamepadFeedback::Rumble {
            index: 0,
            low: 0,
            high: 0,
        });
        assert_eq!(wake.take().len(), 1);
        let clock = self::clock(Instant::now() + Duration::from_millis(30))?;
        let waited = Instant::now();
        assert!(!clock.wait(Some(&wake))?);
        assert!(waited.elapsed() >= Duration::from_millis(30));
        Ok(())
    }
}
