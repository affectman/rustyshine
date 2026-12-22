use super::sdk::*;
use super::{Config, NV_ENC_CODEC_HEVC_GUID, Nvenc, UnexpectedBufferedFrame, check, guid};
use crate::platform::windows::capture::ports::shader_nv12::{ShaderNv12, ShaderNv12Surface};
use crate::platform::windows::capture::video::stages::{FrameStages, Stage};
use crate::platform::windows::capture::{
    ports::{
        convert::Converter,
        cursor::{Overlay, PointerShape},
    },
    video::{EncoderOptions, stages::StageProfiler},
};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::ReferenceStamp;
use rustyshine_protocol::seam::{EncodedFrame, VideoStreamContext};
use std::{
    collections::VecDeque,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use std::{ffi::c_void, ptr};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Graphics::Dxgi::{DXGI_OUTDUPL_POINTER_POSITION, DXGI_OUTDUPL_POINTER_SHAPE_INFO},
    System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, ResetEvent,
        SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
    },
};
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

const IO_BUFFERS: usize = 4; // NVENC asynchronous mode, zero B-frames.
const MAX_PENDING: usize = 2;
const BACKPRESSURE_BUDGET_PERIODS: u32 = 3;
const DRIVER_TIMEOUT: Duration = Duration::from_secs(2);

enum InputSurface {
    Nv12(Converter),
    Nv12Shader(Box<ShaderNv12Surface>),
    Bgra(ID3D11Texture2D),
}

struct Slot {
    surface: InputSurface,
    event: OwnedHandle,
    event_registered: bool,
    input: *mut c_void,
    output: *mut c_void,
    mapped: *mut c_void,
    generation: Option<u64>,
}
impl Slot {
    fn handle(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }
    fn event_params(&self) -> NV_ENC_EVENT_PARAMS {
        event_params(&self.event)
    }
}

fn event_params(event: &OwnedHandle) -> NV_ENC_EVENT_PARAMS {
    NV_ENC_EVENT_PARAMS {
        version: RS_NV_EVENT as u32,
        completionEvent: event.as_raw_handle(),
        ..Default::default()
    }
}

struct Pending {
    slot: usize,
    submitted: Instant,
    frame: EncodedFrame,
    stages: Option<FrameStages>,
    source: &'static str,
    outcome: &'static str,
}

pub(crate) struct AsyncEncoder {
    session: Nvenc,
    slots: Vec<Slot>,
    pending: VecDeque<Pending>,
    eos_event: Option<OwnedHandle>,
    buffered_without_output: Option<usize>,
    needs_reset: bool,
    capture_timer: OwnedHandle,
    next_slot: usize,
    discontinuity: bool,
    stale_age: Option<Duration>,
    generation: u64,
    period: Duration,
    last_completion: Option<Instant>,
    service_time: Duration,
    prepare_time: Duration,
    due: Instant,
    /// When the capture tick that is being served was due.
    tick: Instant,
    input_name: &'static str,
    overlay: Overlay,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}
// SAFETY: capture can transfer ownership between threads. All SDK, DXGI and immediate-context
// operations, including bitstream retrieval, are serialized on the current owner.
unsafe impl Send for AsyncEncoder {}

impl AsyncEncoder {
    pub(crate) fn set_bitrate(&mut self, kbps: u32) -> Result<bool> {
        self.session.set_bitrate(kbps).map(|()| true)
    }
    pub(crate) fn open(
        dev: &ID3D11Device,
        sw: u32,
        sh: u32,
        stream: &VideoStreamContext,
        options: &EncoderOptions,
    ) -> Result<Self> {
        let c = Config::for_stream(sw, sh, stream, options)?;
        Self::open_with_input(dev, &c, NV_ENC_BUFFER_FORMAT_NV12, None)
    }

    pub(crate) fn open_bgra(
        dev: &ID3D11Device,
        stream: &VideoStreamContext,
        options: &EncoderOptions,
    ) -> Result<Self> {
        Self::open_with_input(
            dev,
            &Config::for_stream(stream.width, stream.height, stream, options)?,
            NV_ENC_BUFFER_FORMAT_ARGB,
            None,
        )
    }

    pub(crate) fn open_nv12_shader(
        dev: &ID3D11Device,
        sw: u32,
        sh: u32,
        stream: &VideoStreamContext,
        options: &EncoderOptions,
    ) -> Result<Self> {
        let c = Config::for_stream(sw, sh, stream, options)?;
        let pipeline = ShaderNv12::new(dev, &c)?;
        Self::open_with_input(dev, &c, NV_ENC_BUFFER_FORMAT_NV12, Some(&pipeline))
    }

    fn open_with_input(
        dev: &ID3D11Device,
        c: &Config,
        input_format: NV_ENC_BUFFER_FORMAT,
        shader_nv12: Option<&ShaderNv12>,
    ) -> Result<Self> {
        let session = Nvenc::configured(dev, c, true)?;
        if input_format == NV_ENC_BUFFER_FORMAT_ARGB {
            let codec = guid(NV_ENC_CODEC_HEVC_GUID);
            let mut count = 0;
            nv!(session, nvEncGetInputFormatCount, codec, &mut count)?;
            ensure!(
                (1..=256).contains(&count),
                "Invalid NVENC input format count"
            );
            let mut formats = vec![NV_ENC_BUFFER_FORMAT_UNDEFINED; count as usize];
            nv!(
                session,
                nvEncGetInputFormats,
                codec,
                formats.as_mut_ptr(),
                count,
                &mut count
            )?;
            ensure!(
                formats
                    .get(..count as usize)
                    .is_some_and(|formats| formats.contains(&input_format)),
                "NVENC HEVC does not support BGRA input"
            );
        }
        // SAFETY: no security attributes or name; the timer is owned right below.
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )?
        };
        let input_name = match input_format {
            NV_ENC_BUFFER_FORMAT_ARGB => "BGRA",
            _ => "NV12",
        };
        let input_name = if shader_nv12.is_some() {
            "NV12-shader"
        } else {
            input_name
        };
        let mut enc = Self {
            // SAFETY: the timer was just created and nothing else owns it.
            capture_timer: unsafe { OwnedHandle::from_raw_handle(timer.0) },
            session,
            slots: Vec::with_capacity(IO_BUFFERS),
            pending: VecDeque::with_capacity(MAX_PENDING),
            eos_event: None,
            buffered_without_output: None,
            needs_reset: false,
            next_slot: 0,
            discontinuity: false,
            stale_age: None,
            generation: 0,
            last_completion: None,
            service_time: Duration::ZERO,
            prepare_time: Duration::ZERO,
            period: Duration::from_secs_f64(1.0 / f64::from(c.fps)),
            due: Instant::now(),
            tick: Instant::now(),
            input_name,
            overlay: Default::default(),
            device: dev.clone(),
            // SAFETY: the context belongs to this device and is used only by the encoder owner.
            context: unsafe { dev.GetImmediateContext()? },
        };
        // SAFETY: this creates an owned auto-managed lifetime for the registered completion event.
        let eos = unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0) };
        nv!(
            enc.session,
            nvEncRegisterAsyncEvent,
            &mut event_params(&eos)
        )?;
        enc.eos_event = Some(eos);
        for _ in 0..IO_BUFFERS {
            let surface = match input_format {
                NV_ENC_BUFFER_FORMAT_ARGB => {
                    let mut texture = None;
                    // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and
                    // out-parameters are locals that outlive each call, and the created
                    // objects are taken by safe wrappers.
                    unsafe {
                        dev.CreateTexture2D(
                            &D3D11_TEXTURE2D_DESC {
                                Width: c.width,
                                Height: c.height,
                                MipLevels: 1,
                                ArraySize: 1,
                                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                SampleDesc: DXGI_SAMPLE_DESC {
                                    Count: 1,
                                    Quality: 0,
                                },
                                BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0
                                    as u32,
                                ..Default::default()
                            },
                            None,
                            Some(&mut texture),
                        )?;
                    }
                    InputSurface::Bgra(texture.context("NVENC BGRA texture")?)
                }
                _ => match shader_nv12 {
                    Some(shader) => InputSurface::Nv12Shader(Box::new(shader.surface()?)),
                    None => InputSurface::Nv12(Converter::new(dev, c)?),
                },
            };
            // SAFETY: a manual-reset event without name or security attributes; owned right below.
            let handle = unsafe { CreateEventW(None, true, false, None)? };
            enc.slots.push(Slot {
                surface,
                // SAFETY: the event was just created and nothing else owns it.
                event: unsafe { OwnedHandle::from_raw_handle(handle.0) },
                event_registered: false,
                input: ptr::null_mut(),
                output: ptr::null_mut(),
                mapped: ptr::null_mut(),
                generation: None,
            });
            let slot = enc.slots.last_mut().unwrap();
            let texture = match &slot.surface {
                InputSurface::Nv12(converter) => &converter.surface,
                InputSurface::Nv12Shader(shader) => &shader.texture,
                InputSurface::Bgra(texture) => texture,
            };
            slot.input = enc.session.register_format(texture, input_format)?;
            slot.output = enc.session.output_buffer()?;
            nv!(
                enc.session,
                nvEncRegisterAsyncEvent,
                &mut slot.event_params()
            )?;
            slot.event_registered = true;
        }
        enc.restart_clock();
        Ok(enc)
    }

    pub(crate) fn input_name(&self) -> &'static str {
        self.input_name
    }

    pub(crate) fn paint_pointer(&mut self, paint: bool) {
        self.overlay.suppress(!paint);
    }
    pub(crate) fn pointer(
        &mut self,
        p: Option<&DXGI_OUTDUPL_POINTER_POSITION>,
        shape: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        bytes: &[u8],
    ) -> Result<()> {
        self.overlay.pointer(
            &self.device,
            p.map(|p| ((p.Position.x, p.Position.y), p.Visible.as_bool())),
            PointerShape {
                kind: shape.Type as i32,
                width: shape.Width,
                height: shape.Height,
                pitch: shape.Pitch,
                bytes,
            },
        )
    }

    pub(crate) fn pending(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn period(&self) -> Duration {
        self.period
    }

    // A full output queue only pauses capture. Pictures already submitted stay in
    // decode order; replacing one with an IDR makes the next picture larger and
    // keeps the queue full. Recover only after the oldest picture has waited
    // longer than about three frame periods.
    pub(crate) fn mark_backpressure(&mut self) {
        let age = self
            .pending
            .front()
            .map(|oldest| oldest.submitted.elapsed());
        if age.is_some_and(|age| pending_frame_is_stale(age, self.period)) {
            self.discontinuity = true;
            self.stale_age = age;
        }
    }
    pub(crate) fn take_discontinuity(&mut self) -> Option<Duration> {
        if std::mem::take(&mut self.discontinuity) {
            Some(self.stale_age.take().unwrap_or(Duration::ZERO))
        } else {
            None
        }
    }

    // Return true if the oldest result is ready. Otherwise the capture clock is due.
    // There is no unconditional one-frame delay for a fast encoding or an idle screen.
    pub(crate) fn wait_for_work(&self) -> Result<bool> {
        let Some(oldest) = self.pending.front() else {
            // The encoder's own high-resolution timer: no new timer per frame, and no
            // Sleep(0) handing the core to the game when the tick is already due.
            return wait_for_capture(
                HANDLE(self.capture_timer.as_raw_handle()),
                None,
                self.due.saturating_duration_since(Instant::now()),
            );
        };
        // Under sustained load, submitting as soon as a slot opens makes a fresh
        // capture age for almost an entire encode before NVENC can start using it.
        // Aim just ahead of the estimated completion; its event always wins if early.
        let service_start = self
            .last_completion
            .unwrap_or(oldest.submitted)
            .max(oldest.submitted);
        let lead = self.prepare_time + Duration::from_millis(1);
        let predicted = service_start + self.service_time.saturating_sub(lead);
        self.wait_for_capture_at(self.due.max(predicted))
    }

    pub(crate) fn wait_for_capture_at(&self, at: Instant) -> Result<bool> {
        let until = at.saturating_duration_since(Instant::now());
        let timer = HANDLE(self.capture_timer.as_raw_handle());
        let Some(oldest) = self.pending.front() else {
            return wait_for_capture(timer, None, until);
        };
        let remaining = DRIVER_TIMEOUT.saturating_sub(oldest.submitted.elapsed());
        if self.pending.len() == MAX_PENDING || remaining <= until {
            ensure!(
                self.wait(oldest.slot, remaining)?,
                "NVENC completion timed out"
            );
            return Ok(true);
        }
        if until.is_zero() {
            return self.wait(oldest.slot, Duration::ZERO);
        }
        wait_for_capture(timer, Some(self.slots[oldest.slot].handle()), until)
    }

    fn wait(&self, slot: usize, timeout: Duration) -> Result<bool> {
        let ms = timeout
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: the slot owns its event handle while `self` lives.
        match unsafe { WaitForSingleObject(self.slots[slot].handle(), ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(windows::core::Error::from_thread().into()),
        }
    }
    pub(crate) fn advance_clock(&mut self) {
        let now = Instant::now();
        (self.tick, self.due) = if self.due + self.period <= now {
            (now, now + self.period)
        } else {
            (self.due, self.due + self.period)
        };
    }
    /// Move the capture clock toward the moment the desktop is composed. A fresh frame
    /// that waited for the tick, or arrived just after it, shifts the next ticks by a
    /// part of that phase error, so they settle just after each composition.
    pub(crate) fn align_to_present(&mut self, presented: Instant) {
        self.due = crate::platform::windows::capture::phase::phase_corrected(
            self.due,
            self.tick,
            presented,
            self.period,
        );
    }
    pub(crate) fn advance_elapsed_tick(&mut self) {
        if self.due <= Instant::now() {
            self.advance_clock();
        }
    }
    pub(crate) fn restart_clock(&mut self) {
        self.due = Instant::now();
        self.tick = self.due;
        self.last_completion = None;
        self.service_time = Duration::ZERO;
        self.prepare_time = Duration::ZERO;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit(
        &mut self,
        texture: &ID3D11Texture2D,
        changed: bool,
        idr: bool,
        mut frame: EncodedFrame,
        mut stages: Option<FrameStages>,
        profiler: &mut StageProfiler,
        source: &'static str,
    ) -> Result<()> {
        ensure!(
            !self.needs_reset,
            "NVENC session must be recreated after a driver error"
        );
        ensure!(self.pending.len() < MAX_PENDING, "NVENC pipeline is full");
        let idx = if changed {
            None
        } else {
            self.slots
                .iter()
                .position(|s| s.mapped.is_null() && s.generation == Some(self.generation))
        }
        .or_else(|| {
            (0..self.slots.len())
                .map(|n| (self.next_slot + n) % self.slots.len())
                .find(|&idx| self.slots[idx].mapped.is_null())
        })
        .context("No free NVENC input")?;
        let slot = &mut self.slots[idx];
        ensure!(slot.mapped.is_null(), "NVENC input is still in use");
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        let outcome = if frame.desktop_updated {
            "updated"
        } else if changed {
            "pointer"
        } else {
            "repeat"
        };
        let result = (|| -> Result<()> {
            if slot.generation != Some(self.generation) {
                if let InputSurface::Nv12Shader(shader) = &mut slot.surface
                    && let Some((width, height)) = shader.fused_source(texture)
                {
                    FrameStages::measure(stages.as_mut(), Stage::Convert, || {
                        shader.draw_fused(texture, self.overlay.fused_pointer(width, height))
                    })?;
                } else {
                    let composed = FrameStages::measure(stages.as_mut(), Stage::Cursor, || {
                        self.overlay.draw(texture, frame.desktop_updated)
                    })?;
                    match &mut slot.surface {
                        InputSurface::Nv12(converter) => {
                            FrameStages::measure(stages.as_mut(), Stage::Convert, || {
                                converter.draw(composed, composed.as_raw() != texture.as_raw())
                            })?;
                        }
                        InputSurface::Nv12Shader(shader) => {
                            FrameStages::measure(stages.as_mut(), Stage::Convert, || {
                                shader.draw(composed, composed.as_raw() != texture.as_raw())
                            })?;
                        }
                        InputSurface::Bgra(surface) => {
                            // SAFETY: both surfaces and the serialized context belong to this encoder's device.
                            unsafe { self.context.CopyResource(&*surface, composed) };
                        }
                    }
                };
                slot.generation = Some(self.generation);
            }
            // SAFETY: the slot owns its event handle; resetting it before submission is the async
            // contract.
            unsafe { ResetEvent(slot.handle())? };
            let map = self.session.map(slot.input, stages.as_mut())?;
            slot.mapped = map.mappedResource;
            frame.reference = self.session.next_reference(idr);
            self.session.submit(
                &map,
                slot.output,
                slot.event.as_raw_handle(),
                idr,
                frame.reference,
                stages.as_mut(),
            )
        })();
        if let Err(e) = result {
            if e.is::<UnexpectedBufferedFrame>() {
                // The driver's EOS still needs to flush this accepted input before unmap.
                self.buffered_without_output = Some(idx);
                self.needs_reset = true;
            } else if !slot.mapped.is_null() {
                let unmap = FrameStages::measure(stages.as_mut(), Stage::NvUnmap, || {
                    nv!(self.session, nvEncUnmapInputResource, slot.mapped)
                });
                if let Err(error) = unmap {
                    self.needs_reset = true;
                    tracing::warn!("NVENC failed to unmap a rejected input: {error:#}");
                } else {
                    slot.mapped = ptr::null_mut();
                }
            }
            if let Some(s) = stages {
                profiler.finish(s, source, "NVENC", "error", None);
            }
            return Err(e);
        }
        if let Some(s) = stages.as_mut() {
            profiler.end_gpu(s, source, "NVENC", outcome);
        }
        let submitted = Instant::now();
        let prepare = submitted.duration_since(frame.capture_ts).min(self.period);
        self.prepare_time = (self.prepare_time * 3 + prepare) / 4;
        self.pending.push_back(Pending {
            slot: idx,
            submitted,
            frame,
            stages,
            source,
            outcome,
        });
        self.next_slot = (idx + 1) % self.slots.len();
        Ok(())
    }

    pub(crate) fn keeps_references(&self) -> bool {
        self.session.keeps_references()
    }

    pub(crate) fn invalidate_references(
        &mut self,
        first: ReferenceStamp,
        profiler: &mut StageProfiler,
    ) -> Result<bool> {
        if self.session.invalidation_end(first).is_none() {
            return Ok(false);
        }
        // Queued pictures may use the damaged reference. Their hardware work must
        // finish before changing the DPB; none can be reported as recovered.
        while self.pending() > 0 {
            self.receive(profiler)?;
        }
        self.session.invalidate_references(first)
    }

    pub(crate) fn receive(&mut self, profiler: &mut StageProfiler) -> Result<EncodedFrame> {
        let head = self.pending.front().context("No NVENC output is pending")?;
        ensure!(
            self.wait(
                head.slot,
                DRIVER_TIMEOUT.saturating_sub(head.submitted.elapsed())
            )?,
            "NVENC completion timed out"
        );
        let mut p = self.pending.pop_front().unwrap();
        let completed = Instant::now();
        let service_start = self.last_completion.unwrap_or(p.submitted).max(p.submitted);
        let service = completed
            .saturating_duration_since(service_start)
            .min(self.period * 4);
        self.service_time = if self.last_completion.is_none() {
            service
        } else {
            (self.service_time * 3 + service) / 4
        };
        self.last_completion = Some(completed);
        let slot = &mut self.slots[p.slot];
        if let Some(s) = p.stages.as_mut() {
            s.record_pending(p.submitted.elapsed());
        }
        let result = self.session.read_output(
            slot.output,
            p.frame.reference,
            p.stages.as_mut(),
            &mut |bytes, key| {
                p.frame.data.extend_from_slice(bytes);
                p.frame.is_key_frame = key;
            },
        );
        let unmap = FrameStages::measure(p.stages.as_mut(), Stage::NvUnmap, || {
            nv!(self.session, nvEncUnmapInputResource, slot.mapped)
        });
        if unmap.is_ok() {
            slot.mapped = ptr::null_mut();
        } else {
            self.needs_reset = true;
        }
        let status = result.and_then(|idr| {
            unmap?;
            self.session.complete_reference(p.frame.reference, idr);
            Ok(())
        });
        p.frame.ready_ts = Instant::now();
        if let Some(s) = p.stages {
            profiler.finish(
                s,
                p.source,
                "NVENC",
                if status.is_ok() { p.outcome } else { "error" },
                status
                    .is_ok()
                    .then_some(p.frame.ready_ts - p.frame.capture_ts),
            );
        }
        status?;
        Ok(p.frame)
    }
}

fn pending_frame_is_stale(age: Duration, period: Duration) -> bool {
    period > Duration::ZERO && age > period.saturating_mul(BACKPRESSURE_BUDGET_PERIODS)
}

fn wait_for_capture(timer: HANDLE, completion: Option<HANDLE>, until: Duration) -> Result<bool> {
    if until.is_zero() {
        return Ok(false);
    }
    // Wait on the high-resolution timer, with the NVENC event first if both are ready.
    let ticks = -(until.as_nanos().div_ceil(100) as i64);
    // SAFETY: both handles are owned by the caller for the wait, and the due time is a local.
    unsafe {
        SetWaitableTimer(timer, &ticks, 0, None, None, false)?;
        let result = match completion {
            Some(event) => WaitForMultipleObjects(&[event, timer], false, 2_000),
            None => WaitForSingleObject(timer, 2_000),
        };
        match result {
            WAIT_OBJECT_0 => Ok(completion.is_some()),
            result if completion.is_some() && result.0 == WAIT_OBJECT_0.0 + 1 => Ok(false),
            WAIT_TIMEOUT => anyhow::bail!("NVENC completion and capture clock timed out"),
            _ => Err(windows::core::Error::from_thread().into()),
        }
    }
}

impl Drop for AsyncEncoder {
    fn drop(&mut self) {
        let deadline = Instant::now() + DRIVER_TIMEOUT;
        if let Some(event) = &self.eos_event {
            let mut eos = NV_ENC_PIC_PARAMS {
                version: RS_NV_PIC_PARAMS as u32,
                encodePicFlags: NV_ENC_PIC_FLAG_EOS as u32,
                completionEvent: event.as_raw_handle(),
                ..Default::default()
            };
            if let Err(error) = (|| -> Result<()> {
                nv!(self.session, nvEncEncodePicture, &mut eos)?;
                // SAFETY: the event stays owned until it has been unregistered or the session is destroyed.
                let wait = unsafe {
                    WaitForSingleObject(
                        HANDLE(event.as_raw_handle()),
                        DRIVER_TIMEOUT.as_millis() as u32,
                    )
                };
                ensure!(
                    wait == WAIT_OBJECT_0,
                    "NVENC end-of-stream event did not complete ({wait:?})"
                );
                nv!(
                    self.session,
                    nvEncUnregisterAsyncEvent,
                    &mut event_params(event)
                )
            })() {
                tracing::debug!("NVENC shutdown: {error:#}");
                return;
            }
        }
        // On device loss an event may never fire. Destroy the SDK session before COM
        // textures and OS event handles are dropped; never reuse an unfinished input.
        let pending_slots = || {
            self.pending
                .iter()
                .map(|pending| pending.slot)
                .chain(self.buffered_without_output)
        };
        if pending_slots().any(|slot| {
            !self
                .wait(slot, deadline.saturating_duration_since(Instant::now()))
                .unwrap_or(false)
        }) {
            return;
        }
        for slot in pending_slots() {
            if let Err(error) =
                self.session
                    .read_output(self.slots[slot].output, None, None, &mut |_, _| {})
            {
                tracing::debug!("NVENC could not drain a pending frame: {error:#}");
                return;
            }
        }
        for slot in &mut self.slots {
            let s = &self.session;
            // SAFETY: every resource unregistered here belongs to this session and is released
            // once, while the session is still open.
            unsafe {
                if !slot.mapped.is_null()
                    && let Some(f) = s.api.nvEncUnmapInputResource
                {
                    f(s.session, slot.mapped);
                }
                if slot.event_registered
                    && let Some(f) = s.api.nvEncUnregisterAsyncEvent
                {
                    f(s.session, &mut slot.event_params());
                }
                if !slot.output.is_null()
                    && let Some(f) = s.api.nvEncDestroyBitstreamBuffer
                {
                    f(s.session, slot.output);
                }
                if !slot.input.is_null()
                    && let Some(f) = s.api.nvEncUnregisterResource
                {
                    f(s.session, slot.input);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::SetEvent;

    #[test]
    fn ready_nvenc_event_takes_precedence_over_capture_retry_timer() -> Result<()> {
        // SAFETY: test: no security attributes or name; the timer is owned right below.
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )?
        };
        // SAFETY: test: the timer was just created and nothing else owns it.
        let timer = unsafe { OwnedHandle::from_raw_handle(timer.0) };
        // SAFETY: test: an unnamed manual-reset event, owned right below.
        let event = unsafe { CreateEventW(None, true, false, None)? };
        // SAFETY: test: the event was just created and nothing else owns it.
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        let interval = Duration::from_micros(500);
        let timer = HANDLE(timer.as_raw_handle());
        let event = HANDLE(event.as_raw_handle());
        assert!(!wait_for_capture(timer, Some(event), interval)?);
        // SAFETY: test: the event is owned above for the whole test.
        unsafe { SetEvent(event)? };
        assert!(wait_for_capture(timer, Some(event), interval)?);
        assert!(!wait_for_capture(timer, None, interval)?);
        Ok(())
    }

    #[test]
    fn full_queue_keeps_pictures_until_they_exceed_three_periods() {
        let period = Duration::from_micros(8_333);
        assert!(!pending_frame_is_stale(Duration::ZERO, period));
        assert!(!pending_frame_is_stale(period * 3, period));
        assert!(pending_frame_is_stale(
            period * 3 + Duration::from_nanos(1),
            period
        ));
        assert!(!pending_frame_is_stale(
            Duration::from_secs(1),
            Duration::ZERO
        ));
    }
}
