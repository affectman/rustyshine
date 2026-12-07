//! ENet wire operations used by Moonlight's single control peer.
//! Session negotiation and ordered reliable delivery are independent of the
//! GameStream message cipher. All sequence arithmetic is modulo 2^16.
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
fn word(b: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(offset..offset + 2)?.try_into().ok()?,
    ))
}
fn dword(b: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
const RECEIVE_WINDOW: u16 = 128;
const MAX_MESSAGE: usize = u16::MAX as usize + 4;
const MAX_MTU: usize = 1400;
const RETRANSMIT_AFTER: Duration = Duration::from_millis(100);
// A 16-bit echo is unambiguous within half a clock cycle.
const ACK_MAX_AGE_MS: u64 = u16::MAX as u64 / 2;
// All channels share one control peer. Also budget bookkeeping for small messages.
const MAX_BUFFERED_BYTES: usize = 1024 * 1024;
const QUEUE_ENTRY_COST: usize = 64;

#[derive(Clone, Copy)]
struct Fragment {
    first: u16,
    index: u16,
    count: u16,
    offset: usize,
    total: usize,
}
impl Fragment {
    fn parse(command: &[u8], sequence: u16, length: usize) -> Option<Self> {
        let first = word(command, 4)?;
        let count = u16::try_from(dword(command, 8)?).ok()?;
        let index = u16::try_from(dword(command, 12)?).ok()?;
        let total = dword(command, 16)? as usize;
        let offset = dword(command, 20)? as usize;
        (count <= RECEIVE_WINDOW
            && index < count
            && first.wrapping_add(index) == sequence
            && total <= MAX_MESSAGE
            && length != 0
            && offset.checked_add(length)? <= total)
            .then_some(Self {
                first,
                index,
                count,
                total,
                offset,
            })
    }
}
struct Assembly {
    first: u16,
    count: u16,
    total: usize,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Channel {
    delivered: u16,
    waiting: BTreeMap<u16, (Option<Fragment>, Vec<u8>)>,
    unreliable: u16,
    future_unreliable: BTreeMap<(u16, u16), Vec<u8>>,
    assembly: Option<Assembly>,
}

#[derive(Default)]
struct Budget {
    bytes: usize,
}

#[derive(Debug)]
struct OverBudget;

impl Budget {
    fn reserve(&mut self, bytes: usize) -> Result<(), OverBudget> {
        if bytes > MAX_BUFFERED_BYTES - self.bytes {
            return Err(OverBudget);
        }
        self.bytes += bytes;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reception {
    Continue,
    Disconnect,
    Overloaded,
}

impl Channel {
    fn reliable(
        &mut self,
        sequence: u16,
        data: &[u8],
        fragment: Option<Fragment>,
        budget: &mut Budget,
        deliver: &mut impl FnMut(&[u8]),
    ) -> Result<bool, OverBudget> {
        let distance = sequence.wrapping_sub(self.delivered);
        if distance == 0 || distance > 0x8000 {
            return Ok(true);
        }
        if distance > RECEIVE_WINDOW {
            return Ok(false);
        }
        if distance > 1 {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.waiting.entry(sequence) {
                budget.reserve(data.len() + QUEUE_ENTRY_COST)?;
                slot.insert((fragment, data.to_vec()));
            }
        } else {
            self.next(data, fragment, budget, deliver)?;
            while let Some((part, bytes)) = self.waiting.remove(&self.delivered.wrapping_add(1)) {
                let result = self.next(&bytes, part, budget, deliver);
                budget.bytes -= bytes.len() + QUEUE_ENTRY_COST;
                result?;
            }
        }
        Ok(true)
    }

    fn clear_assembly(&mut self, budget: &mut Budget) {
        if let Some(old) = self.assembly.take() {
            budget.bytes -= old.total;
        }
    }

    fn next(
        &mut self,
        data: &[u8],
        fragment: Option<Fragment>,
        budget: &mut Budget,
        deliver: &mut impl FnMut(&[u8]),
    ) -> Result<(), OverBudget> {
        if let Some(part) = fragment {
            if part.index == 0 {
                self.clear_assembly(budget);
                budget.reserve(part.total)?;
                self.assembly = Some(Assembly {
                    first: part.first,
                    count: part.count,
                    total: part.total,
                    bytes: Vec::with_capacity(part.total),
                });
            }
            if let Some(assembly) = self.assembly.as_mut().filter(|a| {
                a.first == part.first
                    && a.count == part.count
                    && a.total == part.total
                    && a.bytes.len() == part.offset
            }) {
                assembly.bytes.extend_from_slice(data);
                if part.index + 1 == part.count {
                    if assembly.bytes.len() == part.total {
                        deliver(&assembly.bytes)
                    }
                    self.clear_assembly(budget);
                }
            } else {
                self.clear_assembly(budget);
            }
        } else {
            self.clear_assembly(budget);
            deliver(data);
        }
        self.delivered = self.delivered.wrapping_add(1);
        self.unreliable = 0;
        let start = (self.delivered, 0);
        let end = (self.delivered, u16::MAX);
        while let Some((&key, _)) = self.future_unreliable.range(start..=end).next() {
            let bytes = self.future_unreliable.remove(&key).unwrap();
            self.unreliable = key.1;
            deliver(&bytes);
            budget.bytes -= bytes.len() + QUEUE_ENTRY_COST;
        }
        Ok(())
    }

    fn sequenced(
        &mut self,
        sequence: u16,
        index: u16,
        data: &[u8],
        budget: &mut Budget,
        deliver: &mut impl FnMut(&[u8]),
    ) -> Result<(), OverBudget> {
        if sequence == self.delivered {
            if index > self.unreliable {
                self.unreliable = index;
                deliver(data);
            }
        } else if sequence.wrapping_sub(self.delivered) <= RECEIVE_WINDOW
            && index != 0
            && self.future_unreliable.len() < usize::from(RECEIVE_WINDOW)
            && let std::collections::btree_map::Entry::Vacant(slot) =
                self.future_unreliable.entry((sequence, index))
        {
            budget.reserve(data.len() + QUEUE_ENTRY_COST)?;
            slot.insert(data.to_vec());
        }
        Ok(())
    }
}

// ENet assigns unsequenced groups across all channels on the peer. Keep a
// sliding duplicate filter and allow late arrivals across the u16 wrap.
#[derive(Default)]
struct Groups {
    highest: Option<u16>,
    seen: u128,
}
impl Groups {
    fn insert(&mut self, id: u16) -> bool {
        let ahead = self.highest.map_or(1, |h| id.wrapping_sub(h));
        if (1..0x8000).contains(&ahead) {
            self.seen = self.seen.checked_shl(ahead.into()).unwrap_or(0) | 1;
            self.highest = Some(id);
            true
        } else if let Some(bit) = 1u128.checked_shl(self.highest.unwrap().wrapping_sub(id).into()) {
            let fresh = self.seen & bit == 0;
            self.seen |= bit;
            fresh
        } else {
            false
        }
    }
}
struct Outgoing {
    sequence: u16,
    wire: Vec<u8>,
    next_send: Instant,
    sent_at: VecDeque<u64>,
}

impl Outgoing {
    /// ENet acknowledges the packet timestamp. Keep earlier attempts as their
    /// acknowledgements can arrive after a retransmission.
    fn was_sent_at(&self, received_time: u16, now_ms: u64) -> bool {
        let age = u64::from((now_ms as u16).wrapping_sub(received_time));
        age <= ACK_MAX_AGE_MS
            && now_ms
                .checked_sub(age)
                .is_some_and(|sent_ms| self.sent_at.contains(&sent_ms))
    }
}

pub struct Peer {
    connect: [u8; 4],
    data: u32,
    out_id: u16,
    in_session: u16,
    verify: Vec<u8>,
    verified: bool,
    last_outgoing: u16,
    pending: VecDeque<Outgoing>,
    groups: Groups,
    next_retry: Instant,
    clock: Instant,
    channels: Vec<Channel>,
    budget: Budget,
    mtu: usize,
}
impl Peer {
    pub fn connect(packet: &[u8]) -> Result<Self> {
        ensure!(
            packet.len() >= 52 && word(packet, 0).is_some_and(|w| w & 0xcfff == 0x8fff),
            "not ENet connect"
        );
        let c = &packet[4..];
        ensure!(
            c[0] == 0x82 && c[1] == 255 && word(c, 2) == Some(1),
            "not connect"
        );
        let count = dword(c, 16).context("channels")?;
        ensure!((1..=255).contains(&count), "invalid channels");
        let peer = word(c, 4).context("peer ID")?;
        ensure!(peer < 4095, "invalid peer");
        let outgoing = c[6].wrapping_add(1) & 3;
        let incoming = c[7].wrapping_add(1) & 3;
        let mut verify = c[..44].to_vec();
        verify[0] = 0x83;
        verify[2..4].copy_from_slice(&1u16.to_be_bytes());
        verify[4..6].fill(0);
        verify[6] = outgoing;
        verify[7] = incoming;
        let mtu = dword(c, 8).unwrap().clamp(576, MAX_MTU as u32);
        verify[8..12].copy_from_slice(&mtu.to_be_bytes());
        let window = dword(c, 12).unwrap().clamp(4096, 65536);
        verify[12..16].copy_from_slice(&window.to_be_bytes());
        verify[20..28].fill(0); // No bandwidth limit in either direction.
        Ok(Self {
            connect: c[40..44].try_into()?,
            data: dword(c, 44).context("connect data")?,
            out_id: peer | (u16::from(outgoing) << 12),
            in_session: u16::from(incoming) << 12,
            verify,
            verified: false,
            last_outgoing: 0,
            pending: VecDeque::new(),
            groups: Groups::default(),
            next_retry: Instant::now(),
            clock: Instant::now(),
            channels: (0..count).map(|_| Channel::default()).collect(),
            budget: Budget::default(),
            mtu: mtu as usize,
        })
    }
    /// The `data` word of the ENet CONNECT. Moonlight puts X-SS-Connect-Data there.
    pub fn connect_data(&self) -> u32 {
        self.data
    }
    pub fn handshake(&mut self) -> Option<Vec<u8>> {
        if self.verified || Instant::now() < self.next_retry {
            return None;
        }
        self.next_retry = Instant::now() + Duration::from_millis(250);
        let mut reply = (self.out_id | 0x8000).to_be_bytes().to_vec();
        reply.extend((self.clock.elapsed().as_millis() as u16).to_be_bytes());
        reply.extend_from_slice(&self.verify);
        Some(reply)
    }
    pub fn can_send(&self) -> bool {
        self.verified
            && self
                .pending
                .front()
                .is_none_or(|oldest| self.last_outgoing.wrapping_sub(oldest.sequence) < 31)
    }
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// All host messages use reliable ENet channel 0. Retransmissions reuse the
    /// original ciphertext and sequence, so a duplicate cannot replay an effect.
    pub fn queue(&mut self, message: &[u8]) {
        // Fragment the complete encrypted message. ENet retransmits each fragment
        // separately and the receiver decrypts only the reassembled payload.
        if message.len() + 10 <= self.mtu {
            let mut command = vec![0x86, 0];
            command.extend(self.last_outgoing.wrapping_add(1).to_be_bytes());
            command.extend((message.len() as u16).to_be_bytes());
            command.extend_from_slice(message);
            self.queue_command(command);
        } else {
            let first = self.last_outgoing.wrapping_add(1);
            let chunk_size = self.mtu - 28;
            let count = message.len().div_ceil(chunk_size) as u32;
            for (index, part) in message.chunks(chunk_size).enumerate() {
                let mut command = vec![0x88, 0];
                command.extend(self.last_outgoing.wrapping_add(1).to_be_bytes());
                command.extend(first.to_be_bytes());
                command.extend((part.len() as u16).to_be_bytes());
                command.extend(count.to_be_bytes());
                command.extend((index as u32).to_be_bytes());
                command.extend((message.len() as u32).to_be_bytes());
                command.extend(((index * chunk_size) as u32).to_be_bytes());
                command.extend_from_slice(part);
                self.queue_command(command);
            }
        }
    }

    fn queue_command(&mut self, command: Vec<u8>) {
        self.last_outgoing = self.last_outgoing.wrapping_add(1);
        let mut wire = Vec::with_capacity(4 + command.len());
        wire.extend((self.out_id | 0x8000).to_be_bytes());
        wire.extend([0, 0]);
        wire.extend(command);
        self.pending.push_back(Outgoing {
            sequence: self.last_outgoing,
            wire,
            next_send: Instant::now(),
            sent_at: VecDeque::new(),
        });
    }

    pub fn flush(&mut self, mut send: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let now = Instant::now();
        let now_ms = now.duration_since(self.clock).as_millis() as u64;
        let timestamp = (now_ms as u16).to_be_bytes();
        let Some(oldest) = self.pending.front().map(|packet| packet.sequence) else {
            return Ok(());
        };
        for packet in &mut self.pending {
            // A fragmented message can straddle the edge of the send window.
            if packet.sequence.wrapping_sub(oldest) >= 32 {
                break;
            }
            if packet.next_send <= now {
                packet.wire[2..4].copy_from_slice(&timestamp);
                send(&packet.wire)?;
                while packet
                    .sent_at
                    .front()
                    .is_some_and(|&time| now_ms - time > ACK_MAX_AGE_MS)
                {
                    packet.sent_at.pop_front();
                }
                packet.sent_at.push_back(now_ms);
                packet.next_send = now + RETRANSMIT_AFTER;
            }
        }
        Ok(())
    }

    /// Deliver preceding effects and the final host message before releasing the socket.
    pub fn finish(
        mut self,
        socket: &UdpSocket,
        remote: SocketAddr,
        message: &[u8],
    ) -> io::Result<()> {
        if !self.verified {
            return Ok(());
        }
        self.queue(message);
        let mut buffer = [0u8; MAX_MTU + 1];
        socket.set_read_timeout(Some(Duration::from_millis(25)))?;
        let deadline = Instant::now() + Duration::from_millis(450);
        while !self.pending.is_empty() && Instant::now() < deadline {
            self.flush(|wire| socket.send_to(wire, remote).map(|_| ()))?;
            match socket.recv_from(&mut buffer) {
                Ok((n, from)) if from == remote => {
                    if self.accept(
                        &buffer[..n],
                        |ack| {
                            let _ = socket.send_to(ack, remote);
                        },
                        |_| {},
                    ) != Reception::Continue
                    {
                        return Ok(());
                    }
                }
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        let mut disconnect = [0u8; 10];
        disconnect[..2].copy_from_slice(&self.out_id.to_be_bytes());
        disconnect[2..6].copy_from_slice(&[0x44, 255, 0, 2]);
        socket.send_to(&disconnect, remote)?;
        Ok(())
    }
    pub fn accept(
        &mut self,
        packet: &[u8],
        mut send: impl FnMut(&[u8]),
        mut deliver: impl FnMut(&[u8]),
    ) -> Reception {
        if packet.len() > self.mtu {
            return Reception::Continue;
        }
        let Some(header) = word(packet, 0) else {
            return Reception::Continue;
        };
        if header & 0xfff == 0xfff {
            if packet.get(44..48) == Some(&self.connect) {
                self.next_retry = Instant::now()
            }
            return Reception::Continue;
        }
        if header & 0x7fff != self.in_session {
            return Reception::Continue;
        }
        let timed = header & 0x8000 != 0;
        let sent = if timed {
            word(packet, 2).unwrap_or(0)
        } else {
            0
        };
        let mut pos = if timed { 4 } else { 2 };
        while let Some(c) = packet.get(pos..).filter(|b| b.len() >= 4) {
            let channel = c[1];
            let seq = word(c, 2).unwrap();
            let kind = c[0] & 15;
            let mut ack = true;
            let mut disconnect = false;
            let size = match kind {
                1 => {
                    if c.len() < 8 {
                        break;
                    }
                    if channel == 255 && word(c, 4) == Some(1) {
                        self.verified = true;
                    }
                    if channel == 0 {
                        let acked = word(c, 4).unwrap();
                        let received_time = word(c, 6).unwrap();
                        let now_ms = self.clock.elapsed().as_millis() as u64;
                        if let Some(index) = self.pending.iter().position(|packet| {
                            packet.sequence == acked && packet.was_sent_at(received_time, now_ms)
                        }) {
                            self.pending.remove(index);
                        }
                    }
                    8
                }
                4 => {
                    if !self.verified || channel != 255 {
                        break;
                    }
                    disconnect = true;
                    8
                }
                5 => 4,
                6..=9 => {
                    let start = match kind {
                        6 => 6,
                        8 => 24,
                        _ => 8,
                    };
                    let Some(len) = word(c, if kind == 6 { 4 } else { 6 }) else {
                        break;
                    };
                    let end = start + usize::from(len);
                    let Some(data) = c.get(start..end) else { break };
                    let Some(ch) = self.channels.get_mut(channel as usize) else {
                        break;
                    };
                    if !self.verified {
                        break;
                    }
                    let accepted = match kind {
                        6 => ch.reliable(seq, data, None, &mut self.budget, &mut deliver),
                        7 => ch
                            .sequenced(
                                seq,
                                word(c, 4).unwrap(),
                                data,
                                &mut self.budget,
                                &mut deliver,
                            )
                            .map(|()| true),
                        8 => {
                            let Some(part) = Fragment::parse(c, seq, data.len()) else {
                                break;
                            };
                            ch.reliable(seq, data, Some(part), &mut self.budget, &mut deliver)
                        }
                        _ => {
                            if self.groups.insert(word(c, 4).unwrap()) {
                                deliver(data);
                            }
                            Ok(true)
                        }
                    };
                    match accepted {
                        Ok(should_ack) => ack = should_ack,
                        Err(OverBudget) => return Reception::Overloaded,
                    }
                    end
                }
                10 => 12,
                11 => 16,
                // Only accept commands defined for this host profile.
                _ => break,
            };
            if c.len() < size {
                break;
            }
            if c[0] & 0x80 != 0 && ack && timed {
                let mut a = [0u8; 10];
                a[..2].copy_from_slice(&self.out_id.to_be_bytes());
                a[2] = 1;
                a[3] = channel;
                a[4..6].copy_from_slice(&seq.to_be_bytes());
                a[6..8].copy_from_slice(&seq.to_be_bytes());
                a[8..10].copy_from_slice(&sent.to_be_bytes());
                send(&a);
            }
            if disconnect {
                return Reception::Disconnect;
            }
            pos += size;
        }
        Reception::Continue
    }

    /// Checks the receive bookkeeping after `accept`. Called by the fuzz targets.
    #[cfg(fuzzing)]
    pub(crate) fn check_invariants(&self) {
        let mut total = 0;
        for channel in &self.channels {
            let queued: usize = channel
                .waiting
                .values()
                .map(|(_, bytes)| bytes.len() + QUEUE_ENTRY_COST)
                .chain(
                    channel
                        .future_unreliable
                        .values()
                        .map(|bytes| bytes.len() + QUEUE_ENTRY_COST),
                )
                .sum();
            total += queued;
            assert!(channel.future_unreliable.len() <= usize::from(RECEIVE_WINDOW));
            for &sequence in channel.waiting.keys() {
                let distance = sequence.wrapping_sub(channel.delivered);
                assert!(
                    (2..=RECEIVE_WINDOW).contains(&distance),
                    "a queued reliable command is outside the receive window"
                );
            }
            if let Some(assembly) = &channel.assembly {
                total += assembly.bytes.capacity();
                assert!(assembly.bytes.len() <= assembly.total && assembly.total <= MAX_MESSAGE);
            }
        }
        assert!(total <= MAX_BUFFERED_BYTES);
        assert_eq!(self.budget.bytes, total, "peer byte budget drifted");
    }
}
#[cfg(fuzzing)]
pub(crate) const FUZZ_MAX_MESSAGE: usize = MAX_MESSAGE;
#[cfg(test)]
mod tests {
    use super::*;
    fn verified_peer(mtu: u32) -> Peer {
        let mut connect = [0u8; 52];
        connect[..12].copy_from_slice(&[0x8f, 0xff, 0, 0, 0x82, 255, 0, 1, 0, 0, 255, 255]);
        connect[12..16].copy_from_slice(&mtu.to_be_bytes());
        connect[20..24].copy_from_slice(&1u32.to_be_bytes());
        let mut peer = Peer::connect(&connect).unwrap();
        peer.accept(&[0, 0, 1, 255, 0, 1, 0, 1, 0, 1], |_| {}, |_| {});
        peer
    }

    fn receive_ack(peer: &mut Peer, sequence: u16, echoed: u16) {
        let mut ack = peer.in_session.to_be_bytes().to_vec();
        ack.extend([1, 0]);
        ack.extend(sequence.to_be_bytes());
        ack.extend(sequence.to_be_bytes());
        ack.extend(echoed.to_be_bytes());
        assert_eq!(peer.accept(&ack, |_| {}, |_| {}), Reception::Continue);
    }

    #[test]
    fn unsent_fragment_remains_queued_until_sent_and_acknowledged() {
        let mut peer = verified_peer(576);
        peer.queue(&vec![7; (peer.mtu - 28) * 33]);
        let mut sent = Vec::new();
        peer.flush(|packet| {
            sent.push((word(packet, 6).unwrap(), word(packet, 2).unwrap()));
            Ok(())
        })
        .unwrap();
        assert_eq!(sent.len(), 32);

        let (first, echoed) = sent[0];
        let last = peer.last_outgoing;
        receive_ack(&mut peer, last, echoed);
        assert_eq!(peer.pending.len(), 33);
        receive_ack(&mut peer, first, echoed);
        peer.flush(|packet| {
            if word(packet, 6) == Some(last) {
                sent.push((last, word(packet, 2).unwrap()));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(sent.len(), 33);
        for (sequence, timestamp) in sent {
            receive_ack(&mut peer, sequence, timestamp);
        }
        assert!(!peer.has_pending());
    }

    #[test]
    fn echoes_of_previous_attempts_survive_timestamp_wrap() {
        let mut peer = verified_peer(576);
        peer.last_outgoing = u16::MAX;
        peer.clock = Instant::now() - Duration::from_millis(64_000);
        peer.queue(b"control");
        let mut first_sent = 0;
        peer.flush(|packet| {
            first_sent = word(packet, 2).unwrap();
            Ok(())
        })
        .unwrap();
        assert!(first_sent >= 64_000);
        receive_ack(&mut peer, 0, first_sent.wrapping_sub(400));
        assert!(peer.has_pending(), "stale echo cleared the reused sequence");

        // Move the peer clock past the 16-bit wrap and force a retry. A delayed
        // acknowledgement of the first successful transmit can still arrive.
        peer.clock -= Duration::from_millis(2_000);
        peer.pending.front_mut().unwrap().next_send = Instant::now();
        peer.flush(|packet| {
            assert!(word(packet, 2).unwrap() < first_sent);
            Ok(())
        })
        .unwrap();
        receive_ack(&mut peer, 0, first_sent);
        assert!(!peer.has_pending());
    }

    #[test]
    fn encrypted_extensions_fit_negotiated_mtu_and_reassemble_in_order() {
        use crate::{control::Decoder, extensions as ext};
        let mut cipher = Decoder::new(&[9; 16]);
        let displays = vec![
            ext::DisplayInfo {
                name: "d".repeat(64),
                ..Default::default()
            };
            16
        ];
        let list = cipher
            .extension(ext::DISPLAYS, &ext::encode_displays(&displays))
            .unwrap();
        let chunk = ext::Chunker::default()
            .split(&[42; ext::CHUNK])
            .pop()
            .unwrap();
        let text = cipher.extension(ext::CLIPBOARD_TEXT, &chunk).unwrap();
        for mtu in [576, 1230, 1400] {
            let mut sender = verified_peer(mtu);
            let mut receiver = verified_peer(mtu);
            let mut messages = vec![];
            for expected in [&list, &text] {
                sender.queue(expected);
                let mut packets = vec![];
                sender
                    .flush(|p| {
                        packets.push(p.to_vec());
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(packets.len() == 1, expected.len() + 10 <= mtu as usize);
                assert!(packets.iter().all(|p| p.len() <= mtu as usize));
                for packet in packets.iter().rev() {
                    for _ in 0..2 {
                        receiver.accept(
                            packet,
                            |ack| {
                                sender.accept(ack, |_| {}, |_| {});
                            },
                            |data| messages.push(data.to_vec()),
                        );
                    }
                }
            }
            assert_eq!(messages, [list.clone(), text.clone()]);
            assert!(!sender.has_pending());
            assert_eq!(receiver.budget.bytes, 0);
        }
    }

    #[test]
    fn overload_is_reported_before_retaining_more_data() {
        let mut peer = verified_peer(576);
        let mut sender = verified_peer(576);
        sender.queue(&[42; 900]);
        let fragment = &sender.pending.front().unwrap().wire;
        peer.budget.bytes = MAX_BUFFERED_BYTES - 899;
        assert_eq!(
            peer.accept(
                fragment,
                |_| panic!("ACK on overload"),
                |_| panic!("delivered")
            ),
            Reception::Overloaded
        );
        assert!(peer.channels[0].assembly.is_none());
        assert_eq!(peer.budget.bytes, MAX_BUFFERED_BYTES - 899);

        let mut budget = Budget {
            bytes: MAX_BUFFERED_BYTES - QUEUE_ENTRY_COST,
        };
        let mut ch = Channel::default();
        assert!(
            ch.reliable(2, &[1], None, &mut budget, &mut |_| {})
                .is_err()
        );
        assert!(ch.sequenced(2, 1, &[1], &mut budget, &mut |_| {}).is_err());
        assert!(ch.waiting.is_empty() && ch.future_unreliable.is_empty());
        assert_eq!(budget.bytes, MAX_BUFFERED_BYTES - QUEUE_ENTRY_COST);
    }

    #[test]
    fn delivers_once_in_order_across_sequence_wrap() {
        let mut ch = Channel {
            delivered: 65534,
            ..Default::default()
        };
        let mut budget = Budget::default();
        let mut output = vec![];
        let mut push = |d: &[u8]| output.push(d[0]);
        ch.reliable(0, &[2], None, &mut budget, &mut push).unwrap();
        ch.reliable(0, &[2], None, &mut budget, &mut push).unwrap();
        ch.reliable(65535, &[1], None, &mut budget, &mut push)
            .unwrap();
        ch.reliable(65535, &[1], None, &mut budget, &mut push)
            .unwrap();
        assert_eq!(output, vec![1, 2]);
    }

    #[test]
    fn fragments_and_reliable_updates_arrive_in_sequence() {
        let mut channel = Channel::default();
        let mut budget = Budget::default();
        let mut result = Vec::new();
        let mut receive = |buf: &[u8]| result.push(buf.to_vec());
        let first = Fragment {
            first: 1,
            index: 0,
            count: 2,
            offset: 0,
            total: 6,
        };
        let second = Fragment {
            index: 1,
            offset: 4,
            ..first
        };
        channel
            .reliable(2, b"ef", Some(second), &mut budget, &mut receive)
            .unwrap();
        channel
            .reliable(3, b"key-up", None, &mut budget, &mut receive)
            .unwrap();
        channel
            .reliable(1, b"abcd", Some(first), &mut budget, &mut receive)
            .unwrap();
        channel
            .reliable(2, b"ef", Some(second), &mut budget, &mut receive)
            .unwrap();
        assert_eq!(result, [b"abcdef".as_slice(), b"key-up"]);
    }

    #[test]
    fn unreliable_input_waits_for_its_reliable_epoch() {
        let mut channel = Channel::default();
        let mut budget = Budget::default();
        let mut output = vec![];
        let mut push = |d: &[u8]| output.push(d[0]);
        channel
            .sequenced(1, 2, &[3], &mut budget, &mut push)
            .unwrap();
        channel
            .sequenced(1, 1, &[2], &mut budget, &mut push)
            .unwrap();
        channel
            .reliable(1, &[1], None, &mut budget, &mut push)
            .unwrap();
        channel
            .sequenced(1, 2, &[3], &mut budget, &mut push)
            .unwrap();
        assert_eq!(output, [1, 2, 3]);
    }

    #[test]
    fn reliable_promotion_restarts_the_exhausted_unreliable_counter() {
        let mut channel = Channel {
            delivered: u16::MAX,
            unreliable: u16::MAX - 1,
            ..Default::default()
        };
        let mut budget = Budget::default();
        let mut output = vec![];
        let mut push = |data: &[u8]| output.push(data[0]);
        channel
            .sequenced(u16::MAX, u16::MAX, &[1], &mut budget, &mut push)
            .unwrap();
        channel
            .sequenced(0, 1, &[3], &mut budget, &mut push)
            .unwrap();
        channel
            .reliable(0, &[2], None, &mut budget, &mut push)
            .unwrap();
        channel
            .sequenced(u16::MAX, u16::MAX, &[4], &mut budget, &mut push)
            .unwrap();
        assert_eq!(output, [1, 2, 3]);
    }

    #[test]
    fn handshake_retransmits_then_acknowledges_data_and_disconnect() {
        let mut connect = [0u8; 52];
        connect[..2].copy_from_slice(&0x8fffu16.to_be_bytes());
        let c = &mut connect[4..];
        c[..8].copy_from_slice(&[0x82, 255, 0, 1, 0, 2, 255, 255]);
        c[8..12].copy_from_slice(&1400u32.to_be_bytes());
        c[16..20].copy_from_slice(&48u32.to_be_bytes());
        c[40..44].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        c[44..48].copy_from_slice(&0x0102_0304u32.to_be_bytes());
        let mut peer = Peer::connect(&connect).unwrap();
        assert_eq!(peer.connect_data(), 0x0102_0304);
        let reply = peer.handshake().unwrap();
        assert_eq!(reply[4], 0x83);
        assert_eq!(&reply[44..48], &[0x11, 0x22, 0x33, 0x44]);
        assert!(peer.handshake().is_none());
        peer.accept(&connect, |_| {}, |_| {});
        assert!(peer.handshake().is_some());
        peer.accept(&[0, 0, 1, 255, 0, 1, 0, 1, 0, 1], |_| {}, |_| {});
        assert!(peer.verified);
        let data = [128, 0, 0x12, 0x34, 0x86, 2, 0, 1, 0, 1, 42];
        let mut received = Vec::new();
        let mut acks = Vec::new();
        for _ in 0..2 {
            assert_eq!(
                peer.accept(
                    &data,
                    |a| acks.push(a.to_vec()),
                    |p| received.push(p.to_vec())
                ),
                Reception::Continue
            );
        }
        assert_eq!(received, [vec![42]]);
        assert_eq!(
            acks,
            [
                vec![0, 2, 1, 2, 0, 1, 0, 1, 0x12, 0x34],
                vec![0, 2, 1, 2, 0, 1, 0, 1, 0x12, 0x34]
            ]
        );
        let mut acked = false;
        assert_eq!(
            peer.accept(
                &[128, 0, 0, 6, 0x84, 255, 0, 2, 0, 0, 0, 0],
                |a| acked = a[3] == 255,
                |_| {}
            ),
            Reception::Disconnect
        );
        assert!(acked);
    }
}
