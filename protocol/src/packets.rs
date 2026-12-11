use crate::{fec, seam::EncodedFrame};
use anyhow::{Result, ensure};

/// What a datagram handed to the sender carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shard {
    Data,
    /// The last data datagram of an FEC block. Parity is computed after it, so a
    /// sender that batches datagrams sends what it holds now.
    LastData,
    Parity,
}

impl Shard {
    pub fn is_parity(self) -> bool {
        self == Self::Parity
    }
}

/// One reusable allocation holds the current FEC block. The data datagrams of a block
/// leave as soon as they are written: Moonlight completes a frame from its data alone,
/// so they do not wait for the parity. Parity is computed over the complete data
/// packets afterwards, before the parity packets' network headers are written.
#[derive(Default)]
pub struct Packetizer {
    sequence: u32,
    frame: u32,
    storage: Vec<u8>,
    fec: fec::Encoder,
}
impl Packetizer {
    /// The frame number of the last frame sent, as written to each video packet.
    pub fn frame(&self) -> u32 {
        self.frame
    }
    pub fn send(
        &mut self,
        frame: &EncodedFrame,
        mtu: usize,
        minimum: usize,
        percent: usize,
        timestamp: u32,
        mut transmit: impl FnMut(&[u8], Shard) -> Result<()>,
    ) -> Result<()> {
        ensure!((128..=1500).contains(&mtu), "invalid packet size");
        let capacity = mtu - 16;
        let stride = capacity + 32;
        let bytes = 8 + frame.data.len();
        let count = bytes.div_ceil(capacity);
        // The block number has two bits; the data count has ten. Large keyframes
        // can exceed the 255-symbol field even with four blocks. In that
        // case send data-only blocks, keeping the complete IDR decodable.
        ensure!(
            count <= 4 * 1023,
            "frame exceeds GameStream packet capacity"
        );
        ensure!(percent <= 100, "invalid FEC percentage");
        // Keep the established 20% grouping. Higher redundancy needs smaller RS blocks.
        let block_limit = (25500 / (100 + percent)).min(210);
        let blocks = count.div_ceil(block_limit).min(4);
        self.frame = self.frame.wrapping_add(1);
        let mut prefix = [0u8; 8];
        prefix[0] = 1;
        prefix[3] = if frame.is_key_frame { 2 } else { 1 };
        #[cfg(all(windows, feature = "nvenc-rfi"))]
        if !frame.is_key_frame && frame.reference.is_some_and(|frame| frame.recovered) {
            prefix[3] = 5;
        }
        prefix[1..3].copy_from_slice(
            &((frame.capture_ts.elapsed().as_micros() / 100).min(65535) as u16).to_le_bytes(),
        );
        prefix[4..6].copy_from_slice(&(((bytes - 1) % capacity + 1) as u16).to_le_bytes());
        for block in 0..blocks {
            let start = block * count / blocks;
            let data = (block + 1) * count / blocks - start;
            let percent = if percent == 0 {
                0
            } else {
                percent
                    .max(minimum.min(8).saturating_mul(100).div_ceil(data))
                    .min(255usize.saturating_sub(data) * 100 / data)
                    .min(255)
            };
            let parity = (data * percent).div_ceil(100);
            ensure!(parity == 0 || data + parity <= 255, "FEC block overflow");
            let total = (data + parity) * stride;
            if self.storage.len() < total {
                self.storage.resize(total, 0);
            }
            let block_id = ((block << 4) | ((blocks - 1) << 6)) as u8;
            let frame_number = self.frame;
            let decorate = |packet: &mut [u8], i: usize, seq: u32| {
                packet[0] = 0x90;
                packet[2..4].copy_from_slice(&(seq as u16).to_be_bytes());
                packet[4..8].copy_from_slice(&timestamp.to_be_bytes());
                packet[20..24].copy_from_slice(&frame_number.to_le_bytes());
                packet[27] = block_id;
                let info = ((data << 22) | (i << 12) | (percent << 4)) as u32;
                packet[28..32].copy_from_slice(&info.to_le_bytes());
            };
            let first = self.sequence;
            // A partial send still consumes the entire block's range on the wire.
            self.sequence = self.sequence.wrapping_add((data + parity) as u32);
            let (source, repair) = self.storage[..total].split_at_mut(data * stride);
            for (i, packet) in source.chunks_exact_mut(stride).enumerate() {
                let seq = first.wrapping_add(i as u32);
                // The storage is reused: clear the header bytes no field below sets.
                packet[..32].fill(0);
                decorate(packet, i, seq);
                packet[16..20].copy_from_slice(&(seq << 8).to_le_bytes());
                packet[26] = 0x10;
                packet[24] = 1 | if i == 0 { 4 } else { 0 } | if i + 1 == data { 2 } else { 0 };
                let offset = (start + i) * capacity;
                let length = (bytes - offset).min(capacity);
                if offset == 0 {
                    packet[32..40].copy_from_slice(&prefix);
                    packet[40..32 + length].copy_from_slice(&frame.data[..length - 8]);
                } else {
                    packet[32..32 + length]
                        .copy_from_slice(&frame.data[offset - 8..offset - 8 + length]);
                }
                packet[32 + length..].fill(0);
                transmit(
                    packet,
                    if i + 1 == data {
                        Shard::LastData
                    } else {
                        Shard::Data
                    },
                )?;
            }
            if parity > 0 {
                self.fec.encode(source, repair, stride, |row, column| {
                    fec::video_coefficient(parity, column, row)
                });
                for (row, packet) in repair.chunks_exact_mut(stride).enumerate() {
                    decorate(packet, data + row, first.wrapping_add((data + row) as u32));
                    transmit(packet, Shard::Parity)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn av1_frame_header_reports_the_unpadded_last_payload_length() -> Result<()> {
        let now = Instant::now();
        let frame = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            data: vec![0x41; 232],
            is_key_frame: true,
            desktop_updated: true,
            capture_ts: now,
            ready_ts: now,
            queued_ts: now,
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            present_lag: None,
        };
        let mut packets = Vec::new();
        Packetizer::default().send(&frame, 128, 0, 0, 90_000, |packet, _| {
            packets.push(packet.to_vec());
            Ok(())
        })?;
        assert_eq!(packets.len(), 3);
        let last_payload = u16::from_le_bytes(packets[0][36..38].try_into()?);
        assert_eq!(last_payload, 16);
        let last = &packets[2][32..];
        assert_eq!(&last[..usize::from(last_payload)], &[0x41; 16]);
        assert!(
            last[usize::from(last_payload)..]
                .iter()
                .all(|&byte| byte == 0)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires Python and the independent nanors test decoder"]
    fn nanors_recovers_twenty_loss_patterns() -> Result<()> {
        use std::io::{BufWriter, Write};
        let dir = tempfile::tempdir()?;
        let mut sender = Packetizer::default();
        for (name, size, percent) in [
            ("single", 17_003, 20),
            ("dual", 220_100, 20),
            ("triple", 496_910, 20),
            ("four", 815_345, 20),
            ("capped", 819_200, 50),
        ] {
            let mut seed = 875_410_452u32;
            let now = Instant::now();
            let frame = EncodedFrame {
                #[cfg(all(windows, feature = "nvenc-rfi"))]
                reference: None,
                data: (0..size)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        seed as u8
                    })
                    .collect(),
                is_key_frame: true,
                desktop_updated: true,
                capture_ts: now,
                ready_ts: now,
                queued_ts: now,
                #[cfg(windows)]
                queue_trace: None,
                #[cfg(windows)]
                desktop_trace: None,
                present_lag: None,
            };
            let file = std::fs::File::create(dir.path().join(format!("{name}.bin")))?;
            let mut wire = BufWriter::new(file);
            sender.send(&frame, 1024, 2, percent, 90_000, |packet, _| {
                wire.write_all(&(packet.len() as u32).to_le_bytes())?;
                wire.write_all(packet)?;
                Ok(())
            })?;
            wire.flush()?;
        }
        let python = std::env::var_os("RUSTYSHINE_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let status = std::process::Command::new(python)
            .args(["-B", "../scripts/fixtures/fec_interop.py"])
            .arg(dir.path())
            .status()?;
        ensure!(status.success(), "Independent FEC decoder failed: {status}");
        Ok(())
    }

    /// Time to packetize one frame with Moonlight's defaults: `packetSize` 1392 and 20 %
    /// FEC. Reports the whole frame and the moment its first datagram is ready, p50 and
    /// p95 in microseconds, with and without the video cipher of WAN streams.
    #[test]
    #[ignore = "timing benchmark: cargo test --release -p rustyshine-protocol -- --ignored --nocapture packetizer_throughput"]
    fn packetizer_throughput() -> Result<()> {
        use std::hint::black_box;
        fn percentile(samples: &mut [f64], p: usize) -> f64 {
            samples.sort_by(f64::total_cmp);
            samples[(samples.len() - 1) * p / 100]
        }
        let mut seed = 0x9e37_79b9u32;
        for encrypted in [false, true] {
            for (size, rounds) in [(52_000usize, 3000), (400_000, 400), (800_000, 300)] {
                let now = Instant::now();
                let frame = EncodedFrame {
                    #[cfg(all(windows, feature = "nvenc-rfi"))]
                    reference: None,
                    data: (0..size)
                        .map(|_| {
                            seed ^= seed << 13;
                            seed ^= seed >> 17;
                            seed ^= seed << 5;
                            seed as u8
                        })
                        .collect(),
                    is_key_frame: true,
                    desktop_updated: true,
                    capture_ts: now,
                    ready_ts: now,
                    queued_ts: now,
                    #[cfg(windows)]
                    queue_trace: None,
                    #[cfg(windows)]
                    desktop_trace: None,
                    present_lag: None,
                };
                let mut packetizer = Packetizer::default();
                let mut cipher = encrypted.then(|| crate::encryption::VideoCipher::new(&[7; 16]));
                let (mut whole, mut first) = (Vec::new(), Vec::new());
                let mut datagrams = 0;
                for round in 0..rounds + rounds / 10 {
                    let start = Instant::now();
                    let mut first_ready = None;
                    datagrams = 0;
                    packetizer.send(&frame, 1392, 2, 20, 0, |packet, parity| {
                        let datagram = match cipher.as_mut() {
                            Some(cipher) => cipher.packet(packet)?,
                            None => packet,
                        };
                        black_box((datagram, parity));
                        first_ready.get_or_insert_with(Instant::now);
                        datagrams += 1;
                        Ok(())
                    })?;
                    let end = Instant::now();
                    if round >= rounds / 10 {
                        whole.push((end - start).as_secs_f64() * 1e6);
                        first.push((first_ready.unwrap_or(end) - start).as_secs_f64() * 1e6);
                    }
                }
                println!(
                    "packetizer {size:>6} B {:<9} {datagrams:>4} datagrams: frame p50 {:>7.1} p95 {:>7.1} us, first datagram p50 {:>7.1} p95 {:>7.1} us",
                    if encrypted { "encrypted" } else { "plain" },
                    percentile(&mut whole, 50),
                    percentile(&mut whole, 95),
                    percentile(&mut first, 50),
                    percentile(&mut first, 95),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn multiblock_frame_uses_moonlight_block_numbers_and_reassembles() {
        let src = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            data: (0..50_001).map(|i| (i % 251) as u8).collect(),
            is_key_frame: true,
            capture_ts: Instant::now(),
            ready_ts: Instant::now(),
            queued_ts: Instant::now(),
            desktop_updated: true,
            present_lag: None,
        };
        let mut encoder = Packetizer::default();
        let mut received = Vec::new();
        let mut sequence = 0u16;
        encoder
            .send(&src, 128, 2, 20, 9000, |packet, _| {
                assert_eq!(packet.len(), 144);
                assert_eq!(u16::from_be_bytes(packet[2..4].try_into()?), sequence);
                sequence = sequence.wrapping_add(1);
                let descriptor = u32::from_le_bytes(packet[28..32].try_into()?);
                let data = descriptor >> 22;
                let index = (descriptor >> 12) & 1023;
                assert_eq!(packet[27] >> 6, 2);
                if index < data {
                    assert_eq!(packet[26], 0x10);
                    assert_eq!(packet[24] & 4 != 0, index == 0);
                    assert_eq!(packet[24] & 2 != 0, index + 1 == data);
                    received.extend_from_slice(&packet[32..]);
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(received[3], 2);
        assert_eq!(&received[8..8 + src.data.len()], src.data);
    }

    #[test]
    fn zero_fec_overrides_the_client_minimum_and_full_fec_doubles_packets() -> Result<()> {
        let frame = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            data: vec![42; 112 * 4 - 8],
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            is_key_frame: true,
            capture_ts: Instant::now(),
            ready_ts: Instant::now(),
            queued_ts: Instant::now(),
            desktop_updated: true,
            present_lag: None,
        };
        for (percent, expected) in [(0, 4), (100, 8)] {
            let mut count = 0;
            Packetizer::default().send(&frame, 128, 2, percent, 0, |packet, _| {
                let descriptor = u32::from_le_bytes(packet[28..32].try_into()?);
                assert_eq!((descriptor >> 4) & 255, percent as u32);
                count += 1;
                Ok(())
            })?;
            assert_eq!(count, expected);
        }
        Ok(())
    }

    #[test]
    fn oversized_idr_uses_four_blocks_without_unrepresentable_fec() {
        let frame = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            data: vec![0x2a; 112 * 2200],
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            is_key_frame: true,
            capture_ts: Instant::now(),
            ready_ts: Instant::now(),
            queued_ts: Instant::now(),
            desktop_updated: true,
            present_lag: None,
        };
        let mut packets = 0;
        Packetizer::default()
            .send(&frame, 128, 2, 20, 0, |p, _| {
                let f = u32::from_le_bytes(p[28..32].try_into()?);
                assert_eq!((f >> 4) & 255, 0);
                assert_eq!(p[27] >> 6, 3);
                packets += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(packets, 2201);
    }

    #[test]
    fn partial_send_reserves_the_block_across_rollover() {
        let now = Instant::now();
        let frame = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            data: vec![42; 112 * 220 - 8],
            is_key_frame: true,
            desktop_updated: true,
            capture_ts: now,
            ready_ts: now,
            queued_ts: now,
            present_lag: None,
        };
        // Each of two blocks has 110 data and 22 parity packets.
        for fail_at in [0, 1, 109, 110, 131, 132, 141, 263] {
            let start = u16::MAX as u32 - 2;
            let mut sender = Packetizer {
                sequence: start,
                ..Default::default()
            };
            let mut issued = 0;
            assert!(
                sender
                    .send(&frame, 128, 2, 20, 0, |packet, parity| {
                        assert_eq!(
                            u16::from_be_bytes(packet[2..4].try_into()?),
                            (start + issued) as u16
                        );
                        assert_eq!(parity.is_parity(), issued % 132 >= 110);
                        ensure!(issued != fail_at, "test socket closed");
                        issued += 1;
                        Ok(())
                    })
                    .is_err()
            );
            let mut expected = start + (fail_at / 132 + 1) * 132;
            sender
                .send(&frame, 128, 2, 20, 0, |packet, _| {
                    assert_eq!(
                        u16::from_be_bytes(packet[2..4].try_into()?),
                        expected as u16
                    );
                    expected += 1;
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn large_keyframe_retains_representable_parity() {
        let now = Instant::now();
        let frame = EncodedFrame {
            #[cfg(all(windows, feature = "nvenc-rfi"))]
            reference: None,
            #[cfg(windows)]
            queue_trace: None,
            #[cfg(windows)]
            desktop_trace: None,
            data: vec![42; 800 * 1024],
            is_key_frame: true,
            desktop_updated: true,
            capture_ts: now,
            ready_ts: now,
            queued_ts: now,
            present_lag: None,
        };
        let (mut data, mut repair) = (0, 0);
        Packetizer::default()
            .send(&frame, 1024, 2, 50, 0, |packet, parity| {
                let info = u32::from_le_bytes(packet[28..32].try_into()?);
                let n = info >> 22;
                let pct = (info >> 4) & 255;
                assert!(pct > 0 && n + (n * pct).div_ceil(100) <= 255);
                if parity.is_parity() {
                    repair += 1;
                } else {
                    data += 1;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!((data, repair), (813, 204));
    }
}
