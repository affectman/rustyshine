use super::*;

fn request(id: u8) -> Request {
    Request {
        version: VERSION_1,
        client: [id; 16],
        hdr: false,
        mode: None,
        render: 0,
    }
}

fn mode(width: u32, height: u32, refresh: u32) -> ModeRequest {
    ModeRequest {
        width,
        height,
        refresh_numerator: refresh,
        refresh_denominator: 1,
    }
}

fn acquire(state: &mut Leases, owner: usize, id: u8, now: Instant) -> Publish {
    acquire_with(state, owner, request(id), now)
}

fn acquire_with(state: &mut Leases, owner: usize, request: Request, now: Instant) -> Publish {
    let Change::Publish(publish) = state.acquire(owner, request, now).unwrap() else {
        panic!("expected a new monitor");
    };
    publish
}

fn binding(monitor: usize) -> Binding {
    Binding {
        monitor,
        target: Target::default(),
    }
}

#[test]
fn close_during_creation_retires_the_monitor_without_returning_a_lease() {
    let mut state = Leases::default();
    let now = Instant::now();
    let publish = acquire(&mut state, 10, 1, now);
    state.close(10);
    assert_eq!(state.published(publish, Ok(binding(42)), now), Err(CLOSED));
    let removal = state.next_removal(now).unwrap();
    assert_eq!(removal.binding, binding(42));
    state.removed(removal, true, now);
    assert_eq!(acquire(&mut state, 20, 1, now).connector(), 1);
}

#[test]
fn grace_period_is_renewable_but_an_expired_lease_cannot_be_resurrected() {
    let mut state = Leases::default();
    let now = Instant::now();
    let publish = acquire(&mut state, 10, 1, now);
    state.published(publish, Ok(binding(42)), now).unwrap();
    let later = now + LEASE_DURATION / 2;
    assert_eq!(state.renew(11, publish.lease, later), Err(NOT_FOUND));
    assert_eq!(state.renew(10, publish.lease, later), Ok(()));
    assert!(state.next_removal(now + LEASE_DURATION).is_none());
    let deadline = later + LEASE_DURATION;
    assert_eq!(state.renew(10, publish.lease, deadline), Err(EXPIRED));
    assert_eq!(state.next_removal(deadline).unwrap().binding.monitor, 42);
}

#[test]
fn departure_failure_keeps_the_identity_reserved_and_retries_later() {
    let mut state = Leases::default();
    let now = Instant::now();
    let publish = acquire(&mut state, 10, 1, now);
    state.published(publish, Ok(binding(42)), now).unwrap();
    assert_eq!(state.release(11, publish.lease, now), Err(NOT_FOUND));
    assert_eq!(state.release(10, publish.lease, now), Ok(()));
    let removal = state.next_removal(now).unwrap();
    state.removed(removal, false, now);
    assert!(state.next_removal(now).is_none());
    assert_eq!(state.acquire(20, request(1), now), Err(BUSY));
    let retry = now + DEPARTURE_RETRY;
    let removal = state.next_removal(retry).unwrap();
    assert_eq!(removal.binding, binding(42));
    state.removed(removal, true, retry);
    let new = acquire(&mut state, 10, 1, retry);
    assert_ne!(publish.lease, new.lease);
    assert_eq!(state.release(10, publish.lease, retry), Err(NOT_FOUND));
}

#[test]
fn native_cleanup_never_revives_a_deleted_monitor_or_reuses_an_inflight_slot() {
    let mut state = Leases::default();
    let now = Instant::now();
    let first = acquire(&mut state, 10, 1, now);
    state.monitor_gone(first.lease);
    assert!(state.native_busy());
    assert_eq!(state.published(first, Ok(binding(42)), now), Err(NOT_READY));

    let second = acquire(&mut state, 10, 1, now);
    state.published(second, Ok(binding(42)), now).unwrap();
    state.monitor_gone(first.lease);
    assert_eq!(state.release(10, second.lease, now), Ok(()));
    let removal = state.next_removal(now).unwrap();
    state.monitor_gone(second.lease);
    assert!(state.native_busy());
    state.removed(removal, false, now);
    assert!(state.next_removal(now + DEPARTURE_RETRY).is_none());
    assert_eq!(acquire(&mut state, 10, 1, now).connector(), 1);
}

#[test]
fn pnp_stop_invalidates_bindings_but_never_reuses_a_lease_token() {
    let mut state = Leases::default();
    let now = Instant::now();
    let first = acquire(&mut state, 10, 1, now);
    state.published(first, Ok(binding(42)), now).unwrap();
    state.invalidate();
    assert_eq!(state.renew(10, first.lease, now), Err(NOT_FOUND));
    assert!(state.next_removal(now + LEASE_DURATION).is_none());
    let second = acquire(&mut state, 10, 1, now);
    assert_eq!(first.connector(), second.connector());
    assert!(second.lease > first.lease);
    state.monitor_gone(first.lease);
    assert!(state.published(second, Ok(binding(42)), now).is_ok());
}

fn v1_acquire(flags: u32, client: [u8; 16]) -> [u8; ACQUIRE_V1_SIZE] {
    let mut bytes = [0; ACQUIRE_V1_SIZE];
    bytes[..4].copy_from_slice(&VERSION_1.to_le_bytes());
    bytes[4..8].copy_from_slice(&flags.to_le_bytes());
    bytes[8..24].copy_from_slice(&client);
    bytes
}

fn v2_acquire(flags: u32, mode: [u32; 4], luid: (u32, i32)) -> [u8; ACQUIRE_V2_SIZE] {
    let mut bytes = [0; ACQUIRE_V2_SIZE];
    bytes[..4].copy_from_slice(&VERSION_2.to_le_bytes());
    bytes[4..8].copy_from_slice(&flags.to_le_bytes());
    bytes[8..24].fill(123);
    for (index, value) in mode.into_iter().enumerate() {
        bytes[24 + index * 4..28 + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[40..44].copy_from_slice(&luid.0.to_le_bytes());
    bytes[44..48].copy_from_slice(&luid.1.to_le_bytes());
    bytes
}

fn lease_command(version: u32, flags: u32, lease: u64) -> [u8; LEASE_SIZE] {
    let mut bytes = [0; LEASE_SIZE];
    bytes[..4].copy_from_slice(&version.to_le_bytes());
    bytes[4..8].copy_from_slice(&flags.to_le_bytes());
    bytes[8..16].copy_from_slice(&lease.to_le_bytes());
    bytes
}

#[test]
fn protocol_1_wire_is_unchanged() {
    let bytes = v1_acquire(0, [123; 16]);
    assert_eq!(
        parse(ACQUIRE, &bytes, GRANT_SIZE - 1),
        Err(BUFFER_TOO_SMALL)
    );
    assert_eq!(
        parse(ACQUIRE, &bytes, GRANT_SIZE),
        Ok(Command::Acquire(Request {
            version: VERSION_1,
            client: [123; 16],
            hdr: false,
            mode: None,
            render: 0,
        }))
    );
    let Ok(Command::Acquire(hdr)) = parse(ACQUIRE, &v1_acquire(1, [123; 16]), GRANT_SIZE) else {
        panic!("HDR request");
    };
    assert!(hdr.hdr);
    assert_eq!(
        parse(ACQUIRE, &v1_acquire(2, [123; 16]), GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(
        parse(ACQUIRE, &v1_acquire(0, [0; 16]), GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(
        parse(ACQUIRE, &v1_acquire(0, PERSISTENT_ID), GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
    let mut wrong_version = v1_acquire(0, [123; 16]);
    wrong_version[0] = 2;
    assert_eq!(
        parse(ACQUIRE, &wrong_version, GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(
        parse(ACQUIRE, &bytes[..16], GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(parse(0, &bytes, GRANT_SIZE), Err(INVALID_COMMAND));
}

#[test]
fn renew_and_release_accept_both_versions_and_keep_64_bit_leases() {
    for version in [VERSION_1, VERSION_2] {
        let bytes = lease_command(version, 0, u64::MAX);
        assert_eq!(parse(RELEASE, &bytes, 0), Ok(Command::Release(u64::MAX)));
        assert_eq!(parse(RENEW, &bytes, 0), Ok(Command::Renew(u64::MAX)));
        assert_eq!(parse(RENEW, &bytes, 4), Err(INVALID_PARAMETER));
    }
    assert_eq!(
        parse(RENEW, &lease_command(3, 0, 1), 0),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(
        parse(RENEW, &lease_command(1, 1, 1), 0),
        Err(INVALID_PARAMETER)
    );
    assert_eq!(
        parse(RENEW, &lease_command(1, 0, 0), 0),
        Err(INVALID_PARAMETER)
    );
}

#[test]
fn protocol_2_carries_the_mode_and_render_gpu() {
    let bytes = v2_acquire(1, [3024, 1964, 120, 1], (0xdead_beef, -2));
    let Ok(Command::Acquire(request)) = parse(ACQUIRE, &bytes, GRANT_SIZE) else {
        panic!("valid v2 request");
    };
    assert_eq!(request.version, VERSION_2);
    assert!(request.hdr);
    assert_eq!(request.mode, Some(mode(3024, 1964, 120)));
    assert_eq!(request.render, pack_luid(0xdead_beef, -2));
    assert_eq!(request.render >> 32, 0xffff_fffe);

    let catalog = v2_acquire(0, [0; 4], (0, 0));
    let Ok(Command::Acquire(request)) = parse(ACQUIRE, &catalog, GRANT_SIZE) else {
        panic!("v2 without a mode");
    };
    assert_eq!((request.mode, request.render), (None, 0));

    for invalid in [
        [1921, 1080, 60, 1],
        [1920, 1080, 0, 1],
        [1920, 1080, 60, 0],
        [0, 1080, 60, 1],
        [1920, 1080, 241, 1],
    ] {
        assert_eq!(
            parse(ACQUIRE, &v2_acquire(0, invalid, (0, 0)), GRANT_SIZE),
            Err(INVALID_PARAMETER),
            "{invalid:?}"
        );
    }
    let mut v1_in_v2_size = catalog;
    v1_in_v2_size[0] = 1;
    assert_eq!(
        parse(ACQUIRE, &v1_in_v2_size, GRANT_SIZE),
        Err(INVALID_PARAMETER)
    );
}

#[test]
fn query_reports_capabilities_in_a_fixed_layout() {
    let mut query = [0; QUERY_SIZE];
    query[..4].copy_from_slice(&VERSION_2.to_le_bytes());
    assert_eq!(parse(QUERY, &query, CAPS_SIZE), Ok(Command::Query));
    assert_eq!(parse(QUERY, &query, CAPS_SIZE - 1), Err(BUFFER_TOO_SMALL));
    query[4] = 1;
    assert_eq!(parse(QUERY, &query, CAPS_SIZE), Err(INVALID_PARAMETER));

    let caps = Caps {
        ready: true,
        hdr: true,
        render_select: true,
        persistent: false,
        free_slots: 3,
    }
    .encode();
    let field = |offset: usize| u32::from_le_bytes(caps[offset..offset + 4].try_into().unwrap());
    assert_eq!(field(0), VERSION_2);
    assert_eq!(field(4), CAPS_READY | CAPS_HDR | CAPS_RENDER_SELECT);
    assert_eq!((field(8), field(12)), (SLOT_COUNT as u32, 3));
    assert_eq!((field(16), field(20), field(24)), (7680, 4320, 240));
    let version: Vec<u16> = caps[28..34]
        .chunks(2)
        .map(|part| u16::from_le_bytes([part[0], part[1]]))
        .collect();
    assert_eq!(version, DRIVER_VERSION);
    assert_eq!(&caps[34..], &[0; 6]);
}

#[test]
fn duplicate_request_retains_the_target_and_another_handle_cannot_take_it() {
    let mut state = Leases::default();
    let now = Instant::now();
    let publish = acquire(&mut state, 10, 1, now);
    assert!(state.native_busy());
    assert_eq!(state.acquire(20, request(2), now), Err(BUSY));
    let target = Target {
        low: 0xdead_beef,
        high: -23,
        id: 500,
    };
    let grant = state
        .published(
            publish,
            Ok(Binding {
                monitor: 42,
                target,
            }),
            now,
        )
        .unwrap();
    assert_eq!(
        state.acquire(10, request(1), now),
        Ok(Change::Existing(grant))
    );
    // The same monitor asked for through protocol 2 is still the same monitor.
    let v2 = Request {
        version: VERSION_2,
        ..request(1)
    };
    assert_eq!(state.acquire(10, v2, now), Ok(Change::Existing(grant)));
    let hdr = Request {
        hdr: true,
        ..request(1)
    };
    assert_eq!(state.acquire(10, hdr, now), Err(BUSY));
    let other_mode = Request {
        mode: Some(mode(2560, 1440, 120)),
        ..request(1)
    };
    assert_eq!(state.acquire(10, other_mode, now), Err(BUSY));
    assert_eq!(state.acquire(20, request(1), now), Err(BUSY));
    assert_eq!(state.acquire(10, request(2), now), Err(BUSY));
    for version in [VERSION_1, VERSION_2] {
        let bytes = grant.encode(version);
        assert_eq!(&bytes[..4], &version.to_le_bytes());
        assert_eq!(&bytes[4..8], &500_u32.to_le_bytes());
        assert_eq!(&bytes[8..16], &publish.lease.to_le_bytes());
        assert_eq!(&bytes[16..20], &0xdead_beef_u32.to_le_bytes());
        assert_eq!(&bytes[20..24], &(-23_i32).to_le_bytes());
    }
}

#[test]
fn failed_arrival_frees_only_its_slot_and_close_preserves_other_owners() {
    let mut state = Leases::default();
    let now = Instant::now();
    for id in 1..=4_u8 {
        let publish = acquire(&mut state, usize::from(id), id, now);
        assert_eq!(publish.connector(), u32::from(id));
        state
            .published(publish, Ok(binding(usize::from(id) + 10)), now)
            .unwrap();
    }
    assert_eq!(state.free_slots(), 0);
    assert_eq!(state.acquire(5, request(5), now), Err(FULL));
    state.close(2);
    let removal = state.next_removal(now).unwrap();
    assert_eq!(removal.binding.monitor, 12);
    state.removed(removal, true, now);
    assert_eq!(state.free_slots(), 1);
    assert!(state.next_removal(now).is_none());
    let publish = acquire(&mut state, 5, 5, now);
    assert_eq!(publish.connector(), 2);
    assert_eq!(
        state.published(publish, Err(INVALID_PARAMETER), now),
        Err(INVALID_PARAMETER)
    );
    let publish = acquire(&mut state, 6, 6, now);
    assert_eq!(publish.connector(), 2);
}

#[test]
fn a_live_lease_keeps_its_render_gpu_until_it_ends() {
    let mut state = Leases::default();
    let now = Instant::now();
    let on = |id: u8, render: u64| Request {
        render,
        ..request(id)
    };
    let first = acquire_with(&mut state, 1, on(1, 7), now);
    // Even while the first monitor is still arriving, another GPU is refused.
    state.published(first, Ok(binding(11)), now).unwrap();
    assert_eq!(state.acquire(2, on(2, 8), now), Err(RENDER_CONFLICT));
    // The same GPU, or no preference at all, can share the adapter.
    let same = acquire_with(&mut state, 2, on(2, 7), now);
    state.published(same, Ok(binding(12)), now).unwrap();
    let any = acquire_with(&mut state, 3, on(3, 0), now);
    state.published(any, Ok(binding(13)), now).unwrap();
    // Once the leases that pinned GPU 7 are revoked, GPU 8 may take over.
    state.close(1);
    assert_eq!(state.acquire(4, on(4, 8), now), Err(RENDER_CONFLICT));
    state.close(2);
    let removal = state.next_removal(now).unwrap();
    state.removed(removal, true, now);
    let removal = state.next_removal(now).unwrap();
    state.removed(removal, true, now);
    assert!(matches!(
        state.acquire(4, on(4, 8), now),
        Ok(Change::Publish(_))
    ));
}
