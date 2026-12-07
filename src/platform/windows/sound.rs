#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
pub(super) mod cable;
pub(super) mod microphone;
mod playback;
pub(crate) use playback::start_playback_recovery;

use anyhow::{Context, Result, ensure};
use crossbeam_channel::Sender;
use rustyshine_protocol::seam::{AudioLayout, AudioMetrics, PcmFrame};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use wasapi::*;
use windows::{
    Win32::{
        Media::Audio::{IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator},
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::HSTRING,
};

pub(super) fn endpoint_by_id(id: &str) -> Result<IMMDevice> {
    // Keep the UTF-16 device ID alive through the call to GetDevice.
    let id = HSTRING::from(id);
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        Ok(enumerator.GetDevice(&id)?)
    }
}

pub(super) struct Apartment;
impl Apartment {
    pub(super) fn enter() -> Result<Self> {
        initialize_mta().ok()?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        deinitialize()
    }
}
pub fn outputs() -> Result<(Vec<super::DeviceOption>, String)> {
    let _com = Apartment::enter()?;
    let devices = DeviceEnumerator::new()?;
    let collection = devices.get_device_collection(&Direction::Render)?;
    let mut outputs = Vec::new();
    for device in &collection {
        let device = device?;
        outputs.push(super::DeviceOption {
            id: device.get_id()?,
            name: device.get_friendlyname()?,
        });
    }
    let default = devices
        .get_default_device(&Direction::Render)
        .and_then(|d| d.get_friendlyname())
        .unwrap_or_default();
    Ok((outputs, default))
}

pub enum CaptureEvent<'a> {
    Opened(String),
    Pcm(&'a [u8]),
    Idle,
}

fn selected_output(enumerator: &DeviceEnumerator, selected: &str) -> Result<Device> {
    if selected.is_empty() {
        Ok(enumerator
            .get_default_device(&Direction::Render)
            .context("Не удалось открыть устройство вывода по умолчанию")?)
    } else {
        let endpoint = endpoint_by_id(selected)
            .context("Выбранный аудиовыход недоступен, проверьте настройки звука")?;
        Ok(Device::from_immdevice(endpoint)?)
    }
}

fn layout_for_mix(mix: &WaveFormat) -> AudioLayout {
    match (mix.get_nchannels(), mix.get_dwchannelmask()) {
        (8, 0x63f) => AudioLayout::Surround71,
        (6, 0x3f | 0x60f) => AudioLayout::Surround51,
        _ => AudioLayout::Stereo,
    }
}

pub(super) fn supported_layout(selected: &str) -> Result<AudioLayout> {
    let _apartment = Apartment::enter()?;
    let enumerator = DeviceEnumerator::new()?;
    let device = selected_output(&enumerator, selected)?;
    Ok(layout_for_mix(&device.get_iaudioclient()?.get_mixformat()?))
}

pub fn follow_output(
    selected: impl Fn() -> String,
    play_audio_on_host: bool,
    layout: AudioLayout,
    stop: &AtomicBool,
    mut samples: impl FnMut(&[u8]),
    mut status: impl FnMut(Option<String>, Option<String>),
) {
    while !stop.load(Ordering::Acquire) {
        let endpoint = selected();
        let running = || !stop.load(Ordering::Acquire) && selected() == endpoint;
        let result = capture(
            &endpoint,
            play_audio_on_host,
            layout,
            || Ok(running()),
            |event| {
                match event {
                    CaptureEvent::Opened(name) => status(Some(name), None),
                    CaptureEvent::Pcm(bytes) => samples(bytes),
                    CaptureEvent::Idle => (),
                }
                Ok(())
            },
        );
        status(None, result.as_ref().err().map(|e| format!("{e:#}")));
        if result.is_err() {
            for _ in 0..10 {
                if !running() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

pub fn forward_pcm(
    bytes: &[u8],
    tx: &Sender<PcmFrame>,
    metrics: &AudioMetrics,
    layout: AudioLayout,
) {
    metrics.offer_channels(tx, bytes.len() / 4, layout, || {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect()
    });
}

/// Synchronously consume each WASAPI packet while its scratch buffer is valid.
pub fn capture(
    selected: &str,
    play_audio_on_host: bool,
    layout: AudioLayout,
    mut keep_running: impl FnMut() -> Result<bool>,
    mut emit: impl FnMut(CaptureEvent<'_>) -> Result<()>,
) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let _audio_task = super::scheduling::raise_audio();
    let enumerator = DeviceEnumerator::new()?;
    let default_device = || enumerator.get_default_device(&Direction::Render);
    let device = selected_output(&enumerator, selected)?;
    let endpoint = device.get_id()?;
    let mut client = device.get_iaudioclient()?;
    let mask = if layout == AudioLayout::Stereo {
        None
    } else {
        let mix = client.get_mixformat()?;
        let available = layout_for_mix(&mix);
        ensure!(
            available >= layout,
            "Selected audio output does not support {} channels",
            layout.channels()
        );
        Some(if available == layout {
            mix.get_dwchannelmask()
        } else {
            layout.mask()
        })
    };
    let frame_bytes = layout.channels() * size_of::<f32>();
    let format = WaveFormat::new(32, 32, &SampleType::Float, 48000, layout.channels(), mask);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 100_000,
    };
    client.initialize_client(&format, &Direction::Capture, &mode)?;
    let event = client.set_get_eventhandle()?;
    let mut buf = vec![0u8; client.get_buffer_size()? as usize * frame_bytes];
    let capture = client.get_audiocaptureclient()?;
    let _mute = if play_audio_on_host {
        // This endpoint may have been unplugged when the previous stream ended.
        playback::recover_playback();
        None
    } else {
        Some(
            playback::MuteGuard::acquire(&endpoint)
                .context("Не удалось отключить локальное воспроизведение")?,
        )
    };
    client.start_stream()?;
    emit(CaptureEvent::Opened(
        device
            .get_friendlyname()
            .unwrap_or_else(|_| endpoint.clone()),
    ))?;
    let mut last_event = Instant::now();
    let mut next_device_check = Instant::now() + Duration::from_secs(1);
    while keep_running()? {
        let now = Instant::now();
        if now >= next_device_check {
            if selected.is_empty() && default_device()?.get_id()? != endpoint {
                break;
            }
            next_device_check = now + Duration::from_secs(1);
        }
        // The wasapi wrapper also reports WAIT_FAILED as EventTimeout. A failed
        // wait returns immediately, whereas a quiet but valid endpoint sleeps.
        if let Err(e) = event.wait_for_event(100)
            && (!matches!(e, WasapiError::EventTimeout)
                || now.elapsed() < Duration::from_millis(50))
        {
            return Err(e).context("Ошибка ожидания WASAPI");
        }
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let (frames, info) = capture.read_from_device(&mut buf)?;
            if frames == 0 {
                break;
            }
            if !keep_running()? {
                break;
            }
            let bytes = &mut buf[..frames as usize * frame_bytes];
            if info.flags.silent {
                bytes.fill(0);
            }
            emit(CaptureEvent::Pcm(bytes))?;
            last_event = Instant::now();
        }
        if last_event.elapsed() >= Duration::from_millis(100) {
            emit(CaptureEvent::Idle)?;
            last_event = Instant::now();
        }
    }
    client.stop_stream()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::ensure;

    #[test]
    fn capability_uses_native_speaker_layout_and_rejects_other_masks() {
        for (channels, mask, expected) in [
            (2, 0x03, AudioLayout::Stereo),
            (6, 0x3f, AudioLayout::Surround51),
            (6, 0x60f, AudioLayout::Surround51),
            (8, 0x63f, AudioLayout::Surround71),
            (8, 0xff, AudioLayout::Stereo),
        ] {
            let mix = WaveFormat::new(32, 32, &SampleType::Float, 48_000, channels, Some(mask));
            assert_eq!(layout_for_mix(&mix), expected);
        }
    }

    #[test]
    #[ignore = "briefly mutes a Windows render endpoint and checks its WASAPI loopback"]
    fn muted_output_still_captures_tone_and_restores_previous_mute() -> Result<()> {
        use std::cell::Cell;
        let _com = Apartment::enter()?;
        let devices = DeviceEnumerator::new()?;
        let device = match std::env::var("RUSTYSHINE_TEST_AUDIO_A") {
            Ok(name) => (&devices.get_device_collection(&Direction::Render)?)
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .find(|d| d.get_friendlyname().is_ok_and(|n| n.contains(&name)))
                .context("Test endpoint unavailable")?,
            Err(_) => devices.get_default_device(&Direction::Render)?,
        };
        let endpoint = device.get_id()?;
        let control = playback::volume(&endpoint)?;
        let muted = || unsafe { control.GetMute().map(|m| m.as_bool()) };
        let original = muted()?;
        let level = unsafe { control.GetMasterVolumeLevelScalar()? };
        let mut render = device.get_iaudioclient()?;
        let format = WaveFormat::new(32, 32, &SampleType::Float, 48_000, 2, None);
        render.initialize_client(
            &format,
            &Direction::Render,
            &StreamMode::PollingShared {
                autoconvert: true,
                buffer_duration_hns: 400_000,
            },
        )?;
        let writer = render.get_audiorenderclient()?;
        let frames = render.get_buffer_size()? as usize;
        let mut tone = Vec::with_capacity(frames * 8);
        for i in 0..frames {
            let sample = (0.15 * (std::f32::consts::TAU * i as f32 / 48.).sin()).to_le_bytes();
            tone.extend(sample);
            tone.extend(sample);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let matched = Cell::new(false);
        capture(
            &endpoint,
            false,
            AudioLayout::Stereo,
            || {
                if matched.get() || Instant::now() >= deadline {
                    render.stop_stream()?;
                    return Ok(false);
                }
                Ok(true)
            },
            |event| {
                match event {
                    CaptureEvent::Opened(_) => {
                        ensure!(muted()?, "Physical output is still enabled");
                        writer.write_to_device(frames, &tone, None)?;
                        render.start_stream()?;
                    }
                    CaptureEvent::Pcm(bytes) => {
                        let samples = bytes.as_chunks::<8>().0;
                        // Match the 1 kHz tone in both quadratures, independent of packet phase.
                        let (mut re, mut im) = (0., 0.);
                        for (i, frame) in samples.iter().enumerate() {
                            let x = f32::from_le_bytes(frame[..4].try_into()?);
                            let phase = std::f32::consts::TAU * i as f32 / 48.;
                            re += x * phase.cos();
                            im += x * phase.sin();
                        }
                        if samples.len() >= 96 && re.hypot(im) / samples.len() as f32 > 0.015 {
                            matched.set(true);
                        }
                    }
                    CaptureEvent::Idle => (),
                }
                Ok(())
            },
        )?;
        ensure!(
            muted()? == original,
            "Original mute setting was not restored"
        );
        ensure!(
            unsafe { control.GetMasterVolumeLevelScalar()? } == level,
            "Volume changed"
        );
        ensure!(matched.get(), "Control tone missing from muted loopback");
        Ok(())
    }

    #[test]
    #[ignore = "requires two active Windows playback endpoints"]
    fn switches_live_capture_and_recovers_from_an_unavailable_endpoint() -> Result<()> {
        let (devices, _) = outputs()?;
        let choose = |variable: &str, fallback: usize| {
            if let Ok(search) = std::env::var(variable) {
                devices.iter().find(|device| device.name.contains(&search))
            } else {
                devices.get(fallback)
            }
            .context("Requested audio test endpoint unavailable")
        };
        let a = choose("RUSTYSHINE_TEST_AUDIO_A", 0)?;
        let b = choose("RUSTYSHINE_TEST_AUDIO_B", 1)?;
        ensure!(a.id != b.id, "Select two distinct endpoints");
        let settings = std::sync::Mutex::new(crate::settings::Settings {
            audio_output: a.id.clone(),
            ..Default::default()
        });
        let stop = AtomicBool::new(false);
        let (tx, rx) = crossbeam_channel::unbounded();
        thread::scope(|scope| {
            scope.spawn(|| {
                follow_output(
                    || settings.lock().unwrap().audio_output.clone(),
                    true,
                    AudioLayout::Stereo,
                    &stop,
                    |_| {},
                    |name, error| {
                        if name.is_some() || error.is_some() {
                            let _ = tx.send((name, error));
                        }
                    },
                )
            });
            let result = (|| -> Result<()> {
                for target in [Some(a), Some(b), None, Some(a)] {
                    settings.lock().unwrap().audio_output = target
                        .map_or_else(|| "missing-test-endpoint".to_string(), |dev| dev.id.clone());
                    let (name, error) = rx.recv_timeout(Duration::from_secs(5))?;
                    if let Some(target) = target {
                        ensure!(
                            name.as_deref() == Some(target.name.as_str()) && error.is_none(),
                            "Expected {}, got {name:?}, {error:?}",
                            target.name
                        );
                    } else {
                        ensure!(
                            name.is_none() && error.is_some(),
                            "missing endpoint must be reported"
                        );
                    }
                }
                Ok(())
            })();
            stop.store(true, Ordering::Release);
            result
        })
    }
}
