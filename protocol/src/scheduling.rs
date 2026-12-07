//! The stream's send threads run above normal priority when the host asks for it, so
//! a CPU-heavy game does not delay a frame's datagrams or an audio packet.

/// Raise the calling thread for the rest of its life.
///
/// - Windows: `THREAD_PRIORITY_HIGHEST` when enabled.
/// - macOS: always the user-interactive QoS class. Without it the scheduler may run the
///   thread on an efficiency core and coalesce its timers.
/// - Linux: always a 1 ns timer slack, so a pacing sleep does not overshoot by the default
///   50 µs. When enabled, also a higher nice value if the user may set one.
pub(crate) fn raise_current_thread(enabled: bool) {
    let enabled =
        enabled || std::env::var_os("RUSTYSHINE_REALTIME_THREADS").is_some_and(|v| v == "1");
    #[cfg(windows)]
    if enabled {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
        };
        // SAFETY: The pseudo handle of the calling thread and a documented priority.
        if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } == 0 {
            tracing::warn!(
                "Thread priority was not raised: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = enabled;
        // SAFETY: Applies to the calling thread only; the class is a documented constant.
        let result = unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
        };
        if result != 0 {
            tracing::warn!(
                "Thread QoS was not raised: {}",
                std::io::Error::from_raw_os_error(result)
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: PR_SET_TIMERSLACK changes the calling thread's timer slack only.
        if unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1 as libc::c_ulong, 0, 0, 0) } != 0 {
            tracing::debug!(
                "Timer slack was not lowered: {}",
                std::io::Error::last_os_error()
            );
        }
        if enabled {
            // SAFETY: `gettid` names the calling thread; `setpriority` applies to it alone.
            let raised =
                unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, -10) };
            if raised != 0 {
                tracing::debug!(
                    "Thread priority was not raised: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = enabled;
}
