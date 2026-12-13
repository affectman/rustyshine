use super::*;
use crate::media::tests::{audio_options, ping, started_media_gate};
use anyhow::Context;
use aws_lc_rs::cipher::{DecryptionContext, PaddedBlockDecryptingKey};
use crossbeam_channel::bounded;
use std::{net::Ipv4Addr, sync::Arc, thread};

fn audio_ping(options: &Options) -> Ping {
    Ping {
        ip: options.peer,
        payload: Some(options.audio_ping),
    }
}

#[test]
fn audio_encryption_matches_an_independent_vector() -> Result<()> {
    // The key, IV and first block of NIST SP 800-38A F.2.1; OpenSSL `enc -aes-128-cbc`
    // gave the padded second block.
    let key = hex::decode("2b7e151628aed2a6abf7158809cf4f3c")?;
    let key = EncryptingKey::cbc(UnboundCipherKey::new(&AES_128, &key)?)?;
    let iv = std::array::from_fn(|i| i as u8);
    let clear = hex::decode("6bc1bee22e409f96e93d7e117393172aae2d8a57")?;
    let mut payload = [0; 64];
    payload[..clear.len()].copy_from_slice(&clear);
    let len = seal_audio(&key, iv, &mut payload, clear.len())?;
    assert_eq!(
        hex::encode(&payload[..len]),
        "7649abac8119b246cee98e9b12e9197d2e013f890472d82217b17f45f6e7f539"
    );
    // A payload that fills the buffer has no room for its padding.
    assert!(seal_audio(&key, iv, &mut payload, 64).is_err());
    Ok(())
}

#[test]
fn surround_opus_preserves_a_distinct_tone_in_each_channel() -> Result<()> {
    const SAMPLES: usize = 480;
    let phase =
        |sample: usize, frequency: f32| std::f32::consts::TAU * sample as f32 * frequency / 48_000.;
    for (layout, canonical, streams, coupled, mapping) in [
        (
            AudioLayout::Surround51,
            false,
            4,
            2,
            &[0, 1, 4, 5, 2, 3][..],
        ),
        (AudioLayout::Surround51, true, 4, 2, &[0, 1, 2, 3, 4, 5][..]),
        (
            AudioLayout::Surround71,
            false,
            5,
            3,
            &[0, 1, 6, 7, 2, 3, 4, 5][..],
        ),
        (
            AudioLayout::Surround71,
            true,
            5,
            3,
            &[0, 1, 2, 3, 4, 5, 6, 7][..],
        ),
    ] {
        let channels = layout.channels();
        let tones: Vec<_> = (0..channels)
            .map(|channel| 200. + 100. * channel as f32)
            .collect();
        let mut options = audio_options(false);
        options.audio_ms = 10;
        options.audio_layout = layout;
        options.canonical_audio = canonical;
        let mut encoder = AudioEncoder::new(&options)?;
        let mut decoder = opus::MSDecoder::new(48_000, streams, coupled, mapping)?;
        let mut decoded = vec![0.; SAMPLES * channels];
        let mut signal = Vec::new();
        for packet in 0..12 {
            let pcm: Vec<_> = (0..SAMPLES * channels)
                .map(|index| {
                    0.2 * phase(packet * SAMPLES + index / channels, tones[index % channels]).sin()
                })
                .collect();
            encoder.encode(&pcm, |packet| {
                if packet[1] == 97 {
                    assert_eq!(
                        decoder.decode_float(&packet[12..], &mut decoded, false)?,
                        SAMPLES
                    );
                    signal.extend_from_slice(&decoded);
                }
                Ok(())
            })?;
        }
        for (channel, &expected) in tones.iter().enumerate() {
            let amplitude = |frequency| {
                let (real, imag) = signal
                    .chunks_exact(channels)
                    .skip(2 * SAMPLES)
                    .enumerate()
                    .fold((0., 0.), |(real, imag), (index, frame)| {
                        let (sin, cos) = phase(index, frequency).sin_cos();
                        (real + frame[channel] * cos, imag + frame[channel] * sin)
                    });
                real.hypot(imag)
            };
            let peak = amplitude(expected);
            assert!(
                peak > 100.
                    && tones
                        .iter()
                        .copied()
                        .filter(|&frequency| frequency != expected)
                        .all(|frequency| amplitude(frequency) < peak * 0.2),
                "{layout:?} canonical={canonical} channel={channel} peak={peak}"
            );
        }
    }
    Ok(())
}

#[test]
fn audio_preserves_batched_pcm_and_rtp_clock_for_all_packet_durations() -> Result<()> {
    for duration in [5, 10, 20] {
        let mut options = audio_options(false);
        options.audio_ms = duration;
        let mut reference = AudioEncoder::new(&options)?;
        let encoder = AudioEncoder::new(&options)?;
        let samples: Vec<_> = (0..1920)
            .flat_map(|n| {
                [443., 769.].map(|hz| 0.35 * (n as f32 * hz * std::f32::consts::TAU / 48000.).sin())
            })
            .collect();
        let mut expected = Vec::new();
        for block in samples.chunks_exact(duration as usize * 96) {
            reference.encode(block, |packet| {
                expected.push(packet.to_vec());
                Ok(())
            })?;
        }
        let (tx, rx) = bounded(8);
        for block in samples.as_chunks::<960>().0 {
            tx.send(PcmFrame {
                samples: block.to_vec(),
            })
            .unwrap();
        }
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        client.connect(udp.local_addr()?)?;
        client.send(&ping(options.audio_ping))?;
        let gate = started_media_gate();
        let stop = AtomicBool::new(false);
        let stats = AudioMetrics::default();
        thread::scope(|scope| -> Result<()> {
            let (gate, stop, stats) = (&gate, &stop, &stats);
            let endpoint = audio_ping(&options);
            let sender = scope
                .spawn(move || send_audio(udp, &endpoint, false, encoder, rx, gate, stop, stats));
            let mut buf = [0; 1500];
            // UDP can reorder a burst on Windows loopback. Match every data
            // and parity packet, including its sequence, timestamp and payload.
            let result = (0..expected.len()).try_for_each(|_| -> Result<()> {
                let size = client.recv(&mut buf)?;
                let index = expected
                    .iter()
                    .position(|wire| *wire == buf[..size])
                    .with_context(|| {
                        format!(
                            "unexpected Opus packet at {duration} ms: {:x?}",
                            &buf[..size.min(12)]
                        )
                    })?;
                expected.swap_remove(index);
                Ok(())
            });
            stop.store(true, Ordering::Release);
            drop(tx);
            sender.join().unwrap()?;
            result
        })?;
        assert_eq!(stats.discarded_frames.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[test]
fn sends_silence_through_capture_stalls_and_disconnects() -> Result<()> {
    let options = audio_options(false);
    let encoder = AudioEncoder::new(&options)?;
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    client.set_read_timeout(Some(Duration::from_secs(2)))?;
    client.connect(udp.local_addr()?)?;
    client.send(&ping(options.audio_ping))?;
    let (producer, source) = bounded(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = thread::spawn(move || {
        send_audio(
            udp,
            &audio_ping(&options),
            false,
            encoder,
            source,
            &started_media_gate(),
            &worker_stop,
            &AudioMetrics::default(),
        )
    });
    let mut decoder = opus::Decoder::new(48000, opus::Channels::Stereo)?;
    let mut receive_silence = |sequence: u16| -> Result<()> {
        let mut packet = [0; 1500];
        let size = client.recv(&mut packet)?;
        ensure!(size > 12 && packet[1] == 97, "expected Opus data");
        ensure!(
            packet[2..4] == sequence.to_be_bytes(),
            "unexpected sequence"
        );
        ensure!(
            packet[4..8] == (u32::from(sequence) * 5).to_be_bytes(),
            "unexpected audio clock"
        );
        let mut decoded = [0.; 480];
        ensure!(
            decoder.decode_float(&packet[12..size], &mut decoded, false)? == 240,
            "invalid Opus frame duration"
        );
        ensure!(decoded.iter().all(|x| x.abs() < 0.001), "expected silence");
        Ok(())
    };
    let result = receive_silence(0).and_then(|()| {
        drop(producer);
        receive_silence(1)?;
        receive_silence(2)
    });
    stop.store(true, Ordering::Release);
    worker.join().expect("audio sender panicked")?;
    result
}

#[test]
fn stereo_fec_protects_ciphertext_and_headers_use_audio_milliseconds() {
    let settings = audio_options(true);
    let mut enc = AudioEncoder::new(&settings).unwrap();
    let pcm: Vec<f32> = (0..240)
        .flat_map(|i| {
            let sample = (i as f32 * std::f32::consts::TAU / 48.0).sin() * 0.3;
            [sample, sample]
        })
        .collect();
    let mut packets = Vec::new();
    for _ in 0..4 {
        enc.encode(&pcm, |p| {
            packets.push(p.to_vec());
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(packets.len(), 6);
    let mut dec = opus::Decoder::new(48000, opus::Channels::Stereo).unwrap();
    for (i, p) in packets[..4].iter().enumerate() {
        assert_eq!(p[1], 97);
        assert_eq!(
            u32::from_be_bytes(p[4..8].try_into().unwrap()),
            i as u32 * 5
        );
        let mut data = p[12..].to_vec();
        let mut iv = [0; 16];
        iv[..4].copy_from_slice(&settings.key_id.wrapping_add(i as u32).to_be_bytes());
        let key = UnboundCipherKey::new(&AES_128, &settings.key).unwrap();
        let clear = PaddedBlockDecryptingKey::cbc_pkcs7(key)
            .unwrap()
            .decrypt(&mut data, DecryptionContext::Iv128(iv.into()))
            .unwrap();
        let mut decoded = vec![0.; 480];
        assert_eq!(dec.decode_float(clear, &mut decoded, false).unwrap(), 240);
        if i > 0 {
            assert!(decoded.iter().any(|s| s.abs() > 0.1));
        }
    }
    for (index, p) in packets[4..].iter().enumerate() {
        assert_eq!(p[1], 127);
        assert_eq!(p[12], index as u8);
        assert_eq!(p[13], 97);
        assert_eq!(&p[14..24], &[0; 10]);
        let mut expected = vec![0; packets[0].len() - 12];
        for (c, d) in packets[..4].iter().enumerate() {
            fec::accumulate(&mut expected, &d[12..], fec::AUDIO[index][c]);
        }
        assert_eq!(&p[24..], expected);
    }
}
