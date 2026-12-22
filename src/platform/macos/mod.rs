#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
mod power;

use super::{ActiveStream, Capabilities, DeviceOption, Guard, Platform, StreamIo, StreamScreen};
use crate::settings::DeviceProfile;
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::{
    ColorSpace, EncodedFrame, InputEvent, ReceivedInput, VideoFormat, VideoStreamContext,
};
use serde::Deserialize;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::{Path, PathBuf},
    ptr::{self, NonNull},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn rs_mac_capabilities() -> *mut c_char;
    fn rs_mac_probe_h264() -> bool;
    fn rs_mac_free(message: *mut c_char);
    fn rs_mac_mode(id: *const c_char, width: *mut u32, height: *mut u32, hz: *mut u32) -> bool;
    fn rs_mac_start(
        id: *const c_char,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        full_range: bool,
        rec601_matrix: bool,
        io: *mut c_void,
        error: *mut *mut c_char,
    ) -> *mut c_void;
    fn rs_mac_stop(stream: *mut c_void);
    fn rs_mac_input(stream: *mut c_void, kind: c_int, a: i32, b: i32, c: i32, d: i32);
    fn rs_mac_main_loop(icon: *const u8, icon_length: usize);
    fn rs_mac_end_main_loop();
    fn rs_mac_set_panel_url(url: *const c_char);
}

fn set_panel_url(url: &str) -> Result<()> {
    let url = CString::new(url)?;
    unsafe { rs_mac_set_panel_url(url.as_ptr()) };
    Ok(())
}
fn run_with_main_loop(job: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    struct EndLoop;
    impl Drop for EndLoop {
        fn drop(&mut self) {
            unsafe { rs_mac_end_main_loop() };
        }
    }
    let worker = std::thread::Builder::new()
        .name("rustyshine-host".into())
        .spawn(move || {
            let _end = EndLoop;
            job()
        })?;
    let icon = include_bytes!("rustyshine_tray.png");
    unsafe { rs_mac_main_loop(icon.as_ptr(), icon.len()) };
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("The host thread ended unexpectedly"))?
}

/// ScreenCaptureKit capture and VideoToolbox encoding on Apple Silicon.
pub struct Macos;

impl Platform for Macos {
    type Screen = Screen;

    fn run(host: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
        run_with_main_loop(host)
    }
    fn on_shutdown(stop: Arc<AtomicBool>) -> Result<Guard> {
        Ok(Box::new(super::unix::Shutdown::register(stop)?))
    }
    fn keep_awake() -> Option<Guard> {
        power::KeepAwake::new().map(|awake| Box::new(awake) as Guard)
    }
    fn protect_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
        super::unix::private_profile(dir, default_profile)
    }
    fn show_owner_link(url: &str, _stop: &Arc<AtomicBool>) -> Result<Option<Guard>> {
        set_panel_url(url)?;
        Ok(None)
    }
    fn read_capabilities() -> Capabilities {
        read_capabilities()
    }
    fn read_hardware() -> super::hardware::HardwareReport {
        super::hardware::portable_report()
    }
    fn current_mode(display: &str) -> Result<(u32, u32, u32)> {
        current_mode(display)
    }
    fn prepare(
        display: &str,
        profile: &DeviceProfile,
        video: &VideoStreamContext,
        cancel: &AtomicBool,
        _owner: &str,
    ) -> Result<Screen> {
        prepare(display, profile, video, cancel)
    }
}

fn owned_message(s: *mut c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let value = unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
    unsafe { rs_mac_free(s) };
    Some(value)
}

#[derive(Deserialize)]
struct Display {
    id: String,
    name: String,
}
#[derive(Deserialize)]
struct MacCapabilities {
    displays: Vec<Display>,
    capture: bool,
    input: bool,
}

fn cached_h264(
    last: &mut Option<(Instant, bool)>,
    now: Instant,
    probe: impl FnOnce() -> bool,
) -> bool {
    if let Some((when, available)) = *last
        && (available || now.duration_since(when) < Duration::from_secs(5))
    {
        return available;
    }
    let available = probe();
    *last = Some((now, available));
    available
}

fn read_capabilities() -> Capabilities {
    let mut caps = Capabilities {
        os: "macOS".into(),
        ..Default::default()
    };
    // Unit tests run on worker threads of a process that never started AppKit, where the
    // first CoreGraphics call aborts in CGS_REQUIRE_INIT. The panel's API tests ask for
    // the capabilities; they get an empty Mac.
    if cfg!(test) {
        return caps;
    }
    let info = owned_message(unsafe { rs_mac_capabilities() })
        .and_then(|json| serde_json::from_str::<MacCapabilities>(&json).ok());
    let Some(info) = info else {
        caps.diagnostics
            .push("Не удалось получить сведения о Mac".into());
        return caps;
    };
    caps.displays = info
        .displays
        .into_iter()
        .map(|d| DeviceOption {
            id: d.id,
            name: d.name,
            ..DeviceOption::default()
        })
        .collect();
    static H264: std::sync::Mutex<Option<(Instant, bool)>> = std::sync::Mutex::new(None);
    if cached_h264(&mut H264.lock().unwrap(), Instant::now(), || unsafe {
        rs_mac_probe_h264()
    }) {
        caps.codecs.push(VideoFormat::H264);
        caps.encoders.push("VideoToolbox".into());
    } else {
        caps.diagnostics
            .push("Аппаратный кодировщик H.264 недоступен".into());
    }
    if !info.capture {
        caps.diagnostics.push("В меню Rustyshine на этом Mac выберите «Разрешить запись экрана и ввод…» и включите запись экрана и системного звука".into());
    }
    if !info.input {
        caps.diagnostics.push("Разрешите Rustyshine управление в разделе «Универсальный доступ» настроек конфиденциальности macOS".into());
    }
    caps.default_audio = "ScreenCaptureKit".into();
    caps
}

fn current_mode(display: &str) -> Result<(u32, u32, u32)> {
    // As in read_capabilities: a unit test process never started AppKit, and the first
    // CoreGraphics call there aborts in CGS_REQUIRE_INIT. The panel's screen label test
    // asks for the mode of a display that does not exist; it gets the same error.
    ensure!(!cfg!(test), "The Mac display is unavailable");
    let id = CString::new(display)?;
    let (mut width, mut height, mut hz) = (0, 0, 0);
    ensure!(
        unsafe { rs_mac_mode(id.as_ptr(), &mut width, &mut height, &mut hz) },
        "The Mac display is unavailable"
    );
    Ok((width, height, hz))
}

pub struct Screen {
    id: String,
}
fn prepare(
    display: &str,
    profile: &DeviceProfile,
    video: &VideoStreamContext,
    cancel: &AtomicBool,
) -> Result<Screen> {
    ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
    ensure!(
        !profile.virtual_monitor && !profile.match_mode,
        "Choose a physical Mac display in its current mode"
    );
    ensure!(
        video.video_format == VideoFormat::H264,
        "For a macOS host choose H.264 in Moonlight"
    );
    let caps = super::capabilities();
    let id = if display.is_empty() {
        caps.displays.first()
    } else {
        caps.displays.iter().find(|d| d.id == display)
    }
    .context("The selected Mac display is unavailable")?
    .id
    .clone();
    current_mode(&id)?;
    Ok(Screen { id })
}

impl StreamScreen for Screen {
    fn name(&self) -> &str {
        &self.id
    }
    fn restore(&mut self) -> Result<()> {
        Ok(())
    }
    fn start(
        &mut self,
        video: &VideoStreamContext,
        audio: &str,
        io: StreamIo,
    ) -> Result<Box<dyn ActiveStream>> {
        ensure!(
            audio.is_empty(),
            "On a Mac only system audio can be captured"
        );
        let id = CString::new(self.id.as_str())?;
        let bitrate = u32::try_from(video.bitrate)?;
        let rec601_matrix = match video.color_space {
            ColorSpace::Rec601 => true,
            ColorSpace::Rec709 => false,
            ColorSpace::Rec2020 => bail!(
                "Moonlight asked for SDR Rec.2020. Capture on macOS offers the Rec.601 and Rec.709 matrices."
            ),
        };
        let mut error = ptr::null_mut();
        // Native ARC owns this reference on all paths, including startup errors and late callbacks.
        let context = Box::into_raw(Box::new(io)).cast();
        let stream = unsafe {
            rs_mac_start(
                id.as_ptr(),
                video.width,
                video.height,
                video.fps,
                bitrate,
                video.full_range,
                rec601_matrix,
                context,
                &mut error,
            )
        };
        let detail = owned_message(error);
        let Some(handle) = NonNull::new(stream) else {
            bail!(
                "{}",
                detail
                    .as_deref()
                    .unwrap_or("Could not start the Mac stream")
            );
        };
        Ok(Box::new(MacStream(handle)))
    }
}

struct MacStream(NonNull<c_void>);
// All entry points synchronize native callbacks and input. Only the host owns this handle.
unsafe impl Send for MacStream {}
impl ActiveStream for MacStream {
    fn encoder(&self) -> &str {
        "Apple VideoToolbox"
    }
    fn input(&mut self, event: ReceivedInput) {
        use InputEvent::*;
        let (kind, a, b, c, d) = match event.event {
            KeyDown { keycode } => (1, keycode as i32, 0, 0, 0),
            KeyUp { keycode } => (2, keycode as i32, 0, 0, 0),
            MouseMoveRelative { dx, dy } => (3, dx.into(), dy.into(), 0, 0),
            MouseMoveAbsolute {
                x,
                y,
                screen_width,
                screen_height,
            } => (
                4,
                x.into(),
                y.into(),
                screen_width.into(),
                screen_height.into(),
            ),
            MouseButtonDown { button } => (5, button as i32, 0, 0, 0),
            MouseButtonUp { button } => (6, button as i32, 0, 0, 0),
            ScrollVertical { amount } => (7, amount.into(), 0, 0, 0),
            ScrollHorizontal { amount } => (8, amount.into(), 0, 0, 0),
            _ => return,
        };
        unsafe { rs_mac_input(self.0.as_ptr(), kind, a, b, c, d) };
    }
}
impl Drop for MacStream {
    fn drop(&mut self) {
        unsafe { rs_mac_stop(self.0.as_ptr()) };
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_release_io(io: *mut c_void) {
    drop(unsafe { Box::from_raw(io.cast::<StreamIo>()) });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_wants_keyframe(io: *mut c_void) -> bool {
    let io = unsafe { &*io.cast::<StreamIo>() };
    io.control.ready.drain_controls(io.recovery.try_iter()).0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_cancelled(io: *mut c_void) -> bool {
    unsafe { &*io.cast::<StreamIo>() }
        .control
        .cancel
        .load(Ordering::Acquire)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_can_encode(io: *mut c_void) -> bool {
    let io = unsafe { &*io.cast::<StreamIo>() };
    if io.video.is_full() {
        io.control
            .telemetry
            .production
            .skipped_before_encode
            .fetch_add(1, Ordering::Relaxed);
        return false;
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_waiting_for_keyframe(io: *mut c_void) {
    unsafe { &*io.cast::<StreamIo>() }
        .control
        .telemetry
        .production
        .waiting_for_idr
        .fetch_add(1, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_video(
    io: *mut c_void,
    data: *const u8,
    size: usize,
    idr: bool,
    fresh: bool,
    age_us: u64,
) -> bool {
    let io = unsafe { &*io.cast::<StreamIo>() };
    if data.is_null() || size == 0 || io.video.is_full() {
        io.control
            .telemetry
            .production
            .queue_drops
            .fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let now = Instant::now();
    let sent = io
        .video
        .try_send(EncodedFrame {
            data: unsafe { std::slice::from_raw_parts(data, size) }.to_vec(),
            is_key_frame: idr,
            desktop_updated: fresh,
            ready_ts: now,
            queued_ts: Instant::now(),
            capture_ts: now
                .checked_sub(Duration::from_micros(age_us))
                .unwrap_or(now),
            present_lag: None,
        })
        .is_ok();
    if !sent {
        io.control
            .telemetry
            .production
            .queue_drops
            .fetch_add(1, Ordering::Relaxed);
    }
    sent
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_audio(io: *mut c_void, data: *const f32, frames: usize) {
    let io = unsafe { &*io.cast::<StreamIo>() };
    if !data.is_null() && frames > 0 && frames <= 48_000 {
        io.audio_metrics.offer(&io.audio, frames * 2, || unsafe {
            std::slice::from_raw_parts(data, frames * 2).to_vec()
        });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rs_mac_error(io: *mut c_void, message: *const c_char, audio_only: bool) {
    let io = unsafe { &*io.cast::<StreamIo>() };
    let text = unsafe { CStr::from_ptr(message) }
        .to_string_lossy()
        .into_owned();
    if audio_only {
        io.control.audio_warning(Some(text));
    } else {
        io.control.fail(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_encoder_probe_retries_and_success_stays_cached() {
        let start = Instant::now();
        let mut last = None;
        assert!(!cached_h264(&mut last, start, || false));
        assert!(!cached_h264(
            &mut last,
            start + Duration::from_secs(1),
            || panic!("early retry")
        ));
        assert!(cached_h264(
            &mut last,
            start + Duration::from_secs(5),
            || true
        ));
        assert!(cached_h264(
            &mut last,
            start + Duration::from_secs(60),
            || panic!("already available")
        ));
    }
}
