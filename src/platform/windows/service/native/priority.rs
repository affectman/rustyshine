//! Priority marks for the sockets of the network service, made by the broker.
//!
//! qWAVE does not answer a service that runs under an account of its own (see
//! `rustyshine_protocol::priority`), and it answers SYSTEM. So the network service names
//! its socket to the broker. The broker copies the handle out of the service's process,
//! has qWAVE put the socket into a flow and closes its copy at once: the mark belongs to
//! the socket, and it lasts for as long as the broker keeps its qWAVE handle. The broker
//! keeps it while the service keeps its end of the pipe open. A service that ends its
//! stream, or dies, loses the mark with the pipe.
//!
//! Video and audio have a pipe each: the two senders of a stream ask on their own, and
//! each holds its mark for the whole stream.
use super::{PipeKind, broker, broker_pid, connect_pipe, handle, ipc, ok};
use crate::platform::windows::service::{CapturePipe, read_blob, send};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::priority::{Marked, Traffic, mark_handle};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::UdpSocket,
    os::windows::io::{
        AsHandle, AsRawHandle, AsRawSocket, BorrowedHandle, FromRawHandle, OwnedHandle,
    },
    ptr::null_mut,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY},
    Networking::WinSock::{SO_TYPE, SOCK_DGRAM, SOL_SOCKET, WSADATA, WSAStartup, getsockopt},
    System::{
        Pipes::GetNamedPipeClientProcessId,
        Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE},
    },
};

/// The broker starts the qWAVE service with the first mark after a restart of Windows.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// The pipe of the stream before this one may still be open for a moment.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: usize = 1024;
/// How long one wait for the end of a stream lasts. The broker waits again after it.
const HOLD: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Serialize, Deserialize)]
struct Request {
    /// The socket, as its handle in the network service.
    socket: u64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Reply {
    Marked,
    Refused(String),
}

fn kind(traffic: Traffic) -> PipeKind {
    match traffic {
        Traffic::Video => PipeKind::VideoPriority,
        Traffic::Audio => PipeKind::AudioPriority,
    }
}

/// Ask the broker to mark a socket of this process. The mark lasts until the returned
/// value is dropped. For the network service.
pub(in crate::platform::windows) fn request_mark(
    socket: &UdpSocket,
    traffic: Traffic,
) -> io::Result<Marked> {
    let pid = broker_pid();
    if pid == 0 {
        return Err(io::Error::other(
            "The RustyshineConsole service is unavailable",
        ));
    }
    let connect_until = Instant::now() + CONNECT_TIMEOUT;
    let file = loop {
        match connect_pipe(pid, kind(traffic)) {
            Ok(file) => break file,
            Err(error)
                if Instant::now() < connect_until
                    && [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY]
                        .into_iter()
                        .any(|code| error.raw_os_error() == Some(code as i32)) =>
            {
                thread::sleep(Duration::from_millis(40));
            }
            Err(error) => return Err(error),
        }
    };
    let mut pipe = CapturePipe::owned(file, Instant::now() + RESPONSE_TIMEOUT, Arc::new(|| false))?;
    let request = Request {
        socket: socket.as_raw_socket(),
    };
    let reply = send(&mut pipe, &request)
        .and_then(|()| read_blob(&mut pipe, MAX_MESSAGE))
        .and_then(|reply| Ok(serde_json::from_slice(&reply)?))
        .map_err(|error| io::Error::other(format!("{error:#}")))?;
    match reply {
        // The broker unmarks the socket when this end of the pipe closes.
        Reply::Marked => Ok(Marked::holding(pipe)),
        Reply::Refused(error) => Err(io::Error::other(error)),
    }
}

/// Winsock, started once for the broker: qWAVE asks it about the socket, and nothing
/// else in the broker opens one.
fn winsock() -> io::Result<()> {
    static STARTED: OnceLock<i32> = OnceLock::new();
    let code = *STARTED.get_or_init(|| {
        // SAFETY: WSAStartup fills the data it is given, which is plain old data.
        unsafe {
            let mut data: WSADATA = std::mem::zeroed();
            WSAStartup(0x0202, &mut data)
        }
    });
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

/// Whether a handle of this process is a datagram socket. The service names the handle,
/// and nothing but a socket of a stream goes on to qWAVE.
fn datagram_socket(socket: BorrowedHandle<'_>) -> bool {
    let mut kind = 0i32;
    let mut size = size_of::<i32>() as i32;
    // SAFETY: the option is written into `kind`, whose size is passed. Winsock refuses a
    // handle that is not a socket.
    let read = unsafe {
        getsockopt(
            socket.as_raw_handle() as usize,
            SOL_SOCKET,
            SO_TYPE,
            (&raw mut kind).cast(),
            &mut size,
        )
    };
    read == 0 && kind == SOCK_DGRAM
}

fn win(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// The process at the other end of a pipe of the broker.
fn client_of(pipe: BorrowedHandle<'_>) -> Result<u32> {
    let mut client = 0;
    // SAFETY: the pipe is borrowed for the call and the PID buffer is initialized.
    ok(unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut client) })
        .map_err(win)
        .context("The client of the pipe is unknown")?;
    Ok(client)
}

/// Mark the socket the process `client` holds under the handle `socket`.
fn mark_socket_of(client: u32, socket: u64, traffic: Traffic) -> Result<Marked> {
    winsock().context("Winsock did not start")?;
    // SAFETY: opens the process by its id; `handle` takes the result.
    let process = handle(unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, client) })
        .map_err(win)
        .context("The network service did not open")?;
    let mut copy = null_mut();
    // SAFETY: both process handles are open for the call and `copy` receives the new
    // handle. A value the service holds no handle under makes the call fail.
    ok(unsafe {
        DuplicateHandle(
            process.as_raw_handle(),
            socket as usize as _,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })
    .map_err(win)
    .context("The socket of the network service was not copied")?;
    // SAFETY: the handle was just made for this process and nothing else owns it.
    let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
    ensure!(
        datagram_socket(copy.as_handle()),
        "The handle is not a datagram socket"
    );
    let marked = mark_handle(copy.as_raw_handle() as usize, traffic)?;
    // The copy closes here. The socket stays the service's alone, so the stream's port
    // is free as soon as the service closes it.
    Ok(marked)
}

fn timed_out(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::TimedOut)
}

fn handle_request(pipe: &mut CapturePipe<'_>, traffic: Traffic) -> Result<()> {
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    let Request { socket } = serde_json::from_slice(&read_blob(pipe, MAX_MESSAGE)?)?;
    let marked =
        client_of(pipe.as_handle()).and_then(|client| mark_socket_of(client, socket, traffic));
    let reply = match &marked {
        Ok(_) => Reply::Marked,
        Err(error) => Reply::Refused(format!("{error:#}")),
    };
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    send(pipe, &reply)?;
    // The service says nothing more. It closes its end when the stream is over, or at
    // once after a refusal, and this read ends with that close: disconnecting the pipe
    // earlier would drop the answer.
    loop {
        pipe.deadline = Instant::now() + HOLD;
        match read_blob(pipe, MAX_MESSAGE) {
            Err(error) if timed_out(&error) && !broker::stopping() => {}
            _ => break,
        }
    }
    marked.map(drop)
}

fn serve_listener(mut pipe: CapturePipe<'_>, traffic: Traffic) -> Result<()> {
    while !broker::stopping() {
        let result =
            ipc::accept_listener(&mut pipe).and_then(|()| handle_request(&mut pipe, traffic));
        if let Err(error) = result
            && !broker::stopping()
        {
            tracing::warn!(?traffic, "Priority mark: {error:#}");
        }
        ipc::disconnect_listener(pipe.as_handle())?;
    }
    Ok(())
}

/// Mark the sockets of one kind for the network service until the broker stops.
pub(super) fn serve(traffic: Traffic) {
    while !broker::stopping() {
        let served =
            ipc::priority_listener(kind(traffic)).and_then(|pipe| serve_listener(pipe, traffic));
        let Err(error) = served else {
            return;
        };
        if !broker::stopping() {
            tracing::debug!("Priority mark listener: {error:#}");
            broker::wait_for_stop(250);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_answers_a_request_with_a_mark_or_the_reason_it_made_none() -> Result<()> {
        let mut wire = Vec::new();
        send(&mut wire, &Request { socket: 0x1f4 })?;
        let Request { socket } =
            serde_json::from_slice(&read_blob(&mut wire.as_slice(), MAX_MESSAGE)?)?;
        assert_eq!(socket, 0x1f4);
        for reply in [
            Reply::Marked,
            Reply::Refused("qWAVE is not installed".into()),
        ] {
            let mut wire = Vec::new();
            send(&mut wire, &reply)?;
            let decoded: Reply =
                serde_json::from_slice(&read_blob(&mut wire.as_slice(), MAX_MESSAGE)?)?;
            assert_eq!(decoded, reply);
        }
        Ok(())
    }

    #[test]
    fn only_a_datagram_socket_goes_on_to_be_marked() -> Result<()> {
        use std::os::windows::io::AsSocket;
        winsock()?;
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        // SAFETY: a socket handle is a kernel handle; it is borrowed while the socket lives.
        let as_handle =
            unsafe { BorrowedHandle::borrow_raw(socket.as_socket().as_raw_socket() as _) };
        assert!(datagram_socket(as_handle));
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        // SAFETY: as above.
        let stream = unsafe { BorrowedHandle::borrow_raw(listener.as_raw_socket() as _) };
        assert!(!datagram_socket(stream));
        let file = tempfile::tempfile()?;
        assert!(!datagram_socket(file.as_handle()));
        Ok(())
    }

    /// The whole path but the account and the pipe: this process marks a socket it names
    /// to itself, the way the broker marks one of the network service. Windows makes no
    /// flow on the loopback address, so the outcome is the platform's. What must hold is
    /// that the broker's copy of the handle is closed: the port is free once the socket
    /// itself is.
    #[test]
    fn a_named_socket_is_copied_out_of_its_process_and_the_copy_is_closed() -> Result<()> {
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        let address = socket.local_addr()?;
        socket.connect("127.0.0.1:9")?;
        let outcome = mark_socket_of(std::process::id(), socket.as_raw_socket(), Traffic::Video);
        drop(outcome);
        drop(socket);
        UdpSocket::bind(address).context("a copy of the socket still holds its port")?;
        // A handle the process does not hold is refused, not marked.
        assert!(mark_socket_of(std::process::id(), 0xdead_0000, Traffic::Video).is_err());
        Ok(())
    }
}
