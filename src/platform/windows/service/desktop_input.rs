use super::{
    LoginDesktop, PipeKind, Role, accept_pipe, access,
    capture_pipe::CapturePipe,
    check_capture_desktop, connect_pipe, display,
    input::{Bounds, Input, thread_desktop_name},
    receive, send, source,
};
use crate::settings::VirtualGamepad;
use anyhow::{Context, Result, bail, ensure};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded};
use rustyshine_protocol::seam::{GamepadFeedbackSink, InputEvent, ReceivedInput};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Write},
    os::windows::io::AsRawHandle,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_TIMEOUT},
    System::{IO::CancelSynchronousIo, Pipes::PeekNamedPipe, Threading::WaitForSingleObject},
};

const CAPACITY: usize = 256;
const RECHECK: Duration = Duration::from_millis(100);
const ORDINARY_IO_TIMEOUT: Duration = Duration::from_millis(500);
const ADMIN_IO_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Default)]
struct CoalescedMouse {
    relative: Option<ReceivedInput>,
    absolute: Option<ReceivedInput>,
}

impl CoalescedMouse {
    fn absorb(&mut self, event: ReceivedInput) {
        match &event.event {
            InputEvent::MouseMoveRelative { dx, dy } => {
                let (dx, dy) = (*dx, *dy);
                if let Some(slot) = &mut self.relative
                    && let InputEvent::MouseMoveRelative {
                        dx: summed,
                        dy: summed_y,
                    } = &mut slot.event
                {
                    *summed = summed.saturating_add(dx);
                    *summed_y = summed_y.saturating_add(dy);
                    slot.trace = event.trace;
                    slot.desktop_epoch = event.desktop_epoch;
                    return;
                }
                self.relative = Some(event);
            }
            InputEvent::MouseMoveAbsolute { .. } => {
                // An absolute sample replaces every delta that was still waiting.
                self.relative = None;
                self.absolute = Some(event);
            }
            _ => {}
        }
    }

    fn is_motion(event: &InputEvent) -> bool {
        matches!(
            event,
            InputEvent::MouseMoveRelative { .. } | InputEvent::MouseMoveAbsolute { .. }
        )
    }
}

const BATCH: usize = 32;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Held {
    keys: BTreeSet<u32>,
    buttons: BTreeSet<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logon: Option<i64>,
}

impl Held {
    pub(super) fn snapshot(input: &Input) -> Self {
        let (keys, buttons) = input.held();
        Self {
            keys,
            buttons,
            logon: None,
        }
    }

    pub(super) fn finish(input: &mut Input) -> Self {
        // Complete transient retries before acknowledging the exact remaining keys.
        let (keys, buttons) = input.take_unreleased(Duration::from_millis(30));
        Self {
            keys,
            buttons,
            logon: None,
        }
    }

    pub(super) fn release(self, input: &mut Input) {
        input.release_orphaned(self.keys, self.buttons);
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.keys.extend(other.keys);
        self.buttons.extend(other.buttons);
    }

    pub(super) fn tracks(event: &InputEvent) -> bool {
        matches!(
            event,
            InputEvent::KeyDown { .. }
                | InputEvent::KeyUp { .. }
                | InputEvent::MouseButtonDown { .. }
                | InputEvent::MouseButtonUp { .. }
        )
    }

    pub(super) fn for_logon(mut self, logon: Option<i64>) -> Self {
        self.logon = logon;
        self
    }

    pub(super) fn belongs_to(&self, logon: Option<i64>) -> bool {
        logon.is_some() && self.logon == logon
    }

    fn remember_possible_press(&mut self, event: &InputEvent) {
        match *event {
            InputEvent::KeyDown { keycode } => {
                self.keys.insert(keycode);
            }
            InputEvent::MouseButtonDown { button } => {
                self.buttons.insert(button);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct OwnerRecovery {
    // A different worker can inherit releases only from the same Windows logon.
    // A WTS session number by itself can be reused after logoff.
    worker: Option<(u32, u32)>,
    logon: Option<i64>,
    held: Held,
}
impl OwnerRecovery {
    fn orphaned(&self, worker: (u32, u32)) -> Held {
        if self
            .worker
            .is_some_and(|(session, pid)| session == worker.0 && pid != worker.1)
        {
            self.held.clone().for_logon(self.logon)
        } else {
            Held::default()
        }
    }
}

pub(super) fn owner_logon() -> Option<i64> {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
        WTSSessionInfoEx,
    };
    let mut data = windows::core::PWSTR::null();
    let mut size = 0;
    // SAFETY: the buffer Windows returns is read as WTSINFOEXW only after the size
    // check, and freed once, after the last read.
    unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut data,
            &mut size,
        )
        .ok()?;
        let logon = (!data.is_null() && size as usize >= size_of::<WTSINFOEXW>())
            .then(|| &*data.0.cast::<WTSINFOEXW>())
            .filter(|info| info.Level == 1)
            .map(|info| info.Data.WTSInfoExLevel1.LogonTime)
            .filter(|&time| time > 0);
        WTSFreeMemory(data.0.cast());
        logon
    }
}

pub(super) fn verify_owner_session(expected: u32) -> Result<()> {
    let mut local = 0;
    // SAFETY: the session id is written to an initialized local.
    unsafe {
        windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut local,
        )?;
    }
    ensure!(local == expected, "Owner input session changed");
    Ok(())
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Hello {
    pub desktop_id: [u8; 16],
    pub pid: u32,
    pub role: u32,
    pub bounds: [i32; 4],
    #[serde(default)]
    pub orphaned: Held,
    pub owner_session: Option<u32>,
    #[serde(default)]
    pub release_ack: bool,
}

struct CaptureContext {
    id: [u8; 16],
    bounds: Bounds,
    feedback: GamepadFeedbackSink,
    virtual_gamepad: VirtualGamepad,
}

#[derive(Default)]
pub(super) struct CaptureInputs {
    current: Mutex<Option<Arc<CaptureContext>>>,
    releases: Mutex<BTreeMap<String, Held>>,
}

pub(super) struct Published<'a>(&'a Mutex<Option<Arc<CaptureContext>>>);
impl Drop for Published<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().take();
    }
}
impl CaptureInputs {
    pub(super) fn publish(
        &self,
        id: [u8; 16],
        bounds: Bounds,
        feedback: GamepadFeedbackSink,
        virtual_gamepad: VirtualGamepad,
    ) -> Published<'_> {
        *self.current.lock().unwrap() = Some(Arc::new(CaptureContext {
            id,
            bounds,
            feedback,
            virtual_gamepad,
        }));
        Published(&self.current)
    }

    pub(super) fn serve(&self, locked: bool) {
        loop {
            if super::native::capture_retired() {
                break;
            }
            let Ok(mut file) = accept_pipe(PipeKind::DesktopInput) else {
                if super::native::capture_retired() {
                    break;
                }
                thread::sleep(RECHECK);
                continue;
            };
            if let Err(error) = self.session(&mut file, locked) {
                tracing::debug!("Desktop input session ended: {error:#}");
            }
        }
    }

    fn session(&self, file: &mut File, locked: bool) -> Result<()> {
        let hello: Hello = receive(file)?;
        let role = if locked { Role::Locked } else { Role::Owner };
        ensure!(
            hello.pid == std::process::id() && Role::from_code(hello.role) == role,
            "Input desktop changed"
        );
        let context = self
            .current
            .lock()
            .unwrap()
            .clone()
            .filter(|c| c.id == hello.desktop_id)
            .context("Capture session ended")?;
        // The login desktop binding belongs to the injecting thread.
        let _desktop = LoginDesktop::attach(locked)?;
        let validate = || -> Result<_> {
            let current = self.current.lock().unwrap();
            ensure!(
                current.as_ref().is_some_and(|c| c.id == hello.desktop_id)
                    && source() == (hello.pid, role),
                "Input desktop changed"
            );
            display::require_local_console()?;
            check_capture_desktop()?;
            Ok(current)
        };
        drop(validate()?);
        if let Some(expected) = hello.owner_session {
            ensure!(!locked, "Owner input session changed");
            verify_owner_session(expected)?;
        }
        let mut input = Input::new(
            context.bounds.clone(),
            context.feedback.clone(),
            context.virtual_gamepad,
            !locked,
        );
        if locked {
            input.bind_login();
        }
        let logon = (!locked).then(owner_logon).flatten();
        let desktop = thread_desktop_name()?;
        {
            let _active_capture = validate()?;
            let mut held = self
                .releases
                .lock()
                .unwrap()
                .remove(&desktop)
                .unwrap_or_default();
            if !locked && hello.owner_session.is_some() && hello.orphaned.belongs_to(logon) {
                held.merge(hello.orphaned);
            }
            held.release(&mut input);
        }
        serve_events(
            file,
            Some(Held::snapshot(&input).for_logon(logon)),
            |_| true,
            move |message| {
                let Some(message) = message else {
                    let pending = Held::finish(&mut input);
                    self.releases
                        .lock()
                        .unwrap()
                        .insert(desktop.clone(), pending.clone());
                    return Ok(hello.release_ack.then_some(pending));
                };
                let _active_capture = validate()?;
                if !locked || access::keyboard_or_mouse(&message.event) {
                    let report =
                        !locked && (Held::tracks(&message.event) || input.has_pending_release());
                    input.deliver(message);
                    return Ok(report.then(|| Held::snapshot(&input)));
                }
                if let Some(trace) = message.trace {
                    trace.record("blocked");
                }
                Ok(None)
            },
        )
    }
}

/// None ends the session. Always collect the releases, including on IPC failure,
/// and acknowledge a graceful close with the releases still pending.
pub(super) fn serve_events(
    file: &mut File,
    initial: Option<Held>,
    allowed: impl Fn(&InputEvent) -> bool,
    mut deliver: impl FnMut(Option<ReceivedInput>) -> Result<Option<Held>>,
) -> Result<()> {
    let result = (|| {
        send(file, &initial)?;
        loop {
            let events: Vec<ReceivedInput> = receive(file)?;
            ensure!(events.len() <= CAPACITY, "Oversized input batch");
            ensure!(
                events.iter().all(|e| allowed(&e.event)),
                "Unexpected desktop input batch"
            );
            if events.is_empty() {
                break Ok(());
            }
            let mut held = None;
            for event in events {
                let trace = event.trace;
                match deliver(Some(event)) {
                    Ok(Some(snapshot)) => held = Some(snapshot),
                    Ok(None) => {}
                    Err(error) => {
                        if let Some(trace) = trace {
                            trace.record("retired");
                        }
                        return Err(error);
                    }
                }
            }
            send(file, &held)?;
        }
    })();
    let pending = deliver(None);
    drop(deliver);
    result?;
    send(file, &pending?)
}

struct Channel {
    transport: InputTransport,
    owner: Option<Arc<Mutex<OwnerRecovery>>>,
}

enum InputTransport {
    Overlapped {
        pipe: CapturePipe<'static>,
        timeout: Duration,
    },
    #[cfg(test)]
    Synchronous(File),
}
impl Channel {
    #[cfg(test)]
    fn untracked(file: File) -> Self {
        Self {
            transport: InputTransport::Synchronous(file),
            owner: None,
        }
    }

    fn open(file: File, hello: &Hello, timeout: Duration) -> Result<(Self, Held)> {
        // Leave enough time to acknowledge the closing release batch after stream cancellation.
        let mut pipe = CapturePipe::owned(file, Instant::now() + timeout, Arc::new(|| false))?;
        send(&mut pipe, hello)?;
        let held = receive::<Option<Held>>(&mut pipe)?.unwrap_or_default();
        Ok((
            Self {
                transport: InputTransport::Overlapped { pipe, timeout },
                owner: None,
            },
            held,
        ))
    }

    fn batch(&mut self, events: &[ReceivedInput]) -> Result<()> {
        fn exchange(
            pipe: &mut (impl Read + Write),
            events: &[ReceivedInput],
        ) -> Result<Option<Held>> {
            send(pipe, &events)?;
            receive(pipe)
        }
        let reply = match &mut self.transport {
            InputTransport::Overlapped { pipe, timeout } => {
                pipe.deadline = Instant::now() + *timeout;
                exchange(pipe, events)
            }
            #[cfg(test)]
            InputTransport::Synchronous(file) => exchange(file, events),
        };
        match reply {
            Ok(Some(held)) => {
                if let Some(owner) = &self.owner {
                    owner.lock().unwrap().held = held;
                }
            }
            Ok(None) => {}
            Err(error) => {
                // A killed worker could have injected any prefix of this batch.
                if let Some(owner) = &self.owner {
                    let mut owner = owner.lock().unwrap();
                    for event in events {
                        owner.held.remember_possible_press(&event.event);
                    }
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn check_peer(&self) -> Result<()> {
        let handle = HANDLE(match &self.transport {
            InputTransport::Overlapped { pipe, .. } => pipe.as_raw_handle(),
            #[cfg(test)]
            InputTransport::Synchronous(file) => file.as_raw_handle(),
        });
        // SAFETY: `self` owns the pipe for the call, and no buffer is passed.
        unsafe { PeekNamedPipe(handle, None, 0, None, None, None) }?;
        Ok(())
    }
}

pub(super) struct Inbox {
    sender: Mutex<Option<Sender<ReceivedInput>>>,
    motion: Mutex<CoalescedMouse>,
    owner: Arc<Mutex<OwnerRecovery>>,
    administrator: Arc<Mutex<OwnerRecovery>>,
    epoch: Arc<AtomicU64>,
}

impl Inbox {
    pub(super) fn new(epoch: Arc<AtomicU64>) -> Self {
        static OWNER: OnceLock<Arc<Mutex<OwnerRecovery>>> = OnceLock::new();
        static ADMINISTRATOR: OnceLock<Arc<Mutex<OwnerRecovery>>> = OnceLock::new();
        Self {
            sender: Mutex::default(),
            motion: Mutex::default(),
            owner: OWNER.get_or_init(Arc::default).clone(),
            administrator: ADMINISTRATOR.get_or_init(Arc::default).clone(),
            epoch,
        }
    }
    fn discard_motion(&self) {
        *self.motion.lock().unwrap() = CoalescedMouse::default();
    }
    /// Queue coalesced motion in order. Return false while some of it still waits.
    fn flush_motion(&self, tx: &Sender<ReceivedInput>) -> bool {
        let mut guard = self.motion.lock().unwrap();
        let motion = &mut *guard;
        for slot in [&mut motion.absolute, &mut motion.relative] {
            let Some(mut event) = slot.take() else {
                continue;
            };
            if let InputEvent::MouseMoveRelative { dx: 0, dy: 0 } = event.event {
                continue;
            }
            if let Some(trace) = &mut event.trace {
                trace.service_depth = tx.len();
            }
            match tx.try_send(event) {
                Ok(()) => {}
                Err(TrySendError::Full(event) | TrySendError::Disconnected(event)) => {
                    *slot = Some(event);
                    return false;
                }
            }
        }
        true
    }
    /// Hand coalesced motion to the pump once everything queued before it is out.
    /// Holding the sender lock keeps a concurrent push from queueing anything in between.
    fn take_motion(&self, rx: &Receiver<ReceivedInput>) -> Vec<ReceivedInput> {
        let _sender = self.sender.lock().unwrap();
        if !rx.is_empty() {
            return Vec::new();
        }
        let mut motion = self.motion.lock().unwrap();
        [motion.absolute.take(), motion.relative.take()]
            .into_iter()
            .flatten()
            .filter(|e| !matches!(e.event, InputEvent::MouseMoveRelative { dx: 0, dy: 0 }))
            .collect()
    }
    pub(super) fn push(&self, mut event: ReceivedInput) -> Result<()> {
        let slot = self.sender.lock().unwrap();
        let Some(tx) = slot
            .as_ref()
            .filter(|_| event.desktop_epoch == self.epoch.load(Ordering::Acquire))
        else {
            if let Some(trace) = event.trace {
                trace.record("not_ready");
            }
            return Ok(());
        };
        if CoalescedMouse::is_motion(&event.event) {
            self.motion.lock().unwrap().absorb(event);
            self.flush_motion(tx);
            return Ok(());
        }
        if matches!(event.event, InputEvent::RefreshPointers) {
            if self.flush_motion(tx) {
                let _ = tx.try_send(event);
            }
            return Ok(());
        }
        // A key or button must land after the motion that preceded it, or a click
        // goes to the old cursor position. Motion that cannot be queued counts as full.
        let ordered = self.flush_motion(tx);
        if let Some(trace) = &mut event.trace {
            trace.service_depth = tx.len();
        }
        let sent = if ordered {
            tx.try_send(event)
        } else {
            Err(TrySendError::Full(event))
        };
        match sent {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(event)) => {
                if let Some(trace) = event.trace {
                    trace.record("queue_full");
                }
                bail!("Console input queue full")
            }
            // A retired route may still have events in flight.
            Err(TrySendError::Disconnected(event)) => {
                if let Some(trace) = event.trace {
                    trace.record("retired");
                }
                Ok(())
            }
        }
    }

    pub(super) fn connect(
        self: &Arc<Self>,
        hello: Hello,
        elevated: Arc<AtomicBool>,
        cancel: Arc<AtomicBool>,
        stream_stop: Arc<AtomicBool>,
        ready: impl FnOnce() + Send + 'static,
    ) -> Result<Route<'_>> {
        let approved = move || {
            if !elevated.load(Ordering::Acquire) {
                return false;
            }
            if access::approved() {
                return true;
            }
            elevated.store(false, Ordering::Release);
            false
        };
        let owner = self.owner.clone();
        let administrator = self.administrator.clone();
        let (pid, role) = (hello.pid, Role::from_code(hello.role));
        let admin_hello = hello.clone();
        self.start(
            move |_| {
                let file = connect_pipe(hello.pid, PipeKind::DesktopInput)?;
                let mut binding = hello.clone();
                let worker = if role == Role::Owner {
                    // This service cannot query the owner's process token on a normal installation.
                    // The authenticated capture worker verifies the console session against its own PID.
                    // SAFETY: the call takes no arguments and only reads the console session id.
                    let session = unsafe {
                        windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId()
                    };
                    ensure!(session != u32::MAX, "Console is switching sessions");
                    binding.owner_session = Some(session);
                    let worker = (session, pid);
                    binding.orphaned = owner.lock().unwrap().orphaned(worker);
                    Some(worker)
                } else {
                    None
                };
                let (mut ordinary, held) = Channel::open(file, &binding, ORDINARY_IO_TIMEOUT)?;
                if let Some(worker) = worker {
                    *owner.lock().unwrap() = OwnerRecovery {
                        worker: Some(worker),
                        logon: held.logon,
                        held,
                    };
                    ordinary.owner = Some(owner.clone());
                }

                Ok((ordinary, None))
            },
            move |check_desktop| {
                !stream_stop.load(Ordering::Acquire)
                    && !cancel.load(Ordering::Acquire)
                    && (!check_desktop || source() == (pid, role))
            },
            approved,
            move || {
                if role == Role::Owner {
                    // SAFETY: the call takes no arguments and only reads the console session id.
                    let session = unsafe {
                        windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId()
                    };
                    ensure!(session != u32::MAX, "Console is switching sessions");
                    let (file, admin_pid) = access::connect()?;
                    let worker = (session, admin_pid);
                    let mut binding = admin_hello.clone();
                    binding.owner_session = Some(session);
                    binding.orphaned = administrator.lock().unwrap().orphaned(worker);
                    let (mut channel, held) = Channel::open(file, &binding, ADMIN_IO_TIMEOUT)?;
                    *administrator.lock().unwrap() = OwnerRecovery {
                        worker: Some(worker),
                        logon: held.logon,
                        held,
                    };
                    channel.owner = Some(administrator.clone());
                    return Ok(Some(channel));
                }
                Ok(None)
            },
            ready,
        )
    }

    fn start(
        self: &Arc<Self>,
        mut open: impl FnMut(bool) -> Result<(Channel, Option<Channel>)> + Send + 'static,
        current: impl Fn(bool) -> bool + Send + 'static,
        approved: impl Fn() -> bool + Send + 'static,
        open_admin: impl Fn() -> Result<Option<Channel>> + Send + 'static,
        ready: impl FnOnce() + Send + 'static,
    ) -> Result<Route<'_>> {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let inbox = self.clone();
        let worker = thread::Builder::new()
            .name("console-input".into())
            .spawn(move || {
                let active = || !done.load(Ordering::Acquire) && current(true);
                let mut ready = Some(ready);
                let mut retrying = false;
                while active() {
                    // Observe an approval withdrawal even when the ordinary pipe is still down.
                    let result = open(approved()).and_then(|(ordinary, admin)| {
                        if !active() {
                            return Ok(());
                        }
                        let (tx, rx) = bounded(CAPACITY);
                        {
                            let mut slot = inbox.sender.lock().unwrap();
                            if done.load(Ordering::Acquire) {
                                return Ok(());
                            }
                            inbox.epoch.fetch_add(1, Ordering::AcqRel);
                            *slot = Some(tx);
                            inbox.discard_motion();
                        }
                        if retrying {
                            tracing::info!("Console input reconnected");
                            retrying = false;
                        }
                        if let Some(ready) = ready.take() {
                            ready();
                        }
                        let admin = admin.or_else(|| {
                            if !approved() {
                                return None;
                            }
                            match open_admin() {
                                Ok(channel) => channel,
                                Err(error) => {
                                    tracing::warn!("Administrator input unavailable: {error:#}");
                                    None
                                }
                            }
                        });
                        pump(rx, &done, ordinary, admin, &current, &approved, |rx| {
                            inbox.take_motion(rx)
                        })
                    });
                    // Drop the old queue, including any batch with an uncertain acknowledgement.
                    // The next handshake publishes a new epoch for the same capture desktop.
                    {
                        let mut slot = inbox.sender.lock().unwrap();
                        slot.take();
                        inbox.discard_motion();
                    }
                    let Err(error) = result else { break };
                    if !active() {
                        break;
                    }
                    if !retrying {
                        tracing::warn!("Reconnecting console input: {error:#}");
                        retrying = true;
                    }
                    thread::park_timeout(RECHECK);
                }
            })?;
        Ok(Route {
            inbox: self,
            stop,
            worker: Some(worker),
        })
    }
}

fn pump(
    rx: Receiver<ReceivedInput>,
    stop: &AtomicBool,
    mut ordinary: Channel,
    mut admin: Option<Channel>,
    current: impl Fn(bool) -> bool,
    approved: impl Fn() -> bool,
    motion: impl Fn(&Receiver<ReceivedInput>) -> Vec<ReceivedInput>,
) -> Result<()> {
    let mut events = Vec::with_capacity(BATCH);
    let mut next_desktop_check = Instant::now() + RECHECK;
    'route: loop {
        let first = rx.recv_timeout(RECHECK);
        // Each receiver checks the desktop on injection. Check SCM at most once per
        // interval here while still observing stream cancellation on every batch.
        let now = Instant::now();
        let check_desktop = now >= next_desktop_check;
        if stop.load(Ordering::Acquire) || !current(check_desktop) {
            break;
        }
        if check_desktop {
            next_desktop_check = now + RECHECK;
        }
        if admin.is_some()
            && !approved()
            && let Some(mut channel) = admin.take()
        {
            // Revoke also releases a held key when the client is completely idle.
            let _ = channel.batch(&[]);
        }
        match first {
            Ok(event) => events.push(event),
            Err(RecvTimeoutError::Timeout) => {
                ordinary.check_peer()?;
                if let Some(channel) = &admin
                    && let Err(error) = channel.check_peer()
                {
                    tracing::warn!("Administrator input disconnected: {error:#}");
                    admin.take();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // Leave room for the two coalesced motion events: one absolute, one relative.
        events.extend(rx.try_iter().take(BATCH - 3));
        events.extend(motion(&rx));
        if admin.is_some() {
            // Preserve ordering across workers, including controller and keyboard interleaving.
            let elevated = |e: &ReceivedInput| access::keyboard_or_mouse(&e.event);
            for group in events.chunk_by(|a, b| elevated(a) == elevated(b)) {
                if stop.load(Ordering::Acquire) {
                    break 'route;
                }
                if elevated(&group[0])
                    && let Some(channel) = admin.as_mut()
                {
                    if let Err(e) = channel.batch(group) {
                        if approved() {
                            tracing::warn!("Administrator input disconnected: {e:#}");
                        }
                        // The helper may have applied part of this batch already.
                        admin.take();
                    }
                } else {
                    ordinary.batch(group)?;
                }
            }
        } else {
            ordinary.batch(&events)?;
        }
        events.clear();
    }
    if let Some(mut channel) = admin {
        let _ = channel.batch(&[]);
    }
    ordinary.batch(&[])
}

#[cfg(test)]
mod tests;

pub(super) struct Route<'a> {
    inbox: &'a Inbox,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Route<'_> {
    /// Report whether the ordinary input pipe is currently accepting events.
    pub(super) fn has_connected(&mut self) -> Result<bool> {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            self.worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| anyhow::anyhow!("Input worker panicked"))?;
            bail!("Input desktop changed");
        }
        Ok(self.inbox.sender.lock().unwrap().is_some())
    }
}
impl Drop for Route<'_> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        {
            let mut slot = self.inbox.sender.lock().unwrap();
            slot.take();
            self.inbox.discard_motion();
        }
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            join_io(worker);
        }
    }
}

/// Graceful close first. A peer can stay alive inside capture or a pipe operation indefinitely.
/// Repeat cancellation to cover the race between a stop check and entering synchronous I/O.
pub(super) fn join_io<T>(worker: JoinHandle<T>) {
    let handle = HANDLE(worker.as_raw_handle());
    // SAFETY: `worker` owns the thread handle until `join` below.
    while unsafe { WaitForSingleObject(handle, 50) } == WAIT_TIMEOUT {
        // SAFETY: as above; cancelling I/O of a thread that left it is a no-op.
        let _ = unsafe { CancelSynchronousIo(handle) };
    }
    let _ = worker.join();
}
