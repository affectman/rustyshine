use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6, TcpListener, UdpSocket},
};

/// CGNAT addresses count as private peers only on the configured VPN address.
pub fn private_ipv4_peer(peer: Ipv4Addr, local: Option<IpAddr>, vpn: Option<Ipv4Addr>) -> bool {
    peer.is_private()
        || peer.is_link_local()
        || peer.is_loopback()
        || (vpn.is_some_and(|vpn| Some(IpAddr::V4(vpn)) == local)
            && peer.octets()[0] == 100
            && peer.octets()[1] & 0xc0 == 64)
}

fn unique_scope(indices: impl IntoIterator<Item = u32>) -> io::Result<u32> {
    let mut found = None;
    for index in indices.into_iter().filter(|&index| index != 0) {
        if found.is_some_and(|previous| previous != index) {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "IPv6 address belongs to multiple interfaces",
            ));
        }
        found = Some(index);
    }
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "IPv6 address has no interface index",
        )
    })
}

/// Resolve a configured local address, including the interface scope of link-local IPv6.
pub fn bind_address(ip: IpAddr, port: u16) -> io::Result<SocketAddr> {
    if let IpAddr::V6(address) = ip
        && address.is_unicast_link_local()
    {
        let interfaces = if_addrs::get_if_addrs()?;
        let scope = unique_scope(
            interfaces
                .iter()
                .filter(|iface| iface.ip() == ip)
                .filter_map(|iface| iface.index),
        )?;
        return Ok(SocketAddrV6::new(address, port, 0, scope).into());
    }
    Ok(SocketAddr::new(ip, port))
}

fn bind(address: SocketAddr, kind: Type, protocol: Protocol) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(address), kind, Some(protocol))?;
    if address.is_ipv6() {
        // Explicit IPv6 bindings must not open an IPv4 listener on some operating systems.
        socket.set_only_v6(true)?;
    }
    socket.bind(&address.into())?;
    Ok(socket)
}

pub fn tcp_listener(ip: IpAddr, port: u16) -> io::Result<TcpListener> {
    let socket = bind(bind_address(ip, port)?, Type::STREAM, Protocol::TCP)?;
    socket.listen(128)?;
    Ok(socket.into())
}

pub fn udp_socket(ip: IpAddr, port: u16) -> io::Result<UdpSocket> {
    bind(bind_address(ip, port)?, Type::DGRAM, Protocol::UDP).map(Into::into)
}

pub(crate) fn local_mac(ip: IpAddr) -> Option<String> {
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    let interfaces = if_addrs::get_if_addrs()
        .inspect_err(|error| tracing::debug!(%error, "Could not enumerate local interfaces"))
        .ok()?;
    let iface = interfaces.into_iter().find(|iface| iface.ip() == ip)?;
    let mac = mac_address::mac_address_by_name(&iface.name)
        .inspect_err(|error| tracing::debug!(%error, "Could not read the adapter hardware address"))
        .ok()??;
    let bytes = mac.bytes();
    (bytes[0] & 1 == 0 && bytes != [0; 6]).then(|| mac.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgnat_requires_the_configured_vpn_local_address() {
        let peer = Ipv4Addr::new(100, 64, 16, 7);
        let configured = Ipv4Addr::new(100, 127, 45, 3);
        let other = Ipv4Addr::new(192, 168, 0, 1);
        assert!(!private_ipv4_peer(
            peer,
            Some(other.into()),
            Some(configured)
        ));
        assert!(!private_ipv4_peer(peer, Some(configured.into()), None));
        assert!(private_ipv4_peer(
            peer,
            Some(configured.into()),
            Some(configured)
        ));
        assert!(private_ipv4_peer(other, None, None));
        assert!(!private_ipv4_peer(
            Ipv4Addr::new(100, 128, 0, 1),
            Some(configured.into()),
            Some(configured)
        ));
    }

    #[test]
    fn link_local_binding_requires_one_nonzero_interface() {
        assert_eq!(unique_scope([0, 4, 4]).unwrap(), 4);
        assert_eq!(
            unique_scope([0]).unwrap_err().kind(),
            io::ErrorKind::AddrNotAvailable
        );
        assert_eq!(
            unique_scope([4, 7]).unwrap_err().kind(),
            io::ErrorKind::AddrNotAvailable
        );
    }

    #[test]
    #[ignore = "requires a local IPv6 link-local interface"]
    fn link_local_tcp_and_udp_loop_back_on_the_selected_interface() -> io::Result<()> {
        use std::{net::TcpStream, time::Duration};

        let ip = if_addrs::get_if_addrs()?
            .into_iter()
            .map(|interface| interface.ip())
            .find(|ip| {
                matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local())
                    && bind_address(*ip, 0).is_ok()
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    "No scoped IPv6 test interface",
                )
            })?;
        let listener = tcp_listener(ip, 0)?;
        let remote = bind_address(ip, listener.local_addr()?.port())?;
        let _sender = TcpStream::connect_timeout(&remote, Duration::from_secs(2))?;
        let (_, peer) = listener.accept()?;
        assert_eq!(peer.ip(), ip);

        let receiver = udp_socket(ip, 0)?;
        receiver.set_read_timeout(Some(Duration::from_secs(2)))?;
        let sender = udp_socket(ip, 0)?;
        sender.send_to(b"test", bind_address(ip, receiver.local_addr()?.port())?)?;
        let mut bytes = [0; 4];
        let (count, peer) = receiver.recv_from(&mut bytes)?;
        assert_eq!(peer.ip(), ip);
        assert_eq!(&bytes[..count], b"test");
        Ok(())
    }
}
