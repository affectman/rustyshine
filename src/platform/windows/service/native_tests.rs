//! Exercise service IPC and profile access in an ordinary Windows process.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_READY};
#[test]
fn creates_and_reopens_private_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profile");
    native::private_profile(&dir, false).unwrap();
    assert!(dir.is_dir());
    native::private_profile(&dir, false).unwrap();
    let file = tmp.path().join("ordinary-file");
    std::fs::write(&file, b"fixture").unwrap();
    assert!(native::private_profile(&file, false).is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"fixture");
}
struct DropMarker(Arc<AtomicBool>);

impl Drop for DropMarker {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn only_the_same_stream_keeps_a_parked_screen() {
    let dropped = Arc::new(AtomicBool::new(false));
    let parked = Parked::hold(
        [1; 16],
        DropMarker(Arc::clone(&dropped)),
        Duration::from_millis(200),
    );
    assert!(parked.reclaim([2; 16]).is_none());
    assert!(dropped.load(Ordering::Relaxed));

    let dropped = Arc::new(AtomicBool::new(false));
    let parked = Parked::hold(
        [1; 16],
        DropMarker(Arc::clone(&dropped)),
        Duration::from_millis(80),
    );
    let kept = parked.reclaim([1; 16]);
    assert!(kept.is_some());
    assert!(!dropped.load(Ordering::Relaxed));
    drop(kept);
    assert!(dropped.load(Ordering::Relaxed));
}

#[test]
fn grace_drops_a_screen_the_stream_does_not_reclaim() {
    let dropped = Arc::new(AtomicBool::new(false));
    let parked = Parked::hold(
        [9; 16],
        DropMarker(Arc::clone(&dropped)),
        Duration::from_millis(40),
    );
    drop(parked);
    thread::sleep(Duration::from_millis(200));
    assert!(dropped.load(Ordering::Relaxed));
}

#[test]
fn unregistered_process_has_no_panel_authority() {
    assert!(!native::current_owner_panel());
    assert_eq!(native::request_session_access(true), ERROR_ACCESS_DENIED.0);
}
#[test]
fn missing_console_process_fails_without_opening_pipe() {
    let error = connect_pipe(0, PipeKind::Console).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ERROR_NOT_READY.0 as i32));
}

#[test]
fn connects_to_the_requested_local_console_process() -> Result<()> {
    use std::os::windows::io::OwnedHandle;
    use windows::{
        Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
            System::Pipes::{
                CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE,
            },
        },
        core::PCWSTR,
    };
    let pid = std::process::id();
    let name: Vec<u16> = format!(r"\\.\pipe\Rustyshine.Console.{pid}")
        .encode_utf16()
        .chain([0])
        .collect();
    let server = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            None,
        )
    };
    ensure!(
        !server.is_invalid(),
        "create test pipe: {}",
        std::io::Error::last_os_error()
    );
    let server = unsafe { OwnedHandle::from_raw_handle(server.0) };
    let _client = connect_pipe(pid, PipeKind::Console)?;
    let mut peer = 0;
    unsafe { GetNamedPipeClientProcessId(HANDLE(server.as_raw_handle()), &mut peer)? };
    assert_eq!(peer, pid);
    Ok(())
}
