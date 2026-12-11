#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use std::{io::BufRead, os::windows::io::AsHandle, path::Path, sync::Arc};

// Uses the same inherited pipes, job assignment, setup deadline and binary
// frame transport as the portable host. No graphics or display API runs.
#[test]
fn gpu_fixture() -> Result<()> {
    let Some(mode) = std::env::var_os("RUSTYSHINE_TEST_CAPTURE_MODE") else {
        return Ok(());
    };
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    writeln!(output, "\nGPU fixture ready")?;
    output.flush()?;
    let _: Setup = service::receive(&mut input)?;
    if mode == "hang-open" {
        hang()?;
    }
    service::send(
        &mut output,
        &Ok::<_, String>(Format {
            encoder: "fixture".into(),
            nvenc_input: None,
            nvenc_nv12: None,
            hdr: None,
            bounds: [0, 0, 640, 480],
            displays: None,
        }),
    )?;
    output.flush()?;
    let _: CaptureTick = service::receive(&mut input)?;
    if mode == "hang-frame" {
        hang()?;
    }
    let frame = EncodedFrame {
        reference: None,
        data: vec![0, 0, 1, 0x65],
        is_key_frame: true,
        desktop_updated: true,
        capture_ts: Instant::now(),
        ready_ts: Instant::now(),
        queued_ts: Instant::now(),
        queue_trace: None,
        desktop_trace: None,
        present_lag: None,
    };
    tick::respond(
        &mut output,
        &tick::CaptureReply {
            key: true,
            updated: true,
            timing: Some(FrameClock::sample(&frame)),
            present_lag_us: Some(1_500),
            ..Default::default()
        },
        &frame.data,
    )?;
    // A child that fails says why in place of its next answer.
    let _: CaptureTick = service::receive(&mut input)?;
    tick::fail(
        &mut output,
        &anyhow::anyhow!("fixture capture failed"),
        false,
    )?;
    Ok(())
}

fn hang() -> Result<()> {
    std::fs::write(
        std::env::var_os("RUSTYSHINE_TEST_CAPTURE_MARKER").unwrap(),
        b"blocked",
    )?;
    loop {
        thread::park();
    }
}

fn wait_until_blocked(marker: &Path) {
    let until = Instant::now() + Duration::from_secs(5);
    while !marker.try_exists().unwrap() {
        assert!(Instant::now() < until, "child did not reach blocking call");
        thread::sleep(Duration::from_millis(5));
    }
}

fn fixture(
    manager: &Manager,
    mode: &str,
    marker: &Path,
) -> Result<(Process, Connection, OwnedHandle)> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "platform::windows::capture::portable_capture::tests::gpu_fixture",
            "--nocapture",
        ])
        .env("RUSTYSHINE_TEST_CAPTURE_MODE", mode)
        .env("RUSTYSHINE_TEST_CAPTURE_MARKER", marker);
    let (child, mut connection) = manager.spawn(&mut command)?;
    let handle = child.child.as_handle().try_clone_to_owned()?;
    let mut line = String::new();
    loop {
        line.clear();
        ensure!(
            connection.input.read_line(&mut line)? > 0,
            "Fixture exited before setup"
        );
        if line.trim_end() == "GPU fixture ready" {
            break;
        }
    }
    Ok((child, connection, handle))
}

fn setup() -> Setup {
    serde_json::from_value(serde_json::json!({
        "target": {"name": "fixture", "target": null, "expected_mode": null},
        "stream": { "width":640, "height":480, "fps":60, "bitrate":1000000,
            "video_format":"H.264", "full_range":false, "color_space":"Rec709" },
        "select_displays": false, "exclusive": false
    }))
    .unwrap()
}

fn assert_exited(handle: &OwnedHandle) {
    // SAFETY: the duplicated process handle lives through the wait.
    assert_eq!(
        unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) },
        WAIT_OBJECT_0
    );
}

fn verify_next_capture(manager: &Manager, marker: &Path) -> Result<()> {
    let (process, connection, handle) = fixture(manager, "healthy", marker)?;
    let (process, mut connection, format) = Process::await_open(
        process,
        connection,
        setup(),
        &AtomicBool::new(false),
        Duration::from_secs(3),
    )?;
    assert_eq!(format.encoder, "fixture");
    let (reply, data) = tick::exchange(&mut connection, &CaptureTick::default())?;
    ensure!(
        !data.is_empty(),
        "Missing keyframe from replacement process"
    );
    let frame = reply.frame(data);
    assert!(frame.is_key_frame);
    assert_eq!(frame.data, [0, 0, 1, 0x65]);
    assert_eq!(frame.present_lag, Some(Duration::from_micros(1_500)));
    let failed = tick::exchange(&mut connection, &CaptureTick::default())
        .err()
        .context("The failed child answered")?;
    assert_eq!(failed.to_string(), "fixture capture failed");
    drop(process);
    assert_exited(&handle);
    Ok(())
}

#[test]
fn cancelled_native_open_retires_the_child_and_next_stream_delivers_video() -> Result<()> {
    let manager = Manager::default();
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("open");
    let (process, connection, handle) = fixture(&manager, "hang-open", &marker)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    thread::scope(|scope| -> Result<()> {
        scope.spawn(|| {
            wait_until_blocked(&marker);
            flag.store(true, Ordering::Release);
        });
        let result = Process::await_open(
            process,
            connection,
            setup(),
            &cancel,
            Duration::from_secs(6),
        );
        assert!(
            result
                .err()
                .context("Cancelled open succeeded")?
                .to_string()
                .contains("Connection ended")
        );
        Ok(())
    })?;
    assert_exited(&handle);
    verify_next_capture(&manager, &marker)
}

#[test]
fn timed_out_native_open_reaps_the_child() -> Result<()> {
    let manager = Manager::default();
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("open");
    let (process, connection, handle) = fixture(&manager, "hang-open", &marker)?;
    let err = Process::await_open(
        process,
        connection,
        setup(),
        &AtomicBool::new(false),
        Duration::from_millis(120),
    )
    .err()
    .context("Hung open succeeded")?;
    assert!(err.to_string().contains("Timed out"));
    assert_exited(&handle);
    Ok(())
}

#[test]
fn retiring_a_hung_frame_unblocks_video_and_next_stream_delivers_video() -> Result<()> {
    let manager = Manager::default();
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("frame");
    let (process, connection, handle) = fixture(&manager, "hang-frame", &marker)?;
    let (process, mut connection, _) = Process::await_open(
        process,
        connection,
        setup(),
        &AtomicBool::new(false),
        Duration::from_secs(3),
    )?;
    let video =
        thread::spawn(move || tick::exchange(&mut connection, &CaptureTick::default()).is_err());
    wait_until_blocked(&marker);
    drop(process);
    assert_exited(&handle);
    assert!(video.join().unwrap());
    verify_next_capture(&manager, &marker)
}

#[test]
fn unconfirmed_exit_blocks_new_capture_until_windows_signals_the_handle() -> Result<()> {
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    let manager = Manager::default();
    let temp = tempfile::tempdir()?;
    let marker = temp.path().join("next");
    // A manually signalled object lets this test control the exact notification
    // Windows would deliver once a process has completed kernel I/O and exited.
    let raw = unsafe { CreateEventW(None, true, false, None) }?;
    let pending = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    *manager.previous.lock().unwrap() = Some(pending.try_clone()?);
    assert!(fixture(&manager, "healthy", &marker).is_err());
    assert!(fixture(&manager, "healthy", &marker).is_err());
    unsafe { SetEvent(raw) }?;
    verify_next_capture(&manager, &marker)
}
