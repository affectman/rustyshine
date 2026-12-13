//! Whether the installed host answers: Setup asks it for `/serverinfo` before it
//! calls a run a success.
use super::*;

/// What the GameStream listener reports, used to check a restart.
#[derive(Debug, PartialEq)]
pub(super) struct ServerInfo {
    pub(super) uniqueid: String,
    pub(super) state: String,
    /// Whether the session only waits for a device that left to come back, which
    /// lasts a minute. A host before 1.9 does not say.
    pub(super) suspended: Option<bool>,
}
/// The address the network service listens on: its own `--bind`/`--port`, else the
/// saved confirmed settings, else the defaults. 0.0.0.0 is reached on loopback.
pub(super) fn listen_addresses(
    store: &Path,
    command: &str,
    include_pending: bool,
) -> Result<Vec<SocketAddr>> {
    let arg = |name: &str| {
        let mut words = command.split_whitespace();
        words.find(|w| *w == name).and(words.next())
    };
    let bind = arg("--bind").map(str::parse::<IpAddr>).transpose()?;
    let port = arg("--port").map(str::parse::<u16>).transpose()?;
    #[derive(Default, serde::Deserialize)]
    struct Saved {
        confirmed: crate::host::network::Network,
        pending: Option<crate::host::network::Network>,
    }
    let saved: Saved = match profile::read_config(store, "network.json")? {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => Saved::default(),
    };
    let local = if_addrs::get_if_addrs()?;
    let mut addresses = Vec::new();
    let mut resolution_error = None;
    for network in [saved.confirmed]
        .into_iter()
        .chain(saved.pending.filter(|_| include_pending))
    {
        let bind = match bind.unwrap_or(network.bind) {
            IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            ip => ip,
        };
        if !bind.is_loopback() && !local.iter().any(|interface| interface.ip() == bind) {
            resolution_error = Some(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                format!("GameStream address {bind} is not local"),
            ));
            continue;
        }
        let addr = match rustyshine_protocol::net::bind_address(bind, port.unwrap_or(network.base))
        {
            Ok(address) => address,
            Err(error) => {
                resolution_error = Some(error);
                continue;
            }
        };
        if !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }
    if addresses.is_empty()
        && let Some(error) = resolution_error
    {
        return Err(error.into());
    }
    Ok(addresses)
}
pub(super) fn server_info(address: SocketAddr, pid: u32, deadline: Instant) -> Result<ServerInfo> {
    let socket_deadline = deadline.min(Instant::now() + Duration::from_secs(3));
    let remaining = || -> Result<Duration> {
        let time = socket_deadline.saturating_duration_since(Instant::now());
        ensure!(!time.is_zero(), "GameStream request timed out");
        Ok(time)
    };
    let mut stream =
        TcpStream::connect_timeout(&address, remaining()?.min(Duration::from_secs(2)))?;
    win::verify_tcp_peer(stream.peer_addr()?, stream.local_addr()?, pid)?;
    stream.set_write_timeout(Some(remaining()?))?;
    write!(
        stream,
        "GET /serverinfo HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n",
    )?;
    let mut reply = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        stream.set_read_timeout(Some(remaining()?))?;
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        ensure!(
            reply.len() + read <= 256 * 1024,
            "GameStream reply is too large"
        );
        reply.extend_from_slice(&buffer[..read]);
    }
    parse_server_info(std::str::from_utf8(&reply)?, address.ip())
}
pub(super) fn parse_server_info(reply: &str, ip: IpAddr) -> Result<ServerInfo> {
    ensure!(
        reply.starts_with("HTTP/1.1 200"),
        "GameStream did not answer 200"
    );
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let start = reply.find(&open)? + open.len();
        let end = reply[start..].find(&format!("</{name}>"))? + start;
        Some(reply[start..end].to_owned())
    };
    let state = tag("state").context("No GameStream state")?;
    ensure!(
        state.starts_with("RUSTYSHINE_SERVER_"),
        "The GameStream port is taken by something other than Rustyshine"
    );
    // Old public endpoints hide busy state from unpaired clients. Treat an
    // absent signal there as unknown even when the host UUID matches.
    let old_state_visible = match ip {
        IpAddr::V4(ip) => rustyshine_protocol::net::private_ipv4_peer(ip, None, None),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    let state = match tag("RustyshineLocalBusy").as_deref() {
        Some("0") => "RUSTYSHINE_SERVER_FREE".into(),
        Some("1") => "RUSTYSHINE_SERVER_BUSY".into(),
        None if old_state_visible => state,
        _ => bail!(
            "GameStream did not confirm local session state. Stop the old services before updating"
        ),
    };
    Ok(ServerInfo {
        uniqueid: tag("uniqueid").context("No host UUID")?,
        state,
        suspended: tag("RustyshineLocalSuspended").map(|value| value == "1"),
    })
}
pub(super) fn probe(
    addresses: &[SocketAddr],
    expected: Option<&str>,
    deadline: Instant,
) -> Result<ServerInfo> {
    let (state, pid) = win::service_state(NETWORK)?.context("No Rustyshine network service")?;
    ensure!(
        state == SERVICE_RUNNING && pid != 0,
        "Rustyshine network service is not ready"
    );
    let mut failure = anyhow::anyhow!("No configured GameStream address");
    for &address in addresses {
        match server_info(address, pid, deadline) {
            Ok(info) if expected.is_none_or(|uuid| info.uniqueid == uuid) => {
                ensure!(
                    win::service_state(NETWORK)? == Some((SERVICE_RUNNING, pid)),
                    "Rustyshine network service changed during the probe"
                );
                return Ok(info);
            }
            Ok(_) => failure = anyhow::anyhow!("Unexpected host UUID at {address}"),
            Err(e) => failure = e.context(format!("GameStream {address}")),
        }
    }
    Err(failure)
}
pub(super) fn wait_ready(addresses: &[SocketAddr], expected: Option<&str>) -> Result<ServerInfo> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match probe(addresses, expected, deadline) {
            Ok(info) => return Ok(info),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => std::thread::sleep(
                Duration::from_millis(300).min(deadline.saturating_duration_since(Instant::now())),
            ),
        }
    }
}
