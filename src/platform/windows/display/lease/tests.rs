use super::*;

fn request(hdr: bool) -> MonitorRequest {
    MonitorRequest {
        client: Uuid::parse_str("0f4c2950-ad8a-4cb9-bce9-b4b2c2b5ec32").unwrap(),
        hdr,
        width: 3024,
        height: 1964,
        fps: 120,
        render: Some(Gpu {
            low: 0xdead_beef,
            high: -2,
        }),
    }
}

#[test]
fn protocol_1_wire_uses_windows_guid_and_ccd_layout() -> Result<()> {
    let sdr = acquire_request(&request(false), VERSION_1);
    let hdr = acquire_request(&request(true), VERSION_1);
    assert_eq!(sdr.len(), 24);
    assert_eq!(&sdr[..4], &VERSION_1.to_le_bytes());
    assert_eq!(&sdr[8..], &request(false).client.to_bytes_le());
    assert_eq!(&sdr[4..8], &0u32.to_le_bytes());
    assert_eq!(&hdr[4..8], &1u32.to_le_bytes());
    let mut response = [0; GRANT_SIZE];
    response[..4].copy_from_slice(&VERSION_1.to_le_bytes());
    assert!(grant(response, VERSION_1).is_err());
    response[4..8].copy_from_slice(&13_u32.to_le_bytes());
    response[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    response[16..20].copy_from_slice(&7_u32.to_le_bytes());
    response[20..24].copy_from_slice(&(-5_i32).to_le_bytes());
    let (target, command) = grant(response, VERSION_1)?;
    assert_eq!(
        (target.id, target.adapter.LowPart, target.adapter.HighPart),
        (13, 7, -5)
    );
    assert_eq!(&command[..8], &[1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&command[8..], &u64::MAX.to_le_bytes());
    // A grant in another protocol than the request is refused.
    assert!(grant(response, VERSION_2).is_err());
    Ok(())
}

#[test]
fn protocol_2_carries_the_stream_mode_and_encoder_gpu() -> Result<()> {
    let bytes = acquire_request(&request(true), VERSION_2);
    assert_eq!(bytes.len(), 48);
    let word = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!((word(0), word(4)), (VERSION_2, 1));
    assert_eq!(&bytes[8..24], &request(true).client.to_bytes_le());
    assert_eq!(
        (word(24), word(28), word(32), word(36)),
        (3024, 1964, 120, 1)
    );
    assert_eq!((word(40), word(44) as i32), (0xdead_beef, -2));
    let without_gpu = MonitorRequest {
        render: None,
        ..request(false)
    };
    assert_eq!(&acquire_request(&without_gpu, VERSION_2)[40..], &[0; 8]);

    let mut response = [0; GRANT_SIZE];
    response[..4].copy_from_slice(&VERSION_2.to_le_bytes());
    response[8..16].copy_from_slice(&9_u64.to_le_bytes());
    let (_, command) = grant(response, VERSION_2)?;
    assert_eq!(&command[..4], &VERSION_2.to_le_bytes());
    Ok(())
}

#[test]
fn query_reads_the_driver_capabilities() -> Result<()> {
    let mut data = [0; CAPS_SIZE];
    data[..4].copy_from_slice(&VERSION_2.to_le_bytes());
    data[4..8].copy_from_slice(&(1u32 | 4).to_le_bytes());
    for (index, part) in [0u16, 5, 1].into_iter().enumerate() {
        data[28 + index * 2..30 + index * 2].copy_from_slice(&part.to_le_bytes());
    }
    assert_eq!(
        parse_caps(&data)?,
        DriverCaps {
            ready: true,
            hdr: false,
            render_select: true,
            version: [0, 5, 1],
        }
    );
    data[..4].copy_from_slice(&VERSION_1.to_le_bytes());
    assert!(parse_caps(&data).is_err());
    Ok(())
}

#[test]
fn driver_refusals_say_what_the_owner_can_change() {
    let refused = |code: WIN32_ERROR, hdr: bool| {
        let error = anyhow::Error::from(windows::core::Error::from_hresult(code.to_hresult()));
        format!("{:#}", refusal(error, &request(hdr)))
    };
    assert!(refused(ERROR_NOT_SUPPORTED, false).contains("3024×1964 120 Hz"));
    assert!(refused(ERROR_NOT_SUPPORTED, true).contains("HDR10"));
    assert!(refused(ERROR_SHARING_VIOLATION, false).contains("another graphics card"));
    assert!(refused(ERROR_NO_SYSTEM_RESOURCES, false).contains("All Rustyshine virtual monitors"));
    assert!(refused(ERROR_NOT_READY, false).contains("has not started yet"));
    assert!(refused(windows::Win32::Foundation::ERROR_ACCESS_DENIED, false).contains("refused"));
}

#[test]
fn the_request_follows_the_stream() {
    let stream = VideoStreamContext {
        width: 2560,
        height: 1600,
        fps: 120,
        video_format: VideoFormat::HevcMain10,
        ..Default::default()
    };
    let client = client_id("owner");
    let request = MonitorRequest::new(client, &stream, None);
    assert_eq!(
        (request.width, request.height, request.fps, request.hdr),
        (2560, 1600, 120, true)
    );
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(
        serde_json::from_str::<MonitorRequest>(&json).unwrap(),
        request
    );
}

#[test]
fn identity_survives_reconnect_and_health_fails_closed() {
    assert_eq!(client_id("first"), client_id("first"));
    assert_ne!(client_id("first"), client_id("second"));
    let (done, status) = mpsc::channel();
    assert!(check_health(&status, Some(Instant::now())).is_ok());
    assert!(check_health(&status, Some(Instant::now() - STALE)).is_err());
    assert!(check_health(&status, None).is_err());
    drop(done);
    assert!(check_health(&status, Some(Instant::now())).is_err());
}

#[test]
fn dropping_the_owner_releases_the_device_file_without_waiting_for_heartbeat() -> Result<()> {
    let (sent, commands) = mpsc::channel();
    let lease = Lease::open_with(
        move || {
            sent.send(ACQUIRE)?;
            Ok((
                Target {
                    adapter: LUID::default(),
                    id: 1,
                },
                move |code| {
                    sent.send(code)?;
                    Ok(())
                },
            ))
        },
        Duration::from_secs(60),
        None,
    )?;
    lease.check()?;
    drop(lease);
    assert_eq!(commands.recv_timeout(Duration::from_secs(2))?, ACQUIRE);
    assert_eq!(commands.recv_timeout(Duration::from_secs(2))?, RELEASE);
    assert_eq!(
        commands.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(())
}

#[test]
fn failed_renewal_releases_the_device_and_reports_an_unhealthy_lease() -> Result<()> {
    let (sent, commands) = mpsc::channel();
    let (finish_release, release_delay) = mpsc::channel();
    let lease = Lease::open_with(
        move || {
            Ok((
                Target {
                    adapter: LUID::default(),
                    id: 1,
                },
                move |code| {
                    sent.send(code)?;
                    ensure!(code != RENEW, "driver disconnected");
                    if code == RELEASE {
                        release_delay.recv_timeout(Duration::from_secs(2))?;
                    }
                    Ok(())
                },
            ))
        },
        Duration::from_millis(1),
        None,
    )?;
    assert_eq!(commands.recv_timeout(Duration::from_secs(2))?, RENEW);
    assert_eq!(commands.recv_timeout(Duration::from_secs(2))?, RELEASE);
    assert!(lease.check().is_err());
    finish_release.send(())?;
    assert_eq!(
        lease.done.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(lease.check().is_err());
    assert!(lease.check().is_err());
    Ok(())
}
