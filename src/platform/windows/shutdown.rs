#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::Console::{
        CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
    },
    core::BOOL,
};

static REQUESTED: OnceLock<Arc<AtomicBool>> = OnceLock::new();
static CLEANED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn console_event(kind: u32) -> BOOL {
    if let Some(stop) = REQUESTED.get() {
        stop.store(true, Ordering::Release);
    }
    if matches!(
        kind,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        // For a closing console Windows ends the process when the callback returns.
        // Give the host loop a chance to release input and restore its display journal.
        let deadline = Instant::now() + Duration::from_millis(4500);
        while !CLEANED.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
    true.into()
}

pub struct Shutdown;
impl Shutdown {
    pub fn register(stop: Arc<AtomicBool>) -> Result<Self> {
        ensure!(
            REQUESTED.set(stop).is_ok(),
            "The shutdown handler is already registered"
        );
        unsafe {
            SetConsoleCtrlHandler(Some(console_event), true)?;
        }
        Ok(Self)
    }
}
impl Drop for Shutdown {
    fn drop(&mut self) {
        CLEANED.store(true, Ordering::Release);
        let _ = unsafe { SetConsoleCtrlHandler(Some(console_event), false) };
    }
}
