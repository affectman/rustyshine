//! Plays the client's microphone into a chosen output device.
//!
//! Rustyshine ships no virtual microphone driver. Pointing this at the input side of
//! a virtual cable (for example "CABLE Input") makes the voice appear to applications
//! as that cable's recording device.
use super::Apartment;
use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use wasapi::*;

const RATE: usize = 48_000;
/// Jitter buffer target before playback starts or resumes after an underrun.
const PREBUFFER: usize = RATE * 40 / 1000;
/// Above this the oldest audio is dropped so latency cannot grow.
const MAX_BUFFER: usize = RATE * 120 / 1000;
/// Packet loss concealment covers at most this many missing packets.
const MAX_CONCEALED: u16 = 3;

pub(in crate::platform::windows) struct Microphone {
    decoder: opus::Decoder,
    next: Option<u16>,
    samples: Arc<Mutex<Jitter>>,
    scratch: Vec<f32>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

#[derive(Default)]
struct Jitter {
    queue: VecDeque<f32>,
    playing: bool,
}

impl Jitter {
    fn extend(&mut self, samples: &[f32]) {
        self.queue.extend(samples);
        if self.queue.len() > MAX_BUFFER {
            let excess = self.queue.len() - PREBUFFER;
            self.queue.drain(..excess);
        }
    }
    /// Fill `out` with mono samples; silence while prebuffering or after an underrun.
    fn take(&mut self, out: &mut [f32]) {
        if !self.playing && self.queue.len() >= PREBUFFER {
            self.playing = true;
        }
        if !self.playing {
            out.fill(0.0);
            return;
        }
        let available = self.queue.len().min(out.len());
        for (slot, sample) in out.iter_mut().zip(self.queue.drain(..available)) {
            *slot = sample;
        }
        if available < out.len() {
            out[available..].fill(0.0);
            self.playing = false;
        }
    }
}

impl Microphone {
    pub(in crate::platform::windows) fn open(output: &str) -> Result<Self> {
        let output = output.to_owned();
        Self::open_with(Duration::from_secs(5), move |samples, stop, ready| {
            render(&output, samples, stop, ready)
        })
    }

    fn open_with(
        timeout: Duration,
        playback: impl FnOnce(
            &Mutex<Jitter>,
            &AtomicBool,
            &std::sync::mpsc::Sender<std::result::Result<(), String>>,
        ) -> Result<()>
        + Send
        + 'static,
    ) -> Result<Self> {
        let decoder = opus::Decoder::new(RATE as u32, opus::Channels::Mono)?;
        let samples = Arc::new(Mutex::new(Jitter::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let worker = {
            let samples = samples.clone();
            let stop = stop.clone();
            thread::Builder::new()
                .name("client-microphone".into())
                .spawn(move || {
                    if let Err(error) = playback(&samples, &stop, &ready_tx) {
                        let _ = ready_tx.send(Err(format!("{error:#}")));
                        tracing::warn!("Воспроизведение микрофона клиента: {error:#}");
                    }
                })?
        };
        ready
            .recv_timeout(timeout)
            .inspect_err(|_| stop.store(true, Ordering::Release))
            .context("Устройство для микрофона не ответило")?
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            decoder,
            next: None,
            samples,
            scratch: vec![0.0; RATE / 1000 * 120],
            stop,
            worker: Some(worker),
        })
    }

    /// Decode one packet. Missing packets before it are concealed.
    pub(in crate::platform::windows) fn push(&mut self, sequence: u16, opus: &[u8]) {
        let gap = self.next.map_or(0, |next| sequence.wrapping_sub(next));
        if gap >= 0x8000 {
            return; // late or duplicate
        }
        let mut jitter = self.samples.lock().unwrap();
        let prior = self.decoder.get_last_packet_duration().unwrap_or_default() as usize;
        for _ in 0..gap.min(MAX_CONCEALED) {
            if prior > 0
                && prior <= self.scratch.len()
                && let Ok(n) = self
                    .decoder
                    .decode_float(&[], &mut self.scratch[..prior], false)
            {
                jitter.extend(&self.scratch[..n]);
            }
        }
        match self.decoder.decode_float(opus, &mut self.scratch, false) {
            Ok(n) => jitter.extend(&self.scratch[..n]),
            Err(error) => tracing::debug!("Opus микрофона: {error}"),
        }
        self.next = Some(sequence.wrapping_add(1));
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn render(
    output: &str,
    samples: &Mutex<Jitter>,
    stop: &AtomicBool,
    ready: &std::sync::mpsc::Sender<std::result::Result<(), String>>,
) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let device = Device::from_immdevice(super::endpoint_by_id(output)?)?;
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, &SampleType::Float, RATE, 2, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 200_000,
    };
    client.initialize_client(&format, &Direction::Render, &mode)?;
    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    client.start_stream()?;
    if ready.send(Ok(())).is_err() {
        client.stop_stream()?;
        return Ok(());
    }
    let mut mono = Vec::new();
    let mut bytes = Vec::new();
    while !stop.load(Ordering::Acquire) {
        if event.wait_for_event(100).is_err() {
            continue;
        }
        let frames = client.get_available_space_in_frames()? as usize;
        if frames == 0 {
            continue;
        }
        mono.resize(frames, 0.0);
        samples.lock().unwrap().take(&mut mono);
        bytes.clear();
        for sample in &mono {
            let le = sample.to_le_bytes();
            bytes.extend_from_slice(&le);
            bytes.extend_from_slice(&le);
        }
        render.write_to_device(frames, &bytes, None)?;
    }
    client.stop_stream()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_endpoint_observes_startup_cancellation() {
        let (finish, delayed) = std::sync::mpsc::channel();
        let (observed, result) = std::sync::mpsc::channel();
        let opened = Microphone::open_with(Duration::from_millis(20), move |_, stop, ready| {
            delayed.recv()?;
            observed.send(stop.load(Ordering::Acquire) && ready.send(Ok(())).is_err())?;
            Ok(())
        });
        assert!(opened.is_err());
        finish.send(()).unwrap();
        assert!(result.recv_timeout(Duration::from_secs(2)).unwrap());
    }

    #[test]
    fn one_lost_twenty_ms_packet_adds_exactly_960_samples() -> Result<()> {
        let mut mic = Microphone::open_with(Duration::from_secs(2), |_, _, ready| {
            ready.send(Ok(()))?;
            Ok(())
        })?;
        let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip)?;
        let mut data = [0; 4000];
        let bytes = encoder.encode_float(&[0.1; 960], &mut data)?;
        mic.push(1, &data[..bytes]);
        mic.push(3, &data[..bytes]);
        assert_eq!(mic.samples.lock().unwrap().queue.len(), 3 * 960);
        Ok(())
    }

    #[test]
    fn jitter_buffer_prebuffers_bounds_latency_and_rebuffers_after_underrun() {
        let mut jitter = Jitter::default();
        let mut out = vec![1.0; 480];
        jitter.extend(&vec![0.5; PREBUFFER - 1]);
        jitter.take(&mut out);
        assert!(out.iter().all(|&s| s == 0.0), "still prebuffering");
        jitter.extend(&[0.5]);
        jitter.take(&mut out);
        assert!(out.iter().all(|&s| s == 0.5));
        jitter.extend(&vec![0.25; MAX_BUFFER * 2]);
        assert_eq!(
            jitter.queue.len(),
            PREBUFFER,
            "latency is cut back to the target"
        );
        let mut long = vec![1.0; PREBUFFER + 10];
        jitter.take(&mut long);
        assert!(long[PREBUFFER..].iter().all(|&s| s == 0.0));
        assert!(!jitter.playing, "an underrun waits for the prebuffer again");
    }
}
