use super::*;
use crate::seam::EncoderControl;
use std::{net::Ipv4Addr, time::Instant};

#[test]
fn a_connection_slot_is_released_when_its_handler_unwinds() {
    let hit = Arc::new(AtomicBool::new(false));
    let flag = hit.clone();
    let worker = thread::spawn(move || {
        let _release = OnDrop(Some(move || flag.store(true, Ordering::Release)));
        panic!("handler");
    });
    assert!(worker.join().is_err());
    assert!(hit.load(Ordering::Acquire));
}

pub(super) fn audio_options(encrypted: bool) -> Options {
    Options {
        generation: 1,
        input_epoch: Default::default(),
        key: [0xc2; 16],
        key_id: u32::MAX,
        mtu: 1024,
        video_fps: 60,
        video_bitrate: 20_000_000,
        min_fec: 2,
        fec_percent: Arc::new(20.into()),
        peer: Ipv4Addr::LOCALHOST.into(),
        audio_ms: 5,
        audio_layout: AudioLayout::Stereo,
        canonical_audio: false,
        audio_encrypted: encrypted,
        video_encrypted: false,
        video_ping: *b"0123456789abcdef",
        audio_ping: *b"fedcba9876543210",
        connect_data: 0x1234_5678,
        session_id: true,
        hdr: false,
        native_pointers: false,
        key_repeat: false,
        extensions: 0,
        moved: Default::default(),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_invalidation: false,
        video_pacing: false,
        realtime_threads: false,
        segmented_send: false,
        video_priority: false,
        audio_priority: false,
    }
}
pub(super) fn ping(payload: [u8; 16]) -> [u8; 20] {
    let mut packet = [0; 20];
    packet[..16].copy_from_slice(&payload);
    packet[16..].copy_from_slice(&1u32.to_be_bytes());
    packet
}
pub(super) fn started_media_gate() -> MediaGate {
    let gate = MediaGate {
        authenticated: true.into(),
        capture_ready: Default::default(),
        hdr_pending: false.into(),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_history: None,
    };
    gate.capture_ready.store(true, Ordering::Release);
    gate
}

#[test]
fn transport_readiness_requires_a_keyframe_sent_to_the_connected_video_peer() -> Result<()> {
    use crate::seam::EncodedFrame;

    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    server.set_read_timeout(Some(Duration::from_millis(25)))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.connect(server.local_addr()?)?;
    client.set_read_timeout(Some(Duration::from_millis(100)))?;
    let opts = Options {
        fec_percent: Arc::new(101.into()),
        ..audio_options(false)
    };
    let gate = MediaGate {
        authenticated: false.into(),
        ..started_media_gate()
    };
    let stop = AtomicBool::new(false);
    let (send, frames) = bounded(2);
    let (idr, recovery) = bounded(2);
    let capture_ts = Instant::now();
    let frame = |is_key_frame| EncodedFrame {
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference: None,
        #[cfg(windows)]
        queue_trace: None,
        #[cfg(windows)]
        desktop_trace: None,
        data: vec![42; 10],
        is_key_frame,
        capture_ts,
        ready_ts: capture_ts,
        queued_ts: capture_ts,
        desktop_updated: true,
        present_lag: None,
    };

    thread::scope(|scope| -> Result<()> {
        let sender = scope.spawn(|| {
            send_video(
                server,
                &opts,
                frames,
                idr,
                &gate,
                &stop,
                Default::default(),
                None,
            )
        });
        let shutdown = OnDrop(Some(|| stop.store(true, Ordering::Release)));
        client.send(&ping(opts.video_ping))?;
        send.send(frame(false))?;
        send.send(frame(true))?;

        let mut bytes = [0; 1536];
        let error = client
            .recv(&mut bytes)
            .expect_err("video before control authorization");
        assert!(transient_udp(&error));
        assert!(!gate.capture_ready.video_sent_since(capture_ts));

        gate.authenticated.store(true, Ordering::Release);
        assert_eq!(
            recovery.recv_timeout(Duration::from_secs(2))?,
            EncoderControl::Idr
        );
        assert_eq!(
            recovery.recv_timeout(Duration::from_secs(2))?,
            EncoderControl::Idr
        );
        assert!(
            !gate.capture_ready.video_sent_since(capture_ts),
            "failed packetization does not count"
        );

        opts.fec_percent.store(0, Ordering::Release);
        send.send(frame(true))?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        assert!(client.recv(&mut bytes)? >= 40);
        assert_eq!(bytes[35], 2, "a delta frame cannot start a video stream");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gate.capture_ready.video_sent_since(capture_ts) {
            ensure!(
                Instant::now() < deadline,
                "the sent keyframe was not recorded"
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !gate
                .capture_ready
                .video_sent_since(capture_ts + Duration::from_nanos(1))
        );
        drop(shutdown);
        sender.join().expect("video sender panicked")
    })
}

#[test]
fn idr_survives_full_bitrate_queue_without_reference_history() {
    let gate = started_media_gate();
    let (sender, receiver) = bounded(4);
    for kbps in [12_000, 11_000, 10_000, 9_000] {
        sender.try_send(EncoderControl::Bitrate { kbps }).unwrap();
    }
    request_keyframe(&gate, &sender);
    request_keyframe(&gate, &sender);
    assert_eq!(receiver.len(), 4);
    #[cfg(all(windows, feature = "nvenc-rfi"))]
    {
        assert_eq!(
            gate.capture_ready
                .drain_reference_frames(receiver.try_iter()),
            (true, Some(9_000), None)
        );
        assert_eq!(
            gate.capture_ready
                .drain_reference_frames(receiver.try_iter()),
            (false, None, None)
        );
    }
    #[cfg(not(all(windows, feature = "nvenc-rfi")))]
    {
        assert_eq!(
            gate.capture_ready.drain_controls(receiver.try_iter()),
            (true, Some(9_000))
        );
        assert_eq!(
            gate.capture_ready.drain_controls(receiver.try_iter()),
            (false, None)
        );
    }
}

#[cfg(all(windows, feature = "nvenc-rfi"))]
#[test]
fn keyframe_requests_survive_a_full_reference_queue() {
    let gate = MediaGate {
        reference_history: Some(Mutex::default()),
        ..started_media_gate()
    };
    let (sender, recovery) = bounded(4);
    let reference = EncoderControl::InvalidateReferences(crate::seam::ReferenceStamp {
        encoder: 5,
        timestamp: 6,
    });
    for _ in 0..4 {
        sender.try_send(reference).unwrap();
    }
    request_keyframe(&gate, &sender);
    request_keyframe(&gate, &sender);
    assert_eq!(recovery.len(), 4);
    assert_eq!(
        gate.capture_ready
            .drain_reference_frames(recovery.try_iter()),
        (true, None, None)
    );
    assert_eq!(
        gate.capture_ready
            .drain_reference_frames(recovery.try_iter()),
        (false, None, None)
    );
}

#[cfg(all(windows, feature = "nvenc-rfi"))]
#[test]
fn encrypted_reference_request_maps_delivered_video_and_confirms_recovery() -> Result<()> {
    use crate::{
        control::encrypted_test_message,
        reference_frames::{ReferenceFrame, ReferenceStamp},
        seam::EncodedFrame,
    };
    let options = Options {
        key: [0x64; 16],
        fec_percent: Arc::new(0.into()),
        ..audio_options(false)
    };
    let bind = || -> Result<UdpSocket> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_read_timeout(Some(Duration::from_millis(25)))?;
        Ok(socket)
    };
    let video = bind()?;
    let control = bind()?;
    let video_client = bind()?;
    let control_client = bind()?;
    video_client.connect(video.local_addr()?)?;
    control_client.connect(control.local_addr()?)?;
    video_client.set_read_timeout(Some(Duration::from_secs(2)))?;
    control_client.set_read_timeout(Some(Duration::from_secs(2)))?;
    let (video_tx, frames) = bounded(2);
    let (input, _events) = bounded(2);
    let (idr, recovery) = bounded(4);
    let sender_recovery = idr.clone();
    let gate = MediaGate {
        reference_history: Some(Mutex::default()),
        ..started_media_gate()
    };
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> Result<()> {
        let sender = scope.spawn(|| {
            send_video(
                video,
                &options,
                frames,
                sender_recovery,
                &gate,
                &stop,
                Default::default(),
                None,
            )
        });
        let receiver = scope.spawn(|| {
            let pipes = ExtensionPipes::idle();
            run_control(
                control,
                &options,
                &input,
                &idr,
                &GamepadFeedbackSink::default(),
                &pipes,
                &gate,
                &stop,
            )
        });
        let shutdown = OnDrop(Some(|| stop.store(true, Ordering::Release)));
        test_client::connect(&control_client)?;
        video_client.send(&ping(options.video_ping))?;
        let await_keyframe = || -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !gate.capture_ready.take_keyframe_request() {
                ensure!(Instant::now() < deadline, "missing keyframe request");
                thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        await_keyframe()?;

        let send = |timestamp, key, recovered| -> Result<(u32, u8)> {
            let now = Instant::now();
            video_tx
                .send(EncodedFrame {
                    reference: Some(ReferenceFrame {
                        stamp: ReferenceStamp {
                            encoder: 5,
                            timestamp,
                        },
                        recovered,
                    }),
                    queue_trace: None,
                    desktop_trace: None,
                    data: vec![42; 10],
                    is_key_frame: key,
                    capture_ts: now,
                    ready_ts: now,
                    queued_ts: now,
                    desktop_updated: true,
                    present_lag: None,
                })
                .map_err(|_| anyhow::anyhow!("video sender stopped"))?;
            let mut bytes = [0; 1600];
            ensure!(video_client.recv(&mut bytes)? >= 40, "short video packet");
            Ok((u32::from_le_bytes(bytes[20..24].try_into()?), bytes[35]))
        };

        assert_eq!(send(4, true, false)?, (1, 2));
        assert_eq!(send(6, false, false)?, (2, 1));
        let expected = EncoderControl::InvalidateReferences(ReferenceStamp {
            encoder: 5,
            timestamp: 6,
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while reference_recovery(&gate, 2, 2) != expected {
            ensure!(
                Instant::now() < deadline,
                "video sender did not publish frame 2"
            );
            thread::sleep(Duration::from_millis(1));
        }
        let mut payload = [0; 24];
        payload[..4].copy_from_slice(&2_u32.to_le_bytes());
        payload[8..12].copy_from_slice(&2_u32.to_le_bytes());
        test_client::send(
            &control_client,
            1,
            1,
            &encrypted_test_message(1, 0x0301, &payload),
        )?;
        assert_eq!(recovery.recv_timeout(Duration::from_secs(2))?, expected);
        assert_eq!(send(7, false, true)?, (3, 5));
        test_client::send(
            &control_client,
            1,
            2,
            &encrypted_test_message(2, 0x0301, &[0; 24]),
        )?;
        await_keyframe()?;
        drop(shutdown);
        sender.join().expect("video sender panicked")?;
        receiver.join().expect("control receiver panicked")?;
        Ok(())
    })
}

#[test]
fn hdr_control_opens_media_only_after_capture_metadata_is_sent() -> Result<()> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    server.set_read_timeout(Some(Duration::from_millis(25)))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.connect(server.local_addr()?)?;
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    let (input, _events) = bounded(8);
    let (idr, _recovery) = bounded(1);
    let gate = MediaGate {
        authenticated: false.into(),
        capture_ready: Default::default(),
        hdr_pending: true.into(),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_history: None,
    };
    let feedback = GamepadFeedbackSink::default();
    let stop = AtomicBool::new(false);
    let options = Options {
        hdr: true,
        ..audio_options(false)
    };
    thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| {
            let pipes = ExtensionPipes::idle();
            run_control(
                server, &options, &input, &idr, &feedback, &pipes, &gate, &stop,
            )
        });
        test_client::connect(&client)?;
        let start = hex::decode("01001800010000007deaa063379c110cd8f0c30ca9b3cadc3d9eac24")?;
        test_client::send(&client, 0, 1, &start)?;
        test_client::receive(&client, 1)?;
        gate.capture_ready.store(true, Ordering::Release);
        assert!(!gate.open());
        gate.capture_ready.publish_hdr(crate::seam::HdrMetadata {
            display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
            white_point: [15635, 16450],
            max_display_luminance: 1000,
            min_display_luminance: 4,
            max_full_frame_luminance: 400,
        });
        let hdr = test_client::receive(&client, 0x86)?;
        // Independently encrypted 0x010e control packet with Sunshine's packed 27-byte payload.
        assert_eq!(
            &hdr[10..],
            hex::decode(
                "010033000000000070cb40676feade1221c7c6ccd6bd2cff447f392a6c3491a0fb39ca3ced1d318341cbdf583e69844ed83331c99bab42"
            )?
        );
        assert!(!gate.open());
        test_client::acknowledge(&client, &hdr)?;
        let deadline = Instant::now() + Duration::from_secs(1);
        while !gate.open() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(gate.open());
        stop.store(true, Ordering::Release);
        let end = test_client::receive(&client, 0x86)?;
        test_client::acknowledge(&client, &end)?;
        worker.join().unwrap()
    })
}

#[test]
fn network_reports_retarget_the_encoder_and_notify_the_client() -> Result<()> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    server.set_read_timeout(Some(Duration::from_millis(25)))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.connect(server.local_addr()?)?;
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    let (input, _events) = bounded(8);
    let (idr, recovery) = bounded(1);
    idr.send(EncoderControl::Idr)?;
    let gate = started_media_gate();
    let feedback = GamepadFeedbackSink::default();
    let stop = AtomicBool::new(false);
    // The fixture encrypts client messages with this key.
    let options = Options {
        key: [0x64; 16],
        extensions: ext::ADAPTIVE_BITRATE,
        ..audio_options(false)
    };
    let pipes = ExtensionPipes::idle();
    pipes.bitrate_ceiling.store(20_000, Ordering::Release);
    thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| {
            run_control(
                server, &options, &input, &idr, &feedback, &pipes, &gate, &stop,
            )
        });
        test_client::connect(&client)?;
        let report = ext::NetworkReport {
            interval_ms: 500,
            expected: 100,
            lost: 30,
            ..Default::default()
        };
        let wire = crate::control::encrypted_test_message(0, ext::NETWORK_REPORT, &report.encode());
        test_client::send(&client, 0, 1, &wire)?;
        test_client::receive(&client, 1)?; // Report accepted while the encoder queue is full.
        assert_eq!(
            recovery.recv_timeout(Duration::from_secs(2))?,
            EncoderControl::Idr
        );
        assert_eq!(
            recovery.recv_timeout(Duration::from_secs(2))?,
            EncoderControl::Bitrate { kbps: 15_000 }
        );
        assert_eq!(
            options.fec_percent.load(Ordering::Acquire),
            40,
            "FEC doubles under loss"
        );
        // The video sender's next second carries what the client said.
        let heard = pipes
            .client
            .lock()
            .unwrap()
            .expect("report kept for the timeline");
        assert_eq!((heard.reports, heard.expected, heard.lost), (1, 100, 30));
        assert_eq!(
            heard.queue_drops, None,
            "a report without the pipeline fields"
        );
        client.set_read_timeout(Some(Duration::from_millis(100)))?;
        let err = client.recv(&mut [0; 1400]).unwrap_err();
        assert!(matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ));
        gate.capture_ready.observe_bitrate(Some(15_000));
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        let notice = test_client::receive(&client, 0x86)?;
        test_client::acknowledge(&client, &notice)?;
        // A report outside the negotiated mask is ignored.
        let probe = crate::control::encrypted_test_message(1, ext::PROBE, &7u32.to_le_bytes());
        test_client::send(&client, 0, 2, &probe)?;
        stop.store(true, Ordering::Release);
        let end = test_client::receive(&client, 0x86)?;
        test_client::acknowledge(&client, &end)?;
        worker.join().unwrap()
    })?;
    assert!(
        pipes
            .probes
            .lock()
            .unwrap()
            .frame_sent(1, Instant::now(), true, Instant::now())
            .is_empty()
    );
    Ok(())
}

#[test]
fn session_end_callback_observes_disconnected_input() -> Result<()> {
    let address = (Ipv4Addr::LOCALHOST, 0);
    let sockets = Sockets {
        video: UdpSocket::bind(address)?,
        control: UdpSocket::bind(address)?,
        audio: UdpSocket::bind(address)?,
    };
    let (input, events) = bounded(1);
    let (observed, result) = bounded(1);
    let stop = Arc::new(AtomicBool::new(true));
    let _media = start(sockets, audio_options(false), input, stop, move || {
        let _ = observed.send(events.try_recv().err());
    })?;
    assert_eq!(
        result.recv_timeout(Duration::from_secs(3))?,
        Some(crossbeam_channel::TryRecvError::Disconnected)
    );
    Ok(())
}

#[test]
fn media_endpoint_waits_for_both_control_authentication_and_host_capture() -> Result<()> {
    let ip = Ipv4Addr::LOCALHOST;
    let socket = UdpSocket::bind((ip, 0))?;
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    let client = UdpSocket::bind((ip, 0))?;
    let payload = *b"0123456789abcdef";
    // A legacy ping and a ping with another payload never pick the endpoint.
    client.send_to(b"PING", socket.local_addr()?)?;
    client.send_to(&ping(*b"ffffffffffffffff"), socket.local_addr()?)?;
    client.send_to(&ping(payload), socket.local_addr()?)?;
    let expected = Ping {
        ip: ip.into(),
        payload: Some(payload),
    };
    let gate = MediaGate {
        authenticated: AtomicBool::new(false),
        capture_ready: Default::default(),
        hdr_pending: AtomicBool::new(false),
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        reference_history: None,
    };
    let stop = AtomicBool::new(false);
    thread::scope(|scope| -> Result<()> {
        let (tx, rx) = bounded(1);
        let (socket, gate, stop) = (&socket, &gate, &stop);
        scope.spawn(move || {
            let _ = tx.send(connect_media(socket, &expected, gate, stop, None));
        });
        gate.authenticated.store(true, Ordering::Release);
        let blocked = rx.recv_timeout(Duration::from_millis(75)).is_err();
        gate.capture_ready.store(true, Ordering::Release);
        let connected = rx.recv_timeout(Duration::from_secs(1));
        stop.store(true, Ordering::Release);
        ensure!(
            blocked && connected??,
            "endpoint was not gated by host readiness"
        );
        Ok(())
    })?;
    assert_eq!(socket.peer_addr()?, client.local_addr()?);
    Ok(())
}

#[test]
fn ready_capture_without_video_ping_expires_instead_of_staying_busy() -> Result<()> {
    let ip = Ipv4Addr::LOCALHOST;
    let socket = UdpSocket::bind((ip, 0))?;
    socket.set_read_timeout(Some(Duration::from_millis(10)))?;
    let expected = Ping {
        ip: ip.into(),
        payload: None,
    };
    let gate = started_media_gate();
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_millis(40);
    let error = connect_media(&socket, &expected, &gate, &stop, Some(deadline)).unwrap_err();
    assert!(error.to_string().contains("video UDP"));
    assert!(!stop.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn a_client_that_disconnects_and_goes_silent_releases_control_after_grace() -> Result<()> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    server.set_read_timeout(Some(Duration::from_millis(25)))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.connect(server.local_addr()?)?;
    client.set_read_timeout(Some(Duration::from_secs(1)))?;
    let (input, _events) = bounded(2);
    let (idr, _recovery) = bounded(2);
    let gate = started_media_gate();
    let stop = AtomicBool::new(false);
    let (ended, result) = bounded(1);
    thread::scope(|scope| -> Result<()> {
        scope.spawn(|| {
            let outcome = run_control(
                server,
                &audio_options(false),
                &input,
                &idr,
                &GamepadFeedbackSink::default(),
                &ExtensionPipes::idle(),
                &gate,
                &stop,
            );
            let _ = ended.send(outcome);
        });
        let _shutdown = OnDrop(Some(|| stop.store(true, Ordering::Release)));
        test_client::connect(&client)?;
        test_client::disconnect(&client)?;
        result.recv_timeout(Duration::from_secs(2))??;
        assert!(stop.load(Ordering::Acquire));
        Ok(())
    })
}

#[test]
fn a_held_key_repeats_on_the_host_until_it_is_released() -> Result<()> {
    use crate::{control::encrypted_test_message, seam::InputEvent};
    const BACKSPACE: u32 = 0x08;
    let key = |action: u8| {
        [
            0,
            0,
            0,
            10,
            action,
            0,
            0,
            0,
            0,
            BACKSPACE as u8,
            0x80,
            0,
            0,
            0,
        ]
    };
    for key_repeat in [true, false] {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        server.set_read_timeout(Some(Duration::from_millis(25)))?;
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        client.connect(server.local_addr()?)?;
        // Only a broken run waits this long; a loaded CI runner once took over two
        // seconds to answer the client over loopback.
        client.set_read_timeout(Some(Duration::from_secs(10)))?;
        let (input, events) = bounded(64);
        let (idr, _recovery) = bounded(4);
        let gate = started_media_gate();
        let feedback = GamepadFeedbackSink::default();
        let stop = AtomicBool::new(false);
        // The fixture encrypts client messages with this key.
        let options = Options {
            key: [0x64; 16],
            key_repeat,
            ..audio_options(false)
        };
        let pipes = ExtensionPipes::idle();
        thread::scope(|scope| -> Result<()> {
            let worker = scope.spawn(|| {
                run_control(
                    server, &options, &input, &idr, &feedback, &pipes, &gate, &stop,
                )
            });
            test_client::connect(&client)?;
            let mut nonce = 0;
            let mut sent = [0u16; 3];
            let mut say = |channel: usize, kind: u16, data: &[u8]| -> Result<()> {
                let wire = encrypted_test_message(nonce, kind, data);
                nonce += 1;
                sent[channel] += 1;
                test_client::send(&client, channel as u8, sent[channel], &wire)?;
                test_client::receive(&client, 1)?;
                Ok(())
            };
            say(2, 0x0206, &key(3))?;
            let pressed = Instant::now();
            assert!(matches!(
                events.recv_timeout(Duration::from_secs(2))?.event,
                InputEvent::KeyDown { keycode: BACKSPACE }
            ));
            // The client reports while the key is down, as a real one does every 100 ms.
            let mut repeats = Vec::new();
            while pressed.elapsed() < Duration::from_millis(900) {
                say(0, 0x0201, &[0; 32])?;
                thread::sleep(Duration::from_millis(40));
                for received in events.try_iter() {
                    assert!(matches!(
                        received.event,
                        InputEvent::KeyDown { keycode: BACKSPACE }
                    ));
                    repeats.push(pressed.elapsed());
                }
            }
            if key_repeat {
                assert!(repeats.len() >= 4, "{repeats:?}");
                assert!(repeats[0] >= Duration::from_millis(450), "{repeats:?}");
            } else {
                assert!(repeats.is_empty(), "{repeats:?}");
            }
            say(2, 0x0206, &key(4))?;
            let released = Instant::now();
            // A repeat that was queued before the release is ahead of it.
            loop {
                match events.recv_timeout(Duration::from_secs(2))?.event {
                    InputEvent::KeyUp { keycode: BACKSPACE } => break,
                    InputEvent::KeyDown { keycode: BACKSPACE } => {}
                    _ => panic!("another input event"),
                }
            }
            while released.elapsed() < Duration::from_millis(300) {
                say(0, 0x0201, &[0; 32])?;
                thread::sleep(Duration::from_millis(40));
            }
            assert!(
                events.try_recv().is_err(),
                "the key repeated after its release"
            );
            stop.store(true, Ordering::Release);
            let end = test_client::receive(&client, 0x86)?;
            test_client::acknowledge(&client, &end)?;
            worker.join().unwrap()
        })?;
    }
    Ok(())
}
