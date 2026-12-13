use super::*;
use crate::platform::spawn_named;
use std::{
    os::windows::ffi::OsStrExt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicPtr, Ordering},
    },
    time::{Duration, Instant},
};
struct Runtime {
    network: bool,
    owner: String,
    run: fn() -> i32,
    stop: OwnedHandle,
    /// Set when Windows tells the broker that a session changed: a sign-in, a lock, a
    /// console that went to another session. Auto-reset.
    sessions: OwnedHandle,
    scm: AtomicPtr<c_void>,
}
static SERVICE: Mutex<Option<Arc<Runtime>>> = Mutex::new(None);
fn runtime() -> Option<Arc<Runtime>> {
    SERVICE.lock().ok()?.clone()
}
pub(super) fn wait_for_stop(ms: u32) -> Option<u32> {
    let rt = runtime()?;
    // SAFETY: `rt` keeps the stop event open for the wait.
    Some(unsafe { WaitForSingleObject(rt.stop.as_raw_handle(), ms) })
}
/// The stop event of this service, kept open for a thread that waits on it together
/// with something else. `None` in a process that is not a service.
pub(in crate::platform::windows) struct StopEvent(Arc<Runtime>);
impl StopEvent {
    pub(super) fn handle(&self) -> HANDLE {
        self.0.stop.as_raw_handle()
    }
}
impl super::super::capture_pipe::Wake for StopEvent {
    fn event(&self) -> HANDLE {
        self.handle()
    }
}
pub(in crate::platform::windows) fn stop_event() -> Option<StopEvent> {
    runtime().map(StopEvent)
}
/// The stop event as what wakes a pipe of this service from its wait for a client.
pub(in crate::platform::windows) fn stop_wake() -> Option<Arc<dyn super::super::capture_pipe::Wake>>
{
    stop_event().map(|event| Arc::new(event) as _)
}
pub(in crate::platform::windows) fn stopping() -> bool {
    wait_for_stop(0) == Some(WAIT_OBJECT_0)
}
/// Setup does not restart a driver's device under a running stream. Its
/// deferred update lands here, once no monitor or pad of a stream exists.
fn apply_deferred_driver_updates() {
    let mut logged = String::new();
    while !stopping() {
        match super::super::setup::apply_pending_drivers() {
            Ok(()) => logged.clear(),
            Err(error) => {
                let message = format!("{error:#}");
                if message != logged {
                    tracing::warn!("Deferred Rustyshine driver update: {message}");
                    logged = message;
                }
            }
        }
        wait_for_stop(60_000);
    }
}
/// The status of the network service, whose exit code is its own, or of the broker,
/// which follows the sessions of the computer and asks Windows to tell it of changes.
fn service_status(state: u32, code: u32, network: bool, checkpoint: u32) -> SERVICE_STATUS {
    let (windows_code, service_code) = if network && code != 0 {
        (ERROR_SERVICE_SPECIFIC_ERROR, code)
    } else {
        (code, 0)
    };
    let sessions = if network {
        0
    } else {
        SERVICE_ACCEPT_SESSIONCHANGE
    };
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | sessions
        } else {
            0
        },
        dwWin32ExitCode: windows_code,
        dwServiceSpecificExitCode: service_code,
        dwCheckPoint: checkpoint,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            10_000
        } else {
            0
        },
    }
}

fn status(rt: &Runtime, state: u32, code: u32, checkpoint: u32) {
    let s = service_status(state, code, rt.network, checkpoint);
    // SAFETY: RegisterServiceCtrlHandlerExW initialized the handle before publishing Runtime.
    if unsafe { SetServiceStatus(rt.scm.load(Ordering::Acquire), &s) } == 0 {
        tracing::warn!(error = %std::io::Error::last_os_error(), "Could not report service status");
    }
}

unsafe extern "system" fn control(cmd: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match cmd {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            let Some(rt) = runtime() else {
                return ERROR_SERVICE_NOT_ACTIVE;
            };
            status(&rt, SERVICE_STOP_PENDING, 0, 1);
            // SAFETY: the active Runtime owns an event handle until this call returns.
            if unsafe { SetEvent(rt.stop.as_raw_handle()) } == 0 {
                // SAFETY: reads the calling thread's last error, right after the failure.
                return unsafe { GetLastError() };
            }
            0
        }
        SERVICE_CONTROL_SESSIONCHANGE => {
            if let Some(rt) = runtime() {
                // SAFETY: the active Runtime owns the event until this call returns.
                unsafe { SetEvent(rt.sessions.as_raw_handle()) };
            }
            0
        }
        SERVICE_CONTROL_INTERROGATE => 0,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}
unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    // SAFETY: the service name is a static wide string and `control` matches
    // LPHANDLER_FUNCTION_EX. The handle is published before any status is reported.
    unsafe {
        let Some(rt) = runtime() else {
            return;
        };
        let name = if rt.network { NETWORK } else { BROKER };
        let scm = RegisterServiceCtrlHandlerExW(name, Some(control), null());
        if scm.is_null() {
            return;
        }
        rt.scm.store(scm, Ordering::Release);
        status(&rt, SERVICE_RUNNING, 0, 0);
        let code = if rt.network {
            (rt.run)() as u32
        } else {
            supervise(&rt).err().unwrap_or(0)
        };
        status(&rt, SERVICE_STOPPED, code, 0);
    }
}
pub(in crate::platform::windows) fn dispatch(network: bool, sid: &str, run: fn() -> i32) -> u32 {
    // SAFETY: the dispatch table ends with the null entry Windows requires, and it and
    // the static service name outlive StartServiceCtrlDispatcherW, which blocks until
    // the service stops.
    unsafe {
        let stop = match handle(CreateEventW(null(), 1, 0, null())) {
            Ok(h) => h,
            Err(err) => return err,
        };
        let sessions = match handle(CreateEventW(null(), 0, 0, null())) {
            Ok(h) => h,
            Err(err) => return err,
        };
        let rt = Arc::new(Runtime {
            network,
            owner: sid.to_owned(),
            run,
            stop,
            sessions,
            scm: AtomicPtr::new(null_mut()),
        });
        let name = if rt.network { NETWORK } else { BROKER };
        {
            let mut state = SERVICE.lock().unwrap();
            if state.is_some() {
                return ERROR_SERVICE_ALREADY_RUNNING;
            }
            *state = Some(rt);
        }
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.cast_mut(),
                lpServiceProc: Some(service_main),
            },
            Default::default(),
        ];
        let result = ok(StartServiceCtrlDispatcherW(table.as_ptr()));
        *SERVICE.lock().unwrap() = None;
        result.err().unwrap_or(0)
    }
}
pub(super) fn privilege(name: PCWSTR) -> WinResult<()> {
    // SAFETY: `t` owns the token for both calls, the caller's `name` is a valid wide
    // string, and TOKEN_PRIVILEGES holds the one privilege it declares.
    unsafe {
        let t = token(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES)?;
        let mut p = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        ok(LookupPrivilegeValueW(
            null(),
            name,
            &mut p.Privileges[0].Luid,
        ))?;
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        ok(AdjustTokenPrivileges(
            t.as_raw_handle(),
            0,
            &p,
            0,
            null_mut(),
            null_mut(),
        ))?;
        match GetLastError() {
            0 => Ok(()),
            code => Err(code),
        }
    }
}
fn token_role(sid: Option<&str>, owner: &str, flags: i32) -> Role {
    if owner.is_empty() || sid != Some(owner) {
        Role::Foreign
    } else if flags == WTS_SESSIONSTATE_LOCK as i32 {
        Role::Locked
    } else if flags == WTS_SESSIONSTATE_UNLOCK as i32 {
        Role::Owner
    } else {
        Role::Waiting
    }
}

pub(super) fn role(session: u32, owner: &str) -> (Role, Option<OwnedHandle>) {
    // SAFETY: the token WTSQueryUserToken writes is owned by `user` before it is read.
    unsafe {
        let Some(info) = session_info(session).filter(|_| session != 0 && session != u32::MAX)
        else {
            return (Role::Waiting, None);
        };
        let empty = info.UserName[0] == 0;
        if !(info.SessionState == WTSActive || info.SessionState == WTSConnected && empty) {
            return (Role::Waiting, None);
        }
        let mut raw = null_mut();
        if WTSQueryUserToken(session, &mut raw) == 0 {
            return (
                if empty && GetLastError() == ERROR_NO_TOKEN {
                    Role::Locked
                } else {
                    Role::Waiting
                },
                None,
            );
        }
        let Ok(user) = handle(raw) else {
            return (Role::Waiting, None);
        };
        let r = token_role(user_sid(raw).ok().as_deref(), owner, info.SessionFlags);
        (r, Some(user))
    }
}
fn remote_owner(console: u32, owner: &str) -> Option<(u32, OwnedHandle)> {
    // SAFETY: WTSEnumerateSessionsW returns `count` entries, which are read only while
    // `_memory` keeps the allocation.
    unsafe {
        let mut sessions = null_mut();
        let mut count = 0;
        if WTSEnumerateSessionsW(null_mut(), 0, 1, &mut sessions, &mut count) == 0
            || sessions.is_null()
        {
            return None;
        }
        let _memory = Wts(sessions.cast());
        for s in std::slice::from_raw_parts(sessions, count as usize) {
            if s.SessionId != console
                && s.State == WTSActive
                && let (Role::Owner, Some(token)) = role(s.SessionId, owner)
            {
                return Some((s.SessionId, token));
            }
        }
        None
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Child {
    Capture,
    Panel,
    Input,
}
fn worker_token(
    session: u32,
    r: Role,
    user: HANDLE,
    kind: Child,
    owner: &str,
) -> WinResult<Option<OwnedHandle>> {
    // SAFETY: the caller keeps `user` open. Every token opened or duplicated here is
    // owned (`t`, `primary`, `linked`) before use, and SetTokenInformation reads a u32.
    unsafe {
        if kind == Child::Input && (r != Role::Owner || !approved(owner)) {
            return Err(ERROR_ACCESS_DENIED);
        }
        if r == Role::Locked {
            let t = token(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY)?;
            let mut raw = null_mut();
            ok(DuplicateTokenEx(
                t.as_raw_handle(),
                MAXIMUM_ALLOWED,
                null(),
                SecurityIdentification,
                TokenPrimary,
                &mut raw,
            ))?;
            let primary = handle(raw)?;
            ok(SetTokenInformation(
                raw,
                TokenSessionId,
                (&session as *const u32).cast(),
                size_of::<u32>() as u32,
            ))?;
            return Ok(Some(primary));
        }
        let elevation = token_info::<TOKEN_ELEVATION_TYPE>(user, TokenElevationType)?;
        let admin = kind == Child::Input;
        let linked = if (admin && elevation == TokenElevationTypeLimited)
            || (!admin && elevation == TokenElevationTypeFull)
        {
            Some(handle(
                token_info::<TOKEN_LINKED_TOKEN>(user, TokenLinkedToken)?.LinkedToken,
            )?)
        } else {
            None
        };
        let chosen = linked.as_ref().map_or(user, AsRawHandle::as_raw_handle);
        if admin
            && (user_sid(chosen)?.as_str() != owner
                || !elevated(chosen)
                || token_info::<u32>(chosen, TokenSessionId)? != session)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        Ok(linked)
    }
}
fn spawn(
    session: u32,
    r: Role,
    user: HANDLE,
    job: &OwnedHandle,
    kind: Child,
    owner: &str,
) -> WinResult<(OwnedHandle, u32)> {
    // SAFETY: `exe`, `command`, `cwd` and `desktop` are NUL-terminated and outlive
    // CreateProcessAsUserW, which may write into `command`. The environment block is
    // destroyed once, after that call, and the new handles are owned before use.
    unsafe {
        let token = worker_token(session, r, user, kind, owner)?;
        let user = token.as_ref().map_or(user, AsRawHandle::as_raw_handle);
        let path = std::env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND)?;
        let exe: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let cwd: Vec<_> = path
            .parent()
            .ok_or(ERROR_PATH_NOT_FOUND)?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let mut command = vec![u16::from(b'"')];
        command.extend_from_slice(&exe[..exe.len() - 1]);
        let args = match kind {
            Child::Panel => " --owner-panel",
            Child::Input => " --session-input",
            Child::Capture if r == Role::Locked => " --console-worker locked",
            Child::Capture => " --console-worker owner",
        };
        command.push(u16::from(b'"'));
        command.extend(wide(args));
        let mut desktop = wide(if r == Role::Locked {
            r"winsta0\Winlogon"
        } else {
            r"winsta0\default"
        });
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut env = null_mut();
        ok(CreateEnvironmentBlock(&mut env, user, 0))?;
        let mut pi = Default::default();
        let result = ok(CreateProcessAsUserW(
            user,
            exe.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            env,
            cwd.as_ptr(),
            &si,
            &mut pi,
        ));
        DestroyEnvironmentBlock(env);
        result?;
        let process = handle(pi.hProcess)?;
        let thread = handle(pi.hThread)?;
        if let Err(err) = ok(AssignProcessToJobObject(
            job.as_raw_handle(),
            process.as_raw_handle(),
        ))
        .and_then(|()| {
            if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                Err(GetLastError())
            } else {
                Ok(())
            }
        }) {
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(err);
        }
        Ok((process, pi.dwProcessId))
    }
}
fn job() -> WinResult<OwnedHandle> {
    // SAFETY: `job` owns the handle, and the limits are read with their own size.
    unsafe {
        let job = handle(CreateJobObjectW(null(), null()))?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        ok(SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        ))?;
        Ok(job)
    }
}
/// The child waits on its inherited stdin before opening the GPU. If the parent
/// exits before assignment it receives EOF, and afterwards the job owns its lifetime.
pub(in crate::platform::windows) fn contain_capture_child(
    child: &std::process::Child,
) -> std::io::Result<OwnedHandle> {
    let job = job().map_err(|code| std::io::Error::from_raw_os_error(code as i32))?;
    // SAFETY: both handles remain owned for the duration of the assignment.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(job)
}
pub(super) struct Key(pub(super) HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: `Key` owns the open registry key and closes it once.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
struct Worker {
    kind: Child,
    name: PCWSTR,
    current: Source,
    process: Option<OwnedHandle>,
    job: Option<OwnedHandle>,
    dismissed: bool,
    retry: Instant,
}
impl Worker {
    fn new(kind: Child, name: PCWSTR) -> Self {
        Self {
            kind,
            name,
            current: Source {
                broker_pid: std::process::id(),
                ..Default::default()
            },
            process: None,
            job: None,
            dismissed: false,
            retry: Instant::now(),
        }
    }
    fn publish(&self, key: &Key) -> WinResult<()> {
        // SAFETY: `key` is open, the value name is a static wide string, and the data
        // is `self.current` with its size.
        match unsafe {
            RegSetValueExW(
                key.0,
                self.name,
                0,
                REG_BINARY,
                (&self.current as *const Source).cast(),
                size_of::<Source>() as u32,
            )
        } {
            0 => Ok(()),
            e => Err(e),
        }
    }
    fn retire(&mut self, key: &Key) -> WinResult<()> {
        self.current.pid = 0;
        let result = self.publish(key);
        if let Some(p) = self.process.take() {
            // SAFETY: `p` owns the process handle for both waits and the termination.
            unsafe {
                if WaitForSingleObject(p.as_raw_handle(), 1200) == WAIT_TIMEOUT {
                    TerminateProcess(p.as_raw_handle(), 0);
                }
                WaitForSingleObject(p.as_raw_handle(), 2000);
            }
        }
        self.job = None;
        result
    }
    fn update(
        &mut self,
        key: &Key,
        session: u32,
        r: Role,
        token: HANDLE,
        owner: &str,
    ) -> WinResult<()> {
        let changed = self.current.session != session || self.current.role() != r;
        let exited = self
            .process
            .as_ref()
            // SAFETY: `self.process` owns the process handle for the wait.
            .is_some_and(|p| unsafe { WaitForSingleObject(p.as_raw_handle(), 0) } == WAIT_OBJECT_0);
        if changed || exited {
            let mut code = 1;
            let exit_code = self.process.as_ref().filter(|_| exited).and_then(|p| {
                // SAFETY: as above, and the exit code goes to an initialized local.
                (unsafe { GetExitCodeProcess(p.as_raw_handle(), &mut code) } != 0).then_some(code)
            });
            if self.kind == Child::Capture && exit_code == Some(CAPTURE_STALLED_EXIT_CODE) {
                event(
                    tracing::Level::ERROR,
                    "Console capture worker stopped making progress",
                );
            }
            self.dismissed = !changed && self.kind == Child::Panel && exit_code == Some(0);
            self.current.session = session;
            self.current.role = r.code();
            self.retire(key)?;
            self.retry = Instant::now()
                + if changed {
                    Duration::ZERO
                } else {
                    Duration::from_secs(1)
                };
        }
        if self.process.is_none()
            && !self.dismissed
            && (r == Role::Owner || self.kind == Child::Capture && r == Role::Locked)
            && Instant::now() >= self.retry
        {
            self.retry = Instant::now() + Duration::from_secs(1);
            if self.job.is_none() {
                match job() {
                    Ok(handle) => self.job = Some(handle),
                    Err(code) => {
                        tracing::warn!(code, worker = ?self.kind, "Could not create worker job")
                    }
                }
            }
            if let Some(j) = &self.job {
                match spawn(session, r, token, j, self.kind, owner) {
                    Ok((process, pid)) => {
                        self.process = Some(process);
                        self.current.pid = pid;
                        self.publish(key)?;
                    }
                    Err(code) => {
                        tracing::warn!(code, worker = ?self.kind, "Could not start worker")
                    }
                }
            }
        }
        Ok(())
    }
}
/// The owner's startup entry is mirrored about this often.
const AUTOSTART_EVERY: Duration = Duration::from_secs(2);

/// How often the broker looks at the sessions. Every look asks the session manager
/// several questions, and at one look in 150 ms an idle broker was the busiest thread
/// of an idle host. Windows tells the broker when a session changes and when a worker
/// exits; around such a moment it looks as often as before, otherwise once a second.
#[derive(Default)]
struct Pace {
    seen: Option<[u32; 6]>,
    /// The sessions are in motion until then.
    watching: Option<Instant>,
}

impl Pace {
    /// A look while the sessions are in motion, and how long they count as that after
    /// the last change: a sign-in passes several states, not each of them announced.
    const WATCH_MS: u32 = 150;
    const WATCH_FOR: Duration = Duration::from_secs(10);
    const IDLE_MS: u32 = 1000;

    /// How long to sleep after a look that saw `seen`.
    fn sleep(&mut self, seen: [u32; 6], now: Instant) -> u32 {
        if self.seen.replace(seen) != Some(seen) {
            self.sessions_changed(now);
        }
        if self.watching.is_some_and(|until| now < until) {
            Self::WATCH_MS
        } else {
            Self::IDLE_MS
        }
    }

    fn sessions_changed(&mut self, now: Instant) {
        self.watching = Some(now + Self::WATCH_FOR);
    }
}

enum Woken {
    Stopped,
    Sessions,
    Child,
    Nothing,
}

/// Sleep until the service stops, Windows reports a session change, a worker exits or
/// `ms` pass.
fn wait_for_change(rt: &Runtime, children: &[Option<HANDLE>], ms: u32) -> Woken {
    let mut handles = vec![rt.stop.as_raw_handle(), rt.sessions.as_raw_handle()];
    handles.extend(children.iter().flatten());
    // SAFETY: `rt` owns the two events and the caller's workers own their process
    // handles for the wait.
    let woken = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, ms) };
    match woken.wrapping_sub(WAIT_OBJECT_0) {
        0 => Woken::Stopped,
        1 => Woken::Sessions,
        index if (index as usize) < handles.len() => Woken::Child,
        // A failed wait must not spin: the stop event alone, for the same time.
        _ if woken == WAIT_FAILED => {
            // SAFETY: as above.
            match unsafe { WaitForSingleObject(rt.stop.as_raw_handle(), ms) } {
                WAIT_TIMEOUT => Woken::Nothing,
                _ => Woken::Stopped,
            }
        }
        _ => Woken::Nothing,
    }
}

fn supervise(rt: &Runtime) -> WinResult<()> {
    // SAFETY: `key` owns the registry key from creation on, the owner SID value is
    // written from `sid` with its byte length, and `rt` keeps the stop event open
    // for every wait. Session tokens stay owned by `local` and `remote` while used.
    unsafe {
        for name in [
            SE_TCB_NAME,
            SE_ASSIGNPRIMARYTOKEN_NAME,
            SE_INCREASE_QUOTA_NAME,
        ] {
            privilege(name).map_err(|_| ERROR_PRIVILEGE_NOT_HELD)?;
        }
        let mut key = null_mut();
        let rc = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            0,
            null(),
            0,
            KEY_SET_VALUE,
            null(),
            &mut key,
            null_mut(),
        );
        if rc != 0 {
            return Err(rc);
        }
        let key = Key(key);
        let sid = wide(&rt.owner);
        let rc = RegSetValueExW(
            key.0,
            w!("SessionOwner"),
            0,
            REG_SZ,
            sid.as_ptr().cast(),
            (sid.len() * 2) as u32,
        );
        if rc != 0 {
            return Err(rc);
        }
        // Signed updates from the owner, applied without UAC. See setup/update.rs.
        let owner = rt.owner.clone();
        spawn_named("broker-updates", move || {
            super::super::setup::serve_updates(&owner)
        });
        spawn_named("broker-display-lease", super::display_lease::serve);
        spawn_named("broker-power", super::power::serve);
        // The network service may not ask Windows for the priority marks of its stream.
        use rustyshine_protocol::priority::Traffic;
        for (name, traffic) in [
            ("broker-video-priority", Traffic::Video),
            ("broker-audio-priority", Traffic::Audio),
        ] {
            spawn_named(name, move || super::priority::serve(traffic));
        }
        let owner = rt.owner.clone();
        spawn_named("broker-elevated-games", move || {
            super::elevated_game::serve(owner)
        });
        spawn_named("driver-updates", apply_deferred_driver_updates);
        let mut capture = Worker::new(Child::Capture, w!("Source"));
        let mut input = Worker::new(Child::Input, w!("Input"));
        let mut panel = Worker::new(Child::Panel, w!("Panel"));
        // The startup entry of the owner decides whether the services start with
        // Windows. Read every two seconds or so.
        let mut autostart = crate::platform::windows::setup::AutostartMirror::default();
        let mut autostart_due = Instant::now();
        let mut pace = Pace::default();
        let result = (|| {
            input.publish(&key)?;
            capture.publish(&key)?;
            panel.publish(&key)?;
            while WaitForSingleObject(rt.stop.as_raw_handle(), 0) == WAIT_TIMEOUT {
                let console = WTSGetActiveConsoleSessionId();
                let (desired, local) = role(console, &rt.owner);
                let remote = if desired == Role::Owner {
                    None
                } else {
                    remote_owner(console, &rt.owner)
                };
                let interactive = if desired == Role::Owner {
                    console
                } else {
                    remote.as_ref().map_or(0, |x| x.0)
                };
                let local = local
                    .as_ref()
                    .map_or(null_mut(), AsRawHandle::as_raw_handle);
                capture.update(
                    &key,
                    console,
                    if desired == Role::Locked && interactive != 0 {
                        Role::Waiting
                    } else {
                        desired
                    },
                    local,
                    &rt.owner,
                )?;
                input.update(
                    &key,
                    console,
                    if desired == Role::Owner && approved(&rt.owner) {
                        Role::Owner
                    } else {
                        Role::Waiting
                    },
                    local,
                    &rt.owner,
                )?;
                panel.update(
                    &key,
                    interactive,
                    if interactive != 0 {
                        Role::Owner
                    } else {
                        Role::Waiting
                    },
                    remote.as_ref().map_or(local, |x| x.1.as_raw_handle()),
                    &rt.owner,
                )?;
                let now = Instant::now();
                if now >= autostart_due {
                    autostart.update(&rt.owner);
                    autostart_due = now + AUTOSTART_EVERY;
                }
                let seen = [
                    console,
                    desired.code(),
                    interactive,
                    capture.current.pid,
                    input.current.pid,
                    panel.current.pid,
                ];
                let children = [&capture, &input, &panel]
                    .map(|worker| worker.process.as_ref().map(AsRawHandle::as_raw_handle));
                match wait_for_change(rt, &children, pace.sleep(seen, now)) {
                    Woken::Stopped => break,
                    Woken::Sessions => pace.sessions_changed(Instant::now()),
                    Woken::Child | Woken::Nothing => {}
                }
            }
            Ok(())
        })();
        let stopping = WaitForSingleObject(rt.stop.as_raw_handle(), 0) == WAIT_OBJECT_0;
        for (index, worker) in [&mut input, &mut panel, &mut capture]
            .into_iter()
            .enumerate()
        {
            if stopping {
                status(rt, SERVICE_STOP_PENDING, 0, index as u32 + 2);
            }
            if let Err(code) = worker.retire(&key) {
                tracing::warn!(code, worker = ?worker.kind, "Could not clear worker registration");
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_role_requires_known_identity_and_desktop_state() {
        let unlocked = WTS_SESSIONSTATE_UNLOCK as i32;
        let locked = WTS_SESSIONSTATE_LOCK as i32;
        assert_eq!(token_role(Some("owner"), "owner", unlocked), Role::Owner);
        assert_eq!(token_role(Some("owner"), "owner", locked), Role::Locked);
        assert_eq!(token_role(Some("owner"), "owner", -1), Role::Waiting);
        assert_eq!(token_role(Some("guest"), "owner", unlocked), Role::Foreign);
        assert_eq!(token_role(None, "owner", unlocked), Role::Foreign);
        assert_eq!(token_role(Some(""), "", unlocked), Role::Foreign);
    }

    #[test]
    fn service_status_distinguishes_application_exit_and_broker_win32_error() {
        let network = service_status(SERVICE_STOPPED, 1, true, 0);
        assert_eq!(
            (network.dwWin32ExitCode, network.dwServiceSpecificExitCode),
            (ERROR_SERVICE_SPECIFIC_ERROR, 1)
        );
        let broker = service_status(SERVICE_STOPPED, ERROR_ACCESS_DENIED, false, 0);
        assert_eq!(
            (broker.dwWin32ExitCode, broker.dwServiceSpecificExitCode),
            (ERROR_ACCESS_DENIED, 0)
        );
        assert_eq!(
            service_status(SERVICE_STOP_PENDING, 0, true, 3).dwCheckPoint,
            3
        );
    }

    #[test]
    fn only_the_running_broker_asks_windows_for_session_changes() {
        let accepted = |network| service_status(SERVICE_RUNNING, 0, network, 0).dwControlsAccepted;
        let stop = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
        assert_eq!(accepted(false), stop | SERVICE_ACCEPT_SESSIONCHANGE);
        assert_eq!(accepted(true), stop);
        let stopping = service_status(SERVICE_STOP_PENDING, 0, false, 1);
        assert_eq!(stopping.dwControlsAccepted, 0);
    }

    #[test]
    fn the_broker_looks_often_only_while_the_sessions_are_in_motion() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut pace = Pace::default();
        let owner = [1, Role::Owner.code(), 1, 40, 0, 41];
        // The first look, and the ten seconds after it: the workers are being started.
        assert_eq!(pace.sleep(owner, start), Pace::WATCH_MS);
        assert_eq!(pace.sleep(owner, start + 9 * second), Pace::WATCH_MS);
        assert_eq!(pace.sleep(owner, start + 10 * second), Pace::IDLE_MS);
        assert_eq!(pace.sleep(owner, start + 3600 * second), Pace::IDLE_MS);
        // Win+L: Windows says so, and the look that follows sees another desktop.
        let locked = start + 7200 * second;
        pace.sessions_changed(locked);
        assert_eq!(pace.sleep(owner, locked), Pace::WATCH_MS);
        let lock_screen = [1, Role::Locked.code(), 0, 52, 0, 0];
        assert_eq!(pace.sleep(lock_screen, locked + second), Pace::WATCH_MS);
        assert_eq!(
            pace.sleep(lock_screen, locked + 10 * second),
            Pace::WATCH_MS
        );
        assert_eq!(pace.sleep(lock_screen, locked + 11 * second), Pace::IDLE_MS);
        // A worker that exits changes what a look sees, with no word from Windows.
        let crashed = [1, Role::Locked.code(), 0, 0, 0, 0];
        assert_eq!(pace.sleep(crashed, locked + 60 * second), Pace::WATCH_MS);
    }
}
