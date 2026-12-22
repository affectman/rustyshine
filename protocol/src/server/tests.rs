use super::{
    listener::{accept_until_stopped, admit, discoverable_v6},
    *,
};
use std::io;

#[test]
fn mdns_ipv6_matches_the_host_lan_and_streaming_policy() {
    for (address, lan, direct) in [
        ("fd00::1", true, true),
        ("::1", false, false),
        ("2001:db8::1", false, true),
        ("fe80::1", false, false),
        ("ff02::1", false, false),
        ("::ffff:192.168.0.1", false, false),
    ] {
        let ip = address.parse().unwrap();
        assert_eq!(discoverable_v6(ip, false), lan, "{address}");
        assert_eq!(discoverable_v6(ip, true), direct, "{address}");
    }
}

#[test]
fn connection_budgets_keep_rtsp_for_the_session_peer() {
    assert!(admit(Endpoint::Http, 31, 3, false));
    assert!(!admit(Endpoint::Http, 31, 4, false));
    assert!(!admit(Endpoint::Http, 32, 0, false));
    assert!(!admit(Endpoint::Rtsp, 30, 0, false));
    assert!(admit(Endpoint::Rtsp, 30, 0, true));
    assert!(admit(Endpoint::Rtsp, 31, 9, true));
    assert!(!admit(Endpoint::Rtsp, 32, 0, true));
    assert!(!admit(Endpoint::Https, 10, 4, true));
}

#[test]
fn listener_recovers_after_peer_and_resource_errors() {
    let stopped = AtomicBool::new(false);
    let mut results = [
        Err(io::ErrorKind::ConnectionReset.into()),
        Err(io::ErrorKind::OutOfMemory.into()),
        Ok(7),
    ]
    .into_iter();
    let mut warnings = Vec::new();
    let accepted = accept_until_stopped(
        &stopped,
        || results.next().unwrap(),
        |e| {
            warnings.push(e.map(io::Error::kind));
        },
    );
    assert_eq!(accepted, Some(7));
    assert_eq!(warnings, [Some(io::ErrorKind::OutOfMemory), None]);
    let wakeup = accept_until_stopped(
        &stopped,
        || {
            stopped.store(true, Ordering::Release);
            Ok(9)
        },
        |_| panic!("shutdown is not an error"),
    );
    assert_eq!(wakeup, None);
}

/// The generation of the session the host holds now.
fn current_generation(host: &ProtocolServer) -> u64 {
    host.state
        .session
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .generation
}

/// Stop the media of the current session, as a client that went away does.
fn interrupt(host: &ProtocolServer) {
    host.state
        .session
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .stop
        .store(true, Ordering::Release);
}

/// A server uses the ports from base − 5 to base + 21.
const PORT_RANGE_STEP: u16 = 40;
const PORT_RANGES: u16 = 400;

/// The base port of a test server's range. The ranges lie below the ports an
/// operating system hands out by itself (from 32768 on Linux, from 49152 on Windows
/// and macOS), which the clients of these tests get, and below the ranges Windows
/// excludes.
fn base_of(range: u16) -> u16 {
    16_000 + range % PORT_RANGES * PORT_RANGE_STEP
}

/// Servers of parallel tests take their ranges in turn. A random base met another
/// test's ports from time to time, and that test could not bind its media sockets.
fn next_base() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    base_of(NEXT.fetch_add(1, Ordering::Relaxed))
}

#[test]
fn test_servers_take_port_ranges_that_cannot_meet() {
    let bases: Vec<u16> = (0..PORT_RANGES).map(base_of).collect();
    assert!(bases.windows(2).all(|pair| pair[1] - pair[0] > 21 + 5));
    assert!(bases[0] - 5 > 1024 && bases[bases.len() - 1] + 21 < 32_768);
    assert_eq!(base_of(PORT_RANGES), bases[0]);
}

// Pick all the control and media ports as a group. Unrelated local apps can
// occupy an adjacent port even when the OS reports the base port available.
fn test_host(dir: &std::path::Path, app: &ApplicationConfig) -> ProtocolServer {
    test_host_with_codecs(dir, app, &[VideoFormat::H264, VideoFormat::Hevc])
}
fn test_host_with_codecs(
    dir: &std::path::Path,
    app: &ApplicationConfig,
    codecs: &'static [VideoFormat],
) -> ProtocolServer {
    test_host_with_check(dir, app, codecs, || Ok(()))
}
fn test_host_with_check(
    dir: &std::path::Path,
    app: &ApplicationConfig,
    codecs: &'static [VideoFormat],
    check: fn() -> Result<()>,
) -> ProtocolServer {
    test_host_on(dir, app, codecs, check, Ipv4Addr::LOCALHOST.into())
}

fn test_host_on(
    dir: &std::path::Path,
    app: &ApplicationConfig,
    codecs: &'static [VideoFormat],
    check: fn() -> Result<()>,
    ip: IpAddr,
) -> ProtocolServer {
    for _ in 0..50 {
        let base = next_base();
        if media::Sockets::bind(ip, base).is_err() {
            continue;
        }
        let cfg = Config {
            name: "Host & Tests".into(),
            address: ip,
            base,
            dir: dir.to_path_buf(),
            applications: vec![app.clone()],
        };
        match ProtocolServer::start_with_network(
            cfg,
            move |_| codecs.to_vec(),
            || false,
            move |_| check(),
            |_| {},
            None,
            false,
        ) {
            Ok(server) => return server,
            Err(e)
                if e.downcast_ref::<io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    )
                }) =>
            {
                continue;
            }
            Err(e) => panic!("test server could not start: {e:#}"),
        }
    }
    panic!("no free GameStream port range")
}

fn get_bytes(host: &ProtocolServer, path: &str, client: Option<&str>) -> Vec<u8> {
    let bytes = format!("GET {path} HTTP/1.1\r\n\r\n");
    let req = Request::read(&mut bytes.as_bytes()).unwrap();
    let ip = Ipv4Addr::LOCALHOST.into();
    let mut reply = Vec::new();
    host.state.http(&mut reply, req, ip, ip, client).unwrap();
    reply
}

fn get(host: &ProtocolServer, path: &str, client: Option<&str>) -> String {
    String::from_utf8(get_bytes(host, path, client)).unwrap()
}

#[test]
fn app_asset_serves_configured_png_only_to_paired_clients() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let client = "a".repeat(64);
    host.state.identity.trust(&client, true)?;
    let covers = dir.path().join("covers");
    std::fs::create_dir(&covers)?;
    let png = hex::decode(concat!(
        "89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c02",
        "0000000b4944415478da6364f80f00010501012718e3660000000049454e44ae426082"
    ))?;
    std::fs::write(covers.join(format!("{}.png", app.id())), &png)?;
    let path = format!("/appasset?appid={}&AssetType=2&AssetIdx=0", app.id());
    assert!(get(&host, &path, None).contains("status_code=\"401\""));
    let reply = get_bytes(&host, &path, Some(&client));
    let boundary = reply
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let header = std::str::from_utf8(&reply[..boundary])?;
    assert!(header.contains("Content-Type: image/png"));
    assert_eq!(&reply[boundary + 4..], png);
    let unknown = if app.id() == 1 { 2 } else { 1 };
    std::fs::write(covers.join(format!("{unknown}.png")), &png)?;
    assert!(
        get(
            &host,
            &format!("/appasset?appid={unknown}&AssetType=2&AssetIdx=0"),
            Some(&client)
        )
        .contains("status_code=\"400\"")
    );
    assert!(
        get(
            &host,
            &format!("/appasset?appid={}&AssetType=1&AssetIdx=0", app.id()),
            Some(&client)
        )
        .contains("status_code=\"400\"")
    );
    std::fs::write(
        covers.join(format!("{}.png", app.id())),
        [0; 512 * 1024 + 1],
    )?;
    assert!(
        get(&host, &path, Some(&client))
            .contains("status_message=\"application cover is too large\"")
    );
    std::fs::write(covers.join(format!("{}.png", app.id())), b"not a PNG")?;
    assert!(
        get(&host, &path, Some(&client))
            .contains("status_message=\"application cover is not a PNG\"")
    );
    Ok(())
}

#[test]
fn text_capability_is_opt_in_for_the_host_backend() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    assert!(get(&host, "/serverinfo", None).contains("<RustyshineUtf8Text>0</RustyshineUtf8Text>"));
    host.set_unicode_input_supported(true);
    assert!(get(&host, "/serverinfo", None).contains("<RustyshineUtf8Text>1</RustyshineUtf8Text>"));
    Ok(())
}

#[test]
fn ipv6_loopback_serves_http_and_launches_media() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let ip: IpAddr = std::net::Ipv6Addr::LOCALHOST.into();
    let host = test_host_on(dir.path(), &app, &[VideoFormat::H264], || Ok(()), ip);
    let addr = std::net::SocketAddr::new(ip, host.state.base);
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    write!(socket, "GET /serverinfo HTTP/1.1\r\nHost: {addr}\r\n\r\n")?;
    let mut reply = String::new();
    socket.read_to_string(&mut reply)?;
    assert!(reply.contains("<LocalIP>127.0.0.1</LocalIP>"));
    let client = "b".repeat(64);
    host.state.identity.trust(&client, true)?;
    let path = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    let request = format!("GET {path} HTTP/1.1\r\n\r\n");
    let mut reply = Vec::new();
    host.state.http(
        &mut reply,
        Request::read(&mut request.as_bytes())?,
        ip,
        ip,
        Some(&client),
    )?;
    let reply = std::str::from_utf8(&reply)?;
    assert!(reply.contains(&format!(
        "<sessionUrl0>rtsp://[::1]:{}</sessionUrl0>",
        host.state.base + 21
    )));
    let (_input, _audio) = play(&host, ip);
    Ok(())
}

#[test]
#[ignore = "requires an IPv6 link-local interface on the test machine"]
fn link_local_server_shutdown_does_not_require_a_tcp_self_connection() -> Result<()> {
    let address = if_addrs::get_if_addrs()?
        .into_iter()
        .map(|interface| interface.ip())
        .find(|address| {
            matches!(address, IpAddr::V6(ip) if ip.is_unicast_link_local())
                && crate::net::tcp_listener(*address, 0).is_ok()
        })
        .context("No scoped IPv6 test interface")?;
    let (done, stopped) = crossbeam_channel::bounded(1);
    let task = thread::spawn(move || -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = ApplicationConfig {
            title: "Desktop".into(),
        };
        let host = test_host_on(dir.path(), &app, &[VideoFormat::H264], || Ok(()), address);
        drop(host);
        done.send(())?;
        Ok(())
    });
    stopped
        .recv_timeout(Duration::from_secs(4))
        .context("Scoped server did not shut down")?;
    task.join().expect("server test thread panicked")?;
    Ok(())
}

fn command(
    host: &ProtocolServer,
    peer: IpAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    body: &str,
) -> String {
    let session = token.map_or(String::new(), |s| format!("Session: {s}\r\n"));
    let bytes = format!(
        "{method} {target} RTSP/1.0\r\nCSeq: 42\r\n{session}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let req = Request::read(&mut bytes.as_bytes()).unwrap();
    let mut reply = Vec::new();
    host.state.rtsp(&mut reply, req, peer).unwrap();
    String::from_utf8(reply).unwrap()
}

mod clipboard_tests;
mod report_tests;

fn play(host: &ProtocolServer, peer: IpAddr) -> (Receiver<crate::seam::ReceivedInput>, bool) {
    play_with_audio(host, peer, AudioLayout::Stereo)
}

fn play_with_audio(
    host: &ProtocolServer,
    peer: IpAddr,
    layout: AudioLayout,
) -> (Receiver<crate::seam::ReceivedInput>, bool) {
    play_with_extensions(host, peer, layout, 0)
}

fn play_with_extensions(
    host: &ProtocolServer,
    peer: IpAddr,
    layout: AudioLayout,
    extensions: u32,
) -> (Receiver<crate::seam::ReceivedInput>, bool) {
    let (input, play_audio_on_host, _) =
        play_with_negotiated_extensions(host, peer, layout, extensions);
    (input, play_audio_on_host)
}

fn play_with_negotiated_extensions(
    host: &ProtocolServer,
    peer: IpAddr,
    layout: AudioLayout,
    extensions: u32,
) -> (Receiver<crate::seam::ReceivedInput>, bool, u32) {
    let setup = command(host, peer, "SETUP", "streamid=audio/0", None, "");
    let header = |reply: &str, name: &str| {
        reply
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(str::to_owned)
    };
    let audio_ping = header(&setup, "X-SS-Ping-Payload: ").unwrap();
    assert_eq!(audio_ping.len(), 16);
    let token = setup
        .lines()
        .find_map(|l| l.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert!(command(host, peer, "SETUP", "streamid=video/0", None, "").starts_with("RTSP/1.0 400"));
    let video = command(host, peer, "SETUP", "streamid=video/0", Some(token), "");
    assert!(video.starts_with("RTSP/1.0 200"));
    let video_ping = header(&video, "X-SS-Ping-Payload: ").unwrap();
    assert_eq!(video_ping.len(), 16);
    assert_ne!(video_ping, audio_ping);
    let control = command(host, peer, "SETUP", "streamid=control/0", Some(token), "");
    assert!(control.starts_with("RTSP/1.0 200"));
    let data: u32 = header(&control, "X-SS-Connect-Data: ")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(data, 0);
    let sdp = "a=x-nv-video[0].clientViewportWd:1280\r\na=x-nv-video[0].clientViewportHt:720\r\na=x-nv-video[0].maxFPS:60\r\na=x-nv-video[0].packetSize:1200\r\na=x-ss-general.encryptionEnabled:1\r\na=x-nv-video[0].maxNumReferenceFrames:0\r\n";
    let sdp = format!(
        "{sdp}a=x-nv-audio.surround.numChannels:{}\r\na=x-nv-audio.surround.channelMask:{}\r\na=x-rs-general.extensions:{extensions}\r\n",
        layout.channels(),
        layout.mask()
    );
    assert!(command(host, peer, "ANNOUNCE", "/", Some(token), &sdp).starts_with("RTSP/1.0 200"));
    assert!(command(host, peer, "PLAY", "/", Some(token), "").starts_with("RTSP/1.0 200"));
    host.events
        .try_iter()
        .find_map(|event| match event {
            SessionEvent::StreamsStarted {
                input,
                play_audio_on_host,
                audio_layout,
                pipes,
                ..
            } => {
                assert_eq!(audio_layout, layout);
                Some((input, play_audio_on_host, pipes.extensions.mask))
            }
            _ => None,
        })
        .expect("RTSP PLAY must publish the new input channel")
}

#[test]
fn only_a_paired_device_that_is_offered_the_restart_reaches_the_host() -> Result<()> {
    use crate::extensions::{ADAPTIVE_BITRATE, REMOTE_RESTART};

    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob, unpaired) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;
    let alice_id = alice.clone();
    host.set_extension_policy(move |owner| {
        if owner == alice_id {
            REMOTE_RESTART
        } else {
            ADAPTIVE_BITRATE
        }
    });
    // A host that cannot restart its computer refuses even an offered device.
    assert!(get(&host, "/restart", Some(&alice)).contains("cannot restart its computer"));

    let asked = Arc::new(Mutex::new(Vec::new()));
    let record = asked.clone();
    host.set_restart_handler(move |owner| {
        record.lock().unwrap().push(owner.to_owned());
        Ok(())
    });
    assert!(get(&host, "/serverinfo", Some(&alice)).contains(&format!(
        "<RustyshineExtensions>{REMOTE_RESTART}</RustyshineExtensions>"
    )));
    assert!(get(&host, "/restart", Some(&bob)).contains("status_code=\"400\""));
    for stranger in [Some(unpaired.as_str()), None] {
        assert!(get(&host, "/restart", stranger).contains("status_code=\"401\""));
    }
    assert!(asked.lock().unwrap().is_empty());
    assert!(get(&host, "/restart", Some(&alice)).contains("<restart>1</restart>"));
    assert_eq!(*asked.lock().unwrap(), [alice.as_str()]);

    // What the host answers when the restart fails reaches the device.
    host.set_restart_handler(|_| anyhow::bail!("no right to shut down"));
    assert!(get(&host, "/restart", Some(&alice)).contains("no right to shut down"));
    Ok(())
}

#[test]
fn a_device_puts_the_host_to_sleep_only_when_offered_and_not_under_another_stream() -> Result<()> {
    use crate::extensions::{REMOTE_RESTART, REMOTE_SLEEP};

    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob, carol) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    for owner in [&alice, &bob, &carol] {
        host.state.identity.trust(owner, true)?;
    }
    let carol_id = carol.clone();
    host.set_extension_policy(move |owner| {
        if owner == carol_id {
            REMOTE_RESTART
        } else {
            REMOTE_SLEEP
        }
    });
    assert!(get(&host, "/sleep", Some(&alice)).contains("cannot put its computer to sleep"));

    let asked = Arc::new(Mutex::new(Vec::new()));
    let record = asked.clone();
    host.set_sleep_handler(move |owner| {
        record.lock().unwrap().push(owner.to_owned());
        Ok(())
    });
    assert!(get(&host, "/sleep", Some(&carol)).contains("status_code=\"400\""));
    assert!(get(&host, "/sleep", None).contains("status_code=\"401\""));

    // Alice left her session a moment ago: it is still hers, and Bob may not end it.
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    host.state
        .session
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .suspended_until = Some(Instant::now() + Duration::from_secs(60));
    assert!(get(&host, "/sleep", Some(&bob)).contains("status_code=\"599\""));
    assert!(asked.lock().unwrap().is_empty());
    assert!(get(&host, "/sleep", Some(&alice)).contains("<sleep>1</sleep>"));
    assert_eq!(*asked.lock().unwrap(), [alice.as_str()]);
    assert!(host.state.session.lock().unwrap().is_none());

    // Without a session anybody who is offered it may ask.
    assert!(get(&host, "/sleep", Some(&bob)).contains("<sleep>1</sleep>"));
    host.set_sleep_handler(|_| anyhow::bail!("Windows did not go to sleep"));
    assert!(get(&host, "/sleep", Some(&bob)).contains("Windows did not go to sleep"));
    Ok(())
}

#[test]
fn serverinfo_offers_extensions_per_client() -> Result<()> {
    use crate::extensions::{ADAPTIVE_BITRATE, BINARY_CLIPBOARD, CLIPBOARD};

    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob, unpaired) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;
    let clipboard = CLIPBOARD | BINARY_CLIPBOARD;
    let alice_id = alice.clone();
    host.set_extension_policy(move |owner| {
        if owner == alice_id {
            clipboard | (1 << 31)
        } else {
            ADAPTIVE_BITRATE
        }
    });

    for (owner, mask) in [(&alice, clipboard), (&bob, ADAPTIVE_BITRATE)] {
        let xml = get(&host, "/serverinfo", Some(owner));
        assert!(xml.contains(&format!(
            "<RustyshineExtensions>{mask}</RustyshineExtensions>"
        )));
    }
    for owner in [None, Some(unpaired.as_str())] {
        assert!(!get(&host, "/serverinfo", owner).contains("RustyshineExtensions"));
    }
    Ok(())
}

#[test]
fn only_self_connections_get_the_real_lifecycle_state_on_public_addresses() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let owner = "a".repeat(64);
    host.state.identity.trust(&owner, true)?;
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    assert!(get(&host, &launch, Some(&owner)).contains("<gamesession>1"));
    for (local, other) in [("192.0.2.1", "192.0.2.25"), ("2001:db8::1", "2001:db8::2")] {
        let local = local.parse()?;
        for (peer, local_busy) in [(local, true), (other.parse()?, false)] {
            let req = Request::read(&mut &b"GET /serverinfo HTTP/1.1\r\n\r\n"[..])?;
            let mut reply = Vec::new();
            host.state.http(&mut reply, req, peer, local, None)?;
            let reply = String::from_utf8(reply)?;
            assert_eq!(
                reply.contains("<RustyshineLocalBusy>1</RustyshineLocalBusy>"),
                local_busy
            );
            // The session is being set up, not kept for a device that left.
            assert_eq!(
                reply.contains("<RustyshineLocalSuspended>0</RustyshineLocalSuspended>"),
                local_busy
            );
            assert!(reply.contains("<currentgame>0</currentgame>"));
        }
    }
    // The device leaves without ending its game: Setup on this machine is told that
    // the session only waits for it, and nobody else is.
    host.state
        .session
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .suspended_until = Some(Instant::now() + Duration::from_secs(60));
    let local: IpAddr = "192.0.2.1".parse()?;
    for (peer, told) in [(local, true), ("192.0.2.25".parse()?, false)] {
        let req = Request::read(&mut &b"GET /serverinfo HTTP/1.1\r\n\r\n"[..])?;
        let mut reply = Vec::new();
        host.state.http(&mut reply, req, peer, local, None)?;
        let reply = String::from_utf8(reply)?;
        assert_eq!(
            reply.contains("<RustyshineLocalSuspended>1</RustyshineLocalSuspended>"),
            told
        );
        assert_eq!(reply.contains("RustyshineLocalSuspended"), told);
    }
    assert!(get(&host, "/cancel", Some(&owner)).contains("<cancel>1"));
    Ok(())
}

#[test]
fn rtsp_play_negotiates_owner_extension_mask() -> Result<()> {
    use crate::extensions::{ADAPTIVE_BITRATE, CLIPBOARD, KNOWN};

    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;
    let alice_id = alice.clone();
    host.set_extension_policy(move |owner| {
        if owner == alice_id {
            CLIPBOARD
        } else {
            ADAPTIVE_BITRATE
        }
    });
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    for (owner, expected) in [(&alice, CLIPBOARD), (&bob, ADAPTIVE_BITRATE)] {
        assert!(get(&host, &launch, Some(owner)).contains("<gamesession>1"));
        let (_input, _, mask) = play_with_negotiated_extensions(
            &host,
            Ipv4Addr::LOCALHOST.into(),
            AudioLayout::Stereo,
            KNOWN,
        );
        assert_eq!(mask, expected);
        assert!(get(&host, "/cancel", Some(owner)).contains("<cancel>1"));
    }
    Ok(())
}

#[test]
fn audio_endpoint_gates_launch_and_echoes_requested_surround() -> Result<()> {
    for (layout, params) in [
        (AudioLayout::Surround51, "642012345"),
        (AudioLayout::Surround71, "85301234567"),
    ] {
        let dir = tempfile::tempdir()?;
        let app = ApplicationConfig {
            title: "Desktop".into(),
        };
        let host = test_host(dir.path(), &app);
        let client = "a".repeat(64);
        host.state.identity.trust(&client, true)?;
        let launch = format!(
            "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1&surroundAudioInfo={}&surroundParams={params}",
            app.id(),
            (layout.mask() << 16) | layout.channels() as u32,
        );
        assert!(!get(&host, "/serverinfo", None).contains("RustyshineMaxAudioChannels"));
        assert!(
            get(&host, "/serverinfo", Some(&client))
                .contains("<RustyshineMaxAudioChannels>2</RustyshineMaxAudioChannels>")
        );
        assert!(
            get(&host, &launch, Some(&client)).contains("selected audio output does not support")
        );
        assert!(host.state.session.lock().unwrap().is_none());
        host.set_audio_capabilities(move |_| layout);
        assert!(get(&host, "/serverinfo", Some(&client)).contains(&format!(
            "<RustyshineMaxAudioChannels>{}</RustyshineMaxAudioChannels>",
            layout.channels()
        )));
        assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
        let peer = Ipv4Addr::LOCALHOST.into();
        let sdp = command(&host, peer, "DESCRIBE", "/", None, "");
        assert_eq!(
            sdp.matches(&format!("a=fmtp:97 surround-params={params}\r\n"))
                .count(),
            2
        );
        let (_input, _local) = play_with_audio(&host, peer, layout);
    }
    Ok(())
}

#[test]
fn unavailable_console_rejects_paired_launch_before_allocating_streams() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host_with_check(dir.path(), &app, &[VideoFormat::H264], || {
        bail!("Console unavailable")
    });
    let client = "a".repeat(64);
    host.state.identity.trust(&client, true).unwrap();
    assert!(get(&host, "/applist", Some(&client)).contains("Desktop"));
    for request in ["launch", "resume"] {
        let path = format!(
            "/{request}?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
            app.id()
        );
        let unauthorized = get(&host, &path, None);
        assert!(
            unauthorized.contains("status_code=\"401\"")
                && !unauthorized.contains("Console unavailable")
        );
        let response = get(&host, &path, Some(&client));
        assert!(response.contains("status_message=\"Console unavailable\""));
        assert!(!response.contains("sessionUrl0"));
    }
    assert!(host.state.session.lock().unwrap().is_none());
    assert!(host.events.is_empty());
}

#[test]
fn codec_advertising_and_negotiation_follow_available_encoders() {
    for (codecs, mask) in [
        (&[VideoFormat::H264][..], 1),
        (&[VideoFormat::H264, VideoFormat::Av1][..], 65537),
        (
            &[
                VideoFormat::H264,
                VideoFormat::Hevc,
                VideoFormat::HevcMain10,
            ][..],
            769,
        ),
        (
            &[VideoFormat::H264, VideoFormat::Hevc, VideoFormat::Hevc444][..],
            524545,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = ApplicationConfig {
            title: "Desktop".into(),
        };
        let host = test_host_with_codecs(dir.path(), &app, codecs);
        let info = get(&host, "/serverinfo", None);
        assert!(info.contains(&format!(
            "<ServerCodecModeSupport>{mask}</ServerCodecModeSupport>"
        )));
        let hevc_available = codecs.contains(&VideoFormat::Hevc);
        let luma_limit = if hevc_available { 8294400 } else { 0 };
        assert!(info.contains(&format!(
            "<MaxLumaPixelsHEVC>{luma_limit}</MaxLumaPixelsHEVC>"
        )));
        let client = "a".repeat(64);
        host.state.identity.trust(&client, true).unwrap();
        let hdr = codecs.contains(&VideoFormat::HevcMain10);
        assert!(get(&host, "/applist", Some(&client)).contains(&format!(
            "<IsHdrSupported>{}</IsHdrSupported>",
            u8::from(hdr)
        )));
        let launch = format!(
            "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
            app.id()
        );
        if !hdr {
            let unavailable = get(&host, &format!("{launch}&hdrMode=1"), Some(&client));
            assert!(unavailable.contains("HDR10 is unavailable"));
            assert!(host.state.session.lock().unwrap().is_none());
        }
        assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
        let peer = Ipv4Addr::LOCALHOST.into();
        let sdp = command(&host, peer, "DESCRIBE", "/", None, "");
        assert!(sdp.starts_with("RTSP/1.0 200"));
        assert_eq!(sdp.contains("sprop-parameter-sets=AAAAAU"), hevc_available);
        let av1_available = codecs.contains(&VideoFormat::Av1);
        assert_eq!(sdp.contains("a=rtpmap:98 AV1/90000"), av1_available);
        let hevc = format!("{H264_ANNOUNCE}a=x-nv-vqos[0].bitStreamFormat:1\r\n");
        let hevc444 = format!("{hevc}a=x-ss-video[0].chromaSamplingType:1\r\n");
        let main10 = format!("{hevc}a=x-nv-video[0].dynamicRangeMode:1\r\n");
        let av1 = format!("{H264_ANNOUNCE}a=x-nv-vqos[0].bitStreamFormat:2\r\n");
        // A stream is announced once per reservation, so each codec gets its own.
        for (sdp, format) in [
            (hevc, VideoFormat::Hevc),
            (main10, VideoFormat::HevcMain10),
            (hevc444, VideoFormat::Hevc444),
            (av1, VideoFormat::Av1),
        ] {
            let expected = if codecs.contains(&format) {
                "RTSP/1.0 200"
            } else {
                "RTSP/1.0 400"
            };
            let token = set_up_streams(&host, peer);
            assert!(
                command(&host, peer, "ANNOUNCE", "/", Some(&token), &sdp).starts_with(expected)
            );
            assert!(get(&host, "/cancel", Some(&client)).contains("<cancel>1"));
            assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
        }
        let token = set_up_streams(&host, peer);
        assert!(
            command(&host, peer, "ANNOUNCE", "/", Some(&token), H264_ANNOUNCE)
                .starts_with("RTSP/1.0 200")
        );
    }
}

const H264_ANNOUNCE: &str = "a=x-nv-video[0].clientViewportWd:1920\r\na=x-nv-video[0].clientViewportHt:1080\r\na=x-nv-video[0].maxFPS:60\r\na=x-nv-video[0].packetSize:1200\r\na=x-ss-general.encryptionEnabled:1\r\n";

/// Sends the three SETUP requests of a reserved session and returns its RTSP token.
fn set_up_streams(host: &ProtocolServer, peer: IpAddr) -> String {
    let setup = command(host, peer, "SETUP", "streamid=audio/0", None, "");
    let token = setup
        .lines()
        .find_map(|l| l.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    for stream in ["video", "control"] {
        assert!(
            command(
                host,
                peer,
                "SETUP",
                &format!("streamid={stream}/0"),
                Some(&token),
                ""
            )
            .starts_with("RTSP/1.0 200")
        );
    }
    token
}

#[test]
fn failed_setup_allows_same_owner_to_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true).unwrap();
    host.state.identity.trust(&bob, true).unwrap();
    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let resume = format!("/resume?{key}");
    let peer = Ipv4Addr::LOCALHOST.into();

    let age_handshake = || {
        let mut slot = host.state.session.lock().unwrap();
        let session = slot.as_mut().unwrap();
        session.created -= super::session::ABANDONED_HANDSHAKE;
    };

    // The handshake stops after SETUP, as when a client gives up on a bad network.
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    set_up_streams(&host, peer);
    // While it may still be running, a repeated launch is a duplicate (Rustylight's
    // interop stand expects Busy here).
    assert!(!get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    age_handshake();
    // Another device may not end it.
    assert!(!get(&host, &resume, Some(&bob)).contains("<resume>1"));
    assert!(!get(&host, &launch, Some(&bob)).contains("<gamesession>1"));
    // Its own client starts over without waiting for the 30-second watchdog.
    assert!(get(&host, &resume, Some(&alice)).contains("<resume>1"));
    set_up_streams(&host, peer);
    age_handshake();
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    // The fresh reservation streams normally.
    play(&host, peer);
}

#[test]
fn second_announce_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let client = "a".repeat(64);
    host.state.identity.trust(&client, true).unwrap();
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
    let peer = Ipv4Addr::LOCALHOST.into();
    let token = set_up_streams(&host, peer);
    // Bits: 1 control (required), 2 video, 4 audio.
    let encrypted = H264_ANNOUNCE.replace("encryptionEnabled:1", "encryptionEnabled:7");
    assert!(
        command(&host, peer, "ANNOUNCE", "/", Some(&token), &encrypted).starts_with("RTSP/1.0 200")
    );
    // The repeat tries to turn media encryption off before PLAY.
    assert!(
        command(&host, peer, "ANNOUNCE", "/", Some(&token), H264_ANNOUNCE)
            .starts_with("RTSP/1.0 400")
    );
    let session = host.state.session.lock().unwrap();
    let negotiated = session
        .as_ref()
        .and_then(|s| s.negotiated.as_ref())
        .unwrap();
    assert!(negotiated.video_encrypted && negotiated.audio_encrypted);
}

#[test]
fn moonlight_local_audio_mode_reaches_each_stream() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let client = "a".repeat(64);
    host.state.identity.trust(&client, true).unwrap();
    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let resume = format!("/resume?{key}");
    for (request, tag, expected) in [
        (
            format!("{launch}&localAudioPlayMode=0"),
            "gamesession",
            false,
        ),
        (resume.clone(), "resume", false),
        (format!("{resume}&localAudioPlayMode=1"), "resume", true),
        (format!("{resume}&localAudioPlayMode=0"), "resume", false),
    ] {
        assert!(get(&host, &request, Some(&client)).contains(&format!("<{tag}>1")));
        assert_eq!(play(&host, Ipv4Addr::LOCALHOST.into()).1, expected);
    }
    assert!(get(&host, "/cancel", Some(&client)).contains("<cancel>1"));
    assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
    assert!(play(&host, Ipv4Addr::LOCALHOST.into()).1);
}

#[test]
fn grace_is_owned_and_an_expired_generation_cannot_close_a_resumed_session() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true).unwrap();
    host.state.identity.trust(&bob, true).unwrap();
    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let resume = format!("/resume?{key}");
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    let peer = Ipv4Addr::LOCALHOST.into();
    let _input = play(&host, peer);
    let disconnect = || {
        let slot = host.state.session.lock().unwrap();
        let session = slot.as_ref().unwrap();
        session.stop.store(true, Ordering::Release);
        let id = session.generation;
        drop(slot);
        assert!(
            matches!(host.events.recv_timeout(Duration::from_secs(4)).unwrap(),
            SessionEvent::Interrupted{generation, resuming: false} if generation == id)
        );
        id
    };
    let first = disconnect();
    assert!(get(&host, &resume, Some(&bob)).contains("599"));
    assert!(!get(&host, &launch, Some(&bob)).contains("<gamesession>1"));
    assert!(get(&host, &resume, Some(&alice)).contains("<resume>1"));
    let _input = play(&host, peer);
    host.state.finished(first);
    host.end_session_if_current(first);
    let second = disconnect();
    assert_ne!(first, second);
    {
        let mut slot = host.state.session.lock().unwrap();
        slot.as_mut().unwrap().suspended_until = Some(Instant::now());
        host.state.changed.notify_all();
    }
    assert!(
        matches!(host.events.recv_timeout(Duration::from_secs(2)).unwrap(),
        SessionEvent::Stopped{generation} if generation == second)
    );
    assert!(get(&host, "/serverinfo", Some(&alice)).contains("_SERVER_FREE"));
    assert!(!get(&host, &resume, Some(&alice)).contains("<resume>1"));
    assert!(get(&host, &launch, Some(&bob)).contains("<gamesession>1"));
}

#[test]
fn a_rejected_takeover_keeps_the_original_reservation_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    host.set_extensions(crate::extensions::KNOWN);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;

    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let takeover = format!("/resume?{key}&rsTakeover=1");
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    assert!(!get(&host, &takeover, Some(&bob)).contains("<resume>1"));
    {
        let slot = host.state.session.lock().unwrap();
        let reservation = slot.as_ref().unwrap();
        assert_eq!(reservation.owner, alice);
        assert!(!reservation.moved.load(Ordering::Acquire));
    }
    assert!(
        !host
            .events
            .try_iter()
            .any(|event| matches!(event, SessionEvent::OwnerChanged { .. }))
    );
    Ok(())
}

#[test]
fn a_takeover_that_cannot_rebind_media_leaves_the_session_resumable_by_its_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    host.set_extensions(crate::extensions::KNOWN);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;

    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let resume = format!("/resume?{key}");
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    let _input = play(&host, Ipv4Addr::LOCALHOST.into());
    interrupt(&host);
    assert!(matches!(
        host.events.recv_timeout(Duration::from_secs(4))?,
        SessionEvent::Interrupted { .. }
    ));

    let in_use = crate::net::udp_socket(host.state.bind, host.state.base + 9)?;
    let rejected = get(&host, &format!("{resume}&rsTakeover=1"), Some(&bob));
    assert!(rejected.contains("bind UDP"), "{rejected}");
    assert!(host.events.try_recv().is_err());
    assert_eq!(
        host.state.session.lock().unwrap().as_ref().unwrap().owner,
        alice
    );
    drop(in_use);

    assert!(get(&host, &resume, Some(&alice)).contains("<resume>1"));
    Ok(())
}

#[test]
fn takeover_rechecks_authorization_after_preflight() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    host.set_extensions(crate::extensions::KNOWN);
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;
    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let takeover = format!("/resume?{key}&rsTakeover=1");
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    let _input = play(&host, Ipv4Addr::LOCALHOST.into());
    let state = Arc::downgrade(&host.state);
    host.set_audio_capabilities(move |_| {
        state
            .upgrade()
            .unwrap()
            .takeover
            .store(false, Ordering::Release);
        AudioLayout::Stereo
    });
    assert!(get(&host, &takeover, Some(&bob)).contains("599"));
    let slot = host.state.session.lock().unwrap();
    let session = slot.as_ref().unwrap();
    assert_eq!(session.owner, alice);
    assert!(!session.stop.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn paired_device_takes_over_a_running_session_only_when_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    host.set_extensions(crate::extensions::KNOWN);
    host.set_panel_authority(Some("host.lan:47990".into()));
    let (alice, bob) = ("a".repeat(64), "b".repeat(64));
    host.state.identity.trust(&alice, true).unwrap();
    host.state.identity.trust(&bob, true).unwrap();
    let unpaired = get(&host, "/serverinfo", None);
    assert!(unpaired.contains("<RustyshinePanel>https://host.lan:47990</RustyshinePanel>"));
    assert!(!unpaired.contains("RustyshineExtensions"));
    assert!(!get(&host, "/serverinfo", Some(&alice)).contains("RustyshinePanel"));
    host.state.panel.write().unwrap().as_mut().unwrap().1 = Instant::now();
    assert!(!get(&host, "/serverinfo", None).contains("RustyshinePanel"));
    host.set_panel_authority(Some("host.lan:47990".into()));
    host.set_panel_authority(None);
    assert!(!get(&host, "/serverinfo", None).contains("RustyshinePanel"));

    let key = "rikey=11111111111111111111111111111111&rikeyid=1";
    let launch = format!("/launch?appid={}&{key}", app.id());
    let resume = format!("/resume?{key}");
    let takeover = format!("{resume}&rsTakeover=1");
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1"));
    let _input = play(&host, Ipv4Addr::LOCALHOST.into());
    assert!(get(&host, "/serverinfo", Some(&alice)).contains(&format!(
        "<RustyshineExtensions>{}</RustyshineExtensions><RustyshineSessionElsewhere>0<",
        crate::extensions::KNOWN
    )));
    assert!(get(&host, "/serverinfo", Some(&bob)).contains("<RustyshineSessionElsewhere>1<"));

    host.set_session_takeover(false);
    assert!(get(&host, "/serverinfo", Some(&bob)).contains(&format!(
        "<RustyshineExtensions>{}<",
        crate::extensions::KNOWN & !crate::extensions::SESSION_TAKEOVER
    )));
    assert!(
        get(&host, &takeover, Some(&bob)).contains("599"),
        "policy forbids it"
    );
    host.set_session_takeover(true);
    let bob_id = bob.clone();
    host.set_extension_policy(move |owner| {
        if owner == bob_id {
            crate::extensions::KNOWN & !crate::extensions::SESSION_TAKEOVER
        } else {
            crate::extensions::KNOWN
        }
    });
    assert!(get(&host, &takeover, Some(&bob)).contains("599"));
    host.set_extensions(crate::extensions::KNOWN);
    assert!(
        get(&host, &resume, Some(&bob)).contains("599"),
        "plain resume stays owned"
    );
    assert!(get(&host, &takeover, Some(&bob)).contains("<resume>1"));
    // The stream of the device that loses the session ends for the one that takes it on:
    // the host is told that nobody left.
    let mut ended_for_takeover = None;
    let moved = std::iter::from_fn(|| host.events.recv_timeout(Duration::from_secs(4)).ok())
        .find_map(|event| match event {
            SessionEvent::Interrupted { resuming, .. } => {
                ended_for_takeover = Some(resuming);
                None
            }
            SessionEvent::OwnerChanged { from, to, .. } => Some((from, to)),
            _ => None,
        });
    assert_eq!(moved, Some((alice.clone(), bob.clone())));
    assert_eq!(ended_for_takeover, Some(true));
    assert!(get(&host, "/serverinfo", Some(&alice)).contains("<RustyshineSessionElsewhere>1<"));
    assert!(get(&host, "/cancel", Some(&alice)).contains("599"));
    assert!(get(&host, "/cancel", Some(&bob)).contains("<cancel>1"));
}

#[test]
fn server_info_hides_the_running_game_from_unpaired_public_peers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let owner = "aa".repeat(32);
    host.state.identity.trust(&owner, true)?;
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    assert!(get(&host, &launch, Some(&owner)).contains("<gamesession>1</gamesession>"));
    assert!(get(&host, "/serverinfo", None).contains("RUSTYSHINE_SERVER_BUSY"));

    for client in [None, Some(owner.as_str())] {
        let req = Request::read(&mut b"GET /serverinfo HTTP/1.1\r\n\r\n".as_slice())?;
        let mut reply = Vec::new();
        host.state.http(
            &mut reply,
            req,
            "203.0.113.2".parse()?,
            "198.51.100.2".parse()?,
            client,
        )?;
        let xml = std::str::from_utf8(&reply)?;
        if client.is_some() {
            assert!(xml.contains(&format!("<currentgame>{}</currentgame>", app.id())));
        } else {
            assert!(xml.contains("<currentgame>0</currentgame>"));
            assert!(xml.contains("RUSTYSHINE_SERVER_FREE"));
        }
    }
    Ok(())
}

#[test]
fn unpair_revokes_only_the_paired_caller() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let alice = "aa".repeat(32);
    let bob = "bb".repeat(32);
    host.state.identity.trust(&alice, true)?;
    host.state.identity.trust(&bob, true)?;

    let request = format!("/unpair?uniqueid={bob}");
    assert!(get(&host, &request, None).contains("status_code=\"401\""));
    assert!(host.state.identity.trusted(&alice));
    assert!(host.state.identity.trusted(&bob));

    assert!(get(&host, &request, Some(&alice)).contains("<unpair>1</unpair>"));
    assert!(!host.state.identity.trusted(&alice));
    assert!(host.state.identity.trusted(&bob));
    assert!(get(&host, "/applist", Some(&alice)).contains("status_code=\"401\""));
    Ok(())
}

#[test]
fn owner_cancel_releases_media_before_free_status_and_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let alice = "a".repeat(64);
    let bob = "b".repeat(64);
    host.state.identity.trust(&alice, true).unwrap();
    host.state.identity.trust(&bob, true).unwrap();

    let peer = Ipv4Addr::LOCALHOST.into();
    let launch = format!(
        "/launch?appid={}&rikey=00000000000000000000000000000001&rikeyid=-1",
        app.id()
    );
    assert!(get(&host, &launch, None).contains("status_code=\"401\""));
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1</gamesession>"));
    assert!(get(&host, "/serverinfo", Some(&alice)).contains("_SERVER_BUSY</state>"));
    assert!(get(&host, "/cancel", Some(&bob)).contains("status_code=\"599\""));
    assert!(
        command(
            &host,
            Ipv4Addr::new(127, 0, 0, 2).into(),
            "OPTIONS",
            "*",
            None,
            ""
        )
        .starts_with("RTSP/1.0 454")
    );

    let (first_input, _) = play(&host, peer);
    let old = current_generation(&host);
    assert!(get(&host, "/cancel", Some(&alice)).contains("<cancel>1</cancel>"));
    assert!(
        get(&host, "/serverinfo", Some(&alice))
            .contains("_SERVER_FREE</state><currentgame>0</currentgame>")
    );
    assert!(get(&host, &launch, Some(&alice)).contains("<gamesession>1</gamesession>"));
    let (second_input, _) = play(&host, peer);
    assert!(!first_input.same_channel(&second_input));
    assert!(matches!(
        first_input.try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected)
    ));
    host.state.finished(old);
    host.end_session_if_current(old);
    assert!(get(&host, "/serverinfo", Some(&alice)).contains("_SERVER_BUSY</state>"));
    assert!(host.revoke(&alice).unwrap());
    assert!(get(&host, "/serverinfo", Some(&alice)).contains("<PairStatus>0</PairStatus>"));
    assert!(get(&host, "/applist", Some(&alice)).contains("status_code=\"401\""));
    assert!(get(&host, "/serverinfo", Some(&bob)).contains("_SERVER_FREE</state>"));
}

#[cfg(all(windows, feature = "nvenc-rfi"))]
#[test]
fn reference_invalidation_is_offered_unless_the_owner_turned_it_off() {
    let dir = tempfile::tempdir().unwrap();
    let app = ApplicationConfig {
        title: "Desktop".into(),
    };
    let host = test_host(dir.path(), &app);
    let client = "a".repeat(64);
    host.state.identity.trust(&client, true).unwrap();
    let launch = format!(
        "/launch?appid={}&rikey=11111111111111111111111111111111&rikeyid=1",
        app.id()
    );
    let peer = Ipv4Addr::LOCALHOST.into();
    for on in [true, false] {
        host.set_stream_experiments(StreamExperiments {
            reference_invalidation: on,
            ..Default::default()
        });
        assert!(get(&host, &launch, Some(&client)).contains("<gamesession>1"));
        // Every client is offered it, and answers in ANNOUNCE whether its decoder can take
        // part. This one always says that it can.
        let offer = command(&host, peer, "DESCRIBE", "/", None, "");
        assert_eq!(offer.contains("refPicInvalidation:1"), on);
        let _streams = play(&host, peer);
        let session = host.state.session.lock().unwrap();
        let negotiated = session
            .as_ref()
            .and_then(|s| s.negotiated.as_ref())
            .unwrap();
        assert_eq!(negotiated.video.many_references, on);
        drop(session);
        assert!(get(&host, "/cancel", Some(&client)).contains("<cancel>1</cancel>"));
    }
}
