use super::*;
use rustyshine_protocol::seam::{DesktopUpdateTrace, VideoStageTrace};

// The discriminants index the per-frame duration and name arrays.
#[derive(Clone, Copy)]
#[repr(u32)]
pub(crate) enum Stage {
    Cursor,
    Convert,
    NvMap,
    NvSubmit,
    NvLock,
    BitstreamCopy,
    Backend,
    DxgiAcquire,
    Copy,
    Compare,
    Pointer,
    Gdi,
    DxgiRelease,
    NvUnlock,
    NvUnmap,
    IdlePolicy,
    NvPending,
}
use Stage::*;
const NAMES: &[&str] = &[
    "cursor",
    "convert_nv12",
    "nvenc_map",
    "nvenc_submit",
    "nvenc_lock",
    "bitstream_copy",
    "other_encoder",
    "dxgi_acquire",
    "desktop_copy",
    "change_check",
    "pointer_update",
    "gdi_capture",
    "dxgi_release",
    "nvenc_unlock",
    "nvenc_unmap",
    "idle_policy",
    "nvenc_pending",
];
const GPU_STAGES: [Stage; 3] = [Copy, Cursor, Convert];

#[derive(Clone, Copy)]
struct Labels {
    trace: VideoStageTrace,
    source: &'static str,
    backend: &'static str,
    outcome: &'static str,
}

struct GpuQueries {
    ctx: ID3D11DeviceContext,
    disjoint: ID3D11Query,
    spans: [(ID3D11Query, ID3D11Query); 3],
    used: [bool; 3],
    pending: Option<Labels>,
}
impl GpuQueries {
    fn new(ctx: &ID3D11DeviceContext) -> Result<Self> {
        // SAFETY: the context is live and the call returns its device.
        let dev = unsafe { ctx.GetDevice()? };
        let query = |kind| -> Result<_> {
            let mut q = None;
            // SAFETY: the query descriptor is a local and the query out-parameter is owned once the
            // call returns.
            unsafe {
                dev.CreateQuery(
                    &D3D11_QUERY_DESC {
                        Query: kind,
                        MiscFlags: 0,
                    },
                    Some(&mut q),
                )?
            };
            q.context("Missing D3D11 timing query")
        };
        let pair =
            || -> Result<_> { Ok((query(D3D11_QUERY_TIMESTAMP)?, query(D3D11_QUERY_TIMESTAMP)?)) };
        Ok(Self {
            ctx: ctx.clone(),
            disjoint: query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            spans: [pair()?, pair()?, pair()?],
            used: [false; 3],
            pending: None,
        })
    }

    fn mark(&mut self, stage: Stage, begin: bool) {
        let idx = match stage {
            Copy => 0,
            Cursor => 1,
            Convert => 2,
            _ => return,
        };
        let (start, end) = &self.spans[idx];
        // SAFETY: the queries belong to this context.
        unsafe { self.ctx.End(if begin { start } else { end }) };
        self.used[idx] = !begin;
    }

    // windows-rs maps S_FALSE to success; GetData must distinguish data still pending.
    fn read<T: Default>(&self, query: &ID3D11Query) -> Result<Option<T>> {
        let mut data = T::default();
        // SAFETY: GetData writes at most `size_of::<T>()` bytes into `data`; the callers read u64
        // timestamps and the disjoint structure, which any bytes make valid.
        let hr = unsafe {
            (self.ctx.vtable().GetData)(
                self.ctx.as_raw(),
                query.as_raw(),
                (&raw mut data).cast(),
                size_of::<T>() as u32,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            )
        };
        hr.ok()?;
        Ok((hr.0 == 0).then_some(data))
    }

    fn collect(&mut self) -> Result<()> {
        let Some(labels) = self.pending else {
            return Ok(());
        };
        let Some(clock) = self.read::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>(&self.disjoint)? else {
            return Ok(());
        };
        if !clock.Disjoint.as_bool() && clock.Frequency != 0 {
            let mut elapsed = [None; 3];
            for (i, (start, end)) in self.spans.iter().enumerate() {
                if self.used[i] {
                    let (Some(a), Some(b)) = (self.read::<u64>(start)?, self.read::<u64>(end)?)
                    else {
                        return Ok(());
                    };
                    elapsed[i] = b
                        .checked_sub(a)
                        .map(|n| Duration::from_secs_f64(n as f64 / clock.Frequency as f64));
                }
            }
            let stages = GPU_STAGES
                .into_iter()
                .zip(elapsed)
                .filter_map(|(s, d)| Some((NAMES[s as usize], d?)));
            labels
                .trace
                .record("gpu", labels.source, labels.backend, labels.outcome, stages);
        }
        self.pending = None;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct StageProfiler {
    gpu: Option<Box<GpuQueries>>,
    unsupported: bool,
    sample_index: u8,
}

impl StageProfiler {
    pub(crate) fn begin(&mut self, ctx: &ID3D11DeviceContext) -> Option<FrameStages> {
        let Some(trace) = VideoStageTrace::begin() else {
            if self.gpu.is_some() || self.unsupported {
                *self = Self::default();
            }
            return None;
        };
        let sample_gpu = self.sample_index == 0 && !self.unsupported;
        self.sample_index = (self.sample_index + 1) % 8;
        let mut gpu = None;
        if sample_gpu {
            let available = (|| -> Result<bool> {
                if self.gpu.is_none() {
                    self.gpu = Some(Box::new(GpuQueries::new(ctx)?));
                }
                let q = self.gpu.as_mut().unwrap();
                q.collect()?;
                Ok(q.pending.is_none())
            })();
            match available {
                Ok(true) => {
                    gpu = self.gpu.take();
                    let q = gpu.as_mut().unwrap();
                    q.used = [false; 3];
                    // SAFETY: the disjoint query belongs to this context.
                    unsafe { q.ctx.Begin(&q.disjoint) };
                }
                Ok(false) => (),
                Err(e) => {
                    tracing::debug!("D3D11 timing unavailable: {e:#}");
                    self.unsupported = true;
                    self.gpu = None;
                }
            }
        }
        Some(FrameStages {
            desktop_update: None,
            trace,
            gpu,
            start: Instant::now(),
            cpu: [None; NAMES.len()],
        })
    }

    pub(crate) fn finish(
        &mut self,
        mut sample: FrameStages,
        source: &'static str,
        backend: &'static str,
        outcome: &'static str,
        source_to_ready: Option<Duration>,
    ) {
        self.end_gpu(&mut sample, source, backend, outcome);
        let stages = NAMES
            .iter()
            .copied()
            .zip(sample.cpu)
            .filter_map(|(name, d)| Some((name, d?)))
            .chain(source_to_ready.map(|d| ("source_to_ready", d)));
        sample.trace.record("cpu", source, backend, outcome, stages);
    }
    pub(crate) fn end_gpu(
        &mut self,
        sample: &mut FrameStages,
        source: &'static str,
        backend: &'static str,
        outcome: &'static str,
    ) {
        if let Some(mut q) = sample.gpu.take() {
            // SAFETY: the disjoint query belongs to this context.
            unsafe { q.ctx.End(&q.disjoint) };
            q.pending = Some(Labels {
                trace: sample.trace,
                source,
                backend,
                outcome,
            });
            self.gpu = Some(q);
        }
    }
}

pub(crate) struct FrameStages {
    pub(super) desktop_update: Option<DesktopUpdateTrace>,
    trace: VideoStageTrace,
    gpu: Option<Box<GpuQueries>>,
    start: Instant,
    cpu: [Option<Duration>; NAMES.len()],
}
impl FrameStages {
    pub(super) fn acquired(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO) {
        self.desktop_update = self
            .trace
            .desktop_update(info.LastPresentTime, info.AccumulatedFrames);
    }

    pub(crate) fn record_pending(&mut self, duration: Duration) {
        self.cpu[NvPending as usize] = Some(duration);
    }

    pub(super) fn prepared(&self) -> bool {
        self.cpu[Convert as usize].is_some()
    }

    fn mark(&mut self, stage: Stage, begin: bool) {
        if begin {
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.mark(stage, true);
            }
            self.start = Instant::now();
        } else {
            *self.cpu[stage as usize].get_or_insert(Duration::ZERO) += self.start.elapsed();
            if let Some(gpu) = self.gpu.as_mut() {
                gpu.mark(stage, false);
            }
        }
    }
    // Stages are sequential and non-overlapping within a capture attempt.
    #[inline]
    pub(crate) fn measure<T>(sample: Option<&mut Self>, stage: Stage, f: impl FnOnce() -> T) -> T {
        let Some(sample) = sample else { return f() };
        sample.mark(stage, true);
        let result = f();
        sample.mark(stage, false);
        result
    }
}
