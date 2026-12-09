use super::*;

pub(super) struct WakeableListener {
    socket: mio::net::TcpListener,
    poll: mio::Poll,
    events: mio::Events,
}

impl WakeableListener {
    pub(super) fn new(socket: TcpListener) -> io::Result<(Self, mio::Waker)> {
        socket.set_nonblocking(true)?;
        let mut socket = mio::net::TcpListener::from_std(socket);
        let poll = mio::Poll::new()?;
        poll.registry()
            .register(&mut socket, mio::Token(0), mio::Interest::READABLE)?;
        let waker = mio::Waker::new(poll.registry(), mio::Token(1))?;
        Ok((
            Self {
                socket,
                poll,
                events: mio::Events::with_capacity(2),
            },
            waker,
        ))
    }

    fn accept(&mut self, stopped: &AtomicBool) -> io::Result<(TcpStream, SocketAddr)> {
        while !stopped.load(Ordering::Acquire) {
            match self.socket.accept() {
                Ok((stream, peer)) => {
                    let stream = TcpStream::from(stream);
                    stream.set_nonblocking(false)?;
                    return Ok((stream, peer));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // Polling can be woken independently of the bound address or interface.
                    // The timeout also covers a failed wake during process teardown.
                    self.poll
                        .poll(&mut self.events, Some(Duration::from_secs(1)))?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::Interrupted.into())
    }
}

// One socket serves one request. TLS records and encrypted RTSP share the same read deadline.
struct RequestSocket {
    stream: TcpStream,
    deadline: Instant,
    inactivity: Duration,
    limit_write: bool,
    /// A clipboard transfer: when it started and the bytes it has moved. Every byte
    /// moves the deadline (`clipboard::transfer_deadline`).
    transfer: Option<(Instant, u64)>,
}
impl RequestSocket {
    fn moved(&mut self, count: usize) {
        if let Some((start, bytes)) = &mut self.transfer {
            *bytes += count as u64;
            self.deadline = clipboard::transfer_deadline(*start, *bytes);
        }
    }
}
impl Read for RequestSocket {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream
            .set_read_timeout(Some(remaining.min(self.inactivity)))?;
        let count = self.stream.read(bytes)?;
        self.moved(count);
        Ok(count)
    }
}
impl Write for RequestSocket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.limit_write {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.stream
                .set_write_timeout(Some(remaining.min(self.inactivity)))?;
        }
        let count = self.stream.write(bytes)?;
        self.moved(count);
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub(super) fn accept_until_stopped<T>(
    stopped: &AtomicBool,
    mut accept: impl FnMut() -> io::Result<T>,
    mut report: impl FnMut(Option<&io::Error>),
) -> Option<T> {
    let mut backoff = Duration::from_millis(50);
    let mut degraded = false;
    while !stopped.load(Ordering::Acquire) {
        match accept() {
            Ok(connection) => {
                if degraded {
                    report(None);
                }
                return (!stopped.load(Ordering::Acquire)).then_some(connection);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue;
            }
            Err(error) => {
                if !degraded {
                    report(Some(&error));
                    degraded = true;
                }
                thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(1));
            }
        }
    }
    None
}

pub(super) fn admit(kind: Endpoint, total: usize, from_ip: usize, session_peer: bool) -> bool {
    let reserved = kind == Endpoint::Rtsp && session_peer;
    if !reserved && from_ip >= CONNECTIONS_PER_IP {
        return false;
    }
    let limit = if kind == Endpoint::Rtsp && !session_peer {
        CONNECTIONS_PER_ENDPOINT.saturating_sub(RTSP_RESERVED)
    } else {
        CONNECTIONS_PER_ENDPOINT
    };
    total < limit
}

fn endpoint_name(kind: Endpoint) -> &'static str {
    match kind {
        Endpoint::Http => "HTTP",
        Endpoint::Https => "HTTPS",
        Endpoint::Rtsp => "RTSP",
    }
}

pub(super) fn accept_connections(
    kind: Endpoint,
    port: u16,
    mut listener: WakeableListener,
    state: Arc<State>,
    active: Arc<Mutex<HashMap<u64, TcpStream>>>,
    ids: Arc<AtomicU64>,
) {
    let report = |error: Option<&io::Error>| {
        let mut errors = state.listener_errors.lock().unwrap();
        if let Some(error) = error {
            tracing::warn!(port, "TCP listener unavailable: {error}");
            errors.insert(port, format!("TCP {port}: {error}"));
        } else {
            tracing::info!(port, "TCP listener recovered");
            errors.remove(&port);
        }
    };
    while let Some((stream, peer)) =
        accept_until_stopped(&state.stopped, || listener.accept(&state.stopped), report)
    {
        // This host is scoped to the local network. Management listens separately on loopback.
        let local = stream.local_addr().ok().map(|a| a.ip());
        let self_probe = kind == Endpoint::Http && local == Some(peer.ip());
        if !state.direct && !self_probe && !state.private_peer(peer.ip(), local) {
            continue;
        }
        let session_peer = state
            .session
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|session| !session.closing && session.peer == peer.ip());
        let id = ids.fetch_add(1, Ordering::Relaxed);
        {
            let mut connections = active.lock().unwrap();
            let from_ip = connections
                .values()
                .filter(|open| open.peer_addr().ok().map(|addr| addr.ip()) == Some(peer.ip()))
                .count();
            if !admit(kind, connections.len(), from_ip, session_peer) {
                let name = endpoint_name(kind);
                let ip = peer.ip();
                tracing::debug!("{name} rejected a connection from {ip}");
                continue;
            }
            let Ok(handle) = stream.try_clone() else {
                continue;
            };
            connections.insert(id, handle);
        }
        let shared = state.clone();
        let connections = active.clone();
        let handler = thread::Builder::new()
            .name("gamestream-request".into())
            .spawn(move || {
                let _release = media::OnDrop(Some(move || {
                    connections.lock().unwrap().remove(&id);
                }));
                let result = shared.serve(kind, stream, peer.ip());
                if let Err(err) = result {
                    tracing::debug!("Connection from {} ended: {err}", peer.ip());
                }
            });
        if handler.is_err() {
            active.lock().unwrap().remove(&id);
        }
    }
}

pub(super) fn advertise(s: &State) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    daemon.disable_interface(if s.bind.is_ipv4() {
        IfKind::IPv6
    } else {
        IfKind::IPv4
    })?;
    let host = format!("rustyshine-{}.local.", s.identity.uuid());
    let (addresses, auto) = match s.bind {
        IpAddr::V6(ip) if ip.is_unspecified() => {
            let addresses: Vec<IpAddr> = if_addrs::get_if_addrs()?
                .into_iter()
                .map(|iface| iface.ip())
                .filter(|&ip| matches!(ip, IpAddr::V6(ip) if discoverable_v6(ip, s.direct)))
                .collect();
            if addresses.is_empty() {
                return Ok(daemon);
            }
            (addresses, false)
        }
        IpAddr::V6(ip) if !discoverable_v6(ip, s.direct) => return Ok(daemon),
        IpAddr::V4(ip) if ip.is_unspecified() => (vec![], true),
        ip => (vec![ip], false),
    };
    let info = ServiceInfo::new(
        "_nvstream._tcp.local.",
        &s.name,
        &host,
        addresses.as_slice(),
        s.base,
        None,
    )?;
    daemon.register(if auto { info.enable_addr_auto() } else { info })?;
    Ok(daemon)
}

pub(super) fn discoverable_v6(ip: std::net::Ipv6Addr, direct: bool) -> bool {
    !ip.is_unicast_link_local()
        && !ip.is_multicast()
        && !ip.is_unspecified()
        && !ip.is_loopback()
        && ip.to_ipv4_mapped().is_none()
        && (direct || ip.is_unique_local())
}

impl State {
    pub(super) fn private_peer(&self, peer: IpAddr, local: Option<IpAddr>) -> bool {
        let IpAddr::V4(ip) = peer else {
            return matches!(peer, IpAddr::V6(ip) if ip.is_loopback() || ip.is_unique_local())
                || self.explicit_link_local(peer, local);
        };
        let vpn = self.vpn.load(Ordering::Acquire);
        crate::net::private_ipv4_peer(ip, local, (vpn != 0).then(|| Ipv4Addr::from(vpn)))
    }
    pub(super) fn explicit_link_local(&self, peer: IpAddr, local: Option<IpAddr>) -> bool {
        matches!(self.bind, IpAddr::V6(ip) if ip.is_unicast_link_local())
            && local == Some(self.bind)
            && matches!(peer, IpAddr::V6(ip) if ip.is_unicast_link_local())
    }
    fn clipboard_owner(&self, fingerprint: &str) -> Option<ClipboardSession> {
        // PLAY enables the lease using this owner's extension policy. Keep
        // the negotiated permissions until the stream ends or is restricted.
        let session = self.session.lock().unwrap();
        let session = session.as_ref().filter(|session| {
            session.owner == fingerprint
                && session.clipboard.is_enabled()
                && !session.moved.load(Ordering::Acquire)
                && session.suspended_until.is_none()
                && !session.closing
        })?;
        if self.stopped.load(Ordering::Acquire) || !self.identity.trusted(fingerprint) {
            return None;
        }
        Some(session.clipboard.clone())
    }
    fn serve(self: &Arc<Self>, kind: Endpoint, stream: TcpStream, peer: IpAddr) -> Result<()> {
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let local = stream.local_addr()?.ip();
        let stream = RequestSocket {
            stream,
            deadline: Instant::now() + Duration::from_secs(3),
            inactivity: Duration::from_secs(5),
            limit_write: false,
            transfer: None,
        };
        match kind {
            Endpoint::Http => {
                let mut io = stream;
                let head = RequestHead::read(&mut io)?;
                if head.request.target.starts_with(clipboard::PREFIX) {
                    return clipboard::forbidden(&mut io);
                }
                let req = head.complete(&mut io, 32 * 1024)?;
                self.http(&mut io, req, peer, local, None)
            }
            Endpoint::Https => {
                let tls = ServerConnection::new(self.identity.tls.clone())?;
                let mut io = StreamOwned::new(tls, stream);
                let head = RequestHead::read(&mut io)?;
                let cert = io
                    .conn
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .map(|cert| fingerprint(cert));
                let path = head.request.target.split('?').next().unwrap_or_default();
                if path == report::ROUTE {
                    io.sock.deadline = Instant::now() + report::REPORT_TIME;
                    self.receive_report(&mut io, head, cert.as_deref(), peer)?;
                } else if head.request.target.starts_with(clipboard::PREFIX) {
                    if let Some(session) = cert.as_deref().and_then(|fp| self.clipboard_owner(fp)) {
                        if head
                            .request
                            .target
                            .starts_with("/rustylight/clipboard/v1/data/")
                        {
                            let start = Instant::now();
                            io.sock.transfer = Some((start, 0));
                            io.sock.deadline = clipboard::transfer_deadline(start, 0);
                            io.sock.inactivity = clipboard::IO_TIMEOUT;
                            io.sock.limit_write = true;
                        }
                        clipboard::serve(&mut io, head, session)?;
                    } else {
                        clipboard::forbidden(&mut io)?;
                    }
                } else {
                    let req = head.complete(&mut io, 32 * 1024)?;
                    self.http(&mut io, req, peer, local, cert.as_deref())?;
                }
                io.conn.send_close_notify();
                io.flush()?;
                Ok(())
            }
            Endpoint::Rtsp if self.direct => {
                let (generation, key) = {
                    let lock = self.session.lock().unwrap();
                    let session = lock
                        .as_ref()
                        .filter(|s| s.peer == peer && !s.closing)
                        .context("No secure session")?;
                    (session.generation, session.key)
                };
                let mut io = stream;
                let (sequence, bytes) = crate::encryption::read_request(&mut io, &key)?;
                let request = Request::read(&mut bytes.as_slice())?;
                let mut reply = Vec::new();
                self.rtsp_checked(&mut reply, request, peer, Some((generation, sequence)))?;
                crate::encryption::write_reply(&mut io, &key, sequence, reply)
            }
            Endpoint::Rtsp => {
                let mut io = stream;
                let req = Request::read(&mut io)?;
                self.rtsp(&mut io, req, peer)
            }
        }
    }
}
