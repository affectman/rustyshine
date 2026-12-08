//! Session-bound binary clipboard offers over the paired GameStream HTTPS connection.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_PENDING: usize = 4;
const OFFER_TTL: Duration = Duration::from_secs(60);
const CHUNK: usize = 64 * 1024;
const BYTES_PER_SECOND: f64 = (2 * 1024 * 1024) as f64;
pub const PNG_LIMIT: u64 = 32 * 1024 * 1024;
pub const FILE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Png,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Approved,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OfferSpec {
    pub kind: Kind,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Offer {
    #[serde(serialize_with = "serialize_id", deserialize_with = "deserialize_id")]
    pub id: Uuid,
    pub kind: Kind,
    pub name: String,
    pub size: u64,
    pub direction: Direction,
    pub status: Status,
}

fn serialize_id<S: serde::Serializer>(id: &Uuid, out: S) -> Result<S::Ok, S::Error> {
    out.collect_str(id)
}

fn deserialize_id<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Uuid, D::Error> {
    Uuid::parse_str(&String::deserialize(input)?).map_err(serde::de::Error::custom)
}

pub trait ClipboardUpload: Write + Send {
    /// Call `check_active` immediately before publication. Drop must discard an abandoned upload.
    fn commit(self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()>;
}

pub trait ClipboardProvider: Send + Sync {
    /// This provider's interactive lease remains valid. A retired lease must stay invalid.
    fn active(&self) -> bool;
    fn open_upload(&self, offer: &Offer) -> Result<Box<dyn ClipboardUpload>>;
    fn open_download(&self, offer: &Offer) -> Result<Box<dyn Read + Send>>;
    /// The token expired, was rejected, or its one transfer ended. Clear any unused local state.
    fn remove_offer(&self, _id: Uuid) {}
}

struct Pending {
    offer: Offer,
    expires: Instant,
}

struct Active {
    id: Uuid,
    kind: Kind,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct Queue {
    provider: Option<Arc<dyn ClipboardProvider>>,
    pending: Vec<Pending>,
    active: Option<Active>,
}

impl Queue {
    fn expire(&mut self, now: Instant) -> Vec<Uuid> {
        let mut expired = Vec::new();
        self.pending.retain(|pending| {
            let live = pending.expires > now;
            if !live {
                expired.push(pending.offer.id);
            }
            live
        });
        expired
    }

    fn cancel_all(&mut self) -> Vec<Uuid> {
        if let Some(active) = &self.active {
            active.cancelled.store(true, Ordering::Release);
        }
        self.pending
            .drain(..)
            .map(|pending| pending.offer.id)
            .collect()
    }
}

struct Inner {
    enabled: AtomicBool,
    png_enabled: AtomicBool,
    stop: Arc<AtomicBool>,
    queue: Mutex<Queue>,
}

#[derive(Clone)]
pub struct ClipboardSession(Arc<Inner>);

impl ClipboardSession {
    pub(crate) fn new(stop: Arc<AtomicBool>) -> Self {
        Self(Arc::new(Inner {
            enabled: AtomicBool::new(false),
            png_enabled: AtomicBool::new(false),
            stop,
            queue: Default::default(),
        }))
    }

    pub(crate) fn enable(&self, allow_png: bool) {
        self.0.png_enabled.store(allow_png, Ordering::Release);
        self.0.enabled.store(true, Ordering::Release);
    }

    pub(crate) fn disable_png(&self) {
        self.0.png_enabled.store(false, Ordering::Release);
        let (provider, removed) = {
            let mut queue = self.0.queue.lock().unwrap();
            if let Some(active) = &queue.active
                && active.kind == Kind::Png
            {
                active.cancelled.store(true, Ordering::Release);
            }
            let mut removed = Vec::new();
            queue.pending.retain(|pending| {
                if pending.offer.kind == Kind::Png {
                    removed.push(pending.offer.id);
                    false
                } else {
                    true
                }
            });
            (queue.provider.clone(), removed)
        };
        if let Some(provider) = provider {
            for id in removed {
                provider.remove_offer(id);
            }
        }
    }

    pub(crate) fn invalidate(&self) {
        self.0.enabled.store(false, Ordering::Release);
        self.clear_provider();
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.0.enabled.load(Ordering::Acquire) && !self.0.stop.load(Ordering::Acquire)
    }

    pub fn allows_png(&self) -> bool {
        self.is_enabled() && self.0.png_enabled.load(Ordering::Acquire)
    }

    pub fn set_provider(&self, provider: Arc<dyn ClipboardProvider>) {
        self.replace_provider(Some(provider));
    }

    pub fn clear_provider(&self) {
        self.replace_provider(None);
    }

    fn replace_provider(&self, replacement: Option<Arc<dyn ClipboardProvider>>) {
        let (old, tokens) = {
            let mut queue = self.0.queue.lock().unwrap();
            if let (Some(current), Some(next)) = (&queue.provider, &replacement)
                && Arc::ptr_eq(current, next)
            {
                return;
            }
            let old = std::mem::replace(&mut queue.provider, replacement);
            (old, queue.cancel_all())
        };
        if let Some(old) = old {
            for id in tokens {
                old.remove_offer(id);
            }
        }
    }

    fn with_queue<T>(&self, action: impl FnOnce(&mut Queue) -> HttpResult<T>) -> HttpResult<T> {
        if !self.is_enabled() {
            return Err(HttpError::Forbidden);
        }
        let provider = self
            .0
            .queue
            .lock()
            .unwrap()
            .provider
            .clone()
            .ok_or(HttpError::Forbidden)?;
        if !provider.active() {
            let tokens = {
                let mut queue = self.0.queue.lock().unwrap();
                if queue
                    .provider
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &provider))
                {
                    queue.cancel_all()
                } else {
                    Vec::new()
                }
            };
            for id in tokens {
                provider.remove_offer(id);
            }
            return Err(HttpError::Forbidden);
        }
        let (result, expired) = {
            let mut queue = self.0.queue.lock().unwrap();
            if !self.is_enabled()
                || !queue
                    .provider
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &provider))
            {
                return Err(HttpError::Forbidden);
            }
            let expired = queue.expire(Instant::now());
            (action(&mut queue), expired)
        };
        for id in expired {
            provider.remove_offer(id);
        }
        result
    }

    fn list(&self) -> HttpResult<Vec<Offer>> {
        self.with_queue(|queue| {
            Ok(queue
                .pending
                .iter()
                .map(|pending| pending.offer.clone())
                .collect())
        })
    }

    pub fn offers(&self) -> Vec<Offer> {
        self.list().unwrap_or_default()
    }

    pub fn approve(&self, id: Uuid) -> Result<()> {
        self.with_queue(|queue| {
            let pending = queue
                .pending
                .iter_mut()
                .find(|p| p.offer.id == id)
                .ok_or(HttpError::NotFound)?;
            pending.offer.status = Status::Approved;
            Ok(())
        })
        .map_err(Into::into)
    }

    fn remove(&self, id: Uuid) -> HttpResult<()> {
        let provider = self.with_queue(|queue| {
            if queue.active.as_ref().is_some_and(|active| active.id == id) {
                queue
                    .active
                    .as_ref()
                    .unwrap()
                    .cancelled
                    .store(true, Ordering::Release);
                return Ok(None);
            }
            let index = queue
                .pending
                .iter()
                .position(|pending| pending.offer.id == id)
                .ok_or(HttpError::NotFound)?;
            queue.pending.swap_remove(index);
            Ok(queue.provider.clone())
        })?;
        if let Some(provider) = provider {
            provider.remove_offer(id);
        }
        Ok(())
    }

    pub fn reject(&self, id: Uuid) -> bool {
        self.remove(id).is_ok()
    }

    pub fn offer_download(&self, spec: OfferSpec) -> Result<Uuid> {
        self.offer_download_with(spec, |_| Ok(()))
    }

    /// Register local data before the remote client can see the offer. The callback
    /// must be short and must not call methods on this session.
    pub fn offer_download_with(
        &self,
        spec: OfferSpec,
        prepare: impl FnOnce(Uuid) -> Result<()>,
    ) -> Result<Uuid> {
        self.insert(spec, Direction::Download, prepare)
            .map_err(Into::into)
    }

    fn insert(
        &self,
        spec: OfferSpec,
        direction: Direction,
        prepare: impl FnOnce(Uuid) -> Result<()>,
    ) -> HttpResult<Uuid> {
        let supported_size = match spec.kind {
            Kind::Png => (33..=PNG_LIMIT).contains(&spec.size),
            Kind::File => spec.size <= FILE_LIMIT,
        };
        if !supported_size {
            return Err(HttpError::TooLarge);
        }
        let name = sanitized_name(&spec.name);
        if name.is_empty() {
            return Err(HttpError::BadRequest);
        }
        self.with_queue(move |queue| {
            if spec.kind == Kind::Png && !self.allows_png() {
                return Err(HttpError::Forbidden);
            }
            if queue.pending.len() >= MAX_PENDING {
                return Err(HttpError::Conflict);
            }
            let id = Uuid::new_v4();
            prepare(id).map_err(|error| {
                tracing::debug!("Could not prepare clipboard offer: {error:#}");
                HttpError::Unavailable
            })?;
            queue.pending.push(Pending {
                offer: Offer {
                    id,
                    kind: spec.kind,
                    name,
                    size: spec.size,
                    direction,
                    status: if direction == Direction::Upload && spec.kind == Kind::File {
                        Status::Pending
                    } else {
                        Status::Approved
                    },
                },
                expires: Instant::now() + OFFER_TTL,
            });
            Ok(id)
        })
    }

    fn take(&self, id: Uuid, direction: Direction, length: Option<u64>) -> HttpResult<Transfer> {
        self.with_queue(|queue| {
            let index = queue
                .pending
                .iter()
                .position(|p| p.offer.id == id && p.offer.direction == direction)
                .ok_or(HttpError::NotFound)?;
            let offer = &queue.pending[index].offer;
            if offer.kind == Kind::Png && !self.allows_png() {
                return Err(HttpError::Forbidden);
            }
            if length.is_some_and(|length| length != offer.size) {
                return Err(HttpError::BadRequest);
            }
            if offer.status != Status::Approved || queue.active.is_some() {
                return Err(HttpError::Conflict);
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            queue.active = Some(Active {
                id,
                kind: offer.kind,
                cancelled: cancelled.clone(),
            });
            Ok(Transfer {
                session: self.clone(),
                provider: queue.provider.clone().unwrap(),
                offer: queue.pending.swap_remove(index).offer,
                cancelled,
            })
        })
    }
}

fn sanitized_name(name: &str) -> String {
    let basename = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = basename
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, ':' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(160)
        .collect();
    safe.trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned()
}

struct Transfer {
    session: ClipboardSession,
    provider: Arc<dyn ClipboardProvider>,
    offer: Offer,
    cancelled: Arc<AtomicBool>,
}

impl Transfer {
    fn check(&self) -> Result<()> {
        ensure!(
            self.session.is_enabled()
                && (self.offer.kind != Kind::Png || self.session.allows_png())
                && !self.cancelled.load(Ordering::Acquire)
                && self.provider.active(),
            "clipboard transfer cancelled"
        );
        Ok(())
    }

    fn throttle(&self, next_chunk: &mut Instant, count: usize) -> Result<()> {
        loop {
            self.check()?;
            let now = Instant::now();
            let remaining = next_chunk.saturating_duration_since(now);
            if remaining.is_zero() {
                // Slow I/O may exhaust the current wait but never grants a future burst.
                *next_chunk = now + Duration::from_secs_f64(count as f64 / BYTES_PER_SECOND);
                return Ok(());
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.session.0.queue.lock().unwrap().active = None;
        self.provider.remove_offer(self.offer.id);
    }
}

#[derive(Debug)]
enum HttpError {
    BadRequest,
    Forbidden,
    NotFound,
    Conflict,
    TooLarge,
    Unavailable,
}

impl HttpError {
    fn status(&self) -> &'static str {
        match self {
            Self::BadRequest => "400 Bad Request",
            Self::Forbidden => "403 Forbidden",
            Self::NotFound => "404 Not Found",
            Self::Conflict => "409 Conflict",
            Self::TooLarge => "413 Payload Too Large",
            Self::Unavailable => "503 Service Unavailable",
        }
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.status())
    }
}

impl std::error::Error for HttpError {}

type HttpResult<T> = Result<T, HttpError>;

pub(crate) const PREFIX: &str = "/rustylight/clipboard/v1/";
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// A transfer has this long plus one second for every `TRANSFER_MIN_RATE` bytes it has
/// moved. A link the stream itself works on (about 1 Mbit/s and up) finishes the
/// largest file, however long that takes; a peer that trickles bytes runs out of time.
const TRANSFER_GRACE: Duration = Duration::from_secs(30);
const TRANSFER_MIN_RATE: f64 = (128 * 1024) as f64;

/// When a transfer that started at `start` and has moved `bytes` runs out of time.
pub(crate) fn transfer_deadline(start: Instant, bytes: u64) -> Instant {
    start + TRANSFER_GRACE + Duration::from_secs_f64(bytes as f64 / TRANSFER_MIN_RATE)
}
const OFFER_JSON_LIMIT: usize = 4096;

pub(crate) fn forbidden(io: &mut impl Write) -> Result<()> {
    response(io, HttpError::Forbidden.status(), "text/plain", &[])
}

pub(crate) fn serve(
    io: &mut (impl Read + Write),
    head: crate::wire::RequestHead,
    session: ClipboardSession,
) -> Result<()> {
    let request = &head.request;
    let Some(path) = request.target.strip_prefix(PREFIX) else {
        return response(io, HttpError::NotFound.status(), "text/plain", &[]);
    };
    if !matches!(request.version.as_str(), "HTTP/1.0" | "HTTP/1.1")
        || request.headers.contains_key("origin")
        || request.target.contains('?')
    {
        return response(io, HttpError::BadRequest.status(), "text/plain", &[]);
    }
    let result = match (request.method.as_str(), path) {
        ("GET", "offers") if head.length == 0 && head.prefetched.is_empty() => {
            session.list().map(Reply::List)
        }
        ("POST", "offers") => {
            if head.length > OFFER_JSON_LIMIT {
                Err(HttpError::TooLarge)
            } else if !request.headers.get("content-type").is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
            }) || head.prefetched.len() > head.length
            {
                Err(HttpError::BadRequest)
            } else {
                head.complete(io, OFFER_JSON_LIMIT)
                    .map_err(|_| HttpError::BadRequest)
                    .and_then(|request| {
                        serde_json::from_slice(&request.body).map_err(|_| HttpError::BadRequest)
                    })
                    .and_then(|spec| session.insert(spec, Direction::Upload, |_| Ok(())))
                    .map(Reply::Created)
            }
        }
        ("POST", path) if path.starts_with("data/") => {
            if request.version != "HTTP/1.1"
                || !request.headers.contains_key("content-length")
                || !request
                    .headers
                    .get("expect")
                    .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
                || !head.prefetched.is_empty()
            {
                Err(HttpError::BadRequest)
            } else {
                let transfer = route_id(path, "data/")
                    .and_then(|id| session.take(id, Direction::Upload, Some(head.length as u64)));
                match transfer {
                    Ok(transfer) => return receive_upload(io, transfer),
                    Err(error) => Err(error),
                }
            }
        }
        ("GET", path)
            if head.length == 0 && head.prefetched.is_empty() && path.starts_with("data/") =>
        {
            let transfer =
                route_id(path, "data/").and_then(|id| session.take(id, Direction::Download, None));
            match transfer {
                Ok(transfer) => return send_download(io, transfer),
                Err(error) => Err(error),
            }
        }
        ("DELETE", path)
            if head.length == 0 && head.prefetched.is_empty() && path.starts_with("offers/") =>
        {
            route_id(path, "offers/")
                .and_then(|id| session.remove(id))
                .map(|()| Reply::Empty)
        }
        _ => Err(HttpError::NotFound),
    };
    match result {
        Ok(Reply::List(offers)) => response(
            io,
            "200 OK",
            "application/json",
            &serde_json::to_vec(&offers)?,
        ),
        Ok(Reply::Created(id)) => response(
            io,
            "201 Created",
            "application/json",
            &serde_json::to_vec(&serde_json::json!({"id": id.to_string()}))?,
        ),
        Ok(Reply::Empty) => response(io, "204 No Content", "text/plain", &[]),
        Err(error) => response(io, error.status(), "text/plain", &[]),
    }
}

enum Reply {
    List(Vec<Offer>),
    Created(Uuid),
    Empty,
}

fn route_id(path: &str, prefix: &str) -> HttpResult<Uuid> {
    let token = path.strip_prefix(prefix).ok_or(HttpError::NotFound)?;
    Uuid::parse_str(token)
        .ok()
        .filter(|id| id.to_string() == token)
        .ok_or(HttpError::NotFound)
}

fn response(io: &mut impl Write, status: &str, mime: &str, body: &[u8]) -> Result<()> {
    headers(io, status, mime, body.len() as u64)?;
    io.write_all(body)?;
    io.flush()?;
    Ok(())
}

fn headers(io: &mut impl Write, status: &str, mime: &str, length: u64) -> Result<()> {
    write!(
        io,
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n"
    )?;
    // HTTP forbids Content-Length on a 204 response.
    if status != "204 No Content" {
        write!(io, "Content-Length: {length}\r\n")?;
    }
    io.write_all(b"\r\n")?;
    Ok(())
}

fn receive_upload(io: &mut (impl Read + Write), transfer: Transfer) -> Result<()> {
    transfer.check()?;
    let mut writer = match transfer.provider.open_upload(&transfer.offer) {
        Ok(writer) => writer,
        Err(error) => {
            tracing::debug!("Could not open clipboard upload: {error:#}");
            return response(io, HttpError::Unavailable.status(), "text/plain", &[]);
        }
    };
    transfer.check()?;
    io.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    io.flush()?;
    let mut bytes = vec![0; CHUNK];
    let mut next_chunk = Instant::now();
    let mut received = 0;
    while received < transfer.offer.size {
        let count = (transfer.offer.size - received).min(CHUNK as u64) as usize;
        transfer.throttle(&mut next_chunk, count)?;
        io.read_exact(&mut bytes[..count])?;
        if received == 0 && transfer.offer.kind == Kind::Png && !valid_png_header(&bytes[..count]) {
            return response(io, HttpError::BadRequest.status(), "text/plain", &[]);
        }
        received += count as u64;
        transfer.check()?;
        writer.write_all(&bytes[..count])?;
    }
    transfer.check()?;
    writer.flush()?;
    transfer.check()?;
    writer.commit(&|| transfer.check())?;
    response(io, "204 No Content", "text/plain", &[])
}

fn send_download(io: &mut impl Write, transfer: Transfer) -> Result<()> {
    transfer.check()?;
    let mut reader = match transfer.provider.open_download(&transfer.offer) {
        Ok(reader) => reader,
        Err(error) => {
            tracing::debug!("Could not open clipboard download: {error:#}");
            return response(io, HttpError::Unavailable.status(), "text/plain", &[]);
        }
    };
    let mime = match transfer.offer.kind {
        Kind::Png => "image/png",
        Kind::File => "application/octet-stream",
    };
    let mut bytes = vec![0; CHUNK];
    let mut next_chunk = Instant::now();
    let mut sent = 0;
    loop {
        transfer.check()?;
        let count = (transfer.offer.size - sent).min(CHUNK as u64) as usize;
        reader.read_exact(&mut bytes[..count])?;
        if sent == 0 && transfer.offer.kind == Kind::Png && !valid_png_header(&bytes[..count]) {
            return response(io, HttpError::Unavailable.status(), "text/plain", &[]);
        }
        let first = sent == 0;
        sent += count as u64;
        if sent == transfer.offer.size {
            ensure!(
                reader.read(&mut [0; 1])? == 0,
                "clipboard source length changed"
            );
        }
        transfer.throttle(&mut next_chunk, count)?;
        if first {
            headers(io, "200 OK", mime, transfer.offer.size)?;
        }
        io.write_all(&bytes[..count])?;
        io.flush()?;
        if sent == transfer.offer.size {
            return Ok(());
        }
    }
}

fn valid_png_header(bytes: &[u8]) -> bool {
    let Some(header) = bytes.get(..33) else {
        return false;
    };
    if header[..16] != *b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR" {
        return false;
    }
    let width = u64::from(u32::from_be_bytes(header[16..20].try_into().unwrap()));
    let height = u64::from(u32::from_be_bytes(header[20..24].try_into().unwrap()));
    // Bound decoded allocation as well as the wire length.
    (1..=8192).contains(&width)
        && (1..=8192).contains(&height)
        && width * height <= 32 * 1024 * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Provider {
        active: AtomicBool,
        removed: Mutex<Vec<Uuid>>,
    }

    impl ClipboardProvider for Provider {
        fn active(&self) -> bool {
            self.active.load(Ordering::Acquire)
        }

        fn open_upload(&self, _: &Offer) -> Result<Box<dyn ClipboardUpload>> {
            unreachable!("queue tests do not open uploads")
        }

        fn open_download(&self, _: &Offer) -> Result<Box<dyn Read + Send>> {
            unreachable!("queue tests do not open downloads")
        }

        fn remove_offer(&self, id: Uuid) {
            self.removed.lock().unwrap().push(id);
        }
    }

    fn setup(allow_png: bool) -> (ClipboardSession, Arc<Provider>) {
        let session = ClipboardSession::new(Default::default());
        let provider = Arc::new(Provider::default());
        provider.active.store(true, Ordering::Release);
        session.set_provider(provider.clone());
        session.enable(allow_png);
        (session, provider)
    }

    fn spec(kind: Kind, size: u64) -> OfferSpec {
        OfferSpec {
            kind,
            name: "content.bin".into(),
            size,
        }
    }

    #[test]
    fn the_transfer_deadline_grows_with_the_bytes_moved() {
        let start = Instant::now();
        // The largest file over a 1.5 Mbit/s link: the deadline stays ahead all the way.
        let link = 1_500_000 / 8;
        for bytes in (0..=FILE_LIMIT).step_by(1 << 20) {
            let now = start + Duration::from_secs_f64(bytes as f64 / f64::from(link));
            assert!(now < transfer_deadline(start, bytes), "{bytes} bytes");
        }
        // A peer that trickles 64 KiB a second runs out of time after a minute.
        let trickle = 64 * 1024;
        let expires = (0..)
            .find(|&second: &u64| {
                start + Duration::from_secs(second) >= transfer_deadline(start, second * trickle)
            })
            .unwrap();
        assert_eq!(expires, 60);
    }

    #[test]
    fn pending_limit_expiry_and_atomic_registration() -> Result<()> {
        let (session, provider) = setup(false);
        let mut ids = Vec::new();
        for _ in 0..MAX_PENDING {
            ids.push(session.offer_download_with(spec(Kind::File, 0), |id| {
                assert_eq!(id.get_version_num(), 4);
                Ok(())
            })?);
        }
        assert!(matches!(
            session
                .offer_download(spec(Kind::File, 0))
                .unwrap_err()
                .downcast_ref::<HttpError>(),
            Some(HttpError::Conflict)
        ));
        for pending in &mut session.0.queue.lock().unwrap().pending {
            pending.expires = Instant::now();
        }
        assert!(session.offers().is_empty());
        assert_eq!(*provider.removed.lock().unwrap(), ids);
        assert!(session.take(ids[0], Direction::Download, None).is_err());
        assert!(session.offer_download(spec(Kind::File, FILE_LIMIT)).is_ok());
        assert!(
            session
                .offer_download(spec(Kind::File, FILE_LIMIT + 1))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn files_do_not_need_text_clipboard_and_toggle_cancels_only_png() -> Result<()> {
        let (session, _) = setup(true);
        let file = session.offer_download(spec(Kind::File, 0))?;
        let png = session.insert(spec(Kind::Png, 33), Direction::Upload, |_| Ok(()))?;
        let transfer = session.take(png, Direction::Upload, Some(33))?;
        assert!(matches!(
            session.take(file, Direction::Download, None),
            Err(HttpError::Conflict)
        ));
        session.disable_png();
        assert!(transfer.check().is_err());
        assert!(!session.allows_png());
        assert!(session.offer_download(spec(Kind::Png, 33)).is_err());
        drop(transfer);
        assert!(session.take(file, Direction::Download, None).is_ok());
        Ok(())
    }

    #[test]
    fn owner_worker_loss_and_replacement_cancel_old_grants() -> Result<()> {
        let (session, old) = setup(true);
        let pending = session.offer_download(spec(Kind::File, 0))?;
        let active = session.offer_download(spec(Kind::File, 0))?;
        let transfer = session.take(active, Direction::Download, None)?;
        old.active.store(false, Ordering::Release);
        assert!(transfer.check().is_err());
        let replacement = Arc::new(Provider::default());
        replacement.active.store(true, Ordering::Release);
        session.set_provider(replacement);
        assert!(session.offers().is_empty());
        assert!(transfer.check().is_err());
        drop(transfer);
        assert_eq!(*old.removed.lock().unwrap(), [pending, active]);
        Ok(())
    }

    #[test]
    fn png_header_bounds_dimensions_before_raster_decode() {
        let mut header = [0u8; 33];
        header[..16].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR");
        header[16..20].copy_from_slice(&3840u32.to_be_bytes());
        header[20..24].copy_from_slice(&2160u32.to_be_bytes());
        assert!(valid_png_header(&header));
        header[20..24].copy_from_slice(&16384u32.to_be_bytes());
        assert!(!valid_png_header(&header));
        header[16..20].copy_from_slice(&1u32.to_be_bytes());
        assert!(!valid_png_header(&header));
        assert!(!valid_png_header(b"not PNG"));
        assert_eq!(
            sanitized_name("hidden\\safe\u{202e}:name.txt"),
            "safename.txt"
        );
    }
}
