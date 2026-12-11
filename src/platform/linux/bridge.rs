use super::helper_files;
use crate::platform::{StreamControl, StreamIo};
use anyhow::{Context, Result, anyhow, bail, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use rustyshine_protocol::seam::{AudioMetrics, EncodedFrame, PcmFrame};
use serde_json::{Value, json};
use std::{
    io::{BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

struct Destination {
    video: Sender<EncodedFrame>,
    audio: Sender<PcmFrame>,
    audio_metrics: Arc<AudioMetrics>,
    control: StreamControl,
    wait_for_keyframe: bool,
}

pub(super) struct Bridge {
    child: Child,
    commands: Option<Sender<Value>>,
    idr: Sender<()>,
    replies: Receiver<(u8, Vec<u8>)>,
    media: Arc<Mutex<Option<Destination>>>,
    reusable: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    _files: tempfile::TempDir,
}

/// A keyframe crosses the helper's stdout in one write instead of sixteen 64 KiB turns,
/// and an audio record waits less behind it. Beyond the system's limit it stays 64 KiB.
fn enlarge_pipe(stdout: &std::process::ChildStdout) {
    use std::os::fd::AsRawFd;
    // SAFETY: F_SETPIPE_SZ on a pipe this process owns; failure leaves it as it was.
    if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20) } < 0 {
        tracing::debug!(
            "The Linux helper pipe was not enlarged: {}",
            std::io::Error::last_os_error()
        );
    }
}

impl Bridge {
    pub fn open() -> Result<Self> {
        let files = helper_files()?;
        let mut command = Command::new("/usr/bin/python3");
        command.arg("-B").arg(files.path().join("desktop.py"));
        Self::spawn(command, files)
    }

    fn spawn(mut command: Command, files: tempfile::TempDir) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Could not start Python 3 for Linux capture")?;
        let mut input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        enlarge_pipe(&stdout);
        let mut output = BufReader::new(stdout);
        let (commands, rx) = bounded::<Value>(512);
        let (idr, pending_idr) = bounded(1);
        let (tx, replies) = bounded(16);
        let media = Arc::new(Mutex::new(None::<Destination>));
        let target = media.clone();
        let writer = thread::spawn(move || {
            loop {
                let command = crossbeam_channel::select! {
                    recv(pending_idr) -> request => match request {
                        Ok(()) => json!(["idr"]),
                        Err(_) => break,
                    },
                    recv(rx) -> command => match command {
                        Ok(value) => value,
                        Err(_) => break,
                    },
                };
                // One write per command, and everything queued behind it in the same
                // write: serde_json writes field by field, each a system call that can
                // wake the helper's reader.
                let mut batch = Vec::with_capacity(256);
                let mut quit = false;
                for command in std::iter::once(command).chain(rx.try_iter()) {
                    if serde_json::to_writer(&mut batch, &command).is_err() {
                        quit = true;
                        break;
                    }
                    batch.push(b'\n');
                    if command[0] == "quit" {
                        quit = true;
                        break;
                    }
                }
                if input.write_all(&batch).is_err() || quit {
                    break;
                }
            }
        });
        let recovery = idr.clone();
        let reusable = Arc::new(AtomicBool::new(true));
        let reader_reusable = reusable.clone();
        let reader = thread::spawn(move || {
            let result = read_records(&mut output, &tx, &target, &recovery);
            reader_reusable.store(false, Ordering::Release);
            let message = match result {
                Err(error) => format!("Linux capture: {error:#}"),
                Ok(()) => "Linux capture ended".to_owned(),
            };
            let _ = tx.try_send((b'E', message.as_bytes().to_vec()));
            let control = target.lock().unwrap().as_ref().map(|d| d.control.clone());
            if let Some(control) = control {
                control.fail(message);
            }
        });
        Ok(Self {
            child,
            commands: Some(commands),
            idr,
            replies,
            media,
            reusable,
            workers: vec![reader, writer],
            _files: files,
        })
    }

    pub fn attach(&self, io: &StreamIo) {
        *self.media.lock().unwrap() = Some(Destination {
            video: io.video.clone(),
            audio: io.audio.clone(),
            audio_metrics: io.audio_metrics.clone(),
            control: io.control.clone(),
            wait_for_keyframe: true,
        });
    }

    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    pub fn detach(&self) {
        self.media.lock().unwrap().take();
    }

    pub fn send(&self, value: Value) -> Result<()> {
        self.commands
            .as_ref()
            .context("Finished")?
            .try_send(value)
            .map_err(|_| anyhow!("The Linux command queue is unavailable"))
    }

    pub fn request_idr(&self) -> bool {
        queue_idr(&self.idr)
    }

    pub fn start_capture(&self, request: Value, cancelled: &AtomicBool) -> Result<String> {
        ensure!(!cancelled.load(Ordering::Acquire), "Connection ended");
        ensure!(
            self.is_reusable(),
            "Choose the display again in the host panel"
        );
        self.send(request)?;
        Ok(String::from_utf8(self.wait(
            b'S',
            Duration::from_secs(12),
            cancelled,
        )?)?)
    }

    pub fn is_reusable(&self) -> bool {
        self.reusable.load(Ordering::Acquire)
    }

    /// Reuse requires proof the helper stopped the preceding capture and released input.
    pub fn stop_capture(&self, timeout: Duration) -> Result<()> {
        let result = self
            .send(json!(["stop"]))
            .and_then(|()| self.wait(b'T', timeout, &AtomicBool::new(false)).map(drop));
        if result.is_err() {
            self.reusable.store(false, Ordering::Release);
        }
        result
    }

    pub fn wait(&self, tag: u8, limit: Duration, cancelled: &AtomicBool) -> Result<Vec<u8>> {
        let deadline = Instant::now() + limit;
        loop {
            ensure!(!cancelled.load(Ordering::Acquire), "Connection ended");
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Timed out waiting for the Linux desktop"
            );
            match self
                .replies
                .recv_timeout(remaining.min(Duration::from_millis(100)))
            {
                Ok((b'E', message)) => bail!("{}", String::from_utf8_lossy(&message)),
                Ok((found, data)) if found == tag => return Ok(data),
                Ok(_) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(_) => bail!("Linux capture ended"),
            }
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.detach();
        let _ = self.send(json!(["quit"]));
        self.commands.take();
        let deadline = Instant::now() + Duration::from_millis(700);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        for thread in self.workers.drain(..) {
            let _ = thread.join();
        }
    }
}

fn queue_idr(sender: &Sender<()>) -> bool {
    match sender.try_send(()) {
        Ok(()) | Err(crossbeam_channel::TrySendError::Full(())) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(())) => false,
    }
}

fn read_records(
    output: &mut impl Read,
    tx: &Sender<(u8, Vec<u8>)>,
    media: &Mutex<Option<Destination>>,
    idr: &Sender<()>,
) -> Result<()> {
    loop {
        let mut header = [0; 5];
        output.read_exact(&mut header)?;
        let length = u32::from_le_bytes(header[1..].try_into()?) as usize;
        ensure!(length <= 16 * 1024 * 1024, "Invalid frame size");
        if !matches!(header[0], b'V' | b'A') {
            ensure!(
                length <= 64 * 1024,
                "The capture helper's reply is too large"
            );
        }
        let mut timing = [0; 17];
        let size = if header[0] == b'V' {
            ensure!(length > timing.len(), "Incomplete video frame");
            output.read_exact(&mut timing)?;
            length - timing.len()
        } else {
            length
        };
        let mut bytes = vec![0; size];
        output.read_exact(&mut bytes)?;
        match header[0] {
            b'E' => bail!("{}", String::from_utf8_lossy(&bytes)),
            tag @ (b'R' | b'S' | b'T') => {
                tx.try_send((tag, bytes))
                    .map_err(|_| anyhow!("The capture helper's reply queue is unavailable"))?;
            }
            b'V' => {
                if let Some(d) = media.lock().unwrap().as_mut() {
                    let flags = timing[0];
                    let keyframe = flags & 1 != 0;
                    if d.wait_for_keyframe && !keyframe {
                        d.control
                            .telemetry
                            .production
                            .waiting_for_idr
                            .fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    let mut ts = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    // SAFETY: writes the time to a valid `timespec` on the stack.
                    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
                    ensure!(read == 0, "CLOCK_MONOTONIC");
                    let clock_ns = ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64;
                    let now = Instant::now();
                    let instant = |stamp| {
                        now.checked_sub(Duration::from_nanos(clock_ns.saturating_sub(stamp)))
                            .unwrap_or(now)
                    };
                    let frame = EncodedFrame {
                        capture_ts: instant(u64::from_le_bytes(timing[1..9].try_into()?)),
                        ready_ts: instant(u64::from_le_bytes(timing[9..].try_into()?)),
                        queued_ts: now,
                        desktop_updated: flags & 2 != 0,
                        is_key_frame: keyframe,
                        data: bytes,
                        present_lag: None,
                    };
                    match d.video.try_send(frame) {
                        Ok(()) => d.wait_for_keyframe = false,
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            d.wait_for_keyframe = true;
                            d.control
                                .telemetry
                                .production
                                .queue_drops
                                .fetch_add(1, Ordering::Relaxed);
                            queue_idr(idr);
                        }
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => {}
                    }
                }
            }
            b'A' => {
                ensure!(length.is_multiple_of(8), "Incomplete stereo sample");
                if let Some(d) = media.lock().unwrap().as_ref() {
                    d.audio_metrics.offer(&d.audio, size / 4, || {
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .copied()
                            .map(f32::from_le_bytes)
                            .collect()
                    });
                }
            }
            b'W' => {
                let control = media.lock().unwrap().as_ref().map(|d| d.control.clone());
                if let Some(control) = control {
                    control.audio_warning(
                        (length > 0).then(|| String::from_utf8_lossy(&bytes).into_owned()),
                    );
                }
            }
            _ => bail!("Unknown capture helper record"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::StreamScreen as _;

    #[test]
    fn recovery_requests_coalesce_until_the_writer_is_ready() {
        let (tx, rx) = bounded(1);
        assert!(queue_idr(&tx) && queue_idr(&tx));
        assert_eq!(rx.try_iter().count(), 1);
        assert!(queue_idr(&tx));
        assert!(rx.try_recv().is_ok());
        drop(rx);
        assert!(!queue_idr(&tx));
    }

    #[test]
    fn cancelled_start_releases_wait_for_an_unresponsive_helper() -> Result<()> {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "while read -r command; do :; done"]);
        let bridge = Bridge::spawn(command, tempfile::tempdir()?)?;
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                cancelled.store(true, Ordering::Release);
            });
            bridge.start_capture(json!(["start"]), &cancelled)
        });
        assert_eq!(result.unwrap_err().to_string(), "Connection ended");
        assert!(started.elapsed() < Duration::from_secs(3));
        Ok(())
    }

    #[test]
    fn unacknowledged_stop_requires_a_new_portal_bridge() -> Result<()> {
        use super::super::Screen;

        let mut command = Command::new("/bin/sh");
        command.args(["-c", "while read -r command; do :; done"]);
        let bridge = Arc::new(Bridge::spawn(command, tempfile::tempdir()?)?);
        assert!(bridge.is_reusable());
        assert!(bridge.stop_capture(Duration::from_millis(50)).is_err());
        assert!(!bridge.is_reusable());
        assert!(
            bridge
                .start_capture(json!(["start"]), &AtomicBool::new(false))
                .is_err()
        );
        let old = Arc::downgrade(&bridge);
        let mut screen = Screen {
            name: "previous selection".into(),
            bridge: Some(bridge),
        };
        let new = screen.reusable_bridge(|| {
            assert!(
                old.upgrade().is_none(),
                "drop the old portal before prompting"
            );
            let bridge = Arc::new(test_portal_bridge()?);
            Ok(Screen {
                name: "current selection".into(),
                bridge: Some(bridge),
            })
        })?;
        assert_eq!(
            new.start_capture(json!(["start"]), &AtomicBool::new(false))?,
            "test"
        );
        assert_eq!(screen.name(), "current selection");
        Ok(())
    }

    #[test]
    fn full_command_queue_invalidates_the_bridge_on_stop() -> Result<()> {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "while read -r command; do :; done"]);
        let mut bridge = Bridge::spawn(command, tempfile::tempdir()?)?;
        let (tx, _rx) = bounded(1);
        tx.send(json!(["key", 1, 1]))?;
        // Keep the real writer alive. The bounded test lane deliberately has no consumer.
        let _writer = bridge.commands.replace(tx);
        assert!(bridge.is_reusable());
        let error = bridge.stop_capture(Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.to_string(), "The Linux command queue is unavailable");
        assert!(!bridge.is_reusable());
        Ok(())
    }

    fn test_portal_bridge() -> Result<Bridge> {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"while read -r command; do
            case "$command" in
                '["start"]') printf 'S\004\000\000\000test' ;;
                '["stop"]') printf 'T\000\000\000\000' ;;
                '["quit"]') exit ;;
            esac
        done"#,
        ]);
        Bridge::spawn(command, tempfile::tempdir()?)
    }

    #[test]
    fn acknowledged_stop_reuses_the_same_portal_bridge() -> Result<()> {
        let bridge = test_portal_bridge()?;
        let cancelled = AtomicBool::new(false);
        assert_eq!(bridge.start_capture(json!(["start"]), &cancelled)?, "test");
        bridge.stop_capture(Duration::from_secs(1))?;
        assert!(bridge.is_reusable());
        assert_eq!(bridge.start_capture(json!(["start"]), &cancelled)?, "test");
        Ok(())
    }
}
