//! The local panel, read the way its owner's browser reads it: over loopback, with the
//! access key of the owner link. The tray polls `/notices` this way, and the
//! diagnostics archive reads `/state` and `/hardware`.
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

/// The port and the access key of the owner link `http://127.0.0.1:{port}/#access={key}`.
pub(super) fn endpoint(url: &str) -> Option<(u16, String)> {
    let (port, key) = url
        .trim()
        .strip_prefix("http://127.0.0.1:")?
        .split_once("/#access=")?;
    Some((port.parse().ok()?, key.to_owned()))
}

/// The body of a read the panel answered with 200. `limit` bounds the whole reply
/// and `wait` how long the panel may take to produce it.
pub(super) fn get(port: u16, key: &str, path: &str, limit: u64, wait: Duration) -> Option<String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1)).ok()?;
    stream.set_read_timeout(Some(wait)).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Rustyshine-Access: {key}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut reply = Vec::new();
    stream.take(limit).read_to_end(&mut reply).ok()?;
    body(&reply).map(str::to_owned)
}

fn body(reply: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(reply).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    (head.split_whitespace().nth(1)? == "200").then_some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_link_gives_the_port_and_key() {
        assert_eq!(
            endpoint("http://127.0.0.1:47990/#access=c0ffee"),
            Some((47990, "c0ffee".into()))
        );
        // A file written with a line break at the end is the same link.
        assert_eq!(
            endpoint("http://127.0.0.1:47990/#access=c0ffee\r\n"),
            Some((47990, "c0ffee".into()))
        );
        assert_eq!(endpoint("https://198.51.100.2:47990/"), None);
        assert_eq!(endpoint("http://127.0.0.1:port/#access=x"), None);
    }

    #[test]
    fn a_reply_is_read_only_when_the_panel_answered() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(body(ok), Some("{}"));
        assert_eq!(body(b"HTTP/1.1 403 Forbidden\r\n\r\nForbidden"), None);
        assert_eq!(body(b"garbage"), None);
    }
}
