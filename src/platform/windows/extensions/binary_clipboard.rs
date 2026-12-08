//! Clipboard bytes and destination paths belong to the interactive user process.
mod consent;
mod dialog;
mod incoming;
mod png;

use super::service::{self, native as service_native};
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::{
    clipboard::{
        ClipboardProvider, ClipboardSession, ClipboardUpload, Direction, FILE_LIMIT, Kind, Offer,
        OfferSpec, Status,
    },
    server::ProtocolServer,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

pub(in crate::platform::windows) const OFFER_TTL: Duration = Duration::from_secs(60);
pub(in crate::platform::windows) const POLL: Duration = Duration::from_millis(150);
type Active = Arc<dyn Fn() -> bool + Send + Sync>;

pub(crate) fn start(engine: &ProtocolServer, generation: u64, cancel: Arc<AtomicBool>) {
    let Some(session) = engine.clipboard(generation) else {
        return;
    };
    if service::network() {
        return;
    }
    let active: Active = Arc::new(move || !cancel.load(Ordering::Acquire));
    if let Some(owner) = Owner::start(active, session.allows_png()) {
        session.set_provider(owner.clone());
        spawn("clipboard-local", move || {
            while owner.active() {
                if !session.allows_png() {
                    owner.disable_png();
                }
                let pending = incoming_offers(&session);
                let reply = owner.poll(pending);
                apply_reply(&session, reply, |id, local_id| owner.rekey(local_id, id));
                thread::sleep(POLL);
            }
            session.clear_provider();
        });
    }
}

pub(in crate::platform::windows) fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.into()).spawn(work) {
        tracing::warn!("The clipboard process did not start: {error}");
    }
}

pub(in crate::platform::windows) fn incoming_offers(session: &ClipboardSession) -> Vec<Offer> {
    session
        .offers()
        .into_iter()
        .filter(|offer| {
            offer.direction == Direction::Upload
                && offer.kind == Kind::File
                && offer.status == Status::Pending
        })
        .collect()
}

pub(in crate::platform::windows) fn apply_reply(
    session: &ClipboardSession,
    reply: Reply,
    mut prepare: impl FnMut(Uuid, Uuid) -> Result<()>,
) {
    for (id, accepted) in reply.incoming {
        if accepted {
            let _ = session.approve(id);
        } else {
            session.reject(id);
        }
    }
    for (local_id, spec) in reply.outgoing {
        let _ = session.offer_download_with(spec, |id| prepare(id, local_id));
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(in crate::platform::windows) struct Reply {
    incoming: Vec<(Uuid, bool)>,
    outgoing: Vec<(Uuid, OfferSpec)>,
}

struct Source {
    bytes: Box<dyn Read + Send>,
    kind: Kind,
    size: u64,
    expires: Instant,
}

#[derive(Default)]
struct State {
    reply: Reply,
    prompt: Option<(Uuid, Arc<AtomicBool>)>,
    destinations: HashMap<Uuid, (PathBuf, u64, Instant)>,
    sources: HashMap<Uuid, Source>,
}

pub(in crate::platform::windows) struct Owner {
    // Verification of the Windows token is a prerequisite for constructing an Owner.
    lease: Active,
    alive: Arc<AtomicBool>,
    picker: Arc<AtomicBool>,
    approval: Mutex<Option<Arc<consent::PhysicalApproval>>>,
    keyboard_ready: AtomicBool,
    png_enabled: Arc<AtomicBool>,
    state: Mutex<State>,
    png: Arc<png::ImageClipboard>,
}

impl Owner {
    pub(in crate::platform::windows) fn start(
        lease: Active,
        png_enabled: bool,
    ) -> Option<Arc<Self>> {
        let (sid, elevated) = service_native::current_user().ok()?;
        if elevated
            || matches!(sid.as_str(), "S-1-5-18" | "S-1-5-19" | "S-1-5-20")
            || !lease()
            || super::check_session().is_err()
        {
            return None;
        }
        let owner = Arc::new(Self {
            lease,
            alive: Arc::new(AtomicBool::new(true)),
            picker: Arc::new(AtomicBool::new(false)),
            approval: Mutex::new(None),
            keyboard_ready: AtomicBool::new(false),
            png_enabled: Arc::new(AtomicBool::new(png_enabled)),
            state: Mutex::new(State::default()),
            png: Arc::new(png::ImageClipboard::default()),
        });
        let worker = owner.clone();
        if thread::Builder::new()
            .name("clipboard-owner".into())
            .spawn(move || worker.watch())
            .is_err()
        {
            return None;
        }
        Some(owner)
    }

    pub(in crate::platform::windows) fn checked(&self) -> Result<()> {
        check_desktop(&self.alive, &self.lease)
    }

    pub(in crate::platform::windows) fn disable_png(&self) {
        self.png_enabled.store(false, Ordering::Release);
    }

    fn prompt_guard(self: &Arc<Self>, expires: Instant, live: Arc<AtomicBool>) -> Active {
        let owner = self.clone();
        Arc::new(move || {
            live.load(Ordering::Acquire) && Instant::now() < expires && owner.checked().is_ok()
        })
    }

    pub(in crate::platform::windows) fn poll(self: &Arc<Self>, pending: Vec<Offer>) -> Reply {
        if self.checked().is_err() {
            return Reply::default();
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        state
            .destinations
            .retain(|_, (_, _, expires)| *expires > now);
        state.sources.retain(|_, source| source.expires > now);
        if let Some((id, live)) = &state.prompt
            && !pending.iter().any(|offer| offer.id == *id)
        {
            live.store(false, Ordering::Release);
        }
        if self.keyboard_ready.load(Ordering::Acquire)
            && state.prompt.is_none()
            && let Some(offer) = pending.into_iter().find(|offer| {
                offer.kind == Kind::File
                    && offer.direction == Direction::Upload
                    && offer.status == Status::Pending
                    && offer.size <= FILE_LIMIT
                    && !state.destinations.contains_key(&offer.id)
                    && !state.reply.incoming.iter().any(|(id, _)| *id == offer.id)
            })
            && let Some(picker) = PickerGuard::try_acquire(self.picker.clone())
        {
            let owner = self.clone();
            let live = Arc::new(AtomicBool::new(true));
            state.prompt = Some((offer.id, live.clone()));
            if thread::Builder::new()
                .name("clipboard-save-dialog".into())
                .spawn(move || {
                    let _picker = picker;
                    owner.approve_file(offer, now + OFFER_TTL, live);
                })
                .is_err()
            {
                state.prompt = None;
            }
        }
        std::mem::take(&mut state.reply)
    }

    fn approve_file(self: Arc<Self>, offer: Offer, expires: Instant, live: Arc<AtomicBool>) {
        let chosen = self
            .choose_destination(&offer.name, self.prompt_guard(expires, live.clone()))
            .inspect_err(|_| tracing::warn!("Could not open the save location picker"))
            .ok()
            .flatten();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.prompt = None;
        let accepted = chosen.is_some()
            && live.load(Ordering::Acquire)
            && Instant::now() < expires
            && self.active();
        if let Some(path) = chosen.filter(|_| accepted) {
            state
                .destinations
                .insert(offer.id, (path, offer.size, expires));
        }
        state.reply.incoming.push((offer.id, accepted));
    }

    fn choose_destination(&self, name: &str, active: Active) -> Result<Option<PathBuf>> {
        if !self.confirm(Some(name), None, &*active)? {
            return Ok(None);
        }
        let Some(path) = dialog::choose(Some(name), active.clone())? else {
            return Ok(None);
        };
        Ok(self
            .confirm(Some(name), Some(&path), &*active)?
            .then_some(path))
    }

    fn confirm(
        &self,
        title: Option<&str>,
        path: Option<&Path>,
        active: &dyn Fn() -> bool,
    ) -> Result<bool> {
        let approval = Arc::new(consent::PhysicalApproval::default());
        *self.approval.lock().unwrap_or_else(|e| e.into_inner()) = Some(approval.clone());
        let result = consent::confirm(title, path, &approval, active);
        self.approval
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        result
    }

    fn watch(self: Arc<Self>) {
        let mut keyboard = consent::Keyboard::open()
            .inspect_err(|_| {
                tracing::warn!("The file transfer confirmation keyboard is unavailable")
            })
            .ok();
        self.keyboard_ready
            .store(keyboard.is_some(), Ordering::Release);
        let mut sequence = self
            .png_enabled
            .load(Ordering::Acquire)
            .then(clipboard_sequence);
        while self.checked().is_ok() {
            if let Some(timestamp) = keyboard.as_mut().and_then(consent::Keyboard::take_chord) {
                let current = self
                    .approval
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(approval) = current {
                    approval.accept_if_foreground(timestamp);
                } else if let Some(picker) = PickerGuard::try_acquire(self.picker.clone()) {
                    let owner = self.clone();
                    spawn("clipboard-open-dialog", move || {
                        let _picker = picker;
                        if owner.pick_source().is_err() {
                            tracing::warn!("Could not offer the file");
                        }
                    });
                }
            }
            if let Some(previous) = sequence
                && self.png_enabled.load(Ordering::Acquire)
                && previous != clipboard_sequence()
            {
                let current = clipboard_sequence();
                match self.png.read() {
                    Ok(png) => {
                        sequence = Some(current);
                        if let Some(bytes) = png {
                            let size = bytes.len() as u64;
                            self.propose(
                                Kind::Png,
                                "clipboard.png".into(),
                                size,
                                Box::new(Cursor::new(bytes)),
                            );
                        }
                    }
                    Err(_) => tracing::debug!("Could not read the image from the clipboard"),
                }
            }
            thread::sleep(POLL);
        }
        self.alive.store(false, Ordering::Release);
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = State::default();
    }

    pub(in crate::platform::windows) fn pick_source(self: &Arc<Self>) -> Result<()> {
        self.checked()?;
        let active = self.prompt_guard(Instant::now() + OFFER_TTL, Arc::new(AtomicBool::new(true)));
        let Some(path) = dialog::choose(None, active.clone())? else {
            return Ok(());
        };
        let (name, size, file) = source_file(&path)?;
        if !self.confirm(None, Some(&path), &*active)? {
            return Ok(());
        }
        self.propose(Kind::File, name, size, Box::new(file));
        Ok(())
    }

    fn propose(&self, kind: Kind, name: String, size: u64, bytes: Box<dyn Read + Send>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.sources.len() >= 4
            || !self.active()
            || kind == Kind::Png && !self.png_enabled.load(Ordering::Acquire)
        {
            return;
        }
        let id = Uuid::new_v4();
        state.sources.insert(
            id,
            Source {
                bytes,
                kind,
                size,
                expires: Instant::now() + OFFER_TTL,
            },
        );
        state
            .reply
            .outgoing
            .push((id, OfferSpec { kind, name, size }));
    }

    fn rekey(&self, local_id: Uuid, id: Uuid) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let source = state
            .sources
            .remove(&local_id)
            .context("The offer is out of date")?;
        state.sources.insert(id, source);
        Ok(())
    }
}

impl ClipboardProvider for Owner {
    fn active(&self) -> bool {
        self.alive.load(Ordering::Acquire) && (self.lease)()
    }

    fn open_upload(&self, offer: &Offer) -> Result<Box<dyn ClipboardUpload>> {
        self.checked()?;
        ensure!(
            offer.direction == Direction::Upload,
            "Invalid clipboard direction"
        );
        let inner: Box<dyn ClipboardUpload> = match offer.kind {
            Kind::Png => {
                ensure!(
                    self.png_enabled.load(Ordering::Acquire),
                    "Clipboard images are turned off"
                );
                Box::new(png::Upload::new(self.png.clone(), offer.size)?)
            }
            Kind::File => {
                let (path, size, expires) = self
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .destinations
                    .remove(&offer.id)
                    .context("The user did not choose a save location")?;
                ensure!(
                    Instant::now() < expires && offer.size == size,
                    "The offer is out of date"
                );
                Box::new(incoming::FileUpload::new(path, size)?)
            }
        };
        Ok(Box::new(OwnerUpload {
            inner,
            alive: self.alive.clone(),
            lease: self.lease.clone(),
            image_allowed: (offer.kind == Kind::Png).then(|| self.png_enabled.clone()),
        }))
    }

    fn open_download(&self, offer: &Offer) -> Result<Box<dyn Read + Send>> {
        ensure!(
            offer.direction == Direction::Download,
            "Invalid clipboard direction"
        );
        self.open_source(offer.id, offer.kind, offer.size)
    }

    fn remove_offer(&self, id: Uuid) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.destinations.remove(&id);
        state.sources.remove(&id);
    }
}

fn check_desktop(alive: &AtomicBool, lease: &Active) -> Result<()> {
    ensure!(
        alive.load(Ordering::Acquire) && lease(),
        "The clipboard session ended"
    );
    if super::check_session().is_err() {
        alive.store(false, Ordering::Release);
        bail!("The desktop is unavailable");
    }
    Ok(())
}

struct OwnerUpload {
    inner: Box<dyn ClipboardUpload>,
    alive: Arc<AtomicBool>,
    lease: Active,
    image_allowed: Option<Arc<AtomicBool>>,
}

impl Write for OwnerUpload {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.alive.load(Ordering::Acquire) || !(self.lease)() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Clipboard desktop changed",
            ));
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl ClipboardUpload for OwnerUpload {
    fn commit(self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        self.inner.commit(&|| {
            check_active()?;
            ensure!(
                self.image_allowed
                    .as_ref()
                    .is_none_or(|allowed| allowed.load(Ordering::Acquire)),
                "Clipboard images are turned off"
            );
            check_desktop(&self.alive, &self.lease)
        })
    }
}

impl Owner {
    pub(in crate::platform::windows) fn open_source(
        &self,
        id: Uuid,
        kind: Kind,
        size: u64,
    ) -> Result<Box<dyn Read + Send>> {
        self.checked()?;
        let source = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sources
            .remove(&id)
            .context("The offer is out of date")?;
        ensure!(
            Instant::now() < source.expires && kind == source.kind && size == source.size,
            "The offer changed"
        );
        Ok(Box::new(OwnerRead {
            bytes: source.bytes,
            alive: self.alive.clone(),
            lease: self.lease.clone(),
        }))
    }
}

struct OwnerRead {
    bytes: Box<dyn Read + Send>,
    alive: Arc<AtomicBool>,
    lease: Active,
}

impl Read for OwnerRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.alive.load(Ordering::Acquire) || !(self.lease)() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Clipboard desktop changed",
            ));
        }
        self.bytes.read(buf)
    }
}

fn clipboard_sequence() -> u32 {
    // SAFETY: no pointer arguments. An unavailable desktop returns zero.
    unsafe { GetClipboardSequenceNumber() }
}

struct PickerGuard(Arc<AtomicBool>);

impl PickerGuard {
    fn try_acquire(held: Arc<AtomicBool>) -> Option<Self> {
        held.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(held))
    }
}

impl Drop for PickerGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn source_file(path: &Path) -> Result<(String, u64, File)> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= FILE_LIMIT,
        "A regular file of an allowed size is required"
    );
    let name = path
        .file_name()
        .context("The file name is unavailable")?
        .to_string_lossy()
        .into_owned();
    Ok((name, meta.len(), file))
}
