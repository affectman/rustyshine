use super::{MediaGate, Options, Ping, connect_media, transient_udp};
use crate::{
    fec,
    seam::{AudioLayout, AudioMetrics, PcmFrame},
};
use anyhow::{Result, ensure};
use aws_lc_rs::cipher::{AES_128, EncryptingKey, EncryptionContext, UnboundCipherKey};
use crossbeam_channel::{Receiver, RecvTimeoutError};
use std::{
    collections::VecDeque,
    net::UdpSocket,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

enum OpusEncoder {
    Stereo(opus::Encoder),
    Surround(opus::MSEncoder),
}

pub(super) struct AudioEncoder {
    codec: OpusEncoder,
    channels: usize,
    duration_ms: u32,
    /// AES-128-CBC and the key id that starts each packet's IV.
    encryption: Option<(EncryptingKey, u32)>,
    sequence: u16,
    timestamp: u32,
    parity: [Vec<u8>; 2],
    payload: [u8; 1536],
    packet: Vec<u8>,
}

impl AudioEncoder {
    pub(super) fn new(opts: &Options) -> Result<Self> {
        let codec = if opts.audio_layout == AudioLayout::Stereo {
            let mut encoder =
                opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::LowDelay)?;
            encoder.set_vbr(false)?;
            encoder.set_bitrate(opus::Bitrate::Bits(96000))?;
            OpusEncoder::Stereo(encoder)
        } else {
            let (streams, coupled, mapping) =
                opts.audio_layout.opus_parameters(opts.canonical_audio);
            let mut encoder = opus::MSEncoder::new(
                48000,
                streams,
                coupled,
                mapping,
                opus::Application::LowDelay,
            )?;
            encoder.set_vbr(false)?;
            let bitrate = if opts.audio_layout == AudioLayout::Surround51 {
                256_000
            } else {
                384_000
            };
            encoder.set_bitrate(opus::Bitrate::Bits(bitrate))?;
            OpusEncoder::Surround(encoder)
        };
        Ok(Self {
            codec,
            channels: opts.audio_layout.channels(),
            duration_ms: opts.audio_ms,
            encryption: if opts.audio_encrypted {
                let key = EncryptingKey::cbc(UnboundCipherKey::new(&AES_128, &opts.key)?)?;
                Some((key, opts.key_id))
            } else {
                None
            },
            sequence: 0,
            timestamp: 0,
            parity: Default::default(),
            packet: Vec::with_capacity(1550),
            payload: [0; 1536],
        })
    }
    fn encode(&mut self, pcm: &[f32], mut send: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let payload = &mut self.payload[..1400];
        let mut len = match &mut self.codec {
            OpusEncoder::Stereo(encoder) => encoder.encode_float(pcm, payload)?,
            OpusEncoder::Surround(encoder) => encoder.encode_float(pcm, payload)?,
        };
        if let Some((key, id)) = &self.encryption {
            let mut iv = [0; 16];
            iv[..4].copy_from_slice(&id.wrapping_add(self.sequence.into()).to_be_bytes());
            len = seal_audio(key, iv, &mut self.payload, len)?;
        }
        let data = &self.payload[..len];
        self.packet.clear();
        rtp(&mut self.packet, 97, self.sequence, self.timestamp);
        self.packet.extend_from_slice(data);
        send(&self.packet)?;
        let column = self.sequence as usize % 4;
        for (index, p) in self.parity.iter_mut().enumerate() {
            if column == 0 {
                p.clear();
                p.resize(len, 0);
            }
            ensure!(p.len() == len, "Opus CBR shard length changed");
            fec::accumulate(p, data, fec::AUDIO[index][column]);
        }
        if column == 3 {
            for (index, p) in self.parity.iter().enumerate() {
                self.packet.clear();
                rtp(
                    &mut self.packet,
                    127,
                    self.sequence.wrapping_add(1 + index as u16),
                    0,
                );
                self.packet.extend([index as u8, 97]);
                self.packet
                    .extend(self.sequence.wrapping_sub(3).to_be_bytes());
                self.packet.extend(
                    self.timestamp
                        .wrapping_sub(3 * self.duration_ms)
                        .to_be_bytes(),
                );
                self.packet.extend([0; 4]);
                self.packet.extend_from_slice(p);
                send(&self.packet)?;
            }
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(self.duration_ms);
        Ok(())
    }
}

/// Encrypt the first `len` bytes of `payload` in place with AES-128-CBC and PKCS#7
/// padding, as Moonlight expects audio. Returns the padded length.
fn seal_audio(key: &EncryptingKey, iv: [u8; 16], payload: &mut [u8], len: usize) -> Result<usize> {
    // One to sixteen bytes up to the next block, each holding the count.
    let padded = (len / 16 + 1) * 16;
    payload
        .get_mut(len..padded)
        .ok_or_else(|| anyhow::anyhow!("audio padding capacity"))?
        .fill((padded - len) as u8);
    key.less_safe_encrypt(&mut payload[..padded], EncryptionContext::Iv128(iv.into()))?;
    Ok(padded)
}

fn rtp(out: &mut Vec<u8>, pt: u8, sequence: u16, timestamp: u32) {
    out.extend([0x80, pt]);
    out.extend(sequence.to_be_bytes());
    out.extend(timestamp.to_be_bytes());
    out.extend([0; 4]);
}

#[allow(clippy::too_many_arguments)] // Channels of one session, owned by `start`.
pub(super) fn send_audio(
    socket: UdpSocket,
    ping: &Ping,
    priority: bool,
    mut encoder: AudioEncoder,
    mut source: Receiver<PcmFrame>,
    gate: &MediaGate,
    stop: &AtomicBool,
    metrics: &AudioMetrics,
) -> Result<()> {
    if !connect_media(&socket, ping, gate, stop, None)? {
        return Ok(());
    }
    let _priority = crate::priority::mark_if(priority, &socket, crate::priority::Traffic::Audio);
    let packet_time = Duration::from_millis(encoder.duration_ms.into());
    let channels = encoder.channels;
    let mut pcm = vec![0.; encoder.duration_ms as usize * 48 * channels];
    // WASAPI commonly supplies 10 ms at once while Moonlight requests 5 ms.
    // The capture sample clock drives real audio. Only missing input needs a timer.
    let stall_grace = Duration::from_millis(30).max(packet_time * 2);
    let capacity = (48 * channels * 40).max(pcm.len() * 4);
    let mut queue = VecDeque::with_capacity(capacity);
    let mut deadline = Instant::now() + stall_grace;
    while !stop.load(Ordering::Acquire) {
        if queue.len() < pcm.len() {
            match source.recv_deadline(deadline) {
                Ok(chunk) => {
                    ensure!(
                        chunk.samples.len().is_multiple_of(channels),
                        "incomplete PCM channel frame"
                    );
                    queue.extend(chunk.samples);
                    // Drain arrivals together before dropping the oldest backlog.
                    for chunk in source.try_iter().take(8) {
                        ensure!(
                            chunk.samples.len().is_multiple_of(channels),
                            "incomplete PCM channel frame"
                        );
                        queue.extend(chunk.samples);
                    }
                    let excess = queue.len().saturating_sub(capacity);
                    if excess > 0 {
                        queue.drain(..excess);
                        metrics.discard_frames(excess / channels);
                    }
                    continue;
                }
                // WASAPI can disappear when a render endpoint is unplugged.
                // Preserve the video session and advance the audio clock with silence.
                Err(RecvTimeoutError::Disconnected) => {
                    source = crossbeam_channel::never();
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        let used = pcm.len().min(queue.len());
        pcm[used..].fill(0.);
        if used < pcm.len() {
            metrics
                .silence_frames
                .fetch_add(((pcm.len() - used) / channels) as u64, Ordering::Relaxed);
        }
        for (dst, src) in pcm.iter_mut().zip(queue.drain(..used)) {
            *dst = src;
        }
        encoder.encode(&pcm, |wire| match socket.send(wire) {
            Ok(_) => Ok(()),
            Err(error) if transient_udp(&error) => Ok(()),
            Err(error) => Err(error.into()),
        })?;
        let now = Instant::now();
        deadline = if used == pcm.len() {
            now + stall_grace
        } else {
            // Preserve cadence across ordinary timer jitter. Bound catch-up after a long stall.
            (deadline + packet_time).max(now - packet_time)
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests;
