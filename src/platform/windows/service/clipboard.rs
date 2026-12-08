//! Bulk clipboard IO has independent pipes. The network service has no access to
//! the desktop clipboard or either file path.
use super::{
    PipeKind, Role, accept_pipe, capture_pipe::CapturePipe, connect_pipe, read_blob, send, source,
};
use crate::platform::windows::extensions::binary_clipboard::{self, Owner, Reply};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::clipboard::{
    ClipboardProvider, ClipboardSession, ClipboardUpload, Kind, Offer,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const CONTROL_LIMIT: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const OK: u8 = 1;

type SessionKey = [u8; 16];
static OWNER_CLIPBOARD: Mutex<Option<Registration>> = Mutex::new(None);

struct Registration {
    key: SessionKey,
    owner: Arc<Owner>,
    alive: Arc<AtomicBool>,
}

pub(super) struct OwnerGuard([u8; 16]);
impl Drop for OwnerGuard {
    fn drop(&mut self) {
        let mut current = OWNER_CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_some_and(|entry| entry.key == self.0)
            && let Some(entry) = current.take()
        {
            entry.alive.store(false, Ordering::Release);
        }
    }
}

pub(super) fn register_owner(key: SessionKey, png_enabled: bool) -> Option<OwnerGuard> {
    let alive = Arc::new(AtomicBool::new(true));
    let lease = alive.clone();
    let owner = Owner::start(Arc::new(move || lease.load(Ordering::Acquire)), png_enabled)?;
    let mut current = OWNER_CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = current.replace(Registration { key, owner, alive }) {
        old.alive.store(false, Ordering::Release);
    }
    Some(OwnerGuard(key))
}

fn owner_for(key: SessionKey) -> Result<Arc<Owner>> {
    let entry = OWNER_CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
    let owner = entry
        .as_ref()
        .filter(|entry| entry.key == key)
        .map(|entry| entry.owner.clone())
        .context("The desktop changed")?;
    drop(entry);
    owner.checked()?;
    Ok(owner)
}

#[derive(Serialize, Deserialize)]
struct Poll {
    key: SessionKey,
    png_enabled: bool,
    incoming: Vec<Offer>,
    remove: Vec<Uuid>,
}

#[derive(Serialize, Deserialize)]
enum Data {
    Upload {
        key: SessionKey,
        offer: Offer,
    },
    Download {
        key: SessionKey,
        id: Uuid,
        kind: Kind,
        size: u64,
    },
}

pub(super) fn serve_owner() {
    for (name, kind, method) in [
        (
            "clipboard-ipc-control",
            PipeKind::ClipboardControl,
            serve_control as fn(&mut File) -> Result<()>,
        ),
        ("clipboard-ipc-data", PipeKind::ClipboardData, serve_data),
    ] {
        binary_clipboard::spawn(name, move || {
            while !super::native::capture_retired() {
                match accept_pipe(kind) {
                    Ok(mut file) => {
                        if method(&mut file).is_err() {
                            tracing::debug!("The exchange with the desktop ended");
                        }
                    }
                    Err(_) => thread::sleep(binary_clipboard::POLL),
                }
            }
        });
    }
}

fn serve_control(file: &mut File) -> Result<()> {
    let poll: Poll = serde_json::from_slice(&read_blob(file, CONTROL_LIMIT)?)?;
    ensure!(
        poll.incoming.len() <= 4 && poll.remove.len() <= 8,
        "Invalid clipboard control"
    );
    let owner = owner_for(poll.key)?;
    if !poll.png_enabled {
        owner.disable_png();
    }
    for id in poll.remove {
        owner.remove_offer(id);
    }
    send(file, &owner.poll(poll.incoming))
}

fn serve_data(file: &mut File) -> Result<()> {
    let data: Data = serde_json::from_slice(&read_blob(file, CONTROL_LIMIT)?)?;
    match data {
        Data::Upload { key, offer } => {
            let owner = owner_for(key)?;
            let mut upload = owner.open_upload(&offer)?;
            write_ok(file)?;
            let copied = io::copy(&mut Read::by_ref(file).take(offer.size), &mut upload)?;
            ensure!(copied == offer.size, "Incomplete clipboard upload");
            read_ok(file)?;
            upload.commit(&|| owner.checked())?;
            write_ok(file)
        }
        Data::Download {
            key,
            id,
            kind,
            size,
        } => {
            let owner = owner_for(key)?;
            let mut bytes = owner.open_source(id, kind, size)?;
            write_ok(file)?;
            let copied = io::copy(&mut bytes.by_ref().take(size), file)?;
            ensure!(copied == size, "Incomplete clipboard download");
            ensure!(
                bytes.read(&mut [0])? == 0,
                "Clipboard download exceeds declared size"
            );
            owner.checked()?;
            write_ok(file)
        }
    }
}

fn write_ok(file: &mut impl Write) -> Result<()> {
    file.write_all(&[OK])?;
    Ok(())
}

fn read_ok(file: &mut impl Read) -> Result<()> {
    let mut status = [0];
    file.read_exact(&mut status)?;
    ensure!(status == [OK], "The clipboard operation was cancelled");
    Ok(())
}

pub(super) fn start(session: ClipboardSession, key: SessionKey, cancel: Arc<AtomicBool>) {
    binary_clipboard::spawn("clipboard-ipc-client", move || {
        let mut remote: Option<Arc<Remote>> = None;
        while !cancel.load(Ordering::Acquire) {
            let (pid, role) = source();
            if (role != Role::Owner || pid == 0 || remote.as_ref().is_some_and(|r| r.pid != pid))
                && let Some(old) = remote.take()
            {
                old.alive.store(false, Ordering::Release);
                session.clear_provider();
            }
            if role == Role::Owner && pid != 0 {
                let target = remote
                    .get_or_insert_with(|| Arc::new(Remote::new(pid, key, cancel.clone())))
                    .clone();
                match target.poll(
                    binary_clipboard::incoming_offers(&session),
                    session.allows_png(),
                ) {
                    Ok(reply) => {
                        if !target.attached.swap(true, Ordering::AcqRel) {
                            session.set_provider(target.clone());
                        }
                        binary_clipboard::apply_reply(&session, reply, |id, local_id| {
                            target
                                .sources
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(id, local_id);
                            Ok(())
                        });
                    }
                    Err(_) => {
                        target.alive.store(false, Ordering::Release);
                        remote = None;
                        session.clear_provider();
                    }
                }
            }
            thread::sleep(binary_clipboard::POLL);
        }
        if let Some(previous) = remote {
            previous.alive.store(false, Ordering::Release);
            session.clear_provider();
        }
    });
}

struct Remote {
    pid: u32,
    key: SessionKey,
    cancel: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    attached: AtomicBool,
    sources: Mutex<HashMap<Uuid, Uuid>>,
    remove: Mutex<Vec<Uuid>>,
}

impl Remote {
    fn new(pid: u32, key: SessionKey, cancel: Arc<AtomicBool>) -> Self {
        Self {
            pid,
            key,
            cancel,
            alive: Arc::new(AtomicBool::new(true)),
            attached: AtomicBool::new(false),
            sources: Mutex::new(HashMap::new()),
            remove: Mutex::new(Vec::new()),
        }
    }

    fn open_pipe(&self, kind: PipeKind) -> Result<Pipe> {
        ensure!(self.active(), "The desktop changed");
        let file = connect_pipe(self.pid, kind)?;
        let cancel = self.cancel.clone();
        let alive = self.alive.clone();
        let pid = self.pid;
        Ok(Pipe(CapturePipe::owned(
            file,
            Instant::now() + IO_TIMEOUT,
            Arc::new(move || cancel.load(Ordering::Acquire) || !same_owner(pid, &alive)),
        )?))
    }

    fn poll(&self, incoming: Vec<Offer>, png_enabled: bool) -> Result<Reply> {
        let mut pipe = self.open_pipe(PipeKind::ClipboardControl)?;
        let remove = std::mem::take(&mut *self.remove.lock().unwrap_or_else(|e| e.into_inner()));
        send(
            &mut pipe,
            &Poll {
                key: self.key,
                png_enabled,
                incoming,
                remove,
            },
        )?;
        Ok(serde_json::from_slice(&read_blob(
            &mut pipe,
            CONTROL_LIMIT,
        )?)?)
    }

    fn data(&self, request: Data) -> Result<Pipe> {
        let mut pipe = self.open_pipe(PipeKind::ClipboardData)?;
        send(&mut pipe, &request)?;
        read_ok(&mut pipe)?;
        Ok(pipe)
    }
}

impl ClipboardProvider for Remote {
    fn active(&self) -> bool {
        !self.cancel.load(Ordering::Acquire) && same_owner(self.pid, &self.alive)
    }

    fn open_upload(&self, offer: &Offer) -> Result<Box<dyn ClipboardUpload>> {
        Ok(Box::new(self.data(Data::Upload {
            key: self.key,
            offer: offer.clone(),
        })?))
    }

    fn open_download(&self, offer: &Offer) -> Result<Box<dyn Read + Send>> {
        let id = self
            .sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&offer.id)
            .context("The offer is out of date")?;
        let pipe = self.data(Data::Download {
            key: self.key,
            id,
            kind: offer.kind,
            size: offer.size,
        })?;
        Ok(Box::new(DownloadPipe {
            pipe,
            remaining: offer.size,
            confirmed_end: false,
        }))
    }

    fn remove_offer(&self, id: Uuid) {
        let id = self
            .sources
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
            .unwrap_or(id);
        let mut remove = self.remove.lock().unwrap_or_else(|e| e.into_inner());
        if remove.len() < 8 {
            remove.push(id);
        }
    }
}

struct Pipe(CapturePipe<'static>);

fn same_owner(pid: u32, alive: &AtomicBool) -> bool {
    if alive.load(Ordering::Acquire) && source() == (pid, Role::Owner) {
        return true;
    }
    alive.store(false, Ordering::Release);
    false
}

struct DownloadPipe<R> {
    pipe: R,
    remaining: u64,
    confirmed_end: bool,
}

impl<R: Read> Read for DownloadPipe<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.confirmed_end {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut status = [0];
            self.pipe.read_exact(&mut status)?;
            if status != [OK] {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Clipboard IPC final status",
                ));
            }
            self.confirmed_end = true;
            return Ok(0);
        }
        let limit = self.remaining.min(buf.len() as u64) as usize;
        let n = self.pipe.read(&mut buf[..limit])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.deadline = Instant::now() + IO_TIMEOUT;
        self.0.read(buf)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.deadline = Instant::now() + IO_TIMEOUT;
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl ClipboardUpload for Pipe {
    fn commit(mut self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        check_active()?;
        write_ok(&mut *self)?;
        read_ok(&mut *self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn download_requires_terminal_confirmation_after_exact_length() -> io::Result<()> {
        let mut pipe = DownloadPipe {
            pipe: Cursor::new([7, 8, OK]),
            remaining: 2,
            confirmed_end: false,
        };
        let mut result = Vec::new();
        pipe.read_to_end(&mut result)?;
        assert_eq!(result, [7, 8]);
        assert_eq!(pipe.read(&mut [0])?, 0);
        let mut lost = DownloadPipe {
            pipe: Cursor::new([7, 8]),
            remaining: 2,
            confirmed_end: false,
        };
        assert_eq!(
            lost.read_to_end(&mut result).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        Ok(())
    }
}
