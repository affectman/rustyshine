use super::*;
use crate::platform::windows::service::tests::pipe_pair;
use rustyshine_protocol::seam::InputEvent;
use std::{
    io::{Read, Write},
    time::Instant,
};

fn local_pair() -> Result<(File, File)> {
    pipe_pair(0)
}

const LIMIT: Duration = Duration::from_secs(3);

#[test]
fn teardown_interrupts_partial_video_and_audio_records_and_allows_reconnect() -> Result<()> {
    use crate::platform::windows::service::{
        audio::{PCM, read_event},
        read_blob, write_blob,
    };
    use std::io::Write;
    for (limit, prefix) in [
        (Some(64 * 1024), vec![10, 0]),
        (Some(16 * 1024 * 1024), vec![30, 0, 0, 0, 1, 2]),
        (None, vec![PCM, 64, 0]),
        (None, vec![PCM, 64, 0, 0, 0, 1, 2, 3, 4]),
    ] {
        let (mut file, mut peer) = local_pair()?;
        peer.write_all(&prefix)?;
        let (tx, result) = bounded(1);
        let worker = thread::spawn(move || {
            let interrupted = match limit {
                Some(limit) => read_blob(&mut file, limit).is_err(),
                None => read_event(&mut file, &mut Vec::new()).is_err(),
            };
            let _ = tx.send(interrupted);
        });
        let (finished, joined) = bounded(1);
        let closer = thread::spawn(move || {
            join_io(worker);
            let _ = finished.send(());
        });
        let stopped = joined.recv_timeout(LIMIT);
        drop(peer);
        closer.join().unwrap();
        stopped?;
        assert!(result.recv()?);
    }
    let (mut file, mut peer) = local_pair()?;
    write_blob(&mut peer, b"new session")?;
    assert_eq!(read_blob(&mut file, 64 * 1024)?, b"new session");
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Observed {
    Press,
    Release,
    Motion,
    Controller,
    Closed,
}

struct Device(Sender<Observed>);
impl Device {
    fn apply(&self, event: ReceivedInput) -> Result<Option<Held>> {
        let value = match event.event {
            InputEvent::KeyDown { .. } => Observed::Press,
            InputEvent::KeyUp { .. } => Observed::Release,
            InputEvent::MouseMoveAbsolute { .. } => Observed::Motion,
            InputEvent::GamepadDisconnected { .. } => Observed::Controller,
            _ => bail!("Unexpected event in fixture"),
        };
        self.0.send(value)?;
        Ok(None)
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.0.send(Observed::Closed);
    }
}

fn endpoint() -> Result<(Channel, Receiver<Observed>, JoinHandle<Result<()>>)> {
    let (mut server, mut client) = local_pair()?;
    let (tx, rx) = crossbeam_channel::unbounded();
    let worker = thread::spawn(move || {
        let device = Device(tx);
        serve_events(
            &mut server,
            None,
            |_| true,
            move |e| e.map(|e| device.apply(e)).transpose().map(Option::flatten),
        )
    });
    receive::<()>(&mut client)?;
    Ok((Channel::untracked(client), rx, worker))
}

fn press() -> InputEvent {
    InputEvent::KeyDown { keycode: 65 }
}
fn release() -> InputEvent {
    InputEvent::KeyUp { keycode: 65 }
}
fn push(inbox: &Inbox, event: InputEvent) -> Result<()> {
    inbox.push(ReceivedInput::received(
        event,
        1,
        inbox.epoch.load(Ordering::Acquire),
        0,
    ))
}

fn connected(
    inbox: &Arc<Inbox>,
    ordinary: Channel,
    admin: Option<Channel>,
    current: impl Fn(bool) -> bool + Send + 'static,
    approved: impl Fn() -> bool + Send + 'static,
) -> Result<Route<'_>> {
    let mut channels = Some((ordinary, admin));
    let (ready, started) = bounded(1);
    let route = inbox.start(
        move |_| channels.take().context("Fixture endpoint closed"),
        current,
        approved,
        || Ok(None),
        move || ready.send(()).unwrap(),
    )?;
    started.recv_timeout(LIMIT)?;
    Ok(route)
}

#[test]
fn input_and_teardown_complete_while_video_is_blocked() -> Result<()> {
    let (mut video, video_peer) = local_pair()?;
    let (entered, blocked) = bounded(1);
    let encoder = thread::spawn(move || {
        entered.send(()).unwrap();
        video.read_exact(&mut [0])
    });
    blocked.recv_timeout(LIMIT)?;
    let inbox = Arc::new(Inbox::new(Default::default()));
    let stale = ReceivedInput::received(press(), 1, 0, 0);
    push(&inbox, press())?;
    let (channel, observed, worker) = endpoint()?;
    let route = connected(&inbox, channel, None, |_| true, || false)?;
    inbox.push(stale)?;
    for event in [press(), release(), press()] {
        push(&inbox, event)?;
    }
    for expected in [Observed::Press, Observed::Release, Observed::Press] {
        assert_eq!(observed.recv_timeout(LIMIT)?, expected);
    }
    let old = ReceivedInput::received(release(), 1, inbox.epoch.load(Ordering::Acquire), 0);
    drop(route);
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Closed);
    worker.join().unwrap()?;
    let (channel, observed, worker) = endpoint()?;
    let next = connected(&inbox, channel, None, |_| true, || false)?;
    inbox.push(old)?;
    push(&inbox, press())?;
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Press);
    drop(next);
    worker.join().unwrap()?;
    assert!(!encoder.is_finished());
    drop(video_peer);
    assert!(encoder.join().unwrap().is_err());
    Ok(())
}

#[test]
fn revoke_closes_idle_elevated_input_and_preserves_controller_route() -> Result<()> {
    let (normal, desktop, user_worker) = endpoint()?;
    let (admin, elevated, admin_worker) = endpoint()?;
    let approval = Arc::new(AtomicBool::new(true));
    let granted = approval.clone();
    let inbox = Arc::new(Inbox::new(Default::default()));
    let route = connected(
        &inbox,
        normal,
        Some(admin),
        |_| true,
        move || granted.load(Ordering::Acquire),
    )?;
    push(&inbox, press())?;
    push(&inbox, InputEvent::GamepadDisconnected { index: 1 })?;
    assert_eq!(desktop.recv_timeout(LIMIT)?, Observed::Controller);
    assert_eq!(elevated.try_recv()?, Observed::Press);
    approval.store(false, Ordering::Release);
    assert_eq!(elevated.recv_timeout(LIMIT)?, Observed::Closed);
    admin_worker.join().unwrap()?;
    push(
        &inbox,
        InputEvent::MouseMoveAbsolute {
            x: 1,
            y: 1,
            screen_width: 2,
            screen_height: 2,
        },
    )?;
    assert_eq!(desktop.recv_timeout(LIMIT)?, Observed::Motion);
    drop(route);
    user_worker.join().unwrap()?;
    Ok(())
}

#[test]
fn full_queue_fails_and_stalled_ack_can_be_cancelled() -> Result<()> {
    let (mut peer, file) = local_pair()?;
    let inbox = Arc::new(Inbox::new(Default::default()));
    let route = connected(&inbox, Channel::untracked(file), None, |_| true, || false)?;
    push(&inbox, press())?;
    let _: Vec<ReceivedInput> = receive(&mut peer)?;
    for _ in 0..CAPACITY {
        push(&inbox, press())?;
    }
    assert!(push(&inbox, release()).is_err());
    let started = Instant::now();
    drop(route);
    assert!(started.elapsed() < LIMIT);
    Ok(())
}

#[test]
fn retirement_releases_idle_input_without_another_frame() -> Result<()> {
    let (channel, observed, worker) = endpoint()?;
    let inbox = Arc::new(Inbox::new(Default::default()));
    let active = Arc::new(AtomicBool::new(true));
    let desktop = active.clone();
    let route = connected(
        &inbox,
        channel,
        None,
        move |_| desktop.load(Ordering::Acquire),
        || false,
    )?;
    push(&inbox, press())?;
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Press);
    active.store(false, Ordering::Release);
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Closed);
    drop(route);
    worker.join().unwrap()?;
    Ok(())
}

fn wait_for_epoch(inbox: &Inbox, epoch: u64) -> Result<()> {
    let start = Instant::now();
    while inbox.epoch.load(Ordering::Acquire) != epoch {
        ensure!(
            start.elapsed() < LIMIT,
            "Input route did not reach epoch {epoch}"
        );
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[test]
fn reconnect_drops_unacknowledged_queued_and_outage_input() -> Result<()> {
    let inbox = Arc::new(Inbox::new(Default::default()));
    let (offer, endpoints) = bounded(1);
    let (unavailable, unavailable_rx) = crossbeam_channel::unbounded();
    let (ready, started) = bounded(1);
    let route = inbox.start(
        move |_| match endpoints.try_recv() {
            Ok(channel) => Ok((channel, None)),
            Err(_) => {
                unavailable.send(())?;
                bail!("Endpoint unavailable")
            }
        },
        |_| true,
        || false,
        || Ok(None),
        move || ready.send(()).unwrap(),
    )?;
    unavailable_rx.recv_timeout(LIMIT)?;
    assert_eq!(inbox.epoch.load(Ordering::Acquire), 0);
    push(&inbox, release())?;
    let (mut old_peer, old_client) = local_pair()?;
    offer.send(Channel::untracked(old_client))?;
    started.recv_timeout(LIMIT)?;
    push(&inbox, press())?;
    let batch: Vec<ReceivedInput> = receive(&mut old_peer)?;
    assert!(matches!(batch.as_slice(), [e] if matches!(e.event, InputEvent::KeyDown { .. })));
    push(&inbox, release())?;
    let old_epoch = inbox.epoch.load(Ordering::Acquire);
    let stale = ReceivedInput::received(release(), 1, old_epoch, 0);
    while unavailable_rx.try_recv().is_ok() {}
    drop(old_peer); // The peer applied the press, but its acknowledgement never arrived.
    unavailable_rx.recv_timeout(LIMIT)?;
    assert!(inbox.sender.lock().unwrap().is_none());
    push(&inbox, release())?;

    let (new_channel, seen, peer) = endpoint()?;
    offer.send(new_channel)?;
    wait_for_epoch(&inbox, old_epoch + 1)?;
    inbox.push(stale)?;
    push(&inbox, InputEvent::GamepadDisconnected { index: 0 })?;
    assert_eq!(seen.recv_timeout(LIMIT)?, Observed::Controller);
    drop(route);
    assert_eq!(seen.recv_timeout(LIMIT)?, Observed::Closed);
    peer.join().unwrap()?;
    Ok(())
}

#[test]
fn elevated_batch_failure_preserves_ordinary_route() -> Result<()> {
    let inbox = Arc::new(Inbox::new(Default::default()));
    let (ordinary, observed, ordinary_peer) = endpoint()?;
    let (mut admin_peer, admin_client) = local_pair()?;
    let route = connected(
        &inbox,
        ordinary,
        Some(Channel::untracked(admin_client)),
        |_| true,
        || true,
    )?;
    push(&inbox, press())?;
    let applied: Vec<ReceivedInput> = receive(&mut admin_peer)?;
    assert_eq!(applied.len(), 1);
    drop(admin_peer);
    push(&inbox, InputEvent::GamepadDisconnected { index: 0 })?;
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Controller);
    // The uncertain batch that failed on the helper is never replayed.
    push(&inbox, press())?;
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Press);
    assert_eq!(inbox.epoch.load(Ordering::Acquire), 1);
    drop(route);
    ordinary_peer.join().unwrap()?;
    Ok(())
}

#[test]
fn missing_administrator_helper_preserves_ordinary_input() -> Result<()> {
    let inbox = Arc::new(Inbox::new(Default::default()));
    let (ordinary, observed, peer) = endpoint()?;
    let mut ordinary = Some(ordinary);
    let (ready, started) = bounded(1);
    let (attempt, attempted) = bounded(1);
    let route = inbox.start(
        move |_| {
            Ok((
                ordinary.take().context("Unexpected ordinary reconnect")?,
                None,
            ))
        },
        |_| true,
        || true,
        move || {
            attempt.send(())?;
            bail!("Administrator helper unavailable")
        },
        move || ready.send(()).unwrap(),
    )?;
    started.recv_timeout(LIMIT)?;
    attempted.recv_timeout(LIMIT)?;
    push(&inbox, press())?;
    assert_eq!(observed.recv_timeout(LIMIT)?, Observed::Press);
    assert_eq!(inbox.epoch.load(Ordering::Acquire), 1);
    drop(route);
    peer.join().unwrap()?;
    Ok(())
}

#[test]
fn retries_observe_approval_withdrawal_while_input_is_unavailable() -> Result<()> {
    let inbox = Arc::new(Inbox::new(Default::default()));
    let permission = Arc::new(AtomicBool::new(true));
    let approval = permission.clone();
    let (attempt, observed) = crossbeam_channel::unbounded();
    let route = inbox.start(
        move |allow_admin| {
            attempt.send(allow_admin)?;
            bail!("Endpoint unavailable")
        },
        |_| true,
        move || approval.load(Ordering::Acquire),
        || Ok(None),
        || panic!("Announced readiness before a successful handshake"),
    )?;
    assert!(observed.recv_timeout(LIMIT)?);
    permission.store(false, Ordering::Release);
    let deadline = Instant::now() + LIMIT;
    while observed.recv_deadline(deadline)? {}
    drop(route);
    assert_eq!(inbox.epoch.load(Ordering::Acquire), 0);
    Ok(())
}

#[test]
fn retired_desktop_cannot_publish_an_in_flight_handshake() -> Result<()> {
    let inbox = Arc::new(Inbox::new(Default::default()));
    let active = Arc::new(AtomicBool::new(true));
    let desktop = active.clone();
    let (entered, opening) = bounded(1);
    let (offer, endpoint) = bounded(1);
    let (ready, started) = bounded(1);
    let route = inbox.start(
        move |_| {
            entered.send(())?;
            Ok((endpoint.recv_timeout(LIMIT)?, None))
        },
        move |_| desktop.load(Ordering::Acquire),
        || false,
        || Ok(None),
        move || ready.send(()).unwrap(),
    )?;
    opening.recv_timeout(LIMIT)?;
    active.store(false, Ordering::Release);
    let (_peer, file) = local_pair()?;
    offer.send(Channel::untracked(file))?;
    assert!(matches!(
        started.recv_timeout(LIMIT),
        Err(RecvTimeoutError::Disconnected)
    ));
    assert!(inbox.sender.lock().unwrap().is_none());
    assert_eq!(inbox.epoch.load(Ordering::Acquire), 0);
    drop(route);
    Ok(())
}

#[test]
fn elevated_sink_rejects_entire_mixed_batch() -> Result<()> {
    let (mut server, mut client) = local_pair()?;
    let worker = thread::spawn(move || {
        serve_events(&mut server, None, access::keyboard_or_mouse, |event| {
            assert!(event.is_none(), "mixed batch reached the input device");
            Ok(None)
        })
    });
    receive::<()>(&mut client)?;
    let mixed = [press(), InputEvent::GamepadDisconnected { index: 0 }]
        .map(|e| ReceivedInput::received(e, 1, 0, 0));
    send(&mut client, &mixed)?;
    assert!(worker.join().unwrap().is_err());
    Ok(())
}

#[test]
fn worker_crash_retains_only_owner_releases_in_the_same_session() -> Result<()> {
    let owner = Arc::new(Mutex::new(OwnerRecovery {
        worker: Some((3, 100)),
        logon: Some(41),
        ..Default::default()
    }));
    let (mut peer, file) = local_pair()?;
    let mut channel = Channel {
        transport: InputTransport::Synchronous(file),
        owner: Some(owner.clone()),
    };
    let responder = thread::spawn(move || -> Result<()> {
        let _: Vec<ReceivedInput> = receive(&mut peer)?;
        let mut held = Held::default();
        held.keys.insert(65);
        send(&mut peer, &Some(held))?;
        let _: Vec<ReceivedInput> = receive(&mut peer)?;
        Ok(()) // Lost acknowledgement. A release and a mouse press may be in flight.
    });
    let event = |e| ReceivedInput::received(e, 1, 0, 0);
    channel.batch(&[event(press())])?;
    assert!(
        channel
            .batch(&[
                event(release()),
                event(InputEvent::MouseButtonDown { button: 0x110 })
            ])
            .is_err()
    );
    responder.join().unwrap()?;
    let owner = owner.lock().unwrap();
    let lost = owner.orphaned((3, 101));
    assert_eq!(lost.keys, BTreeSet::from([65]));
    assert_eq!(lost.buttons, BTreeSet::from([0x110]));
    assert!(lost.belongs_to(Some(41)));
    assert!(!lost.belongs_to(Some(42))); // A new logon can reuse the same WTS session.
    assert!(!lost.belongs_to(None));
    for current in [(3, 100), (4, 101)] {
        let held = owner.orphaned(current);
        assert!(held.keys.is_empty() && held.buttons.is_empty());
    }
    Ok(())
}

#[test]
fn admin_reads_and_writes_have_bounded_waits() -> Result<()> {
    use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;

    for (partial_reply, event) in [
        (true, press()),
        (
            false,
            InputEvent::Text {
                value: "a".repeat(1024 * 1024),
            },
        ),
    ] {
        let (mut peer, file) = pipe_pair(FILE_FLAG_OVERLAPPED.0)?;
        let pipe = CapturePipe::owned(file, Instant::now() + ADMIN_IO_TIMEOUT, Arc::new(|| false))?;
        let mut channel = Channel {
            transport: InputTransport::Overlapped {
                pipe,
                timeout: ADMIN_IO_TIMEOUT,
            },
            owner: None,
        };
        if partial_reply {
            peer.write_all(&10u32.to_le_bytes())?;
            peer.write_all(b"n")?;
        }
        let start = Instant::now();
        let message = ReceivedInput::received(event, 1, 0, 0);
        let error = channel
            .batch(&[message])
            .err()
            .context("Accepted a partial reply")?;
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(std::io::ErrorKind::TimedOut)
        );
        assert!(start.elapsed() < LIMIT);
    }
    Ok(())
}

#[test]
fn stalled_ordinary_reply_unpublishes_the_input_route() -> Result<()> {
    use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;

    let (mut peer, file) = pipe_pair(FILE_FLAG_OVERLAPPED.0)?;
    let hello = Hello {
        desktop_id: [0; 16],
        pid: 42,
        role: Role::Owner.code(),
        bounds: [0, 0, 1280, 720],
        orphaned: Default::default(),
        owner_session: Some(3),
        release_ack: true,
    };
    send(&mut peer, &Option::<Held>::None)?;
    let (channel, _) = Channel::open(file, &hello, ORDINARY_IO_TIMEOUT)?;
    receive::<Hello>(&mut peer)?;
    let inbox = Arc::new(Inbox::new(Default::default()));
    let mut route = connected(&inbox, channel, None, |_| true, || false)?;
    assert!(route.has_connected()?);
    push(&inbox, press())?;
    let batch: Vec<ReceivedInput> = receive(&mut peer)?;
    assert_eq!(batch.len(), 1);
    peer.write_all(&10u32.to_le_bytes())?;
    peer.write_all(b"n")?;
    let deadline = Instant::now() + LIMIT;
    while route.has_connected()? {
        ensure!(
            Instant::now() < deadline,
            "Stalled ordinary route remained visible"
        );
        thread::sleep(Duration::from_millis(5));
    }
    drop(route);
    Ok(())
}

#[test]
fn close_retains_releases_that_the_worker_could_not_inject() -> Result<()> {
    let owner = Arc::new(Mutex::new(OwnerRecovery {
        worker: Some((3, 100)),
        ..Default::default()
    }));
    let (mut peer, mut file) = local_pair()?;
    let responder = thread::spawn(move || -> Result<()> {
        serve_events(
            &mut peer,
            None,
            |_| true,
            |event| {
                assert!(event.is_none());
                Ok(Some(Held {
                    keys: BTreeSet::from([0x5b]),
                    buttons: BTreeSet::from([0x110]),
                    ..Default::default()
                }))
            },
        )
    });
    assert!(receive::<Option<Held>>(&mut file)?.is_none());
    let mut channel = Channel {
        transport: InputTransport::Synchronous(file),
        owner: Some(owner.clone()),
    };
    let close = channel.batch(&[]);
    responder.join().unwrap()?;
    close?;
    let held = owner.lock().unwrap().orphaned((3, 101));
    assert_eq!(held.keys, BTreeSet::from([0x5b]));
    assert_eq!(held.buttons, BTreeSet::from([0x110]));
    Ok(())
}

#[test]
fn legacy_input_handshake_does_not_enable_release_snapshots() -> Result<()> {
    let desktop_id = [0u8; 16];
    let legacy: Hello = serde_json::from_value(serde_json::json!({
        "desktop_id": desktop_id,
        "pid": 42,
        "role": Role::Owner.code(),
        "bounds": [0, 0, 1280, 720],
        "owner_session": null
    }))?;
    assert!(!legacy.release_ack);
    Ok(())
}

#[test]
fn broken_client_pipe_still_collects_pending_releases() -> Result<()> {
    let (mut server, mut client) = local_pair()?;
    let (close, closed) = bounded(1);
    let worker = thread::spawn(move || {
        serve_events(
            &mut server,
            None,
            |_| true,
            |event| {
                if event.is_none() {
                    close.send(())?;
                }
                Ok(None)
            },
        )
    });
    receive::<Option<Held>>(&mut client)?;
    drop(client);
    closed.recv_timeout(LIMIT)?;
    assert!(worker.join().unwrap().is_err());
    Ok(())
}

#[test]
fn relative_motion_sums_and_an_absolute_sample_replaces_it() {
    let mut slot = CoalescedMouse::default();
    slot.absorb(ReceivedInput::received(
        InputEvent::MouseMoveRelative { dx: 10, dy: -3 },
        0,
        1,
        0,
    ));
    slot.absorb(ReceivedInput::received(
        InputEvent::MouseMoveRelative { dx: 20_000, dy: 1 },
        0,
        1,
        0,
    ));
    match slot.relative.as_ref().unwrap().event {
        InputEvent::MouseMoveRelative { dx, dy } => {
            assert_eq!(dx, 10_i16.saturating_add(20_000));
            assert_eq!(dy, -2);
        }
        _ => panic!("relative motion was dropped"),
    }
    slot.absorb(ReceivedInput::received(
        InputEvent::MouseMoveAbsolute {
            x: 4,
            y: 5,
            screen_width: 1920,
            screen_height: 1080,
        },
        0,
        1,
        0,
    ));
    assert!(slot.relative.is_none());
    match slot.absolute.unwrap().event {
        InputEvent::MouseMoveAbsolute { x, y, .. } => assert_eq!((x, y), (4, 5)),
        _ => panic!("absolute motion was dropped"),
    }
}

#[test]
fn a_full_queue_keeps_mouse_motion_and_rejects_a_key() -> Result<()> {
    let inbox = Inbox::new(Arc::new(AtomicU64::new(1)));
    let (tx, rx) = bounded(1);
    *inbox.sender.lock().unwrap() = Some(tx);
    push(&inbox, InputEvent::KeyDown { keycode: 1 })?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 4, dy: 5 })?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 1, dy: 0 })?;
    assert!(push(&inbox, InputEvent::KeyDown { keycode: 2 }).is_err());
    assert!(matches!(
        rx.recv().unwrap().event,
        InputEvent::KeyDown { keycode: 1 }
    ));
    push(&inbox, InputEvent::MouseMoveRelative { dx: 2, dy: 0 })?;
    match rx.try_recv().unwrap().event {
        InputEvent::MouseMoveRelative { dx, dy } => assert_eq!((dx, dy), (7, 5)),
        _ => panic!("coalesced motion was not delivered"),
    }
    Ok(())
}

#[test]
fn a_pointer_refresh_is_dropped_when_the_input_queue_is_full() -> Result<()> {
    let inbox = Inbox::new(Arc::new(AtomicU64::new(1)));
    let (tx, rx) = bounded(1);
    *inbox.sender.lock().unwrap() = Some(tx);
    push(&inbox, InputEvent::KeyDown { keycode: 1 })?;
    push(&inbox, InputEvent::RefreshPointers)?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 2, dy: 3 })?;
    push(&inbox, InputEvent::RefreshPointers)?;
    assert!(matches!(
        rx.recv()?.event,
        InputEvent::KeyDown { keycode: 1 }
    ));
    let pending = inbox.take_motion(&rx);
    assert!(matches!(
        pending.as_slice(),
        [ReceivedInput {
            event: InputEvent::MouseMoveRelative { dx: 2, dy: 3 },
            ..
        }]
    ));
    assert!(rx.is_empty());
    Ok(())
}

#[test]
fn a_key_after_waiting_motion_follows_that_motion() -> Result<()> {
    let inbox = Inbox::new(Arc::new(AtomicU64::new(1)));
    let (tx, rx) = bounded(2);
    *inbox.sender.lock().unwrap() = Some(tx);
    push(&inbox, InputEvent::KeyDown { keycode: 1 })?;
    push(&inbox, InputEvent::KeyUp { keycode: 1 })?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 3, dy: 0 })?;
    rx.recv()?;
    // One slot is free: the waiting motion takes it, so the click must wait too.
    assert!(push(&inbox, InputEvent::MouseButtonDown { button: 1 }).is_err());
    let order: Vec<_> = rx.try_iter().map(|e| e.event).collect();
    assert!(matches!(
        order[..],
        [
            InputEvent::KeyUp { .. },
            InputEvent::MouseMoveRelative { dx: 3, dy: 0 }
        ]
    ));
    push(&inbox, InputEvent::MouseButtonDown { button: 1 })?;
    assert!(matches!(
        rx.try_recv()?.event,
        InputEvent::MouseButtonDown { button: 1 }
    ));
    Ok(())
}

#[test]
fn the_pump_collects_waiting_motion_once_the_queue_is_drained() -> Result<()> {
    let inbox = Inbox::new(Arc::new(AtomicU64::new(1)));
    let (tx, rx) = bounded(1);
    *inbox.sender.lock().unwrap() = Some(tx);
    push(&inbox, InputEvent::KeyDown { keycode: 1 })?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 1, dy: 2 })?;
    push(&inbox, InputEvent::MouseMoveRelative { dx: 1, dy: 2 })?;
    assert!(inbox.take_motion(&rx).is_empty(), "the key is still queued");
    rx.recv()?;
    let motion = inbox.take_motion(&rx);
    assert!(matches!(
        motion[..],
        [ReceivedInput {
            event: InputEvent::MouseMoveRelative { dx: 2, dy: 4 },
            ..
        }]
    ));
    assert!(inbox.take_motion(&rx).is_empty());
    Ok(())
}
