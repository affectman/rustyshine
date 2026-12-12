use super::*;
use std::{
    fs::File,
    io,
    os::windows::io::{AsHandle, BorrowedHandle},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::IO::CancelIoEx;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::platform::windows) enum PipeKind {
    Console,
    Panel,
    Audio,
    Codecs,
    Input,
    DesktopInput,
    ClipboardControl,
    ClipboardData,
    DisplayLease,
    Power,
    GameLaunch,
    VideoPriority,
    AudioPriority,
}

fn name(pid: u32, kind: PipeKind) -> Vec<u16> {
    let name = match kind {
        PipeKind::Console => "Console",
        PipeKind::Panel => "Panel",
        PipeKind::Audio => "Audio",
        PipeKind::Codecs => "Codecs",
        PipeKind::Input => "Input",
        PipeKind::DesktopInput => "DesktopInput",
        PipeKind::ClipboardControl => "ClipboardControl",
        PipeKind::ClipboardData => "ClipboardData",
        PipeKind::DisplayLease => "DisplayLease",
        PipeKind::Power => "Power",
        PipeKind::GameLaunch => "GameLaunch",
        PipeKind::VideoPriority => "VideoPriority",
        PipeKind::AudioPriority => "AudioPriority",
    };
    wide(&format!(r"\\.\pipe\Rustyshine.{name}.{pid}"))
}
pub(in crate::platform::windows) fn panel_client(pipe: BorrowedHandle<'_>) -> bool {
    // SAFETY: the pipe is borrowed for the call and the PID buffer is initialized.
    unsafe {
        let mut peer = 0;
        GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut peer) != 0
            && peer != 0
            && peer == panel_pid()
    }
}
fn network_sid() -> WinResult<String> {
    // SAFETY: LookupAccountNameW writes only within the two stated output buffers.
    unsafe {
        let mut sid = [0usize; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>())];
        let mut size = SECURITY_MAX_SID_SIZE;
        let mut domain = [0u16; 256];
        let mut count = 256;
        let mut class = 0;
        ok(LookupAccountNameW(
            null(),
            w!("NT SERVICE\\RustyshineNetwork"),
            sid.as_mut_ptr().cast(),
            &mut size,
            domain.as_mut_ptr(),
            &mut count,
            &mut class,
        ))?;
        sid_string(sid.as_mut_ptr().cast())
    }
}

fn network_client(pipe: BorrowedHandle<'_>) -> bool {
    let mut peer = 0;
    // SAFETY: the pipe is borrowed for the call and the PID buffer is initialized.
    (unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut peer) != 0 })
        && peer != 0
        && peer == service_pid(NETWORK)
}

pub(super) fn display_lease_listener() -> anyhow::Result<super::super::CapturePipe<'static>> {
    listener(PipeKind::DisplayLease)
}

pub(super) fn power_listener() -> anyhow::Result<super::super::CapturePipe<'static>> {
    listener(PipeKind::Power)
}

pub(super) fn game_launch_listener() -> anyhow::Result<super::super::CapturePipe<'static>> {
    listener(PipeKind::GameLaunch)
}

/// The pipe the network service asks for the priority mark of one kind of socket on.
pub(super) fn priority_listener(
    kind: PipeKind,
) -> anyhow::Result<super::super::CapturePipe<'static>> {
    listener(kind)
}

/// A pipe of the broker that only the network service may open.
fn listener(kind: PipeKind) -> anyhow::Result<super::super::CapturePipe<'static>> {
    let win = |code| io::Error::from_raw_os_error(code as i32);
    let sid = network_sid().map_err(win)?;
    let pipe = create_listener_pipe(kind, &sid).map_err(win)?;
    Ok(super::super::CapturePipe::owned(
        File::from(pipe),
        Instant::now() + Duration::from_secs(24 * 60 * 60),
        Arc::new(broker::stopping),
    )?
    // The broker's listeners wait for the network service for hours on end.
    .woken_by(broker::stop_wake()))
}

fn create_listener_pipe(kind: PipeKind, sid: &str) -> WinResult<OwnedHandle> {
    // CreateFileW also needs FILE_READ_ATTRIBUTES. Grant the individual rights
    // so the service account cannot create another instance of this pipe.
    let access = FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let descriptor = descriptor(&format!("D:P(A;;GA;;;SY)(A;;{access:#x};;;{sid})"))?;
    let attributes = attrs(&descriptor);
    // SAFETY: the name and security attributes are valid for this call. The handle is not inherited.
    handle(unsafe {
        CreateNamedPipeW(
            name(std::process::id(), kind).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            &attributes,
        )
    })
}

pub(super) fn accept_listener(pipe: &mut super::super::CapturePipe<'_>) -> anyhow::Result<()> {
    pipe.deadline = Instant::now() + Duration::from_secs(24 * 60 * 60);
    pipe.connect_server()?;
    anyhow::ensure!(
        network_client(pipe.as_handle()),
        "Untrusted service pipe client"
    );
    Ok(())
}

pub(super) fn disconnect_listener(pipe: BorrowedHandle<'_>) -> anyhow::Result<()> {
    // SAFETY: all overlapped operations on this server instance have completed.
    match ok(unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) }) {
        Ok(()) | Err(ERROR_PIPE_NOT_CONNECTED) => Ok(()),
        Err(code) => Err(io::Error::from_raw_os_error(code as i32).into()),
    }
}
/// Why an accept gives up waiting for a client, as the Win32 error it then returns.
type Abandoned = fn() -> Option<u32>;

/// The owner's panel is served until the network service stops.
fn panel_abandoned() -> Option<u32> {
    (broker::wait_for_stop(0) != Some(WAIT_TIMEOUT)).then_some(ERROR_OPERATION_ABORTED)
}

/// The elevated input process serves while the broker names it as the one.
fn input_abandoned() -> Option<u32> {
    (input_pid() != std::process::id()).then_some(ERROR_ACCESS_DENIED)
}

/// A capture worker serves until the broker replaces or clears it.
fn capture_abandoned() -> Option<u32> {
    super::capture_retired_now().then_some(ERROR_OPERATION_ABORTED)
}

/// A pipe whose accept waits for a client.
struct Waiting {
    /// The raw handle. The entry leaves the list before the handle is used or closed.
    pipe: usize,
    abandoned: Abandoned,
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());

/// Lists an accept for the watcher while it waits.
struct Listed(usize);

impl Listed {
    fn add(pipe: HANDLE, abandoned: Abandoned) -> Self {
        let pipe = pipe as usize;
        WAITING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Waiting { pipe, abandoned });
        Self(pipe)
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        WAITING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|waiting| waiting.pipe != self.0);
    }
}

/// How often the watcher looks again with nothing to tell it that something changed.
const WATCH_IDLE_MS: u32 = 1000;
/// The same without the registry's notification: the key or the event is missing.
const WATCH_UNHEARD_MS: u32 = 250;
/// And while a cancelled accept is still listed: its wait may have begun after the cancel.
const WATCH_RETRY_MS: u32 = 20;

/// Start the watcher with the first accept of the process.
fn start_watcher() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        crate::platform::spawn_named("pipe-accepts", watch);
    });
}

/// Cancel the accepts whose reason to wait is gone. True while one of them is still
/// listed: a cancel that came before its ConnectNamedPipe began has to come again.
fn cancel_abandoned() -> bool {
    let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    // One answer per reason and pass: six pipes of a worker share one registry read.
    let mut answers: Vec<(Abandoned, bool)> = Vec::new();
    let mut cancelled = false;
    for entry in waiting.iter() {
        let known = answers
            .iter()
            .find(|(reason, _)| std::ptr::fn_addr_eq(*reason, entry.abandoned))
            .map(|(_, answer)| *answer);
        let gone = known.unwrap_or_else(|| {
            let answer = (entry.abandoned)().is_some();
            answers.push((entry.abandoned, answer));
            answer
        });
        if gone {
            // SAFETY: the entry is listed, so the handle is open, and the list is locked,
            // so it stays open for this call. Without an OVERLAPPED the call cancels the
            // pipe's pending ConnectNamedPipe of the accepting thread, if it has begun.
            unsafe { CancelIoEx(entry.pipe as HANDLE, null()) };
            cancelled = true;
        }
    }
    cancelled
}

/// The registry key the broker publishes its workers in, opened to hear of changes.
fn open_registrations() -> Option<broker::Key> {
    let mut key = null_mut();
    // SAFETY: the key name is a static wide string and `key` receives the handle.
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, REGISTRY, 0, KEY_NOTIFY, &mut key) };
    (status == 0).then_some(broker::Key(key))
}

/// The thread behind every accept of this process. It sleeps until the broker changes
/// a registration, the service stops or an accept asks, and then cancels the accepts
/// that no client should reach any more. Before it, every accept polled its pipe 25
/// times a second: 150 wakeups a second in an idle capture worker.
fn watch() {
    // Set by the registry when a registration changes. Without it (no handles left)
    // the accepts still end: the watcher then looks every `WATCH_UNHEARD_MS`.
    // SAFETY: an unnamed auto-reset event without security attributes, never closed.
    let changed = unsafe { CreateEventW(null(), 0, 0, null()) };
    let changed = (!changed.is_null()).then_some(changed);
    // Keeps the stop event open for as long as this thread waits on it.
    let service = broker::stop_event();
    let mut stop = service.as_ref().map(broker::StopEvent::handle);
    let mut registrations = None;
    // The registry owes this thread one notification.
    let mut armed = false;
    loop {
        if registrations.is_none() {
            registrations = open_registrations();
        }
        if let (Some(key), Some(changed), false) = (&registrations, changed, armed) {
            // SAFETY: the key and the event stay open for the life of this thread, which
            // never ends, so the notification is not dropped with its thread. It fires
            // once; the pass after it asks again.
            armed = unsafe {
                RegNotifyChangeKeyValue(key.0, 0, REG_NOTIFY_CHANGE_LAST_SET, changed, 1) == 0
            };
        }
        // After the notification is asked for: what changes from here on sets the event.
        let timeout = if cancel_abandoned() {
            WATCH_RETRY_MS
        } else if armed {
            WATCH_IDLE_MS
        } else {
            WATCH_UNHEARD_MS
        };
        let handles: Vec<HANDLE> = [changed, stop].into_iter().flatten().collect();
        if handles.is_empty() {
            std::thread::sleep(Duration::from_millis(timeout.into()));
            continue;
        }
        // SAFETY: the handles are open events, see above.
        let woken =
            unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout) };
        match handles.get(woken.wrapping_sub(WAIT_OBJECT_0) as usize) {
            Some(&handle) if Some(handle) == changed => armed = false,
            // The stop event stays set: waiting on it again would spin.
            Some(_) => stop = None,
            None => {}
        }
    }
}

/// Wait until a client opens the pipe, or until the reason to wait for one is gone.
/// The thread sleeps in ConnectNamedPipe meanwhile; `watch` cancels it.
fn wait_for_client(pipe: &OwnedHandle, abandoned: Abandoned) -> WinResult<()> {
    let raw = pipe.as_raw_handle();
    start_watcher();
    let _listed = Listed::add(raw, abandoned);
    // After the entry is listed: a reason that appears from here on reaches the watcher.
    if let Some(code) = abandoned() {
        return Err(code);
    }
    // SAFETY: `pipe` is an open synchronous server end and stays open for the call.
    match ok(unsafe { ConnectNamedPipe(raw, null_mut()) }) {
        Ok(()) | Err(ERROR_PIPE_CONNECTED) => Ok(()),
        // The watcher cancelled the wait for a reason it saw; a moment later that reason
        // may already be gone again.
        Err(ERROR_OPERATION_ABORTED) => Err(abandoned().unwrap_or(ERROR_OPERATION_ABORTED)),
        Err(code) => Err(code),
    }
}

fn accept(kind: PipeKind) -> WinResult<OwnedHandle> {
    let panel = kind == PipeKind::Panel;
    let abandoned: Abandoned = match kind {
        PipeKind::Panel => panel_abandoned,
        PipeKind::Input => input_abandoned,
        _ => capture_abandoned,
    };
    let sid = network_sid()?;
    let acl = if panel {
        "D:P(A;;GA;;;SY)(A;;0x12019b;;;IU)(A;;GA;;;OW)".into()
    } else {
        format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{sid})")
    };
    let descriptor = descriptor(&acl)?;
    // SAFETY: the pipe name and the descriptor behind the attributes outlive
    // CreateNamedPipeW, and `pipe` owns the handle for every later call on it.
    let pipe = handle(unsafe {
        CreateNamedPipeW(
            name(std::process::id(), kind).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            256 * 1024,
            8192,
            0,
            &attrs(&descriptor),
        )
    })?;
    wait_for_client(&pipe, abandoned)?;
    let trusted = if panel {
        panel_client(pipe.as_handle())
    } else {
        network_client(pipe.as_handle())
    };
    if !trusted {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(pipe)
}
fn connect(pid: u32, kind: PipeKind) -> WinResult<OwnedHandle> {
    // SAFETY: the pipe name outlives CreateFileW, and `pipe` owns the handle while
    // the server PID is read into an initialized buffer.
    unsafe {
        let pid = if kind == PipeKind::Panel {
            service_pid(NETWORK)
        } else {
            pid
        };
        if pid == 0 {
            return Err(ERROR_NOT_READY);
        }
        let pipe = handle(CreateFileW(
            name(pid, kind).as_ptr(),
            FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT
                | SECURITY_IDENTIFICATION
                | if matches!(
                    kind,
                    PipeKind::Console
                        | PipeKind::Codecs
                        | PipeKind::Input
                        | PipeKind::DesktopInput
                        | PipeKind::ClipboardControl
                        | PipeKind::ClipboardData
                        | PipeKind::DisplayLease
                        | PipeKind::Power
                        | PipeKind::GameLaunch
                        | PipeKind::VideoPriority
                        | PipeKind::AudioPriority
                ) {
                    FILE_FLAG_OVERLAPPED
                } else {
                    0
                },
            null_mut(),
        ))?;
        let mut peer = 0;
        if GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut peer) == 0 || peer != pid {
            return Err(ERROR_ACCESS_DENIED);
        }
        Ok(pipe)
    }
}

pub(in crate::platform::windows) fn accept_pipe(kind: PipeKind) -> io::Result<File> {
    accept(kind)
        .map(File::from)
        .map_err(|code| io::Error::from_raw_os_error(code as i32))
}

pub(in crate::platform::windows) fn connect_pipe(pid: u32, kind: PipeKind) -> io::Result<File> {
    connect(pid, kind)
        .map(File::from)
        .map_err(|code| io::Error::from_raw_os_error(code as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        sync::atomic::{AtomicBool, Ordering},
    };

    /// A server end like the pipes of a worker, under a name of its own, and that name.
    fn server_end() -> (OwnedHandle, Vec<u16>) {
        let name = wide(&format!(
            r"\\.\pipe\Rustyshine.Test.{}",
            uuid::Uuid::new_v4()
        ));
        // SAFETY: the name outlives the call and the new handle is owned at once.
        let pipe = handle(unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                null(),
            )
        })
        .expect("create the server end");
        (pipe, name)
    }

    #[test]
    fn an_accept_sleeps_until_its_client_opens_the_pipe() {
        fn wanted() -> Option<u32> {
            None
        }
        let (pipe, name) = server_end();
        let accept = std::thread::spawn(move || wait_for_client(&pipe, wanted).map(|()| pipe));
        std::thread::sleep(Duration::from_millis(150));
        assert!(!accept.is_finished(), "nobody opened the pipe yet");
        // SAFETY: the name outlives the call and the new handle is owned at once.
        let client = handle(unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_READ_DATA | FILE_WRITE_DATA,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        })
        .expect("open the pipe");
        let opened = Instant::now();
        let server = accept.join().unwrap().expect("the client is accepted");
        assert!(opened.elapsed() < Duration::from_secs(2));
        // The accepted end reads and writes like any blocking file.
        let (mut server, mut client) = (File::from(server), File::from(client));
        client.write_all(b"tick").unwrap();
        let mut request = [0; 4];
        server.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"tick");
        assert!(
            !accepts_listed(&server),
            "an accepted pipe is the watcher's no more"
        );
    }

    /// Whether the list of waiting accepts still names this pipe.
    fn accepts_listed(pipe: &File) -> bool {
        use std::os::windows::io::AsRawHandle;
        let raw = pipe.as_raw_handle() as usize;
        WAITING
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry.pipe == raw)
    }

    #[test]
    fn an_accept_ends_when_its_reason_to_wait_is_gone() {
        static GONE: AtomicBool = AtomicBool::new(false);
        fn gone() -> Option<u32> {
            GONE.load(Ordering::Acquire).then_some(ERROR_ACCESS_DENIED)
        }
        let (pipe, _name) = server_end();
        let accept = std::thread::spawn(move || wait_for_client(&pipe, gone));
        std::thread::sleep(Duration::from_millis(150));
        assert!(!accept.is_finished(), "the reason to wait still holds");
        // Nothing tells the watcher about this reason: it looks on its own.
        GONE.store(true, Ordering::Release);
        let told = Instant::now();
        assert_eq!(accept.join().unwrap(), Err(ERROR_ACCESS_DENIED));
        assert!(told.elapsed() < Duration::from_millis(u64::from(WATCH_IDLE_MS) + 1000));
        // And the next accept does not begin to wait.
        let (pipe, _name) = server_end();
        let began = Instant::now();
        assert_eq!(wait_for_client(&pipe, gone), Err(ERROR_ACCESS_DENIED));
        assert!(began.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn minimal_display_lease_acl_permits_create_file_and_server_pid_check() {
        let (sid, _) = super::super::current_user().expect("read test client SID");
        let _server = create_listener_pipe(PipeKind::DisplayLease, &sid)
            .expect("create display lease server");
        let _client = connect(std::process::id(), PipeKind::DisplayLease)
            .expect("open display lease pipe and validate the server process");
    }
}
