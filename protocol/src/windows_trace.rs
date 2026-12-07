#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use crate::seam::{EncodedFrame, InputEvent};
use serde::{Deserialize, Serialize};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use windows_sys::{
    Win32::System::{
        Diagnostics::Etw::{EventProviderEnabled, EventRegister, EventWriteString},
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    },
    core::GUID,
};

// Process-lifetime registration. ETW controls collection in already running services.
fn provider() -> i64 {
    static HANDLE: OnceLock<i64> = OnceLock::new();
    *HANDLE.get_or_init(|| {
        let mut handle = 0;
        let guid = GUID::from_u128(0x62db8b94_39a4_4954_a32e_23c71aefe056);
        unsafe { EventRegister(&guid, None, std::ptr::null(), &mut handle) };
        handle
    })
}

pub fn record_backpressure_idr(age: Duration) {
    if unsafe { EventProviderEnabled(provider(), 4, 2) } {
        write(
            2,
            &format!("RSIDR1,{},{}", std::process::id(), age.as_micros()),
        );
    }
}

fn write(keyword: u64, message: &str) {
    let wide: Vec<_> = message.encode_utf16().chain([0]).collect();
    unsafe { EventWriteString(provider(), 4, keyword, wide.as_ptr()) };
}

/// Correlates CPU spans and deferred GPU timestamps for one capture attempt.
#[derive(Clone, Copy)]
pub struct VideoStageTrace(u64);

impl VideoStageTrace {
    pub fn begin() -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        unsafe { EventProviderEnabled(provider(), 4, 4) }
            .then(|| Self(NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    pub fn record(
        self,
        domain: &str,
        source: &str,
        backend: &str,
        outcome: &str,
        stages: impl Iterator<Item = (&'static str, Duration)>,
    ) {
        use std::fmt::Write;
        let mut row = format!(
            "RSSTAGE1,{},{},{domain},{source},{backend},{outcome}",
            std::process::id(),
            self.0
        );
        for (stage, elapsed) in stages {
            let _ = write!(row, ",{stage}={}", elapsed.as_nanos());
        }
        write(4, &row);
    }
}

/// Desktop Duplication and ETW share the host QPC across worker/service processes.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct DesktopUpdateTrace {
    worker: u32,
    frame: u64,
    present: i64,
    acquired: i64,
    accumulated: u32,
}

impl VideoStageTrace {
    pub fn desktop_update(self, present: i64, accumulated: u32) -> Option<DesktopUpdateTrace> {
        if present <= 0 {
            return None;
        }
        let acquired = clock();
        if present > acquired {
            return None;
        }
        let update = DesktopUpdateTrace {
            worker: std::process::id(),
            frame: self.0,
            present,
            acquired,
            accumulated,
        };
        update.record("acquired", acquired);
        Some(update)
    }
}

impl DesktopUpdateTrace {
    pub(crate) fn sent(self) {
        self.record("sent", clock());
    }
    fn record(self, outcome: &str, at: i64) {
        write(
            4,
            &format!(
                "RSDESKTOP1,{},{},{outcome},{},{},{},{},{}",
                self.worker,
                self.frame,
                self.present,
                self.acquired,
                at,
                frequency(),
                self.accumulated
            ),
        );
    }
}

/// Sampled only when the queue keyword is enabled in ETW.
#[derive(Clone, Copy)]
pub struct VideoQueueTrace {
    generation: u64,
    sequence: u64,
    tick: Instant,
    ready: Instant,
    enqueue: Instant,
    bytes: usize,
    depth: usize,
    key: bool,
}
impl VideoQueueTrace {
    pub fn begin(generation: u64, frame: &EncodedFrame, depth: usize) -> Option<Self> {
        if !unsafe { EventProviderEnabled(provider(), 4, 2) } {
            return None;
        }
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        Some(Self {
            generation,
            sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
            tick: frame.capture_ts,
            ready: frame.ready_ts,
            enqueue: frame.queued_ts,
            bytes: frame.data.len(),
            depth,
            key: frame.is_key_frame,
        })
    }

    pub fn record(self, outcome: &'static str) {
        let now = Instant::now();
        write(
            2,
            &format!(
                "RSQUEUE2,{},{},{outcome},{},{},{},{},{},{},{}",
                self.generation,
                self.sequence,
                self.bytes,
                u8::from(self.key),
                self.depth,
                (now - self.tick).as_micros(),
                (now - self.enqueue).as_micros(),
                (self.ready - self.tick).as_micros(),
                (self.enqueue - self.ready).as_micros()
            ),
        );
    }
}

fn clock() -> i64 {
    let mut value = 0;
    unsafe { QueryPerformanceCounter(&mut value) };
    value
}

fn frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut value = 0;
        unsafe { QueryPerformanceFrequency(&mut value) };
        value
    })
}

/// QPC has a common origin for the capture worker and network service.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct FrameClock {
    worker_qpc: i64,
    source_age_us: u64,
    ready_age_us: u64,
}
impl FrameClock {
    pub fn sample(frame: &EncodedFrame) -> Self {
        let worker_qpc = clock();
        let now = Instant::now();
        Self {
            worker_qpc,
            source_age_us: (now - frame.capture_ts).as_micros() as u64,
            ready_age_us: (now - frame.ready_ts).as_micros() as u64,
        }
    }
    pub fn instants(self) -> (Instant, Instant) {
        let ticks = clock().saturating_sub(self.worker_qpc).max(0) as u64;
        let ipc = Duration::from_secs_f64(ticks as f64 / frequency() as f64);
        let now = Instant::now();
        let worker = now.checked_sub(ipc).unwrap_or(now);
        (
            worker
                .checked_sub(Duration::from_micros(self.source_age_us))
                .unwrap_or(worker),
            worker
                .checked_sub(Duration::from_micros(self.ready_age_us))
                .unwrap_or(worker),
        )
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Class {
    Press,
    Release,
    Motion,
    Scroll,
    Controller,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct InputTrace {
    generation: u64,
    sequence: u64,
    received: i64,
    protocol_depth: usize,
    pub service_depth: usize,
    class: Class,
}

impl InputTrace {
    pub(crate) fn begin(event: &InputEvent, generation: u64, depth: usize) -> Option<Self> {
        if !unsafe { EventProviderEnabled(provider(), 4, 1) } {
            return None;
        }
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        use InputEvent::*;
        let sample = Self {
            received: clock(),
            generation,
            sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
            protocol_depth: depth,
            service_depth: 0,
            class: match event {
                KeyDown { .. } | MouseButtonDown { .. } => Class::Press,
                KeyUp { .. } | MouseButtonUp { .. } => Class::Release,
                MouseMoveRelative { .. } | MouseMoveAbsolute { .. } => Class::Motion,
                ScrollHorizontal { .. } | ScrollVertical { .. } => Class::Scroll,
                _ => Class::Controller,
            },
        };
        sample.record("received");
        Some(sample)
    }

    pub fn record(self, outcome: &'static str) {
        let finished = clock();
        let hz = frequency();
        let class = match self.class {
            Class::Press => "press",
            Class::Release => "release",
            Class::Motion => "motion",
            Class::Scroll => "scroll",
            Class::Controller => "controller",
        };
        let data = format!(
            "RSINPUT1,{},{},{class},{},{finished},{hz},{},{},{outcome}",
            self.generation, self.sequence, self.received, self.protocol_depth, self.service_depth
        );
        write(1, &data);
    }
}
