use super::*;
use crate::{
    control::encrypted_test_message,
    seam::{EncodedFrame, EncoderControl, InputEvent},
};
use std::{
    io::{BufReader, Read, Write},
    net::Ipv4Addr,
    process::{Command, Stdio},
    time::Instant,
};

const TIMEOUT: Duration = Duration::from_secs(5);

// Give the synthetic source a host-clock update when stage tracing is active.
#[cfg(windows)]
fn fixture_desktop_update() -> Result<Option<crate::seam::DesktopUpdateTrace>> {
    let Some(trace) = crate::seam::VideoStageTrace::begin() else {
        return Ok(None);
    };
    let mut present = 0;
    // SAFETY: writes the counter to a valid integer on the stack.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut present) };
    trace
        .desktop_update(present, 1)
        .map(Some)
        .context("fixture QPC update")
}

#[test]
#[ignore = "requires Python, PyAV, NumPy, cryptography and the nanors test decoder"]
fn synthetic_video_recovers_after_loss() -> Result<()> {
    for codec in ["h264", "hevc"] {
        for encrypted in [false, true] {
            check_stream(codec, encrypted)
                .with_context(|| format!("{codec} synthetic stream (encrypted={encrypted})"))?;
        }
    }
    Ok(())
}

fn loopback_socket() -> Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_read_timeout(Some(Duration::from_millis(25)))?;
    Ok(socket)
}

fn check_stream(codec: &str, encrypted: bool) -> Result<()> {
    let sockets = Sockets {
        video: loopback_socket()?,
        control: loopback_socket()?,
        audio: loopback_socket()?,
    };
    let client = loopback_socket()?;
    client.connect(sockets.control.local_addr()?)?;
    client.set_read_timeout(Some(TIMEOUT))?;
    let video_port = sockets.video.local_addr()?.port();
    let python = std::env::var_os("RUSTYSHINE_TEST_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let mut fixture = Command::new(python)
        .arg("-B")
        .arg("../scripts/fixtures/video_recovery.py")
        .arg(codec)
        .arg(video_port.to_string())
        .arg(if encrypted { "encrypted" } else { "clear" })
        .arg(String::from_utf8_lossy(&tests::audio_options(false).video_ping).as_ref())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("start the PyAV scene and receiver")?;
    let mut scene = BufReader::new(fixture.stdout.take().unwrap());
    let encoder = fixture.stdin.take().unwrap();
    thread::scope(|scope| -> Result<()> {
        let driver = scope.spawn(move || -> Result<()> {
            let mut event = [0];
            scene.read_exact(&mut event).context("scene startup")?;
            ensure!(event == *b"S", "scene did not start");
            let mut options = tests::audio_options(false);
            options.mtu = 128;
            options.video_encrypted = encrypted;
            options.key = [0x64; 16]; // The normal control messages use the shared test client's key.
            let (input, events) = bounded(2);
            let (ended, closed) = bounded(1);
            let stop = Arc::new(AtomicBool::new(false));
            let media = start(sockets, options, input, stop.clone(), move || {
                let _ = ended.send(());
            })?;
            media.ready.store(true, Ordering::Release);
            let result = drive_encoder(&client, &media, &events, &mut scene, encoder);
            stop.store(true, Ordering::Release);
            drop(media);
            closed.recv_timeout(TIMEOUT).context("media shutdown")?;
            result
        });
        // Also bound startup, codec calls and pipe reads if the external decoder hangs.
        let deadline = Instant::now() + Duration::from_secs(45);
        let exit = loop {
            if let Some(status) = fixture.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = fixture.kill();
                fixture.wait()?;
                anyhow::bail!("video fixture exceeded its 45-second deadline");
            }
            thread::sleep(Duration::from_millis(25));
        };
        driver.join().expect("media test driver panicked")?;
        ensure!(exit.success(), "scene or decoder failed: {exit}");
        Ok(())
    })
}

fn drive_encoder(
    client: &UdpSocket,
    media: &MediaInput,
    events: &Receiver<ReceivedInput>,
    scene: &mut impl Read,
    mut encoder: impl Write,
) -> Result<()> {
    let mut nonce = 0;
    let mut control = |channel, sequence, kind, data: &[u8]| -> Result<()> {
        let payload = encrypted_test_message(nonce, kind, data);
        nonce += 1;
        test_client::send(client, channel, sequence, &payload)?;
        test_client::receive(client, 1)?;
        Ok(())
    };
    let force_idr = |encoder: &mut dyn Write| -> Result<()> {
        let EncoderControl::Idr = media
            .recovery
            .recv_timeout(TIMEOUT)
            .context("encoder IDR request")?
        else {
            anyhow::bail!("expected an IDR request");
        };
        encoder.write_all(b"I")?;
        Ok(())
    };
    test_client::connect(client)?;
    control(0, 1, 0x0307, &[0])?;
    force_idr(&mut encoder)?;
    let mut frames = 0_u16;
    let mut requests = 0;
    loop {
        let mut event = [0];
        scene.read_exact(&mut event).context("read scene result")?;
        match event[0] {
            b'R' => {
                // START and the initial video PING can each request an IDR. Only a fresh
                // request from the receiver may restart the encoder after the outage.
                while media.recovery.try_recv().is_ok() {}
                requests += 1;
                control(1, requests, 0x0302, &[0, 0])?;
                force_idr(&mut encoder)?;
            }
            b'T' => {
                for (sequence, action) in [(1, 3), (2, 4)] {
                    control(
                        2,
                        sequence,
                        0x0206,
                        &[0, 0, 0, 10, action, 0, 0, 0, 0, 0x77, 0x80, 0, 0, 0],
                    )?;
                    let received = events.recv_timeout(TIMEOUT)?.event;
                    ensure!(
                        matches!(
                            (action, received),
                            (3, InputEvent::KeyDown { keycode: 0x77 })
                                | (4, InputEvent::KeyUp { keycode: 0x77 })
                        ),
                        "post-outage test key did not reach the stream"
                    );
                }
                encoder.write_all(b"T")?;
            }
            b'K' | b'P' => {
                let mut size = [0; 4];
                scene.read_exact(&mut size)?;
                let size = u32::from_le_bytes(size) as usize;
                ensure!(
                    (1..=256 * 1024).contains(&size),
                    "invalid fixture frame size"
                );
                let mut data = vec![0; size];
                scene.read_exact(&mut data)?;
                let now = Instant::now();
                let frame = EncodedFrame {
                    #[cfg(all(windows, feature = "nvenc-rfi"))]
                    reference: None,
                    data,
                    is_key_frame: event[0] == b'K',
                    desktop_updated: true,
                    capture_ts: now,
                    ready_ts: now,
                    queued_ts: now,
                    #[cfg(windows)]
                    queue_trace: None,
                    #[cfg(windows)]
                    desktop_trace: fixture_desktop_update()?,
                    present_lag: None,
                };
                media
                    .video
                    .send_timeout(frame, TIMEOUT)
                    .map_err(|_| anyhow::anyhow!("video sender stopped"))?;
                frames += 1;
                if frames.is_multiple_of(8) {
                    control(0, 1 + frames / 8, 0x0201, &[0; 32])?;
                }
            }
            b'E' => {
                ensure!(
                    requests == 2,
                    "expected two recovery requests, got {requests}"
                );
                encoder.write_all(b"E")?;
                return Ok(());
            }
            other => anyhow::bail!("unexpected scene event {other}"),
        }
    }
}
