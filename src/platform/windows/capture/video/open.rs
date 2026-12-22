//! Opening a capture: the device, the frame source and the encoder, and opening
//! them again after the display changed.
use super::*;
impl Capture {
    pub fn new(name: &str, s: &VideoStreamContext, gdi: bool) -> Result<Self> {
        Self::new_with_virtual_wgc(name, s, gdi, false)
    }
    pub(in crate::platform::windows) fn new_with_virtual_wgc(
        name: &str,
        s: &VideoStreamContext,
        gdi: bool,
        virtual_wgc_fallback: bool,
    ) -> Result<Self> {
        let display = select(name)?;
        ensure!(
            matches_choice(&display.adapter, &s.windows_encoder),
            "Display and encoder belong to different GPUs"
        );
        note_weaker_gpu(&display.adapter, &display.name, &s.windows_encoder);
        let target = CaptureTarget::Monitor {
            id: super::super::display::capture_target(&display.name)?,
            name: display.name,
            virtual_wgc_fallback,
        };
        Self::open(
            target,
            display.adapter,
            display.rect,
            (!gdi).then_some(display.output),
            s,
        )
    }
    pub fn login_desktop(s: &VideoStreamContext) -> Result<Self> {
        ensure!(
            s.video_format != VideoFormat::HevcMain10,
            "HDR10 is unavailable on the secure Windows desktop"
        );
        super::super::service::require_login_desktop()?;
        // Winlogon can render to the console without an output on the encoder GPU.
        let adapter = preferred_encoder_adapter(&s.windows_encoder, Some(s.video_format))?;
        Self::open(
            CaptureTarget::LoginDesktop,
            adapter,
            super::super::gdi::primary_bounds()?,
            None,
            s,
        )
    }
    /// Capture another active monitor without changing the display layout.
    /// The adaptive bitrate in force carries over.
    pub fn switch_output(&mut self, name: &str, stream: &VideoStreamContext) -> Result<()> {
        ensure!(
            matches!(self.target, CaptureTarget::Monitor { .. }),
            "The sign-in screen does not switch"
        );
        if self.output_name() == Some(name) {
            return Ok(());
        }
        // One duplication per output and process: release the current one first.
        if let FrameSource::Duplication { dxgi, .. } = &mut self.source {
            dxgi.take();
        }
        let bitrate = self.bitrate_kbps;
        let mut next = Self::new(name, stream, false)?;
        if matches!(next.source, FrameSource::Duplication { .. }) {
            next.use_gdi_until_present()?;
        }
        next.carry_cursor(self);
        *self = next;
        if let Some(kbps) = bitrate {
            self.set_bitrate(kbps);
        }
        tracing::info!("Capture switched to {name}");
        Ok(())
    }
    pub(super) fn open(
        target: CaptureTarget,
        adapter: IDXGIAdapter1,
        rect: windows::Win32::Foundation::RECT,
        output: Option<IDXGIOutput1>,
        s: &VideoStreamContext,
    ) -> Result<Self> {
        validate_stream_mode(s)?;
        let hdr = if s.video_format == VideoFormat::HevcMain10 {
            Some(output_hdr(
                output.as_ref().context("HDR10 requires a display output")?,
            )?)
        } else {
            None
        };
        ensure!(
            (100_000..=250_000_000).contains(&s.bitrate),
            "Unsupported codec or bitrate"
        );
        let width = u32::try_from(rect.right - rect.left)?;
        let height = u32::try_from(rect.bottom - rect.top)?;
        let (device, context) = create_device(&adapter, s.experiments.gpu_priority)?;
        let (texture, format) = create_frame_texture(&device, width, height, hdr.is_some())?;
        let output = match output {
            Some(output)
                if !matches!(
                    // SAFETY: the output is a live DXGI object and the call only reads it.
                    unsafe { output.GetDesc()? }.Rotation,
                    DXGI_MODE_ROTATION_UNSPECIFIED | DXGI_MODE_ROTATION_IDENTITY
                ) =>
            {
                tracing::info!("Using GDI for an oriented desktop");
                None
            }
            other => other,
        };
        let virtual_wgc_fallback = matches!(
            &target,
            CaptureTarget::Monitor {
                virtual_wgc_fallback: true,
                ..
            }
        );
        let source = if let Some(metadata) = hdr {
            let output = output.context("HDR10 output lost")?;
            open_hdr_source(&device, &output, metadata, format, virtual_wgc_fallback)?
        } else if let Some(output) = output {
            open_sdr_source(
                &device,
                &output,
                format,
                virtual_wgc_fallback,
                s,
                width,
                height,
            )?
        } else {
            FrameSource::Gdi(super::super::gdi::DesktopFrames::new(width, height)?)
        };
        let mut encoder = StreamEncoder::open(
            &device,
            width,
            height,
            s,
            &EncoderOptions {
                preset: s.nvenc.preset.unwrap_or(3).into(),
                passes: s.nvenc.passes,
                spatial_aq: s.nvenc.spatial_aq,
                vbv_increase: s.nvenc.vbv_increase.into(),
            },
            matches!(source, FrameSource::Duplication { .. })
                && backend(&adapter) == Some(EncoderKind::Nvenc),
        )?;
        if let Some(metadata) = hdr {
            encoder.set_hdr_metadata(metadata);
        }
        let now = Instant::now();
        let cadence = s
            .idle_policy
            .as_deref()
            .map(|policy| IdleCadence::new(policy, now));
        let comparison = if hdr.is_none()
            && cadence.is_some()
            && matches!(source, FrameSource::Duplication { .. })
        {
            FrameComparison::new(&device, &texture, now)
                .inspect_err(|e| tracing::warn!("DXGI duplicate detection unavailable: {e:#}"))
                .ok()
        } else {
            None
        };
        Ok(Self {
            // SAFETY: the adapter is a live DXGI object and the call only reads it.
            adapter_luid: unsafe { adapter.GetDesc1()? }.AdapterLuid,
            target,
            rect,
            encoder,
            backend: backend(&adapter).context("Unsupported GPU")?,
            source,
            context: context.context("D3D11 context")?,
            texture,
            hdr,
            initialized: false,
            cadence,
            comparison,
            profiler: StageProfiler::default(),
            backpressure_recovery: false,
            target_checked: None,
            fresh_frame_window: FreshFrameWindow::default(),
            present_phase: s.experiments.present_phase
                || std::env::var("RUSTYSHINE_PRESENT_PHASE").as_deref() == Ok("1"),
            encode_on_arrival: s.experiments.encode_on_arrival
                || std::env::var("RUSTYSHINE_ENCODE_ON_ARRIVAL").as_deref() == Ok("1"),
            frame_wait: None,
            bitrate_kbps: None,
            bitrate_unsupported: false,
            cursor: Default::default(),
            repaint: false,
        })
    }
    pub fn reopen(&mut self, stream: &VideoStreamContext) -> Result<()> {
        super::super::check_session()?;
        let CaptureTarget::Monitor {
            name,
            id,
            virtual_wgc_fallback,
        } = &self.target
        else {
            bail!("The sign-in screen changed");
        };
        ensure!(
            super::super::display::capture_target(name)? == *id,
            "The session display is disconnected"
        );
        // DXGI permits only one duplication per process for this output, including an invalidated one.
        if let FrameSource::Duplication { dxgi, .. } = &mut self.source {
            dxgi.take();
        }
        let mut next = Self::new_with_virtual_wgc(
            name,
            stream,
            matches!(self.source, FrameSource::Gdi(_)),
            *virtual_wgc_fallback,
        )?;
        ensure!(
            next.target == self.target && super::super::display::capture_target(name)? == *id,
            "The display binding changed"
        );
        let (previous_w, previous_h) = rect_size(&self.rect);
        let (current_w, current_h) = rect_size(&next.rect);
        if (previous_w, previous_h) != (current_w, current_h) {
            tracing::info!(
                "Capture resolution changed from {previous_w}×{previous_h} to {current_w}×{current_h}; the encoder was recreated with scaling"
            );
        }
        if matches!(next.source, FrameSource::Duplication { .. }) {
            next.use_gdi_until_present()?;
        }
        let bitrate = self.bitrate_kbps;
        next.carry_cursor(self);
        *self = next;
        if let Some(kbps) = bitrate {
            self.set_bitrate(kbps);
        }
        Ok(())
    }
    pub fn use_gdi_until_present(&mut self) -> Result<()> {
        if self.hdr.is_some() {
            return Ok(());
        }
        super::super::display::require_user_desktop()?;
        if let FrameSource::Duplication {
            startup_surface, ..
        } = &mut self.source
        {
            *startup_surface = Some(super::super::gdi::DesktopFrames::new(
                (self.rect.right - self.rect.left).try_into()?,
                (self.rect.bottom - self.rect.top).try_into()?,
            )?);
        }
        Ok(())
    }
}

impl FrameSource {
    fn duplication(output: &IDXGIOutput1, dxgi: IDXGIOutputDuplication) -> Self {
        Self::Duplication {
            output: output.clone(),
            dxgi: Some(dxgi),
            startup_surface: None,
            retry: None,
        }
    }
}

/// A device on the display's adapter, for the capture and for the encoder.
fn create_device(
    adapter: &IDXGIAdapter1,
    gpu_priority: Option<i8>,
) -> Result<(ID3D11Device, Option<ID3D11DeviceContext>)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: the device and context out-parameters are locals owned once the call returns.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?
    };
    let device = device.context("D3D11 device")?;
    if backend(adapter) == Some(EncoderKind::Nvenc) {
        gpu_priority::configure(&device, gpu_priority);
    }
    Ok((device, context))
}

/// The texture a desktop frame is copied into: FP16 for HDR10, BGRA otherwise.
pub(super) fn create_frame_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    hdr: bool,
) -> Result<(ID3D11Texture2D, DXGI_FORMAT)> {
    let mut texture = None;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: if hdr {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        ..Default::default()
    };
    // SAFETY: the descriptor is a local and the texture out-parameter is owned once the call
    // returns.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    Ok((texture.context("D3D11 texture")?, desc.Format))
}

/// A screen is encoded by the GPU it is connected to. With the encoder left to the host,
/// a screen on the integrated graphics next to a discrete card is encoded on the weaker
/// one: say so in the log, as the hardware passport does.
fn note_weaker_gpu(adapter: &IDXGIAdapter1, screen: &str, choice: &str) {
    if !matches!(choice, "" | "auto") {
        return;
    }
    let Ok(preferred) = preferred_encoder_adapter(choice, None) else {
        return;
    };
    // SAFETY: both adapters are live DXGI objects; their descriptions are only read.
    let (Ok(used), Ok(best)) = (unsafe { adapter.GetDesc1() }, unsafe {
        preferred.GetDesc1()
    }) else {
        return;
    };
    let luid = |d: &DXGI_ADAPTER_DESC1| (d.AdapterLuid.HighPart, d.AdapterLuid.LowPart);
    if luid(&used) != luid(&best) {
        let name = |d: &DXGI_ADAPTER_DESC1| {
            String::from_utf16_lossy(&d.Description)
                .trim_end_matches('\0')
                .to_owned()
        };
        tracing::warn!(
            "Display {screen} is connected to {}, so that card encodes, not {}. Connect the monitor to the main graphics card",
            name(&used),
            name(&best)
        );
    }
}

/// HDR10 frames come from DXGI duplication in FP16, or from Windows Graphics
/// Capture where DXGI refuses.
fn open_hdr_source(
    device: &ID3D11Device,
    output: &IDXGIOutput1,
    metadata: HdrMetadata,
    format: DXGI_FORMAT,
    virtual_wgc_fallback: bool,
) -> Result<FrameSource> {
    // SAFETY: The active output and D3D11 device are on the same selected adapter.
    // DXGI recommends listing BGRA for mode transitions. AcquireNextFrame must
    // still deliver FP16 for this HDR10 session.
    let duplication = unsafe {
        output.cast::<IDXGIOutput5>()?.DuplicateOutput1(
            device,
            0,
            &[format, DXGI_FORMAT_B8G8R8A8_UNORM],
        )
    };
    match duplication {
        Ok(dxgi) => {
            tracing::info!(?metadata, "Opened DXGI HDR10 desktop capture");
            Ok(FrameSource::duplication(output, dxgi))
        }
        Err(error)
            if error.code() == DXGI_ERROR_UNSUPPORTED
                || (virtual_wgc_fallback
                    && error.code() == windows::Win32::Foundation::E_INVALIDARG) =>
        {
            super::super::check_session()?;
            // SAFETY: the output is a live DXGI object and the call only reads it.
            let monitor = unsafe { output.GetDesc()? }.Monitor;
            let capture = wgc::MonitorCapture::open(monitor, device, format)
                .context("FP16 HDR10 capture unavailable in DXGI and Windows Graphics Capture")?;
            tracing::info!(?metadata, "Opened Windows Graphics Capture for HDR10");
            Ok(FrameSource::WindowsGraphics(capture))
        }
        Err(error) => Err(error).context("FP16 HDR10 desktop duplication"),
    }
}

/// SDR frames come from DXGI duplication. Where it is refused, a virtual display
/// falls back to Windows Graphics Capture, and everything else to GDI.
fn open_sdr_source(
    device: &ID3D11Device,
    output: &IDXGIOutput1,
    format: DXGI_FORMAT,
    virtual_wgc_fallback: bool,
    s: &VideoStreamContext,
    width: u32,
    height: u32,
) -> Result<FrameSource> {
    // SAFETY: the output and device are live; the duplication returned is owned.
    match unsafe { output.DuplicateOutput(device) } {
        Ok(dxgi) => Ok(FrameSource::duplication(output, dxgi)),
        Err(error)
            if matches!(
                error.code(),
                windows::Win32::Foundation::E_INVALIDARG | DXGI_ERROR_UNSUPPORTED
            ) =>
        {
            // Some console outputs reject duplication even after Windows has unlocked.
            super::super::check_session()?;
            if s.video_format != VideoFormat::Hevc444 && virtual_wgc_fallback {
                // SAFETY: the output is a live DXGI object and the call only reads it.
                let monitor = unsafe { output.GetDesc()? }.Monitor;
                match wgc::MonitorCapture::open(monitor, device, format) {
                    Ok(capture) => {
                        tracing::info!(
                            "DXGI Desktop Duplication unavailable ({error}), using Windows Graphics Capture for SDR"
                        );
                        Ok(FrameSource::WindowsGraphics(capture))
                    }
                    Err(wgc_error) => {
                        tracing::warn!(
                            "Desktop Duplication ({error}), Windows Graphics Capture ({wgc_error:#}), using GDI"
                        );
                        Ok(FrameSource::Gdi(super::super::gdi::DesktopFrames::new(
                            width, height,
                        )?))
                    }
                }
            } else {
                tracing::warn!("DXGI Desktop Duplication unavailable ({error}), using GDI");
                Ok(FrameSource::Gdi(super::super::gdi::DesktopFrames::new(
                    width, height,
                )?))
            }
        }
        Err(error) => Err(error).context("DXGI Desktop Duplication"),
    }
}
