use socket2::SockRef;
use std::{
    io,
    net::UdpSocket,
    thread,
    time::{Duration, Instant},
};

/// Room for a whole keyframe burst, so a send does not wait for the adapter mid-frame.
const VIDEO_SEND_BUFFER: usize = 1024 * 1024;
const MAX_SPREAD: Duration = Duration::from_micros(750);
const GROUPS: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct VideoPacing {
    group_bytes: usize,
    spread: Duration,
}

impl VideoPacing {
    pub(super) fn configured(enabled: bool, fps: u32, bitrate: usize, mtu: usize) -> Option<Self> {
        if enabled {
            Self::new(fps, bitrate, mtu)
        } else {
            None
        }
    }

    fn new(fps: u32, bitrate: usize, mtu: usize) -> Option<Self> {
        if fps == 0 || bitrate == 0 {
            return None;
        }
        let frame_bytes = bitrate / 8 / fps as usize;
        Some(Self {
            group_bytes: frame_bytes.div_ceil(GROUPS).max(mtu * GROUPS),
            spread: (Duration::from_secs(1) / fps / 8).min(MAX_SPREAD),
        })
    }

    pub(super) fn frame(self) -> FramePacer {
        FramePacer {
            policy: self,
            started: None,
            sent_bytes: 0,
        }
    }
}

pub(super) fn increase_send_buffer(socket: &UdpSocket) -> io::Result<()> {
    let socket = SockRef::from(socket);
    if socket.send_buffer_size()? < VIDEO_SEND_BUFFER {
        socket.set_send_buffer_size(VIDEO_SEND_BUFFER)?;
    }
    Ok(())
}

pub(super) struct FramePacer {
    policy: VideoPacing,
    started: Option<Instant>,
    sent_bytes: usize,
}

impl FramePacer {
    pub(super) fn wait(&mut self) {
        let delay = self.delay(Instant::now());
        if !delay.is_zero() {
            thread::sleep(delay);
        }
    }

    fn delay(&mut self, now: Instant) -> Duration {
        let started = *self.started.get_or_insert(now);
        let group = (self.sent_bytes / self.policy.group_bytes).min(GROUPS - 1);
        // Once the spread window has elapsed, finish the frame without more waits.
        let offset = self.policy.spread * group as u32 / (GROUPS - 1) as u32;
        offset.saturating_sub(now.saturating_duration_since(started))
    }

    pub(super) fn sent(&mut self, datagram_len: usize) {
        self.sent_bytes += datagram_len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_groups_depend_on_profile_and_never_wait_before_first_send() {
        let low = VideoPacing::new(120, 62_000_000, 1392).unwrap();
        let high = VideoPacing::new(60, 62_000_000, 1392).unwrap();
        assert_eq!(low.group_bytes, 16_146);
        assert_eq!(high.group_bytes, 32_292);
        let now = Instant::now();
        let mut frame = low.frame();
        assert_eq!(frame.delay(now), Duration::ZERO);
        frame.sent(low.group_bytes - 1);
        assert_eq!(frame.delay(now), Duration::ZERO);
        frame.sent(1);
        assert_eq!(frame.delay(now), Duration::from_micros(250));
    }

    #[test]
    fn a_late_sender_uses_absolute_deadlines_and_large_frames_stay_bounded() {
        let policy = VideoPacing::new(240, 62_000_000, 1392).unwrap();
        assert!(policy.spread <= Duration::from_secs(1) / 240 / 8);
        let mut frame = policy.frame();
        let now = Instant::now();
        assert_eq!(frame.delay(now), Duration::ZERO);
        frame.sent(policy.group_bytes);
        assert_eq!(
            frame.delay(now + Duration::from_micros(250)),
            Duration::ZERO
        );
        frame.sent(policy.group_bytes * 12);
        assert_eq!(
            frame.delay(now + Duration::from_micros(250)),
            policy.spread - Duration::from_micros(250)
        );
        assert_eq!(frame.delay(now + policy.spread), Duration::ZERO);
    }

    #[test]
    fn zero_bitrate_and_zero_fps_skip_pacing() {
        assert!(VideoPacing::new(0, 62_000_000, 1392).is_none());
        assert!(VideoPacing::new(120, 0, 1392).is_none());
    }

    #[test]
    #[ignore = "manual UDP loopback comparison, sensitive to host scheduling"]
    fn video_send_pacing_loopback() -> anyhow::Result<()> {
        use anyhow::ensure;
        const FRAMES: usize = 120;
        const PACKETS: usize = 48;
        const DATAGRAM_BYTES: usize = 1400;
        let period = Duration::from_secs(1) / 120;
        let policy = VideoPacing::new(120, 62_000_000, 1392).unwrap();
        for pair in 0..3 {
            // Alternate order to reduce bias from the first run in each pair.
            for paced in [pair % 2 != 0, pair % 2 == 0] {
                let receiver = UdpSocket::bind("127.0.0.1:0")?;
                receiver.set_read_timeout(Some(Duration::from_secs(3)))?;
                SockRef::from(&receiver).set_recv_buffer_size(VIDEO_SEND_BUFFER)?;
                let sender = UdpSocket::bind("127.0.0.1:0")?;
                sender.connect(receiver.local_addr()?)?;
                receiver.connect(sender.local_addr()?)?;
                if paced {
                    increase_send_buffer(&sender)?;
                }
                let send_buffer = SockRef::from(&sender).send_buffer_size()?;
                let mut spans = Vec::with_capacity(FRAMES);
                thread::scope(|scope| -> anyhow::Result<()> {
                    let drain = scope.spawn(|| -> anyhow::Result<()> {
                        let mut seen = vec![false; FRAMES * PACKETS];
                        let mut packet = [0; DATAGRAM_BYTES];
                        for _ in 0..seen.len() {
                            ensure!(receiver.recv(&mut packet)? == DATAGRAM_BYTES);
                            let index = u32::from_le_bytes(packet[..4].try_into()?) as usize;
                            ensure!(index < seen.len() && !seen[index], "invalid packet index");
                            seen[index] = true;
                        }
                        Ok(())
                    });
                    let mut packet = [0; DATAGRAM_BYTES];
                    for frame in 0..FRAMES {
                        let started = Instant::now();
                        let mut pacer = paced.then(|| policy.frame());
                        for packet_index in 0..PACKETS {
                            let sequence = (frame * PACKETS + packet_index) as u32;
                            packet[..4].copy_from_slice(&sequence.to_le_bytes());
                            if let Some(pacer) = &mut pacer {
                                pacer.wait();
                            }
                            let sent = sender.send(&packet)?;
                            ensure!(sent == DATAGRAM_BYTES);
                            if let Some(pacer) = &mut pacer {
                                pacer.sent(sent);
                            }
                        }
                        let elapsed = started.elapsed();
                        spans.push(elapsed);
                        thread::sleep(period.saturating_sub(elapsed));
                    }
                    drain.join().expect("receiver panicked")
                })?;
                spans.sort_unstable();
                let p95 = spans[(95 * FRAMES).div_ceil(100) - 1];
                println!(
                    "pair={} paced={paced} datagrams={} sndbuf={send_buffer} p95_send_span_us={}",
                    pair + 1,
                    FRAMES * PACKETS,
                    p95.as_micros()
                );
            }
        }
        Ok(())
    }
}
