//! Scheduling for the capture loop when the "realtime threads" experiment is on: an
//! MMCSS "Capture" task at high priority, its process above normal priority and exempt
//! from EcoQoS, so a CPU-heavy game on a hybrid CPU does not park it on an E-core.
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, AVRT_PRIORITY_HIGH, AvRevertMmThreadCharacteristics,
            AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority, GetCurrentProcess,
            PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass,
            SetProcessInformation,
        },
    },
    core::w,
};

/// Undoes the MMCSS registration of the capture thread when the stream ends.
pub(super) struct CaptureTask(HANDLE);

impl Drop for CaptureTask {
    fn drop(&mut self) {
        // SAFETY: The handle came from AvSetMmThreadCharacteristicsW on this thread.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// Raise the calling capture thread and its process. `None` when the experiment is off
/// or MMCSS refused. The process changes stay for the rest of the process.
pub(super) fn raise_capture(enabled: bool) -> Option<CaptureTask> {
    let enabled =
        enabled || std::env::var_os("RUSTYSHINE_REALTIME_THREADS").is_some_and(|v| v == "1");
    if !enabled {
        return None;
    }
    if let Err(error) =
        // SAFETY: Pseudo handle of this process and a documented priority class.
        unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) }
    {
        tracing::warn!("The process priority class was not changed: {error}");
    }
    let throttling = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: The structure matches ProcessPowerThrottling and lives for the call.
    if let Err(error) = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&throttling as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    } {
        tracing::warn!("EcoQoS was not turned off for the capture process: {error}");
    }
    let mut index = 0;
    // SAFETY: A documented MMCSS task name and an out parameter for its index.
    match unsafe { AvSetMmThreadCharacteristicsW(w!("Capture"), &mut index) } {
        Ok(task) => {
            // SAFETY: The task handle was just returned for this thread.
            if let Err(error) = unsafe { AvSetMmThreadPriority(task, AVRT_PRIORITY_HIGH) } {
                tracing::warn!("The MMCSS priority was not raised: {error}");
            }
            tracing::info!("The capture thread is registered with MMCSS «Capture»");
            Some(CaptureTask(task))
        }
        Err(error) => {
            tracing::warn!("MMCSS is unavailable for the capture thread: {error}");
            None
        }
    }
}

/// Register the calling WASAPI capture thread with MMCSS "Pro Audio", as audio
/// applications do, so a busy game does not delay the loopback reads. `None` when MMCSS
/// refused; the thread then runs at its normal priority.
pub(super) fn raise_audio() -> Option<CaptureTask> {
    let mut index = 0;
    // SAFETY: A documented MMCSS task name and an out parameter for its index.
    match unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) } {
        Ok(task) => Some(CaptureTask(task)),
        Err(error) => {
            tracing::debug!("MMCSS is unavailable for audio capture: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capture_task_registers_and_reverts() {
        // A thread of its own, so the raised priority ends with it.
        std::thread::spawn(|| {
            let task = raise_capture(true).expect("MMCSS registers a capture thread");
            drop(task);
        })
        .join()
        .unwrap();
    }
}
