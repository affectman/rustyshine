//! Pads, their owners and their reports, independent of WDF and VHF.
//!
//! Every pad belongs to the file handle that plugged it. Closing the handle
//! unplugs its pads. Input reports reach Windows one at a time: VHF says when
//! the HID class can take the next one, and until then the pad keeps every
//! button or touch transition in order and merges analog-only snapshots once
//! a backlog builds. A DS4 also repeats its latest state every 4 ms with a
//! fresh clock, as the USB pad does, so motion readers see a steady stream.

#[cfg(test)]
mod tests;

use rustyshine_gamepad_wire::{self as wire, Feedback, Invalid, Plug, Profile, ds4};
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    sync::{Arc, Mutex, MutexGuard, RwLock, Weak},
    time::{Duration, Instant},
};

pub const STATUS_SUCCESS: i32 = 0;
pub const STATUS_INVALID_PARAMETER: i32 = 0xc000_000d_u32 as i32;
pub const STATUS_INVALID_DEVICE_REQUEST: i32 = 0xc000_0010_u32 as i32;
pub const STATUS_REVISION_MISMATCH: i32 = 0xc000_0059_u32 as i32;
pub const STATUS_INSUFFICIENT_RESOURCES: i32 = 0xc000_009a_u32 as i32;
pub const STATUS_DEVICE_NOT_READY: i32 = 0xc000_00a3_u32 as i32;
pub const STATUS_NOT_SUPPORTED: i32 = 0xc000_00bb_u32 as i32;
pub const STATUS_NOT_FOUND: i32 = 0xc000_0225_u32 as i32;

/// Transitions kept while Windows reads nothing; the oldest go first.
const BACKLOG: usize = 256;
/// From this depth an analog-only report replaces the last queued one.
const MERGE_DEPTH: usize = 32;
/// Output reports waiting for one owner. Each pad keeps one per report ID.
const FEEDBACK_DEPTH: usize = 64;
/// An Xbox pad repeats its state this long after plugging in: `xinputhid`
/// opens the device a moment after it appears and would miss what came first.
const XBOX_STARTUP: Duration = Duration::from_millis(1500);
const XBOX_STARTUP_INTERVAL: Duration = Duration::from_millis(10);

thread_local! {
    /// The pad whose report this thread is handing to VHF right now.
    static SUBMITTING: std::cell::Cell<*const Pad> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// What the pads need from VHF. The driver implements it on `vhf.h`.
pub trait Vhf: Send + Sync {
    /// `VhfCreate`. `context` comes back in every callback of this pad.
    fn create(&self, pad: &Spec, context: *const c_void) -> Result<usize, i32>;
    /// `VhfStart`. Callbacks may run before it returns.
    fn start(&self, handle: usize) -> i32;
    /// `VhfReadReportSubmit`.
    fn submit(&self, handle: usize, report: &[u8]) -> i32;
    /// `VhfDelete(handle, TRUE)`: returns once no callback runs any more.
    fn delete(&self, handle: usize);
}

/// The identity of a pad as Windows sees it.
pub struct Spec {
    pub profile: Profile,
    /// Names the device: instance and container IDs, DS4 Bluetooth address.
    pub address: [u8; 6],
    /// Hardware IDs for the HID device, empty for VHF's own.
    pub hardware_ids: Vec<String>,
}

/// A file handle of the control interface, as WDF names it.
pub type File = usize;

pub struct Pads {
    inner: Arc<Inner>,
}

struct Inner {
    vhf: Box<dyn Vhf>,
    wake: Box<dyn Fn(File) + Send + Sync>,
    version: [u16; 4],
    table: Mutex<Table>,
}

#[derive(Default)]
struct Table {
    attached: bool,
    /// Hardware IDs for the Xbox pad; the lab can override them in the registry.
    xbox_ids: Option<Vec<String>>,
    slots: [Option<Slot>; wire::MAX_PADS],
    generation: u16,
    feedback: HashMap<File, VecDeque<Feedback>>,
}

struct Slot {
    owner: File,
    pad: Arc<Pad>,
}

pub struct Pad {
    id: u16,
    profile: Profile,
    owner: File,
    address: [u8; 6],
    inner: Weak<Inner>,
    started: Instant,
    /// Held from `VhfCreate` to `VhfStart`; removal waits for it.
    starting: Mutex<()>,
    /// Held across `VhfReadReportSubmit`; removal takes it exclusively.
    sending: RwLock<()>,
    state: Mutex<State>,
}

struct State {
    handle: Option<usize>,
    closing: bool,
    /// VHF waits for a report: the next one goes straight out.
    ready: bool,
    queue: VecDeque<Vec<u8>>,
    latest: Vec<u8>,
    /// Taken for VHF while this thread was still inside the previous submit.
    deferred: Option<Vec<u8>>,
    counter: u8,
    sent: Option<Instant>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic aborts the driver host, so a poisoned lock is never observed.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl From<Invalid> for Status {
    fn from(error: Invalid) -> Self {
        Self(match error {
            Invalid::Version => STATUS_REVISION_MISMATCH,
            Invalid::Length | Invalid::Profile | Invalid::Report => STATUS_INVALID_PARAMETER,
        })
    }
}

/// An NTSTATUS failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status(pub i32);

impl Pads {
    pub fn new(
        vhf: Box<dyn Vhf>,
        wake: Box<dyn Fn(File) + Send + Sync>,
        version: [u16; 4],
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                vhf,
                wake,
                version,
                table: Mutex::new(Table::default()),
            }),
        }
    }

    /// VHF can create devices now. `xbox_ids` overrides the Xbox hardware IDs.
    pub fn attach(&self, xbox_ids: Option<Vec<String>>) {
        let mut table = lock(&self.inner.table);
        table.attached = true;
        table.xbox_ids = xbox_ids;
    }

    /// The device is stopping: every pad goes, whoever owns it.
    pub fn detach(&self) {
        let pads = {
            let mut table = lock(&self.inner.table);
            table.attached = false;
            table.feedback.clear();
            table
                .slots
                .iter_mut()
                .filter_map(Option::take)
                .collect::<Vec<_>>()
        };
        for slot in pads {
            self.inner.remove(&slot.pad);
        }
    }

    pub fn file_closed(&self, file: File) {
        let pads = {
            let mut table = lock(&self.inner.table);
            table.feedback.remove(&file);
            table
                .slots
                .iter_mut()
                .filter(|slot| slot.as_ref().is_some_and(|s| s.owner == file))
                .filter_map(Option::take)
                .collect::<Vec<_>>()
        };
        for slot in pads {
            self.inner.remove(&slot.pad);
        }
    }

    /// One control request. Returns the bytes written to `output`.
    pub fn control(
        &self,
        file: File,
        code: u32,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, Status> {
        match code {
            wire::QUERY => {
                wire::check_query(input)?;
                let capabilities = self.capabilities().encode();
                write(output, &capabilities)
            }
            wire::PLUG => {
                let plug = Plug::decode(input)?;
                let id = self.plug(file, plug)?;
                write(output, &wire::pad(id))
            }
            wire::UNPLUG => {
                let id = wire::decode_unplug(input)?;
                self.unplug(file, id)?;
                Ok(0)
            }
            wire::REPORT => {
                let (id, report) = wire::decode_report(input)?;
                let pad = self.owned(file, id)?;
                wire::check_input(pad.profile, report)?;
                pad.push(report);
                Ok(0)
            }
            _ => Err(Status(STATUS_INVALID_DEVICE_REQUEST)),
        }
    }

    /// The oldest output report waiting for `file`.
    pub fn take_feedback(&self, file: File) -> Option<Feedback> {
        lock(&self.inner.table).feedback.get_mut(&file)?.pop_front()
    }

    /// Repeat each idle DS4's state when its 4 ms are up, and a new Xbox
    /// pad's until XInput has it. Returns how long the timer may sleep,
    /// `None` while no pad needs it.
    pub fn tick(&self) -> Option<Duration> {
        let pads: Vec<_> = lock(&self.inner.table)
            .slots
            .iter()
            .flatten()
            .map(|slot| slot.pad.clone())
            .collect();
        let now = Instant::now();
        let next = pads.iter().filter_map(|pad| pad.repeat(now)).min()?;
        Some(next.saturating_duration_since(Instant::now()))
    }

    fn capabilities(&self) -> wire::Capabilities {
        let table = lock(&self.inner.table);
        let free = table.slots.iter().filter(|slot| slot.is_none()).count();
        wire::Capabilities {
            protocol: wire::PROTOCOL,
            max_pads: wire::MAX_PADS as u8,
            free: if table.attached { free as u8 } else { 0 },
            driver: self.inner.version,
        }
    }

    fn plug(&self, file: File, plug: Plug) -> Result<u16, Status> {
        let (pad, hardware_ids) = {
            let mut table = lock(&self.inner.table);
            if !table.attached {
                return Err(Status(STATUS_DEVICE_NOT_READY));
            }
            let Some(index) = table.slots.iter().position(Option::is_none) else {
                return Err(Status(STATUS_INSUFFICIENT_RESOURCES));
            };
            table.generation = table.generation.wrapping_add(1) & 0x0fff;
            let id = (table.generation << 4) | index as u16;
            let pad = Arc::new(Pad::new(id, plug, file, Arc::downgrade(&self.inner)));
            table.slots[index] = Some(Slot {
                owner: file,
                pad: pad.clone(),
            });
            let builtin = || {
                plug.profile
                    .hardware_ids()
                    .iter()
                    .map(|&id| id.into())
                    .collect()
            };
            let hardware_ids = match (plug.profile, &table.xbox_ids) {
                (Profile::Xbox, Some(lab)) => lab.clone(),
                _ => builtin(),
            };
            (pad, hardware_ids)
        };
        let spec = Spec {
            profile: plug.profile,
            address: plug.address,
            hardware_ids,
        };
        let status = {
            // A concurrent removal waits until the device is started or refused.
            let _starting = lock(&pad.starting);
            // VHF holds a strong reference until `delete` returns.
            let context = Arc::into_raw(pad.clone()).cast::<c_void>();
            match self.inner.vhf.create(&spec, context) {
                Ok(handle) => {
                    lock(&pad.state).handle = Some(handle);
                    self.inner.vhf.start(handle)
                }
                Err(status) => {
                    // SAFETY: VHF refused the device and keeps no copy of the context.
                    drop(unsafe { Arc::from_raw(context.cast::<Pad>()) });
                    status
                }
            }
        };
        if status < 0 {
            self.inner.release_slot(&pad);
            self.inner.remove(&pad);
            return Err(Status(status));
        }
        Ok(pad.id)
    }

    fn unplug(&self, file: File, id: u16) -> Result<(), Status> {
        let slot = {
            let mut table = lock(&self.inner.table);
            let index = usize::from(id & 0x0f);
            match &table.slots[index] {
                Some(slot) if slot.owner == file && slot.pad.id == id => {}
                _ => return Err(Status(STATUS_NOT_FOUND)),
            }
            if let Some(queue) = table.feedback.get_mut(&file) {
                queue.retain(|feedback| feedback.pad != id);
            }
            table.slots[index].take()
        };
        if let Some(slot) = slot {
            self.inner.remove(&slot.pad);
        }
        Ok(())
    }

    fn owned(&self, file: File, id: u16) -> Result<Arc<Pad>, Status> {
        let table = lock(&self.inner.table);
        match &table.slots[usize::from(id & 0x0f)] {
            Some(slot) if slot.owner == file && slot.pad.id == id => Ok(slot.pad.clone()),
            _ => Err(Status(STATUS_NOT_FOUND)),
        }
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        self.detach();
    }
}

impl Inner {
    fn release_slot(&self, pad: &Arc<Pad>) {
        let mut table = lock(&self.table);
        let slot = &mut table.slots[usize::from(pad.id & 0x0f)];
        if slot.as_ref().is_some_and(|s| Arc::ptr_eq(&s.pad, pad)) {
            *slot = None;
        }
    }

    /// Delete the device and drop the reference VHF held.
    fn remove(&self, pad: &Arc<Pad>) {
        let _starting = lock(&pad.starting);
        {
            let mut state = lock(&pad.state);
            state.closing = true;
            state.queue.clear();
        }
        // Reports already on their way to VHF finish before the handle goes.
        let handle = {
            let _sending = pad.sending.write().unwrap_or_else(|p| p.into_inner());
            lock(&pad.state).handle.take()
        };
        if let Some(handle) = handle {
            self.vhf.delete(handle);
            // SAFETY: `plug` gave VHF this reference; after a waiting delete no callback holds it.
            drop(unsafe { Arc::from_raw(Arc::as_ptr(pad)) });
        }
    }

    fn feedback(&self, pad: &Pad, report: &[u8]) {
        {
            let mut table = lock(&self.table);
            let owned = table.slots[usize::from(pad.id & 0x0f)]
                .as_ref()
                .is_some_and(|slot| slot.pad.id == pad.id);
            if !owned {
                return;
            }
            let queue = table.feedback.entry(pad.owner).or_default();
            let report = report[..report.len().min(wire::MAX_REPORT)].to_vec();
            // A motor change supersedes the one still waiting.
            match queue
                .iter_mut()
                .find(|waiting| waiting.pad == pad.id && waiting.report.first() == report.first())
            {
                Some(waiting) => waiting.report = report,
                None => {
                    if queue.len() == FEEDBACK_DEPTH {
                        queue.pop_front();
                    }
                    queue.push_back(Feedback {
                        pad: pad.id,
                        report,
                    });
                }
            }
        }
        (self.wake)(pad.owner);
    }
}

impl Pad {
    fn new(id: u16, plug: Plug, owner: File, inner: Weak<Inner>) -> Self {
        Self {
            id,
            profile: plug.profile,
            owner,
            address: plug.address,
            inner,
            started: Instant::now(),
            starting: Mutex::new(()),
            sending: RwLock::new(()),
            state: Mutex::new(State {
                handle: None,
                closing: false,
                ready: false,
                queue: VecDeque::new(),
                latest: plug.profile.neutral(),
                deferred: None,
                counter: 0,
                sent: None,
            }),
        }
    }

    /// A report from the host.
    fn push(&self, report: &[u8]) {
        let next = {
            let mut state = lock(&self.state);
            if state.closing {
                return;
            }
            state.latest = report.to_vec();
            if state.ready && state.queue.is_empty() {
                Some(self.take(&mut state, report.to_vec()))
            } else {
                self.enqueue(&mut state, report.to_vec());
                None
            }
        };
        self.send(next);
    }

    fn enqueue(&self, state: &mut State, report: Vec<u8>) {
        let edges = |r: &[u8]| self.profile.edges(r);
        if state.queue.len() >= MERGE_DEPTH
            && let Some(last) = state.queue.back_mut()
            && edges(last) == edges(&report)
        {
            *last = report;
            return;
        }
        if state.queue.len() == BACKLOG {
            state.queue.pop_front();
        }
        state.queue.push_back(report);
    }

    /// VHF can take the next report.
    pub fn ready(&self) {
        let next = {
            let mut state = lock(&self.state);
            if state.closing {
                return;
            }
            match state.queue.pop_front() {
                Some(report) => Some(self.take(&mut state, report)),
                None => {
                    state.ready = true;
                    None
                }
            }
        };
        self.send(next);
    }

    /// Send the latest state again if its time has come. Returns when to look next.
    fn repeat(&self, now: Instant) -> Option<Instant> {
        let interval = match self.profile {
            Profile::Ds4 => Duration::from_micros(ds4::REPORT_INTERVAL_US),
            // Afterwards it reports changes only, as the pad does: a steady stream
            // would look like activity to games that watch XInput's packet number.
            Profile::Xbox if now - self.started < XBOX_STARTUP => XBOX_STARTUP_INTERVAL,
            Profile::Xbox => return None,
        };
        let next = {
            let mut state = lock(&self.state);
            if state.closing {
                return None;
            }
            let due = state.sent.map_or(now, |sent| sent + interval);
            if now < due {
                return Some(due);
            }
            if !state.ready || !state.queue.is_empty() {
                // VHF is still busy with an earlier report.
                return Some(now + Duration::from_millis(1));
            }
            // A slightly late timer keeps the 4 ms grid; a long stall starts a new one.
            let anchor = if now - due < interval { due } else { now };
            let latest = state.latest.clone();
            let report = self.take(&mut state, latest);
            state.sent = Some(anchor);
            report
        };
        self.send(Some(next));
        lock(&self.state).sent.map(|sent| sent + interval)
    }

    /// Claim VHF's single read for `report` and put the pad's clock on it.
    fn take(&self, state: &mut State, mut report: Vec<u8>) -> Vec<u8> {
        state.ready = false;
        let now = Instant::now();
        state.sent = Some(now);
        if self.profile == Profile::Ds4 {
            let elapsed = now.duration_since(self.started).as_micros() as u64;
            let mut stamped = ds4::Input([0; ds4::INPUT_LEN]);
            stamped.0.copy_from_slice(&report);
            stamped.stamp(state.counter, ds4::ticks(elapsed));
            state.counter = (state.counter + 1) & 0x3f;
            report = stamped.0.to_vec();
        }
        report
    }

    fn send(&self, next: Option<Vec<u8>>) {
        let Some(mut report) = next else { return };
        if SUBMITTING.get() == std::ptr::from_ref(self) {
            // VHF asked for the next report from inside our own submit: the loop below sends it.
            lock(&self.state).deferred = Some(report);
            return;
        }
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let _sending = self.sending.read().unwrap_or_else(|p| p.into_inner());
        let Some(handle) = lock(&self.state).handle else {
            return;
        };
        let outer = SUBMITTING.replace(std::ptr::from_ref(self));
        loop {
            if inner.vhf.submit(handle, &report) < 0 {
                // VHF did not take it and will not ask again: the next report goes straight out.
                lock(&self.state).ready = true;
                break;
            }
            match lock(&self.state).deferred.take() {
                Some(next) => report = next,
                None => break,
            }
        }
        SUBMITTING.set(outer);
    }

    /// A game wrote an output report.
    pub fn output(&self, report: &[u8]) {
        if let Some(inner) = self.inner.upgrade() {
            inner.feedback(self, report);
        }
    }

    /// The feature report `id`, or `None` when this pad has none.
    pub fn feature(&self, id: u8) -> Option<Vec<u8>> {
        match self.profile {
            Profile::Ds4 => ds4::feature(id, self.address),
            Profile::Xbox => None,
        }
    }

    /// The state a game reads with `HidD_GetInputReport`.
    pub fn latest(&self) -> Vec<u8> {
        lock(&self.state).latest.clone()
    }
}

fn write(output: &mut [u8], bytes: &[u8]) -> Result<usize, Status> {
    let Some(target) = output.get_mut(..bytes.len()) else {
        return Err(Status(STATUS_INVALID_PARAMETER));
    };
    target.copy_from_slice(bytes);
    Ok(bytes.len())
}

/// Hardware IDs as the REG_MULTI_SZ VHF expects: each null-terminated, then one more null.
pub fn multi_sz(ids: &[String]) -> Vec<u16> {
    let mut wide: Vec<u16> = ids
        .iter()
        .flat_map(|id| id.encode_utf16().chain([0]))
        .collect();
    wide.push(0);
    wide
}
