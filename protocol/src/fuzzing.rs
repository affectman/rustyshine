//! Entry points for the cargo-fuzz targets in `fuzz/`.
//!
//! This module exists only under `--cfg fuzzing`, which cargo-fuzz sets. It lets the
//! targets reach the private network parsers without widening the crate's API. Every
//! hook takes raw fuzz bytes and panics when a parser breaks an invariant the host
//! relies on, so libFuzzer reports it as a crash.
use crate::{
    control::{self, Decoder, Message},
    encryption, enet,
    extensions::{self as ext, Assembler, BitrateController, Chunker, NetworkReport, Probes},
    identity, input,
    seam::{AudioLayout, InputEvent, PointerAction, PointerSample},
    server,
    wire::{Negotiation, Request},
};

use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    time::{Duration, Instant},
};

const KEY: [u8; 16] = *b"rustyshine-fuzz!";
const BODY_LIMIT: usize = 32 * 1024;

/// Splits fuzz input into fields. Reads past the end yield zeros and empty slices,
/// so every input is a valid case.
struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn byte(&mut self) -> u8 {
        match self.0.split_first() {
            Some((&first, rest)) => {
                self.0 = rest;
                first
            }
            None => 0,
        }
    }
    fn word(&mut self) -> u16 {
        u16::from_le_bytes([self.byte(), self.byte()])
    }
    fn dword(&mut self) -> u32 {
        u32::from_le_bytes([self.byte(), self.byte(), self.byte(), self.byte()])
    }
    fn bytes(&mut self, len: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(len.min(self.0.len()));
        self.0 = rest;
        taken
    }
    /// A slice with a two-byte length prefix, at most `max` bytes.
    fn chunk(&mut self, max: usize) -> &'a [u8] {
        let len = usize::from(self.word()) % (max + 1);
        self.bytes(len)
    }
}

/// Serves the bytes in reads of the sizes listed in `sizes`, cycling through them.
struct Fragmented<'a> {
    data: &'a [u8],
    sizes: &'a [u8],
    read: usize,
}
impl Read for Fragmented<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let size = self
            .sizes
            .get(self.read % self.sizes.len().max(1))
            .map_or(buf.len(), |&size| usize::from(size).max(1));
        self.read += 1;
        let n = size.min(buf.len()).min(self.data.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

fn check_request(request: &Request) {
    assert!(request.body.len() <= BODY_LIMIT);
    for part in [&request.method, &request.target, &request.version] {
        assert!(!part.is_empty() && !part.contains(|c: char| c.is_ascii_whitespace()));
    }
    for (name, value) in &request.headers {
        assert_eq!(name, &name.trim().to_ascii_lowercase());
        assert_eq!(value, value.trim());
    }
    assert!(!request.headers.contains_key("transfer-encoding"));
    let length = request
        .headers
        .get("content-length")
        .map(|s| s.parse::<usize>());
    assert_eq!(length.map(Result::unwrap).unwrap_or(0), request.body.len());
}

/// `Request::read` on one connection. The first byte picks how many of the next bytes
/// are read sizes. However TCP splits the request, the result must be the same.
pub fn http_request(data: &[u8]) {
    let mut input = Cursor(data);
    let count = usize::from(input.byte() % 8);
    let sizes = input.bytes(count);
    let mut whole_input = input.0;
    let whole = Request::read(&mut whole_input);
    let split = Request::read(&mut Fragmented {
        data: input.0,
        sizes,
        read: 0,
    });
    match (whole, split) {
        (Ok(a), Ok(b)) => {
            check_request(&a);
            assert_eq!(
                (&a.method, &a.target, &a.version, &a.headers, &a.body),
                (&b.method, &b.target, &b.version, &b.headers, &b.body),
                "fragmentation changed the request"
            );
            // Nothing past the declared body belongs to this request.
            assert!(data.len() >= a.body.len());
        }
        (Err(_), Err(_)) => {}
        (whole, split) => panic!(
            "fragmentation changed the outcome: whole {}, fragmented {}",
            whole.is_ok(),
            split.is_ok()
        ),
    }
}

/// `Negotiation::parse` on an ANNOUNCE body. An accepted session stays inside the
/// limits the encoder and packetizer are sized for.
pub fn sdp(data: &[u8]) {
    let Ok(session) = Negotiation::parse(data) else {
        return;
    };
    let video = &session.video;
    assert!((64..=3840).contains(&video.width) && video.width % 2 == 0);
    assert!((64..=2160).contains(&video.height) && video.height % 2 == 0);
    assert!((1..=120).contains(&video.fps));
    assert!((100_000..=250_000_000).contains(&video.bitrate));
    assert!((128..=1500).contains(&session.mtu) && session.min_fec <= 8);
    assert!(matches!(session.audio_ms, 5 | 10 | 20));
    assert_eq!(session.extensions & !ext::KNOWN, 0);
    if video.video_format == crate::seam::VideoFormat::HevcMain10 {
        assert_eq!(video.color_space, crate::seam::ColorSpace::Rec2020);
        assert!(!video.full_range);
    }
}

fn seal_rtsp(sequence: u32, plaintext: &[u8]) -> Vec<u8> {
    let cipher = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &KEY).unwrap());
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&sequence.to_le_bytes());
    nonce[10..].copy_from_slice(b"CR");
    let mut body = plaintext.to_vec();
    let tag = cipher
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut body)
        .unwrap();
    let mut wire = (0x8000_0000 | plaintext.len() as u32)
        .to_be_bytes()
        .to_vec();
    wire.extend(sequence.to_be_bytes());
    wire.extend(tag.as_ref());
    wire.extend(body);
    wire
}

/// Encrypted RTSP as the server reads it: the envelope, then the request inside.
/// Mode 0 reads raw bytes. Otherwise the input is sealed with the session key, then
/// optionally damaged; a damaged envelope must never authenticate.
pub fn rtsp_envelope(data: &[u8]) {
    let mut input = Cursor(data);
    let mode = input.byte();
    if mode % 4 == 0 {
        if let Ok((_, plaintext)) = encryption::read_request(&mut { input.0 }, &KEY) {
            assert!((1..=65536).contains(&plaintext.len()));
        }
        return;
    }
    let sequence = input.dword();
    let damage = input.word();
    let plaintext = input.0;
    let mut wire = seal_rtsp(sequence, plaintext);
    if mode % 4 == 3 {
        let at = usize::from(damage) % wire.len();
        let bit = 1u8 << (damage >> 13);
        wire[at] ^= bit;
        assert!(
            encryption::read_request(&mut wire.as_slice(), &KEY).is_err(),
            "a damaged RTSP envelope authenticated (byte {at}, bit {bit:#x})"
        );
        return;
    }
    let result = encryption::read_request(&mut wire.as_slice(), &KEY);
    if !(1..=65536).contains(&plaintext.len()) {
        assert!(result.is_err());
        return;
    }
    let (read_sequence, read) = result.expect("a sealed RTSP envelope must authenticate");
    assert_eq!((read_sequence, read.as_slice()), (sequence, plaintext));
    if let Ok(request) = Request::read(&mut read.as_slice()) {
        check_request(&request);
    }
}

fn unit(value: f32) {
    assert!(
        (0.0..=1.0).contains(&value),
        "{value} is not a normalized axis"
    );
}
fn check_sample(sample: &PointerSample) {
    for value in [
        sample.x,
        sample.y,
        sample.pressure,
        sample.major,
        sample.minor,
    ] {
        unit(value);
    }
    assert!(sample.rotation.is_none_or(|degrees| degrees < 360));
}
fn check_input(event: &InputEvent) {
    match event {
        InputEvent::Text { value } => assert!((1..=32).contains(&value.len())),
        InputEvent::KeyDown { keycode } | InputEvent::KeyUp { keycode } => {
            assert!(*keycode <= 0xff)
        }
        InputEvent::MouseButtonDown { button } | InputEvent::MouseButtonUp { button } => {
            assert!((0x110..=0x114).contains(button))
        }
        InputEvent::Pen {
            tool,
            buttons,
            tilt,
            sample,
            ..
        } => {
            assert!(*tool <= 2 && *buttons <= 7 && tilt.is_none_or(|t| t <= 90));
            check_sample(sample);
        }
        InputEvent::Touch { action, sample, .. } => {
            assert!(!matches!(action, PointerAction::Buttons));
            check_sample(sample);
        }
        InputEvent::GamepadArrival { index, .. }
        | InputEvent::GamepadDisconnected { index }
        | InputEvent::GamepadMotion { index, .. } => assert!(*index < 16),
        InputEvent::GamepadBattery { index, percent, .. } => {
            assert!(*index < 16 && percent.is_none_or(|p| p <= 100));
        }
        InputEvent::GamepadUpdate(pad) => assert!(pad.index < 16),
        InputEvent::GamepadTouch { index, x, y, .. } => {
            assert!(*index < 16);
            unit(*x);
            unit(*y);
        }
        InputEvent::RefreshPointers => panic!("no wire message maps to RefreshPointers"),
        _ => {}
    }
}

/// Kinds worth reaching often: the core control messages and every extension.
const CONTROL_KINDS: [u16; 12] = [
    0x0206,
    0x0307,
    0x0301,
    0x0302,
    0x0200,
    ext::NETWORK_REPORT,
    ext::CLIPBOARD_TEXT,
    ext::PROBE,
    ext::SELECT_DISPLAY,
    ext::MICROPHONE_AUDIO,
    ext::CURSOR_MODE,
    0x56ff,
];
/// Input packet kinds `control::input` decodes, and two it does not.
const INPUT_KINDS: [u32; 18] = [
    3,
    4,
    0x17,
    5,
    7,
    8,
    9,
    10,
    12,
    0x55000001,
    0x55000002,
    0x55000003,
    0x55000004,
    0x55000005,
    0x55000006,
    0x55000007,
    0,
    0xffff_ffff,
];

/// The client half of the control envelope, sealed independently of `Decoder`.
fn seal_control(sequence: u32, kind: u16, declared: u16, payload: &[u8]) -> Vec<u8> {
    let cipher = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &KEY).unwrap());
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&sequence.to_le_bytes());
    nonce[10..].copy_from_slice(b"CC");
    let mut text = kind.to_le_bytes().to_vec();
    text.extend(declared.to_le_bytes());
    text.extend(payload);
    let tag = cipher
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut text)
        .unwrap();
    let mut wire = vec![1, 0];
    wire.extend(((20 + text.len()) as u16).to_le_bytes());
    wire.extend(sequence.to_le_bytes());
    wire.extend(tag.as_ref());
    wire.extend(text);
    wire
}

/// The host's handling of client extension messages, as in `media::client_extension`
/// with every extension negotiated.
struct Extensions {
    ceiling: u32,
    base_fec: u8,
    controller: BitrateController,
    clipboard: Assembler,
    probes: Probes,
    start: Instant,
    elapsed: Duration,
}
impl Extensions {
    fn new(input: &mut Cursor) -> Self {
        // The host stores the encoder bitrate here, at most the negotiated 250 Mbit/s.
        let ceiling = input.dword() % 250_000 + 1;
        let base_fec = input.byte() % 51;
        Self {
            ceiling,
            base_fec,
            controller: BitrateController::new(ceiling, base_fec),
            clipboard: Assembler::new(ext::CLIPBOARD_LIMIT),
            probes: Probes::default(),
            start: Instant::now(),
            elapsed: Duration::ZERO,
        }
    }
    fn now(&mut self, elapsed_ms: u16) -> Instant {
        self.elapsed += Duration::from_millis(elapsed_ms.into());
        self.start + self.elapsed
    }
    fn handle(&mut self, kind: u16, payload: &[u8], elapsed_ms: u16) {
        let now = self.now(elapsed_ms);
        if ext::required(kind) == u32::MAX {
            return;
        }
        match kind {
            ext::NETWORK_REPORT => {
                let Some(report) = NetworkReport::parse(payload) else {
                    assert!(payload.len() < 22);
                    return;
                };
                let change = self.controller.report(&report, now);
                let floor = (self.ceiling / 4).max(3000).min(self.ceiling);
                if let Some(kbps) = change.bitrate_kbps {
                    assert!(
                        (floor..=self.ceiling).contains(&kbps),
                        "bitrate {kbps} outside {floor}..={}",
                        self.ceiling
                    );
                }
                if let Some(percent) = change.fec_percent {
                    assert!(
                        percent == self.base_fec
                            || percent == self.base_fec.saturating_mul(2).min(50)
                    );
                }
            }
            ext::PROBE if payload.len() >= 4 => {
                let id = u32::from_le_bytes(payload[..4].try_into().unwrap());
                self.probes.received(id, now);
            }
            ext::CLIPBOARD_TEXT => {
                if let Some(bytes) = self.clipboard.push(payload) {
                    assert!(bytes.len() <= ext::CLIPBOARD_LIMIT);
                }
            }
            _ => match ext::client_message(kind, payload) {
                Some(ext::ClientMessage::Microphone { opus, .. }) => {
                    assert!((1..=998).contains(&opus.len()))
                }
                Some(ext::ClientMessage::SelectDisplay(_)) => assert!(payload.len() >= 4),
                Some(ext::ClientMessage::CursorMode(_)) => assert!(!payload.is_empty()),
                Some(ext::ClientMessage::Clipboard(_)) => {
                    panic!("clipboard text must come through the assembler")
                }
                None => {}
            },
        }
    }
}

/// The control stream after ENet delivery: replay window, AEAD, then the message.
/// Messages are sealed with the session key so the fuzzer reaches the decoders behind
/// authentication. A model of the replay window checks every verdict.
pub fn control(data: &[u8]) {
    let mut input = Cursor(data);
    let mut decoder = Decoder::new(&KEY);
    let mut extensions = Extensions::new(&mut input);
    let mut seen = HashSet::new();
    let mut highest = 0u32;
    while !input.is_empty() {
        let op = input.byte();
        if op & 3 == 0 {
            // Bytes without the session key: only the header checks run.
            assert!(
                decoder.read(input.chunk(1500)).is_none(),
                "unauthenticated control bytes were accepted"
            );
            continue;
        }
        let sequence = if op & 4 != 0 {
            input.dword()
        } else {
            // Stay near the window edge, where replays and late arrivals meet.
            highest.saturating_sub(64).wrapping_add(input.byte().into())
        };
        let kind = if op & 8 != 0 {
            CONTROL_KINDS[usize::from(input.byte()) % CONTROL_KINDS.len()]
        } else {
            input.word()
        };
        let mut payload = Vec::new();
        if kind == 0x0206 && op & 16 != 0 {
            // A well-framed input packet: big-endian length, then the input kind.
            let body = input.chunk(64);
            let input_kind = INPUT_KINDS[usize::from(input.byte()) % INPUT_KINDS.len()];
            payload.extend(((body.len() + 4) as u32).to_be_bytes());
            payload.extend(input_kind.to_le_bytes());
            payload.extend(body);
        } else {
            payload.extend(input.chunk(1200));
        }
        let declared = if op & 32 != 0 {
            input.word()
        } else {
            payload.len() as u16
        };
        let mut wire = seal_control(sequence, kind, declared, &payload);
        if op & 64 != 0 {
            let at = 8 + usize::from(input.word()) % (wire.len() - 8);
            wire[at] ^= 1 << (input.byte() % 8);
            assert!(
                decoder.read(&wire).is_none(),
                "a damaged control message authenticated"
            );
            continue;
        }
        let fresh =
            highest.saturating_sub(sequence) < control::REPLAY_WINDOW && !seen.contains(&sequence);
        let result = decoder.read(&wire);
        if !fresh {
            assert!(result.is_none(), "control message {sequence} replayed");
            continue;
        }
        seen.insert(sequence);
        highest = highest.max(sequence);
        let framed = usize::from(declared) == payload.len();
        let Some(message) = result else {
            assert!(
                !framed || kind == 0x0206,
                "authenticated message {kind:#06x} dropped"
            );
            continue;
        };
        assert!(framed, "a message with a wrong inner length was accepted");
        match message {
            Message::Start => assert_eq!(kind, 0x0307),
            Message::Idr => assert!(matches!(kind, 0x0301 | 0x0302)),
            Message::InvalidateReferences { first, last } => {
                assert_eq!(kind, 0x0301);
                assert_eq!(payload.len(), 24);
                assert_eq!(payload[..8], u64::from(first).to_le_bytes());
                assert_eq!(payload[8..16], u64::from(last).to_le_bytes());
                assert_eq!(payload[16..], [0; 8]);
            }
            Message::Input(event) => {
                assert_eq!(kind, 0x0206);
                check_input(&event);
            }
            Message::Extension(got, bytes) => {
                assert_eq!(got, kind);
                assert_eq!(bytes, payload);
                extensions.handle(got, &bytes, 250);
            }
            Message::Alive => assert!(!matches!(
                kind,
                0x0307 | 0x0301 | 0x0302 | 0x0206 | 0x5600..=0x56ff
            )),
        }
    }
}

/// Extension payloads straight into the host's handlers, with fuzzed timing, plus
/// round trips of clipboard chunking and probe matching.
pub fn extensions(data: &[u8]) {
    let mut input = Cursor(data);
    let mut state = Extensions::new(&mut input);
    let mut chunker = Chunker::default();
    while !input.is_empty() {
        let op = input.byte();
        let elapsed = input.word();
        match op % 4 {
            0 => {
                let bytes = input.chunk(4000);
                let parts = chunker.split(bytes);
                let mut assembler = Assembler::new(ext::CLIPBOARD_LIMIT);
                let (last, rest) = parts.split_last().expect("at least one chunk");
                for part in rest {
                    assert!(part.len() <= ext::CHUNK + 6);
                    assert!(assembler.push(part).is_none());
                }
                assert_eq!(assembler.push(last).as_deref(), Some(bytes));
            }
            1 => {
                let capture = state.now(elapsed);
                let sent = capture + Duration::from_micros(input.word().into());
                let frame = input.dword();
                let acks = state.probes.frame_sent(frame, capture, op & 4 != 0, sent);
                assert!(acks.len() <= 16);
                assert!(acks.iter().all(|ack| ack.frame == frame));
            }
            _ => {
                let kind = if op & 4 != 0 {
                    CONTROL_KINDS[usize::from(input.byte()) % CONTROL_KINDS.len()]
                } else {
                    0x5600 | u16::from(input.byte())
                };
                state.handle(kind, input.chunk(1300), elapsed);
            }
        }
    }
}

/// A datagram of well-formed ENet commands for this peer, so the fuzzer spends its
/// time in delivery, reordering and reassembly rather than in header checks.
/// Sequence numbers stay small to land inside the receive window.
fn enet_datagram(input: &mut Cursor, header: u16) -> Vec<u8> {
    let mut packet = header.to_be_bytes().to_vec();
    if header & 0x8000 != 0 {
        packet.extend(input.word().to_be_bytes());
    }
    for _ in 0..=input.byte() % 4 {
        let shape = input.byte();
        let kind = [1u8, 4, 5, 6, 7, 8, 9, 10, 11][usize::from(shape % 9)];
        // Reliable delivery needs an acknowledgement request; vary it for the rest.
        let flags = if kind == 6 || kind == 8 || shape & 0x10 != 0 {
            0x80
        } else {
            0
        };
        let channel = if kind == 4 { 255 } else { input.byte() % 4 };
        let sequence = u16::from(input.byte() % 160);
        packet.extend([flags | kind, channel]);
        packet.extend(sequence.to_be_bytes());
        let data = input.chunk(96);
        // The length field normally matches; sometimes it lies.
        let len = if shape & 0x20 != 0 {
            input.word()
        } else {
            data.len() as u16
        };
        match kind {
            1 => {
                packet.extend(u16::from(input.byte()).to_be_bytes());
                packet.extend(input.word().to_be_bytes());
            }
            4 => packet.extend([0; 4]),
            5 => {}
            6 => {
                packet.extend(len.to_be_bytes());
                packet.extend(data);
            }
            7 | 9 => {
                packet.extend(u16::from(input.byte()).to_be_bytes());
                packet.extend(len.to_be_bytes());
                packet.extend(data);
            }
            8 => {
                // Fragments of one message: count, index, total and offset agree unless
                // the fuzzer chooses otherwise.
                let count = u32::from(input.byte() % 8) + 1;
                let index = u32::from(input.byte()) % count;
                let first = sequence.wrapping_sub(index as u16);
                let (total, offset) = if shape & 0x40 != 0 {
                    (
                        u32::from(input.word() % 1024),
                        u32::from(input.word() % 1024),
                    )
                } else {
                    // Equal-sized fragments line up without the fuzzer guessing offsets.
                    let size = data.len() as u32;
                    (count * size, index * size)
                };
                packet.extend(first.to_be_bytes());
                packet.extend(len.to_be_bytes());
                for field in [count, index, total, offset] {
                    packet.extend(field.to_be_bytes());
                }
                packet.extend(data);
            }
            10 => packet.extend([0; 8]),
            _ => packet.extend([0; 12]),
        }
    }
    packet.truncate(1400);
    packet
}

/// One ENet control peer: CONNECT, optional verification, then client datagrams
/// interleaved with host messages. The receive bookkeeping is checked after every
/// datagram, and the peer may never deliver more bytes than it received.
pub fn enet(data: &[u8]) {
    let mut input = Cursor(data);
    let shape = input.byte();
    let packet = if shape & 1 != 0 {
        input.chunk(64).to_vec()
    } else {
        let mut packet = vec![0u8; 52];
        let header = 0x8fff | (u16::from(shape >> 6) << 12);
        packet[..2].copy_from_slice(&header.to_be_bytes());
        packet[2..4].copy_from_slice(&input.word().to_be_bytes());
        let c = &mut packet[4..];
        c[..4].copy_from_slice(&[0x82, 255, 0, 1]);
        c[4..6].copy_from_slice(&(input.word() % 4095).to_be_bytes());
        c[6] = input.byte();
        c[7] = input.byte();
        let fields = input.bytes(8);
        c[8..8 + fields.len()].copy_from_slice(fields);
        c[16..20].copy_from_slice(&(u32::from(input.byte()) % 255 + 1).to_be_bytes());
        let rest = input.bytes(28);
        c[20..20 + rest.len()].copy_from_slice(rest);
        packet
    };
    let mut peer = match enet::Peer::connect(&packet) {
        Ok(peer) => peer,
        Err(_) => {
            assert!(shape & 1 != 0, "a well-formed CONNECT was rejected");
            return;
        }
    };
    let in_session = u16::from(packet[11].wrapping_add(1) & 3) << 12;
    let reply = peer
        .handshake()
        .expect("the first handshake is sent at once");
    assert_eq!(reply.len(), 48);
    if shape & 2 != 0 {
        let mut verify = in_session.to_be_bytes().to_vec();
        verify.extend([1, 255, 0, 1, 0, 1, 0, 1]);
        assert_eq!(
            peer.accept(&verify, |_| {}, |_| {}),
            enet::Reception::Continue
        );
        assert!(peer.can_send());
    }
    let (mut received, mut delivered) = (0usize, 0usize);
    while !input.is_empty() {
        let op = input.byte();
        match op % 8 {
            0 => peer.queue(input.chunk(1200)),
            1 => peer
                .flush(|wire| {
                    assert!(
                        wire.len()
                            <= u32::from_be_bytes(packet[12..16].try_into().unwrap())
                                .clamp(576, 1400) as usize
                    );
                    Ok(())
                })
                .unwrap(),
            _ => {
                let packet = if op & 32 != 0 {
                    enet_datagram(
                        &mut input,
                        in_session | if op & 16 != 0 { 0x8000 } else { 0 },
                    )
                } else {
                    let mut packet = input.chunk(1401).to_vec();
                    if op & 8 != 0 && packet.len() >= 2 {
                        let timed = if op & 16 != 0 { 0x8000 } else { 0 };
                        packet[..2].copy_from_slice(&(in_session | timed).to_be_bytes());
                    }
                    packet
                };
                received += packet.len();
                let live = peer.accept(
                    &packet,
                    |ack| assert_eq!(ack.len(), 10),
                    |message| {
                        assert!(message.len() <= enet::FUZZ_MAX_MESSAGE);
                        delivered += message.len();
                    },
                );
                peer.check_invariants();
                assert!(
                    delivered <= received,
                    "ENet delivered {delivered} bytes from {received}"
                );
                if live != enet::Reception::Continue {
                    return;
                }
            }
        }
    }
}

/// Exercise metadata parsing without allocating identity or pending-pair state.
pub fn pairing_fields(data: &[u8]) {
    let mut cursor = Cursor(data);
    let flags = cursor.byte();
    let salt_bytes = cursor.chunk(96);
    let cert_bytes = cursor.chunk(16 * 1024);
    let salt = if flags & 1 == 0 {
        hex::encode(salt_bytes)
    } else {
        String::from_utf8_lossy(salt_bytes).into_owned()
    };
    let certificate = if flags & 2 == 0 {
        hex::encode(cert_bytes)
    } else {
        String::from_utf8_lossy(cert_bytes).into_owned()
    };
    let parsed_salt = identity::pairing_salt(&salt);
    if flags & 1 == 0 {
        assert_eq!(parsed_salt.is_ok(), salt_bytes.len() == 16);
    }
    let params = [("clientcert".into(), certificate), ("salt".into(), salt)]
        .into_iter()
        .collect();
    if let Ok((cert, decoded_salt)) = identity::pairing_material(&params) {
        assert!(!cert.is_empty());
        assert_eq!(decoded_salt, parsed_salt.unwrap());
    }
}

/// Exercise launch and resume options shared by both routes, before session mutation.
pub fn launch_fields(data: &[u8]) {
    let mut cursor = Cursor(data);
    let max = [
        AudioLayout::Stereo,
        AudioLayout::Surround51,
        AudioLayout::Surround71,
    ][usize::from(cursor.byte() % 3)];
    let flags = cursor.byte();
    let key_id = cursor.dword();
    let mut params = HashMap::from([("rikey".into(), hex::encode(cursor.bytes(16)))]);
    let key_id = if flags & 1 == 0 {
        key_id.to_string()
    } else {
        (key_id as i32).to_string()
    };
    params.insert("rikeyid".into(), key_id);
    for (key, value) in url::form_urlencoded::parse(cursor.0) {
        params.insert(key.into_owned(), value.into_owned());
    }
    server::check_launch_fields(&params, max);
}

/// Check the bounded pointer state without going through a desktop input backend.
pub fn pointer_refresh(data: &[u8]) {
    use PointerAction::{Buttons, Cancel, CancelAll, Down, Hover, Leave, Move, Up};
    let mut cursor = Cursor(data);
    let mut refresh = input::PointerRefresh::default();
    let mut epoch = 0;
    let mut now = Instant::now();
    let actions = [Down, Hover, Move, Up, Cancel, CancelAll, Leave, Buttons];
    while !cursor.is_empty() {
        let command = cursor.byte();
        now += Duration::from_millis(u64::from(cursor.byte()));
        if command & 0x80 != 0 {
            epoch += 1;
            assert!(!refresh.take_due(epoch, now));
        }
        let action = actions[usize::from(command & 7)];
        let event = if command & 8 == 0 {
            InputEvent::Touch {
                action,
                pointer: cursor.dword() % 32,
                sample: Default::default(),
            }
        } else {
            InputEvent::Pen {
                action,
                sample: Default::default(),
                tool: 0,
                buttons: 0,
                tilt: None,
            }
        };
        refresh.observe(&event, epoch, now);
        refresh.check_invariants(epoch);
        if refresh.take_due(epoch, now) {
            assert!(!refresh.take_due(epoch, now));
        }
    }
}
