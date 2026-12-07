//! Sends a frame's datagrams as few large writes with UDP segmentation offload.
//!
//! Every datagram of a frame has the same size: the packetizer pads each FEC block to
//! its stride, and encryption adds a fixed overhead. With `UDP_SEND_MSG_SIZE` (Windows)
//! or `UDP_SEGMENT` (Linux) set on the socket, one `send` of many datagrams back to back
//! leaves as those datagrams, cut by the network stack or the adapter. That replaces
//! dozens of system calls per frame, and hundreds per keyframe, with one per 63 KiB.
//! macOS has no public equivalent and sends datagrams one by one.
use std::{io, net::UdpSocket};

/// A segmented send carries less than 64 KiB.
const LIMIT: usize = 63 * 1024;
/// Linux refuses a send of more segments than this (`UDP_MAX_SEGMENTS`).
const SEGMENTS: usize = 64;

pub(super) struct Segmented {
    buffer: Vec<u8>,
    segment: usize,
    /// The segment size the socket was configured with.
    configured: usize,
    /// The system refused segmentation: datagrams go one by one.
    unsupported: bool,
}

impl Segmented {
    /// `None` when the system cannot segment UDP sends.
    pub(super) fn new() -> Option<Self> {
        cfg!(any(windows, target_os = "linux")).then(|| Self {
            buffer: Vec::with_capacity(LIMIT),
            segment: 0,
            configured: 0,
            unsupported: false,
        })
    }

    /// Queue a datagram. A datagram of another size, or a full buffer, sends what is
    /// queued first, so the order on the wire is the order of the calls. True when
    /// something left.
    pub(super) fn push(&mut self, socket: &UdpSocket, datagram: &[u8]) -> io::Result<bool> {
        if self.unsupported {
            send_whole(socket, datagram)?;
            return Ok(true);
        }
        let mut sent = false;
        if !self.buffer.is_empty()
            && (datagram.len() != self.segment
                || self.buffer.len() + datagram.len() > LIMIT.min(SEGMENTS * self.segment))
        {
            sent = self.flush(socket)?;
        }
        if self.buffer.is_empty() {
            self.segment = datagram.len();
        }
        self.buffer.extend_from_slice(datagram);
        Ok(sent)
    }

    /// Send what is queued. True when something left.
    pub(super) fn flush(&mut self, socket: &UdpSocket) -> io::Result<bool> {
        if self.buffer.is_empty() {
            return Ok(false);
        }
        let result = self.send_queued(socket);
        self.buffer.clear();
        result.map(|()| true)
    }

    fn send_queued(&mut self, socket: &UdpSocket) -> io::Result<()> {
        if self.buffer.len() > self.segment && self.configured != self.segment {
            if let Err(error) = configure(socket, self.segment) {
                tracing::info!(
                    "UDP segmentation unavailable, sending datagrams one by one: {error}"
                );
                self.unsupported = true;
                for datagram in self.buffer.chunks(self.segment) {
                    send_whole(socket, datagram)?;
                }
                return Ok(());
            }
            self.configured = self.segment;
        }
        match send_whole(socket, &self.buffer) {
            // Linux checks segmentation when the datagram is sent, against the route's
            // MTU and its IPsec policy. Turn it off and send these one by one.
            Err(error) if self.buffer.len() > self.segment && refused_at_send(&error) => {
                tracing::info!("UDP segmentation refused, sending datagrams one by one: {error}");
                self.unsupported = true;
                configure(socket, 0)?;
                self.configured = 0;
                for datagram in self.buffer.chunks(self.segment) {
                    send_whole(socket, datagram)?;
                }
                Ok(())
            }
            result => result,
        }
    }
}

#[cfg(target_os = "linux")]
fn refused_at_send(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EIO | libc::EINVAL))
}

#[cfg(not(target_os = "linux"))]
fn refused_at_send(_: &io::Error) -> bool {
    false
}

fn send_whole(socket: &UdpSocket, bytes: &[u8]) -> io::Result<()> {
    super::send_datagram(socket, bytes)
}

#[cfg(windows)]
fn configure(socket: &UdpSocket, segment: usize) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{IPPROTO_UDP, UDP_SEND_MSG_SIZE, setsockopt};
    let size = u32::try_from(segment).map_err(io::Error::other)?;
    // SAFETY: The socket is open and the option value is a DWORD that lives for the call.
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            IPPROTO_UDP,
            UDP_SEND_MSG_SIZE,
            (&size as *const u32).cast(),
            size_of::<u32>() as i32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn configure(socket: &UdpSocket, segment: usize) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let size = libc::c_int::try_from(segment).map_err(io::Error::other)?;
    // SAFETY: The socket is open and the option value is an int that lives for the call.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_UDP,
            libc::UDP_SEGMENT,
            (&size as *const libc::c_int).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn configure(_: &UdpSocket, _: usize) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use std::{net::Ipv4Addr, time::Duration};

    fn pair() -> io::Result<(UdpSocket, UdpSocket)> {
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        receiver.set_read_timeout(Some(Duration::from_secs(1)))?;
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        sender.connect(receiver.local_addr()?)?;
        // Room for a whole keyframe on loopback.
        socket2::SockRef::from(&receiver).set_recv_buffer_size(4 << 20)?;
        Ok((sender, receiver))
    }

    /// Time to hand one frame (57 datagrams of 1424 bytes, about 62 Mbit/s at 120 fps)
    /// to the stack, one by one against segmented, in ABBA order.
    #[test]
    #[ignore = "timing on this machine's loopback; run in release"]
    fn segmented_sends_cost_less_than_one_call_per_datagram() -> io::Result<()> {
        let (sender, receiver) = pair()?;
        let drain = std::thread::spawn(move || {
            let mut buffer = [0u8; 2048];
            while receiver.recv(&mut buffer).is_ok() {}
        });
        let frame: Vec<Vec<u8>> = (0..57).map(|i| vec![i as u8; 1424]).collect();
        let mut batch = Segmented::new().unwrap();
        let mut run = |segmented: bool| -> io::Result<(u128, u128)> {
            let mut times = Vec::new();
            for _ in 0..600 {
                let start = std::time::Instant::now();
                for datagram in &frame {
                    if segmented {
                        batch.push(&sender, datagram)?;
                    } else {
                        send_whole(&sender, datagram)?;
                    }
                }
                if segmented {
                    batch.flush(&sender)?;
                }
                times.push(start.elapsed().as_micros());
                std::thread::sleep(Duration::from_micros(500));
            }
            times.sort_unstable();
            Ok((times[299], times[569]))
        };
        for segmented in [false, true, true, false] {
            let (p50, p95) = run(segmented)?;
            println!("segmented={segmented} frame_send_p50_us={p50} p95_us={p95}");
        }
        drop(sender);
        let _ = drain.join();
        Ok(())
    }

    #[test]
    fn a_segmented_frame_arrives_as_its_datagrams() -> io::Result<()> {
        let (sender, receiver) = pair()?;
        receiver.set_read_timeout(Some(Duration::from_millis(300)))?;
        let source = sender.local_addr()?;
        // Read while sending. Parallel tests reuse ephemeral ports, so a late datagram
        // of another test may arrive too.
        let reader = std::thread::spawn(move || {
            let mut received = Vec::new();
            let mut buffer = [0u8; 2048];
            while let Ok((length, from)) = receiver.recv_from(&mut buffer) {
                if from == source {
                    received.push(buffer[..length].to_vec());
                }
            }
            received
        });
        let mut batch = Segmented::new().unwrap();
        // A keyframe's worth of 1 KiB datagrams, more than one 63 KiB send, then one
        // datagram of another size.
        let mut sent = Vec::new();
        for i in 0..150u32 {
            let datagram: Vec<u8> = (0..1024u32).map(|b| (b ^ i) as u8).collect();
            batch.push(&sender, &datagram)?;
            sent.push(datagram);
        }
        let short = vec![0xab; 300];
        batch.push(&sender, &short)?;
        sent.push(short);
        batch.flush(&sender)?;
        let mut received = reader.join().unwrap();
        // Loopback under a loaded test run reorders plain sends as well (7 of 8 parallel
        // workspace runs on the RTX PC), so only integrity is checked: every datagram
        // arrives whole, none is merged, cut or duplicated, and the short tail keeps its size.
        received.sort();
        sent.sort();
        let mut pool = sent.iter();
        for datagram in &received {
            assert!(
                pool.any(|expected| expected == datagram),
                "a datagram of {} bytes was changed, merged or duplicated",
                datagram.len()
            );
        }
        assert!(
            received.len() * 10 >= sent.len() * 9,
            "{} of {}",
            received.len(),
            sent.len()
        );
        assert!(
            received.iter().any(|datagram| datagram.len() == 300),
            "the short tail was lost"
        );
        Ok(())
    }
}
