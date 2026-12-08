//! The screen of a stream: prepared before it starts, held while it runs, and put
//! back when it is dropped.
use super::*;

pub struct Screen {
    pub(super) _lock: File,
    pub(super) path: PathBuf,
    pub(super) lease: Option<Lease>,
    pub(super) target: Option<Target>,
    pub name: String,
    pub(super) expected_mode: Option<(u32, u32, u32)>,
    pub(super) exclusive: bool,
    pub(super) virtual_monitor: bool,
    /// The stream goes on with this monitor on another desktop, so the layout stays.
    pub(super) keep_layout: bool,
}
impl Screen {
    /// A physical display, optionally switched to the stream's mode.
    pub fn prepare(
        selected: &str,
        profile: &DeviceProfile,
        s: &VideoStreamContext,
    ) -> Result<Self> {
        Self::prepare_with(selected, profile, s, None, |_| {
            anyhow::bail!("A virtual monitor needs a lease holder")
        })
    }

    /// Lease the monitor in this process, which must run elevated.
    pub(in crate::platform::windows) fn prepare_session(
        selected: &str,
        profile: &DeviceProfile,
        s: &VideoStreamContext,
        client: uuid::Uuid,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self> {
        let check = || {
            ensure!(
                !cancel.load(std::sync::atomic::Ordering::Acquire),
                "Connection ended"
            );
            Ok(())
        };
        Self::prepare_with(selected, profile, s, Some(client), |request| {
            check()?;
            let lease = Lease::open(request)?;
            check()?;
            Ok((lease.target, Some(lease)))
        })
    }

    /// Have another process lease the monitor; in service mode that is the broker.
    pub(in crate::platform::windows) fn prepare_remote(
        selected: &str,
        profile: &DeviceProfile,
        s: &VideoStreamContext,
        client: uuid::Uuid,
        acquire: impl FnOnce(MonitorRequest) -> Result<Target>,
    ) -> Result<Self> {
        Self::prepare_with(selected, profile, s, Some(client), |request| {
            Ok((acquire(request)?, None))
        })
    }

    /// Take over the monitor the stream already holds: it showed the sign-in or lock
    /// screen until now. `layout` is what the displays looked like before it appeared.
    /// A monitor that already is the primary display in the stream's mode is not
    /// touched at all.
    pub(in crate::platform::windows) fn adopt_remote(
        profile: &DeviceProfile,
        s: &VideoStreamContext,
        target: Target,
        layout: Option<Journal>,
    ) -> Result<Self> {
        validate_virtual_monitor(s)?;
        super::super::check_session()?;
        let dir = root()?;
        let lock = lock(&dir)?;
        let path = dir.join("recovery.json");
        // A journal on disk is older than the stream's copy: it holds the layout from
        // before any monitor of ours.
        if !path.try_exists()? {
            match layout {
                Some(layout) => save_journal(&path, layout)?,
                None => tracing::warn!("The stream's monitor came without a layout to restore"),
            }
        }
        let mut screen = Self {
            _lock: lock,
            path,
            lease: None,
            target: Some(target),
            name: String::new(),
            expected_mode: Some((s.width, s.height, s.fps)),
            exclusive: profile.exclusive,
            virtual_monitor: true,
            keep_layout: false,
        };
        if let Err(missing) = shown(target, s) {
            // Windows applies its saved layout to a session it attaches, which can
            // differ from what the previous desktop of the stream had set.
            tracing::info!("The stream's monitor is set up again: {missing:#}");
            wait_for_console_attachment()
                .and_then(|()| Topology::wait_until_stable())
                .context("Waiting for the Windows desktop to be ready")?;
        }
        screen.show(target, s)?;
        let source = screen.capture_target();
        retry(|| source.check())?;
        Ok(screen)
    }

    /// Make the monitor the primary display in the stream's mode. What already holds
    /// is left alone.
    fn show(&mut self, target: Target, s: &VideoStreamContext) -> Result<()> {
        let check = super::super::check_session;
        self.name = retry(|| Topology::activate(target, check))
            .context("Activating the virtual monitor")?;
        set_mode(&self.name, s, check).with_context(|| {
            format!(
                "The Rustyshine virtual monitor did not accept the mode {}×{} {} Hz",
                s.width, s.height, s.fps
            )
        })?;
        if s.video_format == rustyshine_protocol::seam::VideoFormat::HevcMain10 {
            if !video::output_is_hdr(&self.name) {
                enable_advanced_color(target)?;
            }
            retry(|| {
                ensure!(
                    video::output_is_hdr(&self.name),
                    "The virtual monitor did not switch to HDR10"
                );
                Ok(())
            })?;
        }
        // Games and new windows open on the primary display, so the stream's monitor takes it.
        let layout = Topology::read()?;
        if !layout.is_primary(target)? {
            layout
                .prioritize(target, false, check)
                .context("Making it the main display")?;
        }
        Ok(())
    }

    /// The monitor of a stream that the broker holds, not this process.
    pub(in crate::platform::windows) fn holds_stream_monitor(&self) -> bool {
        self.virtual_monitor && self.lease.is_none()
    }

    /// The stream goes on with its monitor on another desktop: the layout and its
    /// journal stay for the worker of that desktop and for the end of the stream.
    pub(in crate::platform::windows) fn leave(mut self) {
        self.keep_layout = true;
    }

    pub(super) fn prepare_with(
        selected: &str,
        profile: &DeviceProfile,
        s: &VideoStreamContext,
        client: Option<uuid::Uuid>,
        acquire: impl FnOnce(MonitorRequest) -> Result<(Target, Option<Lease>)>,
    ) -> Result<Self> {
        let client = if profile.virtual_monitor {
            validate_virtual_monitor(s)?;
            Some(client.context("No virtual monitor client ID")?)
        } else {
            None
        };
        super::super::check_session()?;
        let dir = root()?;
        let lock = lock(&dir)?;
        let path = dir.join("recovery.json");
        if profile.virtual_monitor || profile.match_mode || path.try_exists()? {
            wait_for_console_attachment()
                .and_then(|()| Topology::wait_until_stable())
                .context("Waiting for the Windows desktop to be ready")?;
            if profile.virtual_monitor && Topology::read()?.path_count == 0 {
                // A console without a monitor can come back with no display at all.
                // Nothing appears until a monitor does, so the stream's one goes in.
                tracing::info!(
                    "The console has no display: the stream's monitor becomes its only one"
                );
            }
        }
        match restore(&path) {
            Err(e) if e.is::<JournalArchived>() => tracing::warn!("{e:#}"),
            result => result.context("Restoring the previous display configuration")?,
        }
        let mut screen = Self {
            _lock: lock,
            path,
            lease: None,
            target: None,
            name: String::new(),
            expected_mode: (profile.virtual_monitor || profile.match_mode)
                .then_some((s.width, s.height, s.fps)),
            exclusive: profile.virtual_monitor && profile.exclusive,
            virtual_monitor: profile.virtual_monitor,
            keep_layout: false,
        };
        if profile.virtual_monitor || profile.match_mode {
            let journal = match client {
                Some(client) => Journal::capture_rustyshine(client),
                None => Journal::capture(),
            }
            .context("Reading the original display configuration")?;
            save_journal(&screen.path, journal)?;
        }
        if let Some(client) = client {
            super::super::check_session()?;
            // The monitor renders on the GPU that encodes, and starts in the stream's mode.
            let request = MonitorRequest::new(client, s, lease::encoder_gpu(s));
            let (target, lease) = acquire(request).context("Creating the Rustyshine monitor")?;
            screen.lease = lease;
            screen.target = Some(target);
            screen.show(target, s)?;
        } else {
            screen.name = video::choose_display(selected, &s.windows_encoder)?;
            if profile.match_mode {
                set_mode(&screen.name, s, super::super::check_session)?;
            }
        }
        let source = screen.capture_target();
        retry(|| source.check())?;
        Ok(screen)
    }
    pub fn is_exclusive(&self) -> bool {
        self.exclusive
    }
    // Call only when the active stream has proved that it can carry video and input.
    pub fn engage_exclusive(&self) -> Result<()> {
        if !self.is_exclusive() {
            return Ok(());
        }
        super::super::check_session()?;
        // Physical outputs go dark only while the monitor is known to be kept. In
        // service mode the broker holds the lease and the network service checks it
        // on every frame, so a lost lease ends the stream and restores the layout.
        self.check_lease()?;
        let target = self.target.context("The virtual display is unavailable")?;
        let layout = Topology::read()?;
        layout.find(target)?;
        if layout.path_count > 1 {
            layout.prioritize(target, true, super::super::check_session)?;
            let active = Topology::read()?;
            active.find(target)?;
            ensure!(
                active.path_count == 1,
                "Windows did not confirm the exclusive virtual display"
            );
        }
        Ok(())
    }
    pub(in crate::platform::windows) fn check_lease(&self) -> Result<()> {
        match &self.lease {
            Some(lease) => lease.check(),
            None => Ok(()),
        }
    }
    pub(in crate::platform::windows) fn capture_target(&self) -> CaptureTarget {
        CaptureTarget {
            target: self.target,
            name: self.name.clone(),
            expected_mode: self.expected_mode,
            require_primary: true,
            virtual_wgc_fallback: self.virtual_monitor,
        }
    }
    pub fn open_capture(&self, s: &VideoStreamContext) -> Result<video::Capture> {
        self.capture_target().open_capture(s)
    }
    pub(in crate::platform::windows) fn restore_displays(&mut self) -> Result<()> {
        restore_with_lease(&self.path, self.lease.take(), false)
    }
}
/// The monitor already is the primary display in the stream's mode.
fn shown(target: Target, s: &VideoStreamContext) -> Result<()> {
    let name = virtual_name(target)?;
    ensure!(
        Topology::read()?.is_primary(target)?,
        "The virtual display is not the main one"
    );
    let (w, h, hz) = current_mode(&name)?;
    ensure!(
        (w, h, hz) == (s.width, s.height, s.fps),
        "Actual mode {w}×{h} {hz} Hz"
    );
    ensure!(
        s.video_format != rustyshine_protocol::seam::VideoFormat::HevcMain10
            || video::output_is_hdr(&name),
        "HDR10 is off"
    );
    Ok(())
}
pub(in crate::platform::windows) fn validate_virtual_monitor(s: &VideoStreamContext) -> Result<()> {
    ensure!(
        s.video_format != rustyshine_protocol::seam::VideoFormat::HevcMain10
            || lease::hdr_supported(),
        "The Rustyshine virtual monitor does not support HDR10 on this computer"
    );
    Ok(())
}
pub(super) fn require_primary_default() -> bool {
    true
}
#[derive(Serialize, Deserialize)]
pub(in crate::platform::windows) struct CaptureTarget {
    pub(super) target: Option<Target>,
    pub(super) name: String,
    pub(super) expected_mode: Option<(u32, u32, u32)>,
    #[serde(default = "require_primary_default")]
    pub(super) require_primary: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) virtual_wgc_fallback: bool,
}
impl CaptureTarget {
    pub(super) fn check(&self) -> Result<()> {
        super::super::check_session()?;
        if let Some(target) = self.target {
            ensure!(
                virtual_name(target)? == self.name,
                "The virtual display binding changed"
            );
            let rect = video::bounds(&self.name)
                .context("The display was created, but capture is unavailable")?;
            ensure!(
                !self.require_primary || (rect.left == 0 && rect.top == 0),
                "The virtual display did not become the main one"
            );
        }
        let (w, h, hz) = current_mode(&self.name)?;
        if let Some((width, height, fps)) = self.expected_mode {
            ensure!(
                (w, h, hz) == (width, height, fps),
                "Actual mode {w}×{h} {hz} Hz, requested {width}×{height} {fps} Hz"
            );
        }
        Ok(())
    }
    pub fn open_capture(&self, s: &VideoStreamContext) -> Result<video::Capture> {
        // DXGI may briefly deny duplication after Windows has published a new mode.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut previous_loss = false;
        loop {
            let error = match self.try_capture(s, false) {
                Ok(capture) => return Ok(capture),
                Err(error) => error,
            };
            let lost = error
                .downcast_ref::<windows::core::Error>()
                .is_some_and(|e| {
                    e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST
                });
            if lost
                && previous_loss
                && s.video_format != rustyshine_protocol::seam::VideoFormat::HevcMain10
            {
                require_user_desktop()?;
                tracing::warn!("Repeated DXGI access loss, using GDI on the user desktop");
                return self.try_capture(s, true).context("GDI desktop capture");
            }
            if Instant::now() >= deadline {
                if self.virtual_wgc_fallback
                    && s.video_format != rustyshine_protocol::seam::VideoFormat::Hevc444
                    && s.video_format != rustyshine_protocol::seam::VideoFormat::HevcMain10
                {
                    tracing::warn!(
                        "Graphics capture failed to start for the session monitor: {error:#}; trying GDI"
                    );
                    return self.try_capture(s, true).context("GDI desktop capture");
                }
                return Err(error);
            }
            previous_loss = lost;
            thread::sleep(Duration::from_millis(120));
        }
    }
    pub(super) fn try_capture(&self, s: &VideoStreamContext, gdi: bool) -> Result<video::Capture> {
        self.check()?;
        let mut capture =
            video::Capture::new_with_virtual_wgc(&self.name, s, gdi, self.virtual_wgc_fallback)
                .context("The display was selected, but capture or the encoder is unavailable")?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if capture.next(true)?.is_some() {
                break;
            }
            if Instant::now() >= deadline {
                // An idle screen may not generate a DXGI frame until the user moves a window.
                // Keep the duplication session alive during the temporary GDI capture.
                capture.use_gdi_until_present()?;
                ensure!(
                    capture.next(true)?.is_some(),
                    "Could not get the first frame of the display"
                );
                break;
            }
        }
        self.check()?;
        Ok(capture)
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        if self.keep_layout {
            return;
        }
        if let Err(e) = self.restore_displays() {
            tracing::error!("Restoring displays: {e:#}");
        }
    }
}
