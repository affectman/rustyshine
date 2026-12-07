use std::{cell::RefCell, collections::HashSet};

use super::*;
use crate::{
    leases::{Target, VERSION_1, VERSION_2},
    monitor::ModeRequest,
};

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Render(u64),
    Publish {
        connector: u32,
        preferred: (u32, u32, u32, u32),
        hdr: bool,
    },
    Depart(usize),
}

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<Call>>,
    closed: RefCell<HashSet<usize>>,
    /// Files whose handle closes while their monitor is being published.
    close_during_publish: RefCell<HashSet<usize>>,
    owner: RefCell<usize>,
    next_monitor: RefCell<usize>,
}

impl Native for Fake {
    fn publish(
        &self,
        _adapter: usize,
        connector: u32,
        _lease: u64,
        _client: &ClientId,
        description: Description,
    ) -> Result<Binding, Status> {
        let mode = description.modes[0];
        self.calls.borrow_mut().push(Call::Publish {
            connector,
            preferred: (
                mode.width,
                mode.height,
                mode.refresh_numerator,
                mode.refresh_denominator,
            ),
            hdr: description.hdr,
        });
        let owner = *self.owner.borrow();
        if self.close_during_publish.borrow().contains(&owner) {
            self.closed.borrow_mut().insert(owner);
        }
        let monitor = {
            let mut next = self.next_monitor.borrow_mut();
            *next += 1;
            100 + *next
        };
        Ok(Binding {
            monitor,
            target: Target {
                low: 1,
                high: 0,
                id: monitor as u32,
            },
        })
    }

    fn depart(&self, monitor: usize) -> Status {
        self.calls.borrow_mut().push(Call::Depart(monitor));
        0
    }

    fn file_closed(&self, file: usize) -> bool {
        self.closed.borrow().contains(&file)
    }

    fn set_render_adapter(&self, _adapter: usize, luid: u64) {
        self.calls.borrow_mut().push(Call::Render(luid));
    }
}

fn device(profile: u32, features: u32) -> SessionDevice<Fake> {
    let device = SessionDevice::new(Fake::default());
    device.bind(
        Adapter {
            handle: 1,
            profile,
            features,
        },
        0,
    );
    device.set_power(true);
    device
}

fn request(id: u8) -> Request {
    Request {
        version: VERSION_2,
        client: [id; 16],
        hdr: false,
        mode: Some(ModeRequest {
            width: 2560,
            height: 1600,
            refresh_numerator: 120,
            refresh_denominator: 1,
        }),
        render: 0,
    }
}

fn acquire(device: &SessionDevice<Fake>, file: usize, request: Request) -> Result<Reply, Status> {
    *device.native.owner.borrow_mut() = file;
    device.control(file, Command::Acquire(request))
}

fn calls(device: &SessionDevice<Fake>) -> Vec<Call> {
    device.native.calls.borrow_mut().drain(..).collect()
}

#[test]
fn a_v2_lease_gets_its_mode_as_the_preferred_one() {
    let device = device(HDR_PROFILE, 0);
    let Ok(Reply::Grant(grant, version)) = acquire(&device, 10, request(1)) else {
        panic!("granted");
    };
    assert_eq!(version, VERSION_2);
    assert_eq!(grant.target.id, 101);
    assert_eq!(
        calls(&device),
        [Call::Publish {
            connector: 1,
            preferred: (2560, 1600, 120, 1),
            hdr: false,
        }]
    );
    let hdr = Request {
        hdr: true,
        ..request(2)
    };
    assert!(acquire(&device, 11, hdr).is_ok());
    assert_eq!(
        calls(&device),
        [Call::Publish {
            connector: 2,
            preferred: (2560, 1600, 120, 1),
            hdr: true,
        }]
    );
}

#[test]
fn a_v1_lease_keeps_the_catalog_and_answers_in_v1() {
    let device = device(STANDARD_PROFILE, 0);
    let v1 = Request {
        version: VERSION_1,
        mode: None,
        ..request(1)
    };
    let Ok(Reply::Grant(_, version)) = acquire(&device, 10, v1) else {
        panic!("granted");
    };
    assert_eq!(version, VERSION_1);
    assert_eq!(
        calls(&device),
        [Call::Publish {
            connector: 1,
            preferred: (1920, 1080, 60, 1),
            hdr: false,
        }]
    );
}

#[test]
fn the_render_gpu_is_set_before_the_monitor_arrives_and_only_when_supported() {
    let device = device(STANDARD_PROFILE, FEATURE_RENDER_SELECT);
    let pinned = Request {
        render: 0x7_0000_0042,
        ..request(1)
    };
    acquire(&device, 10, pinned).unwrap();
    let recorded = calls(&device);
    assert_eq!(recorded[0], Call::Render(0x7_0000_0042));
    assert!(matches!(recorded[1], Call::Publish { .. }));
    // No preference leaves the adapter alone.
    acquire(&device, 11, request(2)).unwrap();
    assert!(matches!(calls(&device)[..], [Call::Publish { .. }]));
    // A different GPU waits until the pinned lease ends.
    let other = Request {
        render: 0x8,
        ..request(3)
    };
    assert_eq!(acquire(&device, 12, other), Err(leases::RENDER_CONFLICT));
    assert!(calls(&device).is_empty());

    let unsupported = device_without_render();
    acquire(&unsupported, 10, pinned).unwrap();
    assert!(matches!(calls(&unsupported)[..], [Call::Publish { .. }]));
}

fn device_without_render() -> SessionDevice<Fake> {
    device(STANDARD_PROFILE, 0)
}

#[test]
fn refusals_leave_every_slot_free() {
    let device = device(STANDARD_PROFILE, 0);
    let hdr = Request {
        hdr: true,
        ..request(1)
    };
    assert_eq!(acquire(&device, 10, hdr), Err(leases::NOT_SUPPORTED));
    // Valid on the wire, but no exact timing below the pixel clock limit.
    let too_fast = Request {
        mode: Some(ModeRequest {
            width: 7680,
            height: 4320,
            refresh_numerator: 240,
            refresh_denominator: 1,
        }),
        ..request(1)
    };
    assert_eq!(acquire(&device, 10, too_fast), Err(leases::NOT_SUPPORTED));
    assert!(calls(&device).is_empty());
    let Ok(Reply::Caps(caps)) = device.control(10, Command::Query) else {
        panic!("caps");
    };
    assert_eq!(caps.free_slots, leases::SLOT_COUNT as u32);
}

#[test]
fn a_handle_closed_during_publication_departs_its_monitor() {
    let device = device(STANDARD_PROFILE, 0);
    device.native.close_during_publish.borrow_mut().insert(10);
    assert_eq!(acquire(&device, 10, request(1)), Err(leases::CLOSED));
    assert!(matches!(
        calls(&device)[..],
        [Call::Publish { .. }, Call::Depart(101)]
    ));
    // The identity is free again for a new handle.
    assert!(acquire(&device, 11, request(1)).is_ok());
}

#[test]
fn release_departs_and_renew_needs_a_powered_adapter() {
    let device = device(STANDARD_PROFILE, 0);
    let Ok(Reply::Grant(grant, _)) = acquire(&device, 10, request(1)) else {
        panic!("granted");
    };
    calls(&device);
    assert_eq!(
        device.control(10, Command::Renew(grant.lease)),
        Ok(Reply::Done)
    );
    assert_eq!(
        device.control(10, Command::Release(grant.lease)),
        Ok(Reply::Done)
    );
    assert_eq!(calls(&device), [Call::Depart(101)]);
    let Ok(Reply::Grant(grant, _)) = acquire(&device, 10, request(1)) else {
        panic!("granted again");
    };
    device.set_power(false);
    assert_eq!(
        device.control(10, Command::Renew(grant.lease)),
        Err(leases::NOT_READY)
    );
}

#[test]
fn query_works_before_the_adapter_is_ready() {
    let device = SessionDevice::new(Fake::default());
    let Ok(Reply::Caps(caps)) = device.control(10, Command::Query) else {
        panic!("caps");
    };
    assert_eq!(
        caps,
        Caps {
            free_slots: leases::SLOT_COUNT as u32,
            ..Caps::default()
        }
    );
    assert_eq!(
        device.control(10, Command::Acquire(request(1))),
        Err(leases::NOT_READY)
    );
    device.bind(
        Adapter {
            handle: 1,
            profile: HDR_PROFILE,
            features: FEATURE_RENDER_SELECT | FEATURE_PERSISTENT,
        },
        0,
    );
    device.set_power(true);
    let Ok(Reply::Caps(caps)) = device.control(10, Command::Query) else {
        panic!("caps");
    };
    assert!(caps.ready && caps.hdr && caps.render_select && caps.persistent);
}

#[test]
fn replies_fill_exactly_their_wire_size() {
    let mut output = [0xaa; 64];
    let grant = Grant {
        lease: 9,
        target: Target::default(),
    };
    assert_eq!(
        Reply::Grant(grant, VERSION_2).write(&mut output),
        leases::GRANT_SIZE
    );
    assert_eq!(output[leases::GRANT_SIZE], 0xaa);
    assert_eq!(
        Reply::Caps(Caps::default()).write(&mut output),
        leases::CAPS_SIZE
    );
    assert_eq!(Reply::Done.write(&mut output), 0);
}

#[test]
fn owner_cleanup_os_removal_and_pnp_stop_end_leases_without_leaking_slots() {
    let device = device(STANDARD_PROFILE, 0);
    let Ok(Reply::Grant(first, _)) = acquire(&device, 10, request(1)) else {
        panic!("granted");
    };
    acquire(&device, 11, request(2)).unwrap();
    calls(&device);
    // The owner's handle closes: the next timer tick departs its monitor.
    device.file_closed(10);
    device.sweep();
    assert_eq!(calls(&device), [Call::Depart(101)]);
    assert_eq!(
        device.control(10, Command::Renew(first.lease)),
        Err(leases::NOT_FOUND)
    );
    // Windows removed the second monitor on its own; nothing is departed twice.
    let Ok(Reply::Grant(second, _)) = acquire(&device, 11, request(2)) else {
        panic!("existing grant");
    };
    device.monitor_gone(second.lease);
    device.sweep();
    assert!(calls(&device).is_empty());
    // PnP stop drops every lease; a new generation starts empty.
    acquire(&device, 12, request(3)).unwrap();
    device.forget_adapter(1);
    let Ok(Reply::Caps(caps)) = device.control(12, Command::Query) else {
        panic!("caps");
    };
    assert!(!caps.ready);
    assert_eq!(caps.free_slots, leases::SLOT_COUNT as u32);
    device.bind(
        Adapter {
            handle: 2,
            profile: STANDARD_PROFILE,
            features: 0,
        },
        1,
    );
    device.set_power(true);
    assert!(acquire(&device, 12, request(3)).is_ok());
}
