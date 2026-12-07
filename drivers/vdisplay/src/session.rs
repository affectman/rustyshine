//! The WDF device owns this object. File callbacks carry identity, and the
//! lease table never keeps a reference to a closed file object.
//!
//! IddCx calls go through [`Native`], so the control logic is tested without WDK.

use std::{
    sync::{Condvar, Mutex},
    time::Instant,
};

use crate::{
    leases::{self, Binding, Caps, Change, ClientId, Command, Grant, Leases, Request, Status},
    monitor::{self, Description, HDR_PROFILE, Identity, STANDARD_PROFILE},
};

/// The adapter can follow a preferred render GPU.
pub(crate) const FEATURE_RENDER_SELECT: u32 = 1;
/// The adapter shows the persistent monitor `RSV0001`.
pub(crate) const FEATURE_PERSISTENT: u32 = 2;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Adapter {
    pub(crate) handle: usize,
    pub(crate) profile: u32,
    pub(crate) features: u32,
}

/// What the lease logic needs from WDF and IddCx.
pub(crate) trait Native {
    /// Create and announce a session monitor. The description moves to the
    /// monitor, which frees it on every path.
    fn publish(
        &self,
        adapter: usize,
        connector: u32,
        lease: u64,
        client: &ClientId,
        description: Description,
    ) -> Result<Binding, Status>;
    fn depart(&self, monitor: usize) -> Status;
    fn file_closed(&self, file: usize) -> bool;
    fn set_render_adapter(&self, adapter: usize, luid: u64);
}

#[derive(Default)]
struct State {
    powered: bool,
    generation: u64,
    adapter: Option<Adapter>,
    leases: Leases,
}

pub(crate) struct SessionDevice<N> {
    native: N,
    state: Mutex<State>,
    idle: Condvar,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Grant(Grant, u32),
    Caps(Caps),
    Done,
}

impl Reply {
    /// Write the response and return its size. `parse` checked the capacity.
    pub(crate) fn write(&self, output: &mut [u8]) -> usize {
        match self {
            Self::Grant(grant, version) => {
                output[..leases::GRANT_SIZE].copy_from_slice(&grant.encode(*version));
                leases::GRANT_SIZE
            }
            Self::Caps(caps) => {
                output[..leases::CAPS_SIZE].copy_from_slice(&caps.encode());
                leases::CAPS_SIZE
            }
            Self::Done => 0,
        }
    }
}

fn caps(state: &State) -> Caps {
    let adapter = state.adapter.filter(|_| state.powered);
    let feature = |bit| adapter.is_some_and(|adapter| adapter.features & bit != 0);
    Caps {
        ready: adapter.is_some(),
        hdr: adapter.is_some_and(|adapter| adapter.profile == HDR_PROFILE),
        render_select: feature(FEATURE_RENDER_SELECT),
        persistent: feature(FEATURE_PERSISTENT),
        free_slots: state.leases.free_slots(),
    }
}

/// The monitor a request gets on this adapter. An SDR lease on the HDR adapter
/// receives the Standard EDID; a requested mode without an exact timing is refused.
fn description(adapter: Adapter, request: &Request) -> Result<Description, Status> {
    if request.hdr && adapter.profile != HDR_PROFILE {
        return Err(leases::NOT_SUPPORTED);
    }
    let profile = match (adapter.profile, request.hdr) {
        (HDR_PROFILE, false) => STANDARD_PROFILE,
        (profile, _) => profile,
    };
    let identity = Identity::Session(leases::serial(request.client));
    monitor::describe(profile, identity, request.mode).ok_or(leases::NOT_SUPPORTED)
}

impl<N: Native> SessionDevice<N> {
    pub(crate) fn new(native: N) -> Self {
        Self {
            native,
            state: Mutex::default(),
            idle: Condvar::new(),
        }
    }

    pub(crate) fn control(&self, file: usize, command: Command) -> Result<Reply, Status> {
        let mut state = self.state.lock().unwrap();
        // The WDF request owns a reference to its file object until completion.
        // Cleanup sets the close latch before acquiring this lock to revoke existing claims.
        if self.native.file_closed(file) {
            return Err(leases::CLOSED);
        }
        let now = Instant::now();
        let request = match command {
            Command::Query => return Ok(Reply::Caps(caps(&state))),
            Command::Release(lease) => {
                state.leases.release(file, lease, now)?;
                drop(state);
                self.sweep();
                return Ok(Reply::Done);
            }
            Command::Renew(lease) => {
                state
                    .adapter
                    .filter(|_| state.powered)
                    .ok_or(leases::NOT_READY)?;
                return state.leases.renew(file, lease, now).map(|()| Reply::Done);
            }
            Command::Acquire(request) => request,
        };
        let adapter = state
            .adapter
            .filter(|_| state.powered)
            .ok_or(leases::NOT_READY)?;
        // Everything that can be refused is refused before the table changes.
        let description = description(adapter, &request)?;
        let claim = match state.leases.acquire(file, request, now)? {
            Change::Existing(grant) => return Ok(Reply::Grant(grant, request.version)),
            Change::Publish(claim) => claim,
        };
        drop(state);
        // The claim reserves the adapter's native operations until it completes.
        if request.render != 0 && adapter.features & FEATURE_RENDER_SELECT != 0 {
            self.native
                .set_render_adapter(adapter.handle, request.render);
        }
        let arrived = self.native.publish(
            adapter.handle,
            claim.connector(),
            claim.lease,
            &request.client,
            description,
        );

        let mut state = self.state.lock().unwrap();
        // The request still owns its file object while the native call completes.
        if self.native.file_closed(file) {
            state.leases.close(file);
        }
        let result = state.leases.published(claim, arrived, Instant::now());
        self.idle.notify_all();
        drop(state);
        if result == Err(leases::CLOSED) {
            self.sweep();
        }
        result.map(|grant| Reply::Grant(grant, request.version))
    }

    pub(crate) fn sweep(&self) {
        loop {
            let mut state = self.state.lock().unwrap();
            if !state.powered {
                return;
            }
            let Some(removal) = state.leases.next_removal(Instant::now()) else {
                return;
            };
            drop(state);
            // Only the current removal claim can use the arrived monitor handle.
            let status = self.native.depart(removal.binding.monitor);
            let mut state = self.state.lock().unwrap();
            state.leases.removed(removal, status >= 0, Instant::now());
            self.idle.notify_all();
        }
    }

    pub(crate) fn bind(&self, adapter: Adapter, generation: u64) {
        let mut state = self.state.lock().unwrap();
        if state.generation == generation {
            state.adapter = Some(adapter);
        }
    }

    pub(crate) fn set_power(&self, powered: bool) {
        let mut state = self.state.lock().unwrap();
        state.powered = powered;
        if !powered {
            // D0 exit blocks new native operations and drains the one already in progress.
            drop(
                self.idle
                    .wait_while(state, |state| state.leases.native_busy())
                    .unwrap(),
            );
        }
    }

    pub(crate) fn file_closed(&self, file: usize) {
        self.state.lock().unwrap().leases.close(file);
    }

    pub(crate) fn monitor_gone(&self, lease: u64) {
        self.state.lock().unwrap().leases.monitor_gone(lease);
    }

    pub(crate) fn forget_adapter(&self, generation: u64) {
        self.set_power(false);
        let mut state = self.state.lock().unwrap();
        state.generation = generation;
        state.adapter = None;
        state.leases.invalidate();
    }
}

#[cfg(all(feature = "driver", target_os = "windows"))]
pub(crate) mod ffi;

#[cfg(test)]
mod tests;
