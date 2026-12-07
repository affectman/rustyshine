//! The lease table and its wire format. No native calls happen here.
//!
//! Protocol 1 asks for a monitor with the catalog modes. Protocol 2 adds the
//! mode the client needs and its preferred render GPU, and `QUERY` reports what
//! the driver supports. Renew and Release are the same in both versions.

use std::time::{Duration, Instant};

use crate::monitor::ModeRequest;

pub(crate) type Status = i32;
pub(crate) type ClientId = [u8; 16];
pub(crate) const VERSION_1: u32 = 1;
pub(crate) const VERSION_2: u32 = 2;
pub(crate) const ACQUIRE_V1_SIZE: usize = 24;
pub(crate) const ACQUIRE_V2_SIZE: usize = 48;
pub(crate) const GRANT_SIZE: usize = 24;
pub(crate) const LEASE_SIZE: usize = 16;
pub(crate) const QUERY_SIZE: usize = 8;
pub(crate) const CAPS_SIZE: usize = 40;
#[cfg_attr(not(all(feature = "driver", target_os = "windows")), allow(dead_code))]
pub(crate) const MAX_INPUT_SIZE: usize = ACQUIRE_V2_SIZE;
pub(crate) const SLOT_COUNT: usize = 4;
pub(crate) const ACQUIRE: u32 = 0x0022_e400;
pub(crate) const RENEW: u32 = 0x0022_e404;
pub(crate) const RELEASE: u32 = 0x0022_e408;
pub(crate) const QUERY: u32 = 0x0022_e40c;
pub(crate) const BUFFER_TOO_SMALL: Status = 0xc000_0023_u32 as i32;
pub(crate) const INVALID_PARAMETER: Status = 0xc000_000d_u32 as i32;
pub(crate) const INVALID_COMMAND: Status = 0xc000_0010_u32 as i32;
pub(crate) const NOT_FOUND: Status = 0xc000_0225_u32 as i32;
pub(crate) const BUSY: Status = 0x8000_0011_u32 as i32;
pub(crate) const CLOSED: Status = 0xc000_0128_u32 as i32;
pub(crate) const EXPIRED: Status = 0xc000_00b5_u32 as i32;
pub(crate) const FULL: Status = 0xc000_009a_u32 as i32;
pub(crate) const NOT_READY: Status = 0xc000_00a3_u32 as i32;
pub(crate) const NOT_SUPPORTED: Status = 0xc000_00bb_u32 as i32;
/// Another live lease keeps the adapter on a different render GPU.
/// `STATUS_SHARING_VIOLATION` reaches the caller as `ERROR_SHARING_VIOLATION` (32);
/// `STATUS_RESOURCE_IN_USE` would arrive as the ambiguous `ERROR_INTERNAL_ERROR`.
pub(crate) const RENDER_CONFLICT: Status = 0xc000_0043_u32 as i32;
const LEASE_DURATION: Duration = Duration::from_secs(10);
const DEPARTURE_RETRY: Duration = Duration::from_secs(2);
const PERSISTENT_ID: ClientId = [
    0x8c, 0x39, 0x4f, 0x70, 0x75, 0xb7, 0xb0, 0x4b, 0xa3, 0x57, 0xdf, 0x91, 0x42, 0x28, 0x6b, 0x10,
];

/// What one ACQUIRE asks for. `render` is the packed LUID of the preferred GPU, or 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) version: u32,
    pub(crate) client: ClientId,
    pub(crate) hdr: bool,
    pub(crate) mode: Option<ModeRequest>,
    pub(crate) render: u64,
}

impl Request {
    /// Whether two requests describe the same monitor. The wire version does not.
    fn same_monitor(&self, other: &Self) -> bool {
        (self.client, self.hdr, self.mode, self.render)
            == (other.client, other.hdr, other.mode, other.render)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Acquire(Request),
    Renew(u64),
    Release(u64),
    Query,
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("checked size"))
}

pub(crate) fn pack_luid(low: u32, high: i32) -> u64 {
    u64::from(high as u32) << 32 | u64::from(low)
}

/// Validate a request completely before anything changes state.
pub(crate) fn parse(code: u32, bytes: &[u8], output: usize) -> Result<Command, Status> {
    let (sizes, minimum_output): (&[usize], usize) = match code {
        ACQUIRE => (&[ACQUIRE_V1_SIZE, ACQUIRE_V2_SIZE], GRANT_SIZE),
        RENEW | RELEASE => (&[LEASE_SIZE], 0),
        QUERY => (&[QUERY_SIZE], CAPS_SIZE),
        _ => return Err(INVALID_COMMAND),
    };
    if !sizes.contains(&bytes.len()) {
        return Err(INVALID_PARAMETER);
    }
    let version = word(bytes, 0);
    let flags = word(bytes, 4);
    if output < minimum_output {
        return Err(BUFFER_TOO_SMALL);
    }
    match code {
        ACQUIRE => {
            let expected = if bytes.len() == ACQUIRE_V1_SIZE {
                VERSION_1
            } else {
                VERSION_2
            };
            if version != expected || flags > 1 {
                return Err(INVALID_PARAMETER);
            }
            let client: ClientId = bytes[8..24].try_into().expect("checked size");
            if client == [0; 16] || client == PERSISTENT_ID {
                return Err(INVALID_PARAMETER);
            }
            let (mode, render) = if version == VERSION_2 {
                let mode = ModeRequest {
                    width: word(bytes, 24),
                    height: word(bytes, 28),
                    refresh_numerator: word(bytes, 32),
                    refresh_denominator: word(bytes, 36),
                };
                let mode = if bytes[24..40] == [0; 16] {
                    None
                } else if mode.is_valid() {
                    Some(mode)
                } else {
                    return Err(INVALID_PARAMETER);
                };
                (mode, pack_luid(word(bytes, 40), word(bytes, 44) as i32))
            } else {
                (None, 0)
            };
            Ok(Command::Acquire(Request {
                version,
                client,
                hdr: flags == 1,
                mode,
                render,
            }))
        }
        QUERY => {
            if version == 0 || flags != 0 {
                return Err(INVALID_PARAMETER);
            }
            Ok(Command::Query)
        }
        _ => {
            if !matches!(version, VERSION_1 | VERSION_2) || flags != 0 || output != 0 {
                return Err(INVALID_PARAMETER);
            }
            let lease = u64::from_le_bytes(bytes[8..16].try_into().expect("checked size"));
            if lease == 0 {
                return Err(INVALID_PARAMETER);
            }
            Ok(if code == RENEW {
                Command::Renew(lease)
            } else {
                Command::Release(lease)
            })
        }
    }
}

pub(crate) fn serial(client: ClientId) -> u32 {
    let hash = client.into_iter().fold(2_166_136_261_u32, |value, byte| {
        (value ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    hash.max(1)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct Target {
    pub(crate) low: u32,
    pub(crate) high: i32,
    pub(crate) id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub(crate) monitor: usize,
    pub(crate) target: Target,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    pub(crate) lease: u64,
    pub(crate) target: Target,
}

impl Grant {
    /// The grant answers in the protocol version of the request.
    pub(crate) fn encode(self, version: u32) -> [u8; GRANT_SIZE] {
        let mut result = [0; GRANT_SIZE];
        result[..4].copy_from_slice(&version.to_le_bytes());
        result[4..8].copy_from_slice(&self.target.id.to_le_bytes());
        result[8..16].copy_from_slice(&self.lease.to_le_bytes());
        result[16..20].copy_from_slice(&self.target.low.to_le_bytes());
        result[20..24].copy_from_slice(&self.target.high.to_le_bytes());
        result
    }
}

/// The answer to QUERY.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Caps {
    pub(crate) ready: bool,
    pub(crate) hdr: bool,
    pub(crate) render_select: bool,
    pub(crate) persistent: bool,
    pub(crate) free_slots: u32,
}

pub(crate) const CAPS_READY: u32 = 1;
pub(crate) const CAPS_HDR: u32 = 2;
pub(crate) const CAPS_RENDER_SELECT: u32 = 4;
pub(crate) const CAPS_PERSISTENT: u32 = 8;

const fn version_part(text: &str) -> u16 {
    let bytes = text.as_bytes();
    let mut value: u16 = 0;
    let mut index = 0;
    while index < bytes.len() {
        value = value * 10 + (bytes[index] - b'0') as u16;
        index += 1;
    }
    value
}

pub(crate) const DRIVER_VERSION: [u16; 3] = [
    version_part(env!("CARGO_PKG_VERSION_MAJOR")),
    version_part(env!("CARGO_PKG_VERSION_MINOR")),
    version_part(env!("CARGO_PKG_VERSION_PATCH")),
];

impl Caps {
    pub(crate) fn encode(self) -> [u8; CAPS_SIZE] {
        use crate::monitor::{MAX_HEIGHT, MAX_REFRESH, MAX_WIDTH};

        let flags = [
            (self.ready, CAPS_READY),
            (self.hdr, CAPS_HDR),
            (self.render_select, CAPS_RENDER_SELECT),
            (self.persistent, CAPS_PERSISTENT),
        ]
        .into_iter()
        .filter(|(set, _)| *set)
        .fold(0, |flags, (_, bit)| flags | bit);
        let mut result = [0; CAPS_SIZE];
        for (offset, value) in [
            VERSION_2,
            flags,
            SLOT_COUNT as u32,
            self.free_slots,
            MAX_WIDTH,
            MAX_HEIGHT,
            MAX_REFRESH,
        ]
        .into_iter()
        .enumerate()
        {
            result[offset * 4..offset * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (index, part) in DRIVER_VERSION.into_iter().enumerate() {
            result[28 + index * 2..30 + index * 2].copy_from_slice(&part.to_le_bytes());
        }
        result
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Publish {
    slot: usize,
    pub(crate) lease: u64,
}

impl Publish {
    pub(crate) fn connector(self) -> u32 {
        self.slot as u32 + 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Existing(Grant),
    Publish(Publish),
}

#[derive(Clone, Copy)]
pub(crate) struct Removal {
    slot: usize,
    pub(crate) binding: Binding,
}

#[derive(Clone, Copy)]
enum Phase {
    Publishing { gone: bool },
    Attached(Binding, Instant),
    Retiring(Binding, Option<Instant>),
    Departing { gone: bool },
}

struct Slot {
    owner: Option<usize>,
    request: Request,
    lease: u64,
    phase: Phase,
}

impl Slot {
    fn revoke(&mut self) {
        self.owner = None;
        if let Phase::Attached(binding, _) = self.phase {
            self.phase = Phase::Retiring(binding, None);
        }
    }

    /// Whether this lease still counts for the render GPU of the adapter.
    fn holds_render(&self) -> bool {
        self.owner.is_some() && matches!(self.phase, Phase::Publishing { .. } | Phase::Attached(..))
    }
}

#[derive(Default)]
pub(crate) struct Leases {
    slots: [Option<Slot>; SLOT_COUNT],
    sequence: u64,
}

impl Leases {
    pub(crate) fn native_busy(&self) -> bool {
        self.slots.iter().flatten().any(|entry| {
            matches!(
                entry.phase,
                Phase::Publishing { .. } | Phase::Departing { .. }
            )
        })
    }

    pub(crate) fn free_slots(&self) -> u32 {
        self.slots.iter().filter(|slot| slot.is_none()).count() as u32
    }

    pub(crate) fn acquire(
        &mut self,
        owner: usize,
        request: Request,
        now: Instant,
    ) -> Result<Change, Status> {
        self.expire(now);
        for entry in self.slots.iter().flatten() {
            if entry.owner == Some(owner)
                && entry.request.same_monitor(&request)
                && let Phase::Attached(binding, _) = entry.phase
            {
                return Ok(Change::Existing(Grant {
                    lease: entry.lease,
                    target: binding.target,
                }));
            }
            if entry.owner == Some(owner)
                || entry.request.client == request.client
                || serial(entry.request.client) == serial(request.client)
            {
                return Err(BUSY);
            }
        }
        if self.native_busy() {
            return Err(BUSY);
        }
        // The render GPU belongs to the whole adapter. Leases that stated no
        // preference follow whichever GPU the adapter uses.
        if request.render != 0
            && self.slots.iter().flatten().any(|entry| {
                entry.holds_render()
                    && entry.request.render != 0
                    && entry.request.render != request.render
            })
        {
            return Err(RENDER_CONFLICT);
        }
        let slot = self.slots.iter().position(Option::is_none).ok_or(FULL)?;
        let lease = self.sequence.checked_add(1).ok_or(FULL)?;
        self.sequence = lease;
        self.slots[slot] = Some(Slot {
            owner: Some(owner),
            request,
            lease,
            phase: Phase::Publishing { gone: false },
        });
        Ok(Change::Publish(Publish { slot, lease }))
    }

    pub(crate) fn published(
        &mut self,
        publish: Publish,
        result: Result<Binding, Status>,
        now: Instant,
    ) -> Result<Grant, Status> {
        let slot = &mut self.slots[publish.slot];
        let entry = slot
            .as_mut()
            .expect("a publish claim stays reserved until it completes");
        match result {
            Ok(_) if matches!(entry.phase, Phase::Publishing { gone: true }) => {
                *slot = None;
                Err(NOT_READY)
            }
            Ok(binding) if entry.owner.is_some() => {
                entry.phase = Phase::Attached(binding, now + LEASE_DURATION);
                Ok(Grant {
                    lease: entry.lease,
                    target: binding.target,
                })
            }
            Ok(binding) => {
                entry.phase = Phase::Retiring(binding, None);
                Err(CLOSED)
            }
            Err(status) => {
                *slot = None;
                Err(status)
            }
        }
    }

    fn owned(&mut self, owner: usize, lease: u64, now: Instant) -> Result<&mut Slot, Status> {
        let entry = self
            .slots
            .iter_mut()
            .flatten()
            .find(|entry| entry.owner == Some(owner) && entry.lease == lease)
            .ok_or(NOT_FOUND)?;
        if let Phase::Attached(_, deadline) = entry.phase {
            if deadline <= now {
                entry.revoke();
                return Err(EXPIRED);
            }
            return Ok(entry);
        }
        Err(NOT_FOUND)
    }

    pub(crate) fn renew(&mut self, owner: usize, lease: u64, now: Instant) -> Result<(), Status> {
        let entry = self.owned(owner, lease, now)?;
        if let Phase::Attached(_, ref mut deadline) = entry.phase {
            *deadline = now + LEASE_DURATION;
        }
        Ok(())
    }

    pub(crate) fn release(&mut self, owner: usize, lease: u64, now: Instant) -> Result<(), Status> {
        self.owned(owner, lease, now)?.revoke();
        Ok(())
    }

    pub(crate) fn close(&mut self, owner: usize) {
        for entry in self
            .slots
            .iter_mut()
            .flatten()
            .filter(|entry| entry.owner == Some(owner))
        {
            entry.revoke();
        }
    }

    fn expire(&mut self, now: Instant) {
        for entry in self.slots.iter_mut().flatten() {
            if matches!(entry.phase, Phase::Attached(_, deadline) if deadline <= now) {
                entry.revoke();
            }
        }
    }

    pub(crate) fn next_removal(&mut self, now: Instant) -> Option<Removal> {
        self.expire(now);
        if self.native_busy() {
            return None;
        }
        for (slot, entry) in self.slots.iter_mut().enumerate() {
            if let Some(entry) = entry
                && let Phase::Retiring(binding, retry) = entry.phase
                && retry.is_none_or(|time| time <= now)
            {
                entry.phase = Phase::Departing { gone: false };
                return Some(Removal { slot, binding });
            }
        }
        None
    }

    pub(crate) fn removed(&mut self, removal: Removal, departed: bool, now: Instant) {
        let slot = &mut self.slots[removal.slot];
        let entry = slot
            .as_mut()
            .expect("the departure claim keeps the slot reserved");
        if departed || matches!(entry.phase, Phase::Departing { gone: true }) {
            *slot = None;
        } else {
            entry.phase = Phase::Retiring(removal.binding, Some(now + DEPARTURE_RETRY));
        }
    }

    pub(crate) fn monitor_gone(&mut self, lease: u64) {
        let Some(slot) = self
            .slots
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|entry| entry.lease == lease))
        else {
            return;
        };
        let entry = slot.as_mut().expect("lookup found an occupied slot");
        match &mut entry.phase {
            Phase::Publishing { gone } | Phase::Departing { gone } => *gone = true,
            Phase::Attached(..) | Phase::Retiring(..) => *slot = None,
        }
    }

    pub(crate) fn invalidate(&mut self) {
        debug_assert!(
            !self.native_busy(),
            "native calls must drain before PnP stop"
        );
        self.slots = Default::default();
    }
}

#[cfg(test)]
mod tests;
