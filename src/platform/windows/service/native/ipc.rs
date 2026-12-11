use super::*;
use std::{
    fs::File,
    io,
    os::windows::io::{AsHandle, BorrowedHandle},
    sync::Arc,
    time::{Duration, Instant},
};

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

/// A pipe of the broker that only the network service may open.
fn listener(kind: PipeKind) -> anyhow::Result<super::super::CapturePipe<'static>> {
    let win = |code| io::Error::from_raw_os_error(code as i32);
    let sid = network_sid().map_err(win)?;
    let pipe = create_listener_pipe(kind, &sid).map_err(win)?;
    Ok(super::super::CapturePipe::owned(
        File::from(pipe),
        Instant::now() + Duration::from_secs(24 * 60 * 60),
        Arc::new(broker::stopping),
    )?)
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
fn accept(kind: PipeKind) -> WinResult<OwnedHandle> {
    // SAFETY: the pipe name and the descriptor behind the attributes outlive
    // CreateNamedPipeW, and `pipe` owns the handle for every later call on it.
    unsafe {
        let panel = kind == PipeKind::Panel;
        let capture = matches!(
            kind,
            PipeKind::Console
                | PipeKind::Audio
                | PipeKind::Codecs
                | PipeKind::DesktopInput
                | PipeKind::ClipboardControl
                | PipeKind::ClipboardData
        );
        let cancellable = panel || kind == PipeKind::Input || capture;
        let sid = network_sid()?;
        let acl = if panel {
            "D:P(A;;GA;;;SY)(A;;0x12019b;;;IU)(A;;GA;;;OW)".into()
        } else {
            format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{sid})")
        };
        let descriptor = descriptor(&acl)?;
        let pipe = handle(CreateNamedPipeW(
            name(std::process::id(), kind).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS | if cancellable { PIPE_NOWAIT } else { 0 },
            1,
            256 * 1024,
            8192,
            0,
            &attrs(&descriptor),
        ))?;
        let raw = pipe.as_raw_handle();
        loop {
            match ok(ConnectNamedPipe(raw, null_mut())) {
                Ok(()) | Err(ERROR_PIPE_CONNECTED) => break,
                Err(ERROR_PIPE_LISTENING) if cancellable => {
                    if panel {
                        if !broker::wait_for_stop(40).is_some_and(|v| v == WAIT_TIMEOUT) {
                            return Err(ERROR_OPERATION_ABORTED);
                        }
                    } else if kind == PipeKind::Input {
                        if input_pid() != std::process::id() {
                            return Err(ERROR_ACCESS_DENIED);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(40));
                    } else if super::capture_retired() {
                        return Err(ERROR_OPERATION_ABORTED);
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(40));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let trusted = if panel {
            panel_client(pipe.as_handle())
        } else {
            network_client(pipe.as_handle())
        };
        if !trusted {
            return Err(ERROR_ACCESS_DENIED);
        }
        ok(SetNamedPipeHandleState(
            raw,
            &(PIPE_READMODE_BYTE | PIPE_WAIT),
            null(),
            null(),
        ))?;
        Ok(pipe)
    }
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

    #[test]
    fn minimal_display_lease_acl_permits_create_file_and_server_pid_check() {
        let (sid, _) = super::super::current_user().expect("read test client SID");
        let _server = create_listener_pipe(PipeKind::DisplayLease, &sid)
            .expect("create display lease server");
        let _client = connect(std::process::id(), PipeKind::DisplayLease)
            .expect("open display lease pipe and validate the server process");
    }
}
