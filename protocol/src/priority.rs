//! Priority marks on the media sockets, for a client that asks for them.
//!
//! Moonlight and Rustylight ask on a local route with `x-nv-vqos[0].qosTrafficType` and
//! `x-nv-aqos.qosTrafficType` in ANNOUNCE. The mark is the DSCP field of every datagram
//! of the stream. A Wi-Fi access point with WMM, which is nearly every one, sends marked
//! video from its video queue and marked audio from its voice queue: ahead of the
//! downloads, backups and other streams of the same network, and with a shorter wait for
//! the air. A stream that shares the air with nothing gains nothing.
//!
//! Some routers treat marked traffic badly, and the video queue of some access points
//! carries fewer bytes per burst than the best-effort one, so the host marks only when
//! the owner turned it on (`experiments.traffic_priority`).
//!
//! On Windows the mark is made by qWAVE, and qWAVE answers only some accounts: a person
//! who is signed in, an administrator (SYSTEM is one) and Network Service. Any other
//! account gets ERROR_SERVICE_DEPENDENCY_FAIL from `QOSCreateHandle`, at once while the
//! qWAVE service runs and after half a minute while it does not, whatever rights to
//! that service the account is given. A service under an account of its own, as the
//! Rustyshine network service is, has another process mark its sockets
//! ([`mark_through`]): the mark belongs to the socket, not to the handle or the process
//! that asked for it.
use std::{io, net::UdpSocket, sync::OnceLock};

/// What a socket carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Traffic {
    Video,
    Audio,
}

/// A marked socket. The mark ends when this value is dropped, so the sender keeps it for
/// as long as it sends.
pub struct Marked(#[expect(dead_code, reason = "held for what its drop does")] Box<dyn Send>);

impl Marked {
    /// A mark that lasts for as long as `held` lives: what a [`Marker`] returns.
    pub fn holding(held: impl Send + 'static) -> Self {
        Self(Box::new(held))
    }
}

/// Marks a connected socket of this process without this process asking Windows.
pub type Marker = fn(&UdpSocket, Traffic) -> io::Result<Marked>;

static MARKER: OnceLock<Marker> = OnceLock::new();

/// Have `marker` mark the sockets of this process from now on. For a process that may
/// not ask the platform itself; set once, before the first stream.
pub fn mark_through(marker: Marker) {
    let _ = MARKER.set(marker);
}

/// Mark the datagrams of a connected socket. The stream goes on unmarked if this fails:
/// the platform's QoS service may be absent, turned off or closed to this account.
pub(crate) fn mark(socket: &UdpSocket, traffic: Traffic) -> io::Result<Marked> {
    mark_as(MARKER.get().copied(), socket, traffic)
}

fn mark_as(marker: Option<Marker>, socket: &UdpSocket, traffic: Traffic) -> io::Result<Marked> {
    match marker {
        Some(marker) => marker(socket, traffic),
        None => mark_here(socket, traffic),
    }
}

/// Mark a socket by its handle in this process. A process that marks for another one
/// copies the handle first; the copy may be closed as soon as this returns.
#[cfg(windows)]
pub fn mark_handle(socket: usize, traffic: Traffic) -> io::Result<Marked> {
    Ok(Marked::holding(qwave::Flow::open(socket, traffic)?))
}

fn mark_here(socket: &UdpSocket, traffic: Traffic) -> io::Result<Marked> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        mark_handle(socket.as_raw_socket() as usize, traffic)
    }
    #[cfg(unix)]
    {
        // CS5 for video, as qWAVE marks it on Windows, and CS6 for audio, as Sunshine
        // does where it writes the field itself.
        let dscp: u32 = match traffic {
            Traffic::Video => 40,
            Traffic::Audio => 48,
        };
        let socket = socket2::SockRef::from(socket);
        // The upper six bits of the IPv4 TOS byte and of the IPv6 traffic class.
        if socket.local_addr()?.is_ipv6() {
            socket.set_tclass_v6(dscp << 2)?;
        } else {
            socket.set_tos_v4(dscp << 2)?;
        }
        // The field stays set for the life of the socket: nothing to undo.
        Ok(Marked::holding(()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (socket, traffic);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// The mark of a stream's socket, made on a thread of its own. Dropping this ends it.
pub(crate) struct Marking {
    /// The marking thread waits on the other end.
    _held: std::sync::mpsc::Sender<std::convert::Infallible>,
}

/// Mark a media socket when the client asked and the owner allows it, and say in the
/// log what came of it. The mark lasts until the returned value is dropped.
///
/// It never holds the sender up. qWAVE starts its Windows service at the first call, a
/// process that may not ask it waits half a minute for the refusal while that service is
/// stopped, and a process that asks another one to mark waits for that one: in the lab a
/// stream that was marked on the sender's thread sent no frame at all.
pub(crate) fn mark_if(wanted: bool, socket: &UdpSocket, traffic: Traffic) -> Option<Marking> {
    if !wanted {
        return None;
    }
    let unmarked = move |error: io::Error| {
        tracing::warn!(?traffic, %error, "Stream datagrams go without a priority mark");
    };
    // Another handle of the same socket: the mark belongs to the socket, not the handle.
    let socket = socket.try_clone().map_err(unmarked).ok()?;
    let (held, dropped) = std::sync::mpsc::channel::<std::convert::Infallible>();
    std::thread::Builder::new()
        .name(format!("priority-{traffic:?}").to_lowercase())
        .spawn(move || {
            let marked = mark(&socket, traffic).map_err(unmarked);
            // The mark is the socket's now. This handle goes at once: one that outlived
            // the sender's would keep the stream's port taken for a moment after it.
            drop(socket);
            if marked.is_ok() {
                tracing::info!(?traffic, "Stream datagrams carry a priority mark");
            }
            // Until the stream ends: the sender drops its end.
            let _ = dropped.recv();
            drop(marked);
        })
        .map_err(unmarked)
        .ok()?;
    Some(Marking { _held: held })
}

/// Windows writes DSCP only for sockets of a qWAVE flow: a plain `IP_TOS` is ignored.
/// qWAVE is an optional feature of Windows Server, so its library is loaded when a
/// stream first asks, not with the process.
#[cfg(windows)]
mod qwave {
    use super::Traffic;
    use std::{ffi::c_void, io, sync::OnceLock};
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    };

    #[repr(C)]
    struct Version {
        major: u16,
        minor: u16,
    }

    type Create = unsafe extern "system" fn(*const Version, *mut HANDLE) -> i32;
    type AddSocket =
        unsafe extern "system" fn(HANDLE, usize, *const c_void, i32, u32, *mut u32) -> i32;
    type Close = unsafe extern "system" fn(HANDLE) -> i32;
    /// What GetProcAddress returns for any export.
    type Export = unsafe extern "system" fn() -> isize;

    struct Library {
        create: Create,
        add_socket: AddSocket,
        close: Close,
    }

    /// `QOSTrafficTypeAudioVideo` is DSCP 40 and 802.1p 5; `QOSTrafficTypeVoice` is DSCP
    /// 56 and 802.1p 7.
    const AUDIO_VIDEO: i32 = 3;
    const VOICE: i32 = 4;
    /// The stream does its own rate control: qWAVE must not probe the path or shape it.
    const NON_ADAPTIVE_FLOW: u32 = 2;

    fn library() -> Option<&'static Library> {
        static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
        LIBRARY
            .get_or_init(|| {
                let name: Vec<u16> = "qwave.dll\0".encode_utf16().collect();
                // SAFETY: a NUL-terminated name, searched in System32 only. The library
                // stays loaded for the life of the process.
                let module = unsafe {
                    LoadLibraryExW(
                        name.as_ptr(),
                        std::ptr::null_mut(),
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                };
                if module.is_null() {
                    return None;
                }
                // SAFETY: the names are NUL-terminated exports of qwave.dll, and each
                // pointer is turned into the signature the Windows SDK declares for it.
                unsafe {
                    Some(Library {
                        create: std::mem::transmute::<Export, Create>(GetProcAddress(
                            module,
                            c"QOSCreateHandle".as_ptr().cast(),
                        )?),
                        add_socket: std::mem::transmute::<Export, AddSocket>(GetProcAddress(
                            module,
                            c"QOSAddSocketToFlow".as_ptr().cast(),
                        )?),
                        close: std::mem::transmute::<Export, Close>(GetProcAddress(
                            module,
                            c"QOSCloseHandle".as_ptr().cast(),
                        )?),
                    })
                }
            })
            .as_ref()
    }

    /// A qWAVE handle with one socket in one flow. Closing the handle ends the flow.
    pub(super) struct Flow {
        handle: HANDLE,
        close: Close,
    }

    // SAFETY: a qWAVE handle is not tied to the thread that opened it.
    unsafe impl Send for Flow {}

    impl Flow {
        pub(super) fn open(socket: usize, traffic: Traffic) -> io::Result<Self> {
            let library = library().ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "qWAVE is not installed")
            })?;
            let version = Version { major: 1, minor: 0 };
            let mut handle: HANDLE = std::ptr::null_mut();
            // SAFETY: both pointers are valid for the call.
            if unsafe { (library.create)(&version, &mut handle) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let flow = Self {
                handle,
                close: library.close,
            };
            let kind = match traffic {
                Traffic::Video => AUDIO_VIDEO,
                Traffic::Audio => VOICE,
            };
            let mut id = 0;
            // SAFETY: no destination is passed, since the socket is connected, and a zero id
            // asks for a new flow, whose id is written back. Windows refuses a handle that
            // is not an open socket.
            let added = unsafe {
                (library.add_socket)(
                    flow.handle,
                    socket,
                    std::ptr::null(),
                    kind,
                    NON_ADAPTIVE_FLOW,
                    &mut id,
                )
            };
            if added == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(flow)
        }
    }

    impl Drop for Flow {
        fn drop(&mut self) {
            // SAFETY: the handle came from QOSCreateHandle and is closed once.
            unsafe { (self.close)(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn connected_pair() -> (UdpSocket, UdpSocket) {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.connect(receiver.local_addr().unwrap()).unwrap();
        (sender, receiver)
    }

    #[test]
    fn a_marked_socket_still_delivers_and_an_unwanted_mark_is_not_made() {
        let (sender, receiver) = connected_pair();
        assert!(mark_if(false, &sender, Traffic::Video).is_none());
        for traffic in [Traffic::Video, Traffic::Audio] {
            // The stream goes on whether the mark was made or not: Windows gives the
            // loopback no flow, and a machine may lack the QoS service altogether.
            let marked = mark_if(true, &sender, traffic);
            sender.send(b"frame").unwrap();
            let mut datagram = [0; 16];
            assert_eq!(receiver.recv(&mut datagram).unwrap(), 5);
            drop(marked);
        }
        sender.send(b"after").unwrap();
        let mut datagram = [0; 16];
        assert_eq!(receiver.recv(&mut datagram).unwrap(), 5);
    }

    /// Sends marked datagrams from the stream's ports to a machine that captures them:
    /// the lab guest with `pktmon`, which shows the class Windows wrote into each one.
    #[test]
    #[ignore = "needs RUSTYSHINE_TEST_PRIORITY_PROBE=<address:port> of a machine that captures"]
    fn marked_datagrams_leave_with_their_class() {
        let target =
            std::env::var("RUSTYSHINE_TEST_PRIORITY_PROBE").expect("the capturing machine");
        for (port, traffic) in [(47998, Traffic::Video), (48000, Traffic::Audio)] {
            let socket = UdpSocket::bind(("0.0.0.0", port)).unwrap();
            socket.connect(&target).unwrap();
            let marking = mark_if(true, &socket, traffic).expect("a marking thread");
            // The mark is made on a thread of its own; qWAVE may have to start first.
            std::thread::sleep(Duration::from_secs(3));
            for _ in 0..40 {
                socket.send(&[0; 200]).unwrap();
                std::thread::sleep(Duration::from_millis(25));
            }
            drop(marking);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_mark_is_the_dscp_class_in_the_type_of_service() {
        let (sender, _receiver) = connected_pair();
        mark_here(&sender, Traffic::Video).unwrap();
        assert_eq!(socket2::SockRef::from(&sender).tos_v4().unwrap(), 40 << 2);
        mark_here(&sender, Traffic::Audio).unwrap();
        assert_eq!(socket2::SockRef::from(&sender).tos_v4().unwrap(), 48 << 2);
    }

    #[test]
    fn a_process_that_may_not_mark_has_its_marker_do_it_and_keeps_what_it_returns() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static HELD: AtomicU32 = AtomicU32::new(0);
        struct Held;
        impl Drop for Held {
            fn drop(&mut self) {
                HELD.fetch_sub(1, Ordering::SeqCst);
            }
        }
        fn marker(_: &UdpSocket, traffic: Traffic) -> io::Result<Marked> {
            if traffic == Traffic::Audio {
                return Err(io::Error::other("refused"));
            }
            HELD.fetch_add(1, Ordering::SeqCst);
            Ok(Marked::holding(Held))
        }
        let (sender, _receiver) = connected_pair();
        let marked = mark_as(Some(marker), &sender, Traffic::Video).unwrap();
        assert_eq!(
            HELD.load(Ordering::SeqCst),
            1,
            "the mark lasts while it is held"
        );
        drop(marked);
        assert_eq!(HELD.load(Ordering::SeqCst), 0);
        // A refusal is the marker's to give: the platform is not asked behind its back.
        let refused = mark_as(Some(marker), &sender, Traffic::Audio)
            .err()
            .unwrap();
        assert_eq!(refused.to_string(), "refused");
    }
}
