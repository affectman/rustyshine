//! Windows service control, session identity and local IPC.
use super::role::Role;
use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::*, Environment::*, EventLog::*, JobObjects::*, Pipes::*, Registry::*,
            RemoteDesktop::*, Services::*, StationsAndDesktops::*, SystemServices::*, Threading::*,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};
mod access;
mod broker;
mod desktop;
mod display_lease;
mod elevated_game;
mod ipc;
mod power;
mod priority;
pub(crate) use access::private_profile;
pub(in crate::platform::windows) use access::{
    admin_input_approved, request_session_access, write_session_access,
};
pub(in crate::platform::windows) use broker::contain_capture_child;
pub(in crate::platform::windows) use broker::{dispatch, stop_wake, stopping};
pub(in crate::platform::windows) use desktop::{attach_login, detach_login, locked_desktop};
pub(in crate::platform::windows) use display_lease::RemoteLease;
pub(in crate::platform::windows) use elevated_game::{
    APPROVE as APPROVE_ELEVATED, elevated_game_approved, request_elevated_game,
    request_elevated_launch, write_elevated_game,
};
pub(in crate::platform::windows) use ipc::{PipeKind, accept_pipe, connect_pipe, panel_client};
pub(in crate::platform::windows) use power::{PowerAction, can_sleep, power_now, request_power};
pub(in crate::platform::windows) use priority::request_mark;
type WinResult<T> = Result<T, u32>;
const REGISTRY: PCWSTR = w!("SOFTWARE\\Rustyshine\\Console");
const NETWORK: PCWSTR = w!("RustyshineNetwork");
const BROKER: PCWSTR = w!("RustyshineConsole");
fn ok(value: i32) -> WinResult<()> {
    if value == 0 {
        // SAFETY: reads the calling thread's last error, right after the failed call.
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}
/// Take ownership of a handle a Win32 call just returned to this caller.
fn handle(value: HANDLE) -> WinResult<OwnedHandle> {
    if value.is_null() || value == INVALID_HANDLE_VALUE {
        // SAFETY: reads the calling thread's last error, right after the failed call.
        Err(unsafe { GetLastError() })
    } else {
        // SAFETY: the handle is valid and nothing else owns or closes it.
        Ok(unsafe { OwnedHandle::from_raw_handle(value) })
    }
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
/// # Safety
/// `p` points to a NUL-terminated UTF-16 string.
unsafe fn string(p: PCWSTR) -> String {
    let mut n = 0;
    // SAFETY: the caller's string is read up to and excluding its terminator.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: `Local` owns a LocalAlloc allocation and frees it once.
        unsafe {
            LocalFree(self.0);
        }
    }
}
struct Wts(*mut c_void);
impl Drop for Wts {
    fn drop(&mut self) {
        // SAFETY: `Wts` owns a WTS API allocation and frees it once.
        unsafe {
            WTSFreeMemory(self.0);
        }
    }
}
fn descriptor(s: &str) -> WinResult<Local> {
    // SAFETY: the SDDL string lives through the call, and `Local` takes the descriptor.
    unsafe {
        let mut p = null_mut();
        ok(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(s).as_ptr(),
            SDDL_REVISION_1,
            &mut p,
            null_mut(),
        ))?;
        Ok(Local(p))
    }
}
fn attrs(desc: &Local) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: desc.0,
        bInheritHandle: 0,
    }
}
pub(in crate::platform::windows) fn token(proc: HANDLE, access: u32) -> WinResult<OwnedHandle> {
    // SAFETY: the caller keeps `proc` open, and `handle` takes the new token.
    unsafe {
        let mut p = null_mut();
        ok(OpenProcessToken(proc, access, &mut p))?;
        handle(p)
    }
}
/// # Safety
/// `token` is open, and `class` is the TOKEN_INFORMATION_CLASS whose layout is `T`.
unsafe fn token_info<T: Default>(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> WinResult<T> {
    // SAFETY: GetTokenInformation writes at most `size_of::<T>()` bytes into `output`.
    unsafe {
        let mut output = T::default();
        let mut bytes = 0;
        ok(GetTokenInformation(
            token,
            class,
            (&mut output as *mut T).cast(),
            size_of::<T>() as u32,
            &mut bytes,
        ))?;
        Ok(output)
    }
}
fn sid_string(sid: PSID) -> WinResult<String> {
    // SAFETY: the caller's SID is valid for the call. The string Windows allocates is
    // NUL-terminated and read before `_memory` frees it.
    unsafe {
        let mut buf = null_mut();
        ok(ConvertSidToStringSidW(sid, &mut buf))?;
        let _memory = Local(buf.cast());
        Ok(string(buf))
    }
}
pub(in crate::platform::windows) fn user_sid(token: HANDLE) -> WinResult<String> {
    // SAFETY: the caller keeps `token` open. The second call writes `size` bytes into
    // aligned storage of at least that size, which then holds a TOKEN_USER whose SID
    // points into the same storage.
    unsafe {
        let mut size = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        if size < size_of::<TOKEN_USER>() as u32 {
            return Err(ERROR_INVALID_SID);
        }
        // TOKEN_USER contains a pointer and must be naturally aligned.
        let mut storage = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        ok(GetTokenInformation(
            token,
            TokenUser,
            storage.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        sid_string((*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}
/// The process id of the running RustyshineConsole broker, or 0.
pub(in crate::platform::windows) fn broker_pid() -> u32 {
    service_pid(BROKER)
}
/// The user SID of another process.
pub(in crate::platform::windows) fn process_user(pid: u32) -> WinResult<String> {
    // SAFETY: `process` and `t` own their handles while they are used.
    unsafe {
        let process = handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        let t = token(process.as_raw_handle(), TOKEN_QUERY)?;
        user_sid(t.as_raw_handle())
    }
}
/// The SID of this process's user and whether its token is elevated.
pub(in crate::platform::windows) fn current_user() -> WinResult<(String, bool)> {
    // SAFETY: returns the pseudo-handle of this process, which needs no closing.
    let t = token(unsafe { GetCurrentProcess() }, TOKEN_QUERY)?;
    Ok((user_sid(t.as_raw_handle())?, elevated(t.as_raw_handle())))
}
/// This process runs with the limited half of an administrator's token: Windows
/// elevates what asks for the highest rights the account has.
pub(in crate::platform::windows) fn limited_administrator() -> bool {
    // SAFETY: returns the pseudo-handle of this process, which needs no closing.
    token(unsafe { GetCurrentProcess() }, TOKEN_QUERY).is_ok_and(|t| {
        // SAFETY: the class matches TOKEN_ELEVATION_TYPE.
        unsafe { token_info::<TOKEN_ELEVATION_TYPE>(t.as_raw_handle(), TokenElevationType) }
            .is_ok_and(|kind| kind == TokenElevationTypeLimited)
    })
}
fn elevated(token: HANDLE) -> bool {
    token_elevated(token).unwrap_or(false)
}
pub(in crate::platform::windows) fn token_elevated(token: HANDLE) -> WinResult<bool> {
    // SAFETY: TokenElevation is laid out as TOKEN_ELEVATION; the caller keeps `token` open.
    unsafe { token_info::<TOKEN_ELEVATION>(token, TokenElevation).map(|v| v.TokenIsElevated != 0) }
}
fn registry_sid(name: PCWSTR) -> Option<String> {
    // SAFETY: RegGetValueW writes at most `size` bytes into `sid`, and RRF_RT_REG_SZ
    // makes it NUL-terminate the string.
    unsafe {
        let mut sid = [0u16; SECURITY_MAX_SID_SIZE as usize * 3];
        let mut size = size_of_val(&sid) as u32;
        if RegGetValueW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            name,
            RRF_RT_REG_SZ,
            null_mut(),
            sid.as_mut_ptr().cast(),
            &mut size,
        ) != 0
        {
            return None;
        }
        Some(String::from_utf16_lossy(
            &sid[..sid.iter().position(|&x| x == 0)?],
        ))
    }
}
fn approved(sid: &str) -> bool {
    !sid.is_empty() && registry_sid(w!("ApprovedInputOwner")).as_deref() == Some(sid)
}
fn session_info(session: u32) -> Option<WTSINFOEX_LEVEL1_W> {
    // SAFETY: the buffer is read as WTSINFOEXW only after the null and size checks,
    // and copied out before `_allocation` frees it.
    unsafe {
        let mut raw = null_mut();
        let mut len = 0;
        if WTSQuerySessionInformationW(null_mut(), session, WTSSessionInfoEx, &mut raw, &mut len)
            == 0
        {
            return None;
        }
        let _allocation = Wts(raw.cast());
        if raw.is_null() || (len as usize) < size_of::<WTSINFOEXW>() {
            return None;
        }
        let info = &*raw.cast::<WTSINFOEXW>();
        if info.Level == 1 {
            Some(info.Data.WTSInfoExLevel1)
        } else {
            None
        }
    }
}
struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `ScHandle` owns the open service handle and closes it once.
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}
fn service_pid(name: PCWSTR) -> u32 {
    // SAFETY: `manager` and `svc` own their handles, and the status is written into a
    // buffer of the size passed.
    unsafe {
        let manager = ScHandle(OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT));
        if manager.0.is_null() {
            return 0;
        }
        let svc = ScHandle(OpenServiceW(manager.0, name, SERVICE_QUERY_STATUS));
        if svc.0.is_null() {
            return 0;
        }
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut size = 0;
        if QueryServiceStatusEx(
            svc.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of_val(&status) as u32,
            &mut size,
        ) != 0
            && status.dwCurrentState == SERVICE_RUNNING
        {
            status.dwProcessId
        } else {
            0
        }
    }
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Source {
    pid: u32,
    role: u32,
    session: u32,
    broker_pid: u32,
}
impl Source {
    fn role(&self) -> Role {
        Role::from_code(self.role)
    }
}
fn registered(name: PCWSTR) -> Option<Source> {
    // SAFETY: RegGetValueW writes at most `size` bytes into `src`, a plain `repr(C)`
    // struct of integers, and a value of another size is refused.
    unsafe {
        let mut src = Source::default();
        let mut size = size_of::<Source>() as u32;
        if RegGetValueW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            name,
            RRF_RT_REG_BINARY,
            null_mut(),
            (&mut src as *mut Source).cast(),
            &mut size,
        ) != 0
            || size != size_of::<Source>() as u32
            || src.broker_pid == 0
            || !running_broker(src.broker_pid)
        {
            return None;
        }
        Some(src)
    }
}

/// How long a confirmed broker PID is trusted without asking SCM again.
const BROKER_RECHECK: Duration = Duration::from_secs(1);

/// Whether `claimed` is the PID of the running broker. The capture, audio and input
/// threads read the registry every 100 ms; asking SCM each time (three calls) stalled
/// whichever hot thread refreshed. The broker PID changes only when the broker restarts,
/// and an entry that names another PID is checked with SCM at once.
fn running_broker(claimed: u32) -> bool {
    static CONFIRMED: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    let mut confirmed = CONFIRMED.lock().unwrap_or_else(|e| e.into_inner());
    if broker_confirmed(*confirmed, claimed, Instant::now()) {
        return true;
    }
    let pid = service_pid(BROKER);
    *confirmed = (pid != 0).then(|| (Instant::now(), pid));
    pid == claimed
}

fn broker_confirmed(confirmed: Option<(Instant, u32)>, claimed: u32, now: Instant) -> bool {
    confirmed.is_some_and(|(at, pid)| pid == claimed && now.duration_since(at) < BROKER_RECHECK)
}
fn panel_pid() -> u32 {
    registered(w!("Panel"))
        .filter(|s| s.role() == Role::Owner)
        .map_or(0, |s| s.pid)
}
pub(in crate::platform::windows) fn current_owner_panel() -> bool {
    panel_pid() == std::process::id()
        && session_info(WTS_CURRENT_SESSION).is_some_and(|s| {
            s.SessionState == WTSActive && s.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
        })
}
pub(in crate::platform::windows) fn input_pid() -> u32 {
    registered(w!("Input"))
        .filter(|s| {
            // SAFETY: this function has no pointer arguments.
            s.role() == Role::Owner && s.session == unsafe { WTSGetActiveConsoleSessionId() }
        })
        .map_or(0, |s| s.pid)
}
static CAPTURE_ARMED: AtomicBool = AtomicBool::new(false);
const CAPTURE_STALLED_EXIT_CODE: u32 = 0xe000_0001;

pub(in crate::platform::windows) fn terminate_stalled_capture() -> ! {
    // No DLL shutdown on a process that may be blocked inside a capture driver.
    // SAFETY: ends this very process through its pseudo-handle; nothing runs after it.
    unsafe { TerminateProcess(GetCurrentProcess(), CAPTURE_STALLED_EXIT_CODE) };
    std::process::abort();
}

pub(in crate::platform::windows) fn arm_capture_stop() {
    CAPTURE_ARMED.store(true, Ordering::Release);
}

static PUBLISHED: super::recent::Recent<Option<u32>> = super::recent::Recent::new();

/// True once this process has been published and the broker has since replaced or
/// cleared it. The capture loops ask on every tick, so the registry and SCM answer is
/// reused for 100 ms, well inside the broker's 1.2 s.
pub(in crate::platform::windows) fn capture_retired() -> bool {
    capture_stop(
        CAPTURE_ARMED.load(Ordering::Acquire),
        PUBLISHED.get(published_source_pid),
        std::process::id(),
    )
}

/// The same answer, read now: for an accept that sleeps until the answer changes
/// instead of asking again. `capture_retired` reuses it, so the loop that the accept
/// returns to agrees with the reason it returned.
fn capture_retired_now() -> bool {
    capture_stop(
        CAPTURE_ARMED.load(Ordering::Acquire),
        PUBLISHED.refresh(published_source_pid),
        std::process::id(),
    )
}

fn published_source_pid() -> Option<u32> {
    registered(w!("Source")).map(|src| src.pid)
}

pub(in crate::platform::windows) fn capture_stop(
    seen: bool,
    published: Option<u32>,
    mine: u32,
) -> bool {
    seen && published != Some(mine)
}

/// The registered capture worker. One registry read and three SCM calls, so the
/// answer is reused for 100 ms: callers ask on every frame, audio packet and input event.
pub(in crate::platform::windows) fn source() -> (u32, Role) {
    static SOURCE: super::recent::Recent<(u32, Role)> = super::recent::Recent::new();
    SOURCE.get(read_source)
}
fn read_source() -> (u32, Role) {
    let src = registered(w!("Source"))
        // SAFETY: this function has no pointer arguments.
        .filter(|s| s.session == unsafe { WTSGetActiveConsoleSessionId() })
        .unwrap_or_default();
    (src.pid, src.role())
}
/// The console shows a desktop that a stream may keep its monitor on: the sign-in
/// screen, the owner's lock screen or the owner's desktop. Not while the owner works
/// over RDP or another user holds the console.
fn stream_console() -> bool {
    // SAFETY: this function has no pointer arguments.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    registered(w!("Source")).is_some_and(|src| {
        src.session == console && matches!(src.role(), Role::Owner | Role::Locked)
    })
}
/// True once the broker no longer publishes this process as the capture worker.
/// It then terminates the process after 1.2 s, so this read is never cached.
pub(in crate::platform::windows) fn retired() -> bool {
    read_source().0 != std::process::id()
}
pub(in crate::platform::windows) fn foreground_elevated() -> bool {
    // SAFETY: the PID goes to an initialized local, and the process and its token are
    // owned while they are queried.
    unsafe {
        let mut pid = 0;
        if GetWindowThreadProcessId(GetForegroundWindow(), &mut pid) == 0 || pid == 0 {
            return false;
        }
        handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
            .and_then(|p| token(p.as_raw_handle(), TOKEN_QUERY))
            .is_ok_and(|t| elevated(t.as_raw_handle()))
    }
}
pub(in crate::platform::windows) fn event(level: tracing::Level, message: &str) {
    match level {
        tracing::Level::ERROR => tracing::error!("{message}"),
        tracing::Level::WARN => tracing::warn!("{message}"),
        tracing::Level::DEBUG => tracing::debug!("{message}"),
        tracing::Level::TRACE => tracing::trace!("{message}"),
        tracing::Level::INFO => tracing::info!("{message}"),
    }
    let kind = match level {
        tracing::Level::ERROR => EVENTLOG_ERROR_TYPE,
        tracing::Level::WARN => EVENTLOG_WARNING_TYPE,
        _ => EVENTLOG_INFORMATION_TYPE,
    };
    let message = wide(message);
    // SAFETY: the source name is a static wide string, the one message string outlives
    // ReportEventW, and the source handle is released once.
    unsafe {
        let log = RegisterEventSourceW(null(), w!("Rustyshine"));
        if !log.is_null() {
            ReportEventW(log, kind, 0, 1, null_mut(), 1, 0, &message.as_ptr(), null());
            DeregisterEventSource(log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BROKER_RECHECK, broker_confirmed, capture_stop};
    use std::time::Instant;

    #[test]
    fn broker_pid_is_reused_only_while_fresh_and_matching() {
        let now = Instant::now();
        assert!(!broker_confirmed(None, 40, now));
        assert!(broker_confirmed(Some((now, 40)), 40, now));
        // An entry from a restarted broker names a new PID: ask SCM at once.
        assert!(!broker_confirmed(Some((now, 40)), 41, now));
        assert!(!broker_confirmed(Some((now, 40)), 40, now + BROKER_RECHECK));
    }

    #[test]
    fn capture_stops_only_after_its_own_pid_was_published() {
        assert!(!capture_stop(false, Some(0), 7));
        assert!(!capture_stop(false, None, 7));
        assert!(!capture_stop(true, Some(7), 7));
        assert!(capture_stop(true, Some(0), 7));
        assert!(capture_stop(true, Some(8), 7));
        assert!(capture_stop(true, None, 7));
    }
}
