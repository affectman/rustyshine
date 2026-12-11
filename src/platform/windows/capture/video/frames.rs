//! One frame: acquire it from the desktop, prepare it and encode it.
use super::*;

/// The `Instant` of a desktop update from DXGI's `LastPresentTime`, a QPC value.
fn presented_at(last_present: i64) -> Option<Instant> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQUENCY: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    if last_present <= 0 {
        return None;
    }
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut frequency = 0;
        // SAFETY: An output parameter on the stack.
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency
    });
    let mut now = 0;
    let instant = Instant::now();
    // SAFETY: An output parameter on the stack.
    unsafe { QueryPerformanceCounter(&mut now) }.ok()?;
    if frequency <= 0 || now < last_present {
        return None;
    }
    let ticks = (now - last_present) as u128;
    let age = Duration::from_nanos((ticks * 1_000_000_000 / frequency as u128) as u64);
    instant.checked_sub(age)
}

impl Capture {
    pub fn input_activity(&mut self) {
        let now = Instant::now();
        if let Some(cadence) = &mut self.cadence {
            cadence.wake(now);
        }
        if let Some(comparison) = &mut self.comparison {
            comparison.defer(now + idle::DESKTOP_DELAY);
        }
    }
    pub(super) fn update_pointer(
        encoder: &mut StreamEncoder,
        cursor: &mut shared_cursor::CursorShare,
        duplication: &IDXGIOutputDuplication,
        info: &DXGI_OUTDUPL_FRAME_INFO,
    ) -> Result<()> {
        if info.LastMouseUpdateTime == 0 && info.PointerShapeBufferSize == 0 {
            return Ok(());
        }
        let mut shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        let mut bytes = vec![0u8; info.PointerShapeBufferSize as usize];
        let mut count = 0;
        if !bytes.is_empty() {
            // SAFETY: the shape buffer is as long as the size passed, and the info out-parameters
            // are locals.
            unsafe {
                duplication
                    .GetFramePointerShape(
                        bytes.len() as u32,
                        bytes.as_mut_ptr().cast(),
                        &mut count,
                        &mut shape,
                    )
                    .context("DXGI GetFramePointerShape")?
            }
        }
        let shape_bytes = bytes
            .get(..count as usize)
            .context("Invalid DXGI cursor length")?;
        // DXGI fills the position, and its visibility, only with a mouse update.
        let position = (info.LastMouseUpdateTime != 0).then_some(&info.PointerPosition);
        cursor.record(
            position.map(|position| position.Visible.as_bool()),
            (!shape_bytes.is_empty()).then_some(shared_cursor::RawShape {
                kind: shape.Type,
                width: shape.Width,
                height: shape.Height,
                pitch: shape.Pitch,
                hot: (shape.HotSpot.x, shape.HotSpot.y),
                bytes: shape_bytes,
            }),
        );
        encoder.pointer(position, &shape, shape_bytes)
    }
    #[allow(clippy::too_many_arguments)] // The duplication and disjoint capture fields are separately borrowed.
    pub(super) fn acquire(
        duplication: &IDXGIOutputDuplication,
        initialized: bool,
        using_gdi: bool,
        wait: Option<Duration>,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        encoder: &mut StreamEncoder,
        cursor: &mut shared_cursor::CursorShare,
        comparison: &mut Option<FrameComparison>,
        mut stages: Option<&mut FrameStages>,
    ) -> Result<Option<CaptureSample>> {
        // A pointer the client draws itself changes nothing in the picture.
        let pointer_in_picture = !cursor.client_draws;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: the frame info and resource out-parameters are locals; the frame is released
        // below.
        let acquired = FrameStages::measure(stages.as_deref_mut(), Stage::DxgiAcquire, || unsafe {
            duplication.AcquireNextFrame(
                acquire_timeout_ms(initialized, using_gdi, wait),
                &mut info,
                &mut resource,
            )
        });
        let capture_ts = Instant::now();
        let mut changed = false;
        let mut desktop_updated = false;
        match acquired {
            Ok(()) => {
                if let Some(s) = stages.as_deref_mut() {
                    s.acquired(&info);
                }
                if using_gdi && info.LastPresentTime == 0 {
                    // DXGI reports a pointer shape only when it changes. Remember it
                    // before dropping this startup frame; GDI already shows the cursor.
                    let recorded = Self::update_pointer(encoder, cursor, duplication, &info);
                    // SAFETY: releases the frame acquired above.
                    FrameStages::measure(stages, Stage::DxgiRelease, || unsafe {
                        duplication.ReleaseFrame()
                    })?;
                    recorded?;
                    return Ok(None);
                }
                let update = (|| -> Result<()> {
                    if !initialized || info.LastPresentTime != 0 {
                        let src: ID3D11Texture2D = resource.context("DXGI frame")?.cast()?;
                        let (mut source, mut target) = (Default::default(), Default::default());
                        // SAFETY: Both mutable descriptors are initialized output buffers.
                        unsafe {
                            src.GetDesc(&mut source);
                            texture.GetDesc(&mut target);
                        }
                        ensure!(
                            (source.Format, source.Width, source.Height)
                                == (target.Format, target.Width, target.Height),
                            "Desktop capture produced {:?} {}×{}; expected {:?} {}×{}",
                            source.Format,
                            source.Width,
                            source.Height,
                            target.Format,
                            target.Width,
                            target.Height,
                        );
                        // SAFETY: both textures live on the device of this context.
                        FrameStages::measure(stages.as_deref_mut(), Stage::Copy, || unsafe {
                            context.CopyResource(texture, &src)
                        });
                        desktop_updated = true;
                        if let Some(probe) = comparison {
                            match FrameStages::measure(
                                stages.as_deref_mut(),
                                Stage::Compare,
                                || probe.changed(context, texture, capture_ts),
                            ) {
                                Ok(different) => {
                                    desktop_updated = different || !initialized || using_gdi
                                }
                                Err(e) => {
                                    tracing::warn!("DXGI duplicate detection stopped: {e:#}");
                                    *comparison = None;
                                }
                            }
                        }
                    }
                    changed = desktop_updated
                        || pointer_in_picture
                            && (info.LastMouseUpdateTime != 0 || info.PointerShapeBufferSize != 0);
                    FrameStages::measure(stages.as_deref_mut(), Stage::Pointer, || {
                        Self::update_pointer(encoder, cursor, duplication, &info)
                    })
                })();
                // SAFETY: releases the frame acquired above.
                FrameStages::measure(stages, Stage::DxgiRelease, || unsafe {
                    duplication.ReleaseFrame()
                })
                .context("DXGI ReleaseFrame")?;
                update?;
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) => return Err(e).context("DXGI AcquireNextFrame"),
        }
        Ok(Some(CaptureSample {
            changed,
            desktop_updated,
            capture_ts,
            presented: desktop_updated
                .then(|| presented_at(info.LastPresentTime))
                .flatten(),
        }))
    }
    pub(super) fn sample(
        &mut self,
        mut stages: Option<&mut FrameStages>,
    ) -> Result<Option<CaptureSample>> {
        let wait = self.frame_wait.take();
        let surface = match &mut self.source {
            FrameSource::Duplication {
                dxgi,
                startup_surface,
            } => {
                if let Some(frame) = Self::acquire(
                    dxgi.as_ref()
                        .context("Desktop duplication needs to be reopened")?,
                    self.initialized,
                    startup_surface.is_some(),
                    wait,
                    &self.context,
                    &self.texture,
                    &mut self.encoder,
                    &mut self.cursor,
                    &mut self.comparison,
                    stages.as_deref_mut(),
                )? {
                    *startup_surface = None;
                    self.encoder.paint_pointer(!self.cursor.client_draws);
                    return Ok(Some(frame));
                }
                let Some(surface) = startup_surface else {
                    return Ok(None);
                };
                self.encoder.paint_pointer(false);
                surface
            }
            FrameSource::Gdi(surface) => surface,
            FrameSource::WindowsGraphics(capture) => {
                let now = Instant::now();
                super::super::display::require_local_console()?;
                if self
                    .target_checked
                    .is_none_or(|at| at.elapsed() >= super::super::recent::RECHECK)
                {
                    super::super::display::require_user_desktop()?;
                    let CaptureTarget::Monitor { name, id, .. } = &self.target else {
                        bail!("Windows Graphics Capture requires the owner desktop");
                    };
                    ensure!(
                        super::super::display::capture_target(name)? == *id,
                        "The Windows Graphics Capture display is disconnected"
                    );
                    ensure!(
                        self.hdr.is_none() || Some(output_hdr(&select(name)?.output)?) == self.hdr,
                        "The HDR10 output changed"
                    );
                    self.target_checked = Some(now);
                }
                let Some(capture_ts) = capture.copy_frame(&self.context, &self.texture)? else {
                    if !self.initialized {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    return Ok(None);
                };
                return Ok(Some(CaptureSample {
                    changed: true,
                    desktop_updated: true,
                    capture_ts,
                    presented: None,
                }));
            }
        };
        let start = Instant::now();
        super::super::display::require_local_console()?;
        let check = self
            .target_checked
            .is_none_or(|at| at.elapsed() >= super::super::recent::RECHECK);
        if check {
            self.target_checked = None;
        }
        let device = match &self.target {
            CaptureTarget::Monitor { name, id, .. } => {
                ensure!(
                    !check || super::super::display::capture_target(name)? == *id,
                    "The selected display is not available on the local console"
                );
                Some(name.as_str())
            }
            CaptureTarget::LoginDesktop => {
                if check {
                    super::super::service::require_login_desktop()?;
                    ensure!(
                        super::super::gdi::primary_bounds()? == self.rect,
                        "The size of the Windows sign-in screen changed"
                    );
                }
                None
            }
        };
        if check {
            self.target_checked = Some(start);
        }
        let changed = FrameStages::measure(stages, Stage::Gdi, || {
            surface.capture(self.rect, device, &self.texture, &self.context)
        })?;
        Ok(Some(CaptureSample {
            changed,
            desktop_updated: changed,
            capture_ts: start,
            presented: None,
        }))
    }
    pub fn take_backpressure_idr(&mut self) -> bool {
        std::mem::take(&mut self.backpressure_recovery)
    }
    pub fn next(&mut self, idr: bool) -> Result<Option<EncodedFrame>> {
        self.next_frame(idr).map_err(|error| {
            // SAFETY: reads the removal reason of the device this context belongs to.
            let reason = unsafe {
                self.context
                    .GetDevice()
                    .and_then(|device| device.GetDeviceRemovedReason())
            };
            let status = reason.err().map_or(0, |e| e.code().0);
            error.context(format!(
                "{} adapter LUID {}, GetDeviceRemovedReason=0x{status:08X}",
                self.backend,
                self.adapter_id()
            ))
        })
    }
    pub(super) fn next_frame(&mut self, idr: bool) -> Result<Option<EncodedFrame>> {
        if self.internally_paced() {
            return self.next_async(idr);
        }
        let mut stages = self.profiler.begin(&self.context);
        let result = self.encode_next(idr, stages.as_mut());
        if let Some(sample) = stages {
            let (outcome, elapsed) = match &result {
                Ok(Some(frame)) => (
                    if frame.desktop_updated {
                        "updated"
                    } else if sample.prepared() {
                        "pointer"
                    } else {
                        "repeat"
                    },
                    Some(frame.ready_ts - frame.capture_ts),
                ),
                Ok(None) => ("skipped", None),
                Err(_) => ("error", None),
            };
            self.profiler.finish(
                sample,
                self.source_name(),
                self.backend.name(),
                outcome,
                elapsed,
            );
        }
        result
    }
    pub(super) fn encode_next(
        &mut self,
        idr: bool,
        mut stages: Option<&mut FrameStages>,
    ) -> Result<Option<EncodedFrame>> {
        let sample = self.sample(stages.as_deref_mut())?;
        let Some((mut frame, changed)) = self.prepare_frame(sample, idr, stages.as_deref_mut())
        else {
            return Ok(None);
        };
        match &mut self.encoder {
            StreamEncoder::Sync(e) => e.encode(&self.texture, changed, idr, &mut frame, stages)?,
            StreamEncoder::Async(_) => unreachable!(),
        }
        frame.ready_ts = Instant::now();
        Ok(Some(frame))
    }
    pub(super) fn prepare_frame(
        &mut self,
        sample: Option<CaptureSample>,
        idr: bool,
        mut stages: Option<&mut FrameStages>,
    ) -> Option<(EncodedFrame, bool)> {
        let CaptureSample {
            changed,
            desktop_updated,
            capture_ts,
            presented,
        } = sample.or_else(|| {
            self.initialized.then(|| CaptureSample {
                changed: false,
                desktop_updated: false,
                capture_ts: Instant::now(),
                presented: None,
            })
        })?;
        let changed = changed || std::mem::take(&mut self.repaint);
        self.initialized = true;
        if let Some(cadence) = &mut self.cadence {
            let encode = FrameStages::measure(stages.as_deref_mut(), Stage::IdlePolicy, || {
                cadence.update_foreground(self.rect, capture_ts);
                cadence.should_encode(capture_ts, changed, idr)
            });
            if !encode {
                return None;
            }
        }
        let frame = EncodedFrame {
            reference: None,
            queue_trace: None,
            desktop_trace: stages
                .and_then(|s| s.desktop_update)
                .filter(|_| desktop_updated),
            data: Vec::new(),
            is_key_frame: false,
            capture_ts,
            ready_ts: capture_ts,
            queued_ts: capture_ts,
            desktop_updated,
            present_lag: presented
                .filter(|_| desktop_updated)
                .map(|presented| capture_ts.saturating_duration_since(presented)),
        };
        Some((frame, changed))
    }
}

/// How long a Desktop Duplication read waits for an update. The first read waits for the
/// desktop; later ones only look, unless the tick asked to wait for the update (encode on
/// arrival). The sign-in screen that GDI shows until DXGI has a frame never waits.
fn acquire_timeout_ms(initialized: bool, using_gdi: bool, wait: Option<Duration>) -> u32 {
    if using_gdi {
        0
    } else if !initialized {
        100
    } else {
        wait.map_or(0, |wait| {
            wait.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tick_that_waits_for_the_update_blocks_on_it() {
        let wait = Some(Duration::from_micros(5_200));
        assert_eq!(acquire_timeout_ms(true, false, None), 0);
        assert_eq!(acquire_timeout_ms(true, false, wait), 5);
        assert_eq!(acquire_timeout_ms(true, false, Some(Duration::ZERO)), 1);
        assert_eq!(acquire_timeout_ms(false, false, wait), 100);
        assert_eq!(acquire_timeout_ms(true, true, wait), 0);
        assert_eq!(acquire_timeout_ms(false, true, None), 0);
    }
}
