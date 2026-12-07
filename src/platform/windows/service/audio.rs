use super::{
    PipeKind, Role, accept_pipe, check_capture_desktop, connect_pipe, display, receive, send,
    sound, source,
};
use crate::platform::StreamIo;
use anyhow::{Result, bail, ensure};
use rustyshine_protocol::seam::AudioLayout;
use std::{
    fs::File,
    io::{Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const IDLE: u8 = 0;
const OPENED: u8 = 1;
pub(super) const PCM: u8 = 2;
const ERROR: u8 = 3;
const REOPEN: u8 = 4;

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CaptureRequest {
    Stereo(String, bool),
    Surround(String, bool, AudioLayout),
}

fn write_event(file: &mut File, kind: u8, bytes: &[u8]) -> Result<()> {
    let mut header = [kind; 5];
    header[1..].copy_from_slice(&u32::try_from(bytes.len())?.to_le_bytes());
    file.write_all(&header)?;
    file.write_all(bytes)?;
    Ok(())
}

fn capture(file: &mut File) -> Result<()> {
    let (endpoint, play_audio_on_host, layout) = match receive(file)? {
        CaptureRequest::Stereo(endpoint, local) => (endpoint, local, AudioLayout::Stereo),
        CaptureRequest::Surround(endpoint, local, layout) => (endpoint, local, layout),
    };
    display::require_local_console()?;
    check_capture_desktop()?;
    sound::capture(
        &endpoint,
        play_audio_on_host,
        layout,
        || Ok(true),
        |event| {
            // The broker may retire this desktop while WASAPI is waiting for samples.
            display::require_local_console()?;
            check_capture_desktop()?;
            match event {
                sound::CaptureEvent::Opened(name) => write_event(file, OPENED, name.as_bytes()),
                sound::CaptureEvent::Pcm(bytes) => write_event(file, PCM, bytes),
                sound::CaptureEvent::Idle => write_event(file, IDLE, &[]),
            }
        },
    )?;
    write_event(file, REOPEN, &[])
}

// Only the owner worker starts this listener. Closing the reading end also
// cancels an idle WASAPI capture on its next heartbeat.
pub(super) fn serve() {
    sound::start_playback_recovery();
    loop {
        if super::native::capture_retired() {
            break;
        }
        let Ok(mut file) = accept_pipe(PipeKind::Audio) else {
            if super::native::capture_retired() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        if let Err(error) = capture(&mut file) {
            let _ = write_event(&mut file, ERROR, format!("{error:#}").as_bytes());
        }
    }
}

pub(super) fn read_event(file: &mut File, bytes: &mut Vec<u8>) -> Result<u8> {
    let mut header = [0; 5];
    file.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header[1..].try_into()?) as usize;
    ensure!(size <= 1024 * 1024, "Audio IPC message too large");
    bytes.resize(size, 0);
    file.read_exact(bytes)?;
    Ok(header[0])
}

fn read_stream(io: &StreamIo, pid: u32, endpoint: &str, stop: &AtomicBool) -> Result<()> {
    let mut file = connect_pipe(pid, PipeKind::Audio)?;
    if io.audio_layout == AudioLayout::Stereo {
        send(&mut file, &(endpoint, io.play_audio_on_host))?;
    } else {
        send(
            &mut file,
            &(endpoint, io.play_audio_on_host, io.audio_layout),
        )?;
    }
    let mut bytes = Vec::new();
    loop {
        let kind = read_event(&mut file, &mut bytes)?;
        if stop.load(Ordering::Acquire)
            || source() != (pid, Role::Owner)
            || io.audio_settings.current() != endpoint
        {
            return Ok(());
        }
        match kind {
            PCM if bytes
                .len()
                .is_multiple_of(io.audio_layout.channels() * size_of::<f32>()) =>
            {
                sound::forward_pcm(&bytes, &io.audio, &io.audio_metrics, io.audio_layout)
            }
            OPENED => io
                .control
                .audio_capture(Some(std::str::from_utf8(&bytes)?.to_owned()), None),
            ERROR => bail!("{}", std::str::from_utf8(&bytes)?),
            IDLE if bytes.is_empty() => (),
            REOPEN if bytes.is_empty() => return Ok(()),
            _ => bail!("Invalid audio IPC message"),
        }
    }
}

pub(super) fn stream(io: &StreamIo, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        let (pid, role) = source();
        if pid == 0 || role != Role::Owner {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let endpoint = io.audio_settings.current();
        let result = read_stream(io, pid, &endpoint, stop);
        let error = if !stop.load(Ordering::Acquire) && source() == (pid, Role::Owner) {
            result.err().map(|e| format!("{e:#}"))
        } else {
            None
        };
        let retry = error.is_some();
        io.control.audio_capture(None, error);
        if retry {
            thread::sleep(Duration::from_millis(250));
        }
    }
}
