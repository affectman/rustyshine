//! A monitor lease is tied to one non-inheritable device file.
//!
//! Protocol 2 tells the driver the stream's mode and encoder GPU, so the
//! monitor appears with that mode preferred. A driver from before protocol 2
//! answers QUERY with `ERROR_INVALID_FUNCTION` and gets the original request:
//! its monitor then offers only the catalog modes.
use super::Target;
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{VideoFormat, VideoStreamContext};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::{Builder, Uuid};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::*,
            Properties::{DEVPROP_TYPE_BOOLEAN, DEVPROPTYPE},
        },
        Foundation::{
            DEVPROPKEY, ERROR_BUSY, ERROR_INVALID_FUNCTION, ERROR_NO_SYSTEM_RESOURCES,
            ERROR_NOT_READY, ERROR_NOT_SUPPORTED, ERROR_SHARING_VIOLATION, HANDLE, LUID,
            WIN32_ERROR,
        },
        System::IO::DeviceIoControl,
    },
    core::{GUID, PCWSTR},
};

const INTERFACE: GUID = GUID::from_u128(0xc1fd9fa0_3c27_4ca2_be83_14ad0b09e8b8);
const HDR_PROPERTY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2825bb0e_41db_49b4_a24d_1e127feb623e),
    pid: 2,
};
const ACQUIRE: u32 = 0x22e400;
const RENEW: u32 = 0x22e404;
const RELEASE: u32 = 0x22e408;
const QUERY: u32 = 0x22e40c;
const VERSION_1: u32 = 1;
const VERSION_2: u32 = 2;
const GRANT_SIZE: usize = 24;
const CAPS_SIZE: usize = 40;
pub(in crate::platform::windows) const HEARTBEAT: Duration = Duration::from_secs(2);
pub(in crate::platform::windows) const START_TIMEOUT: Duration = Duration::from_secs(4);
const STALE: Duration = Duration::from_secs(7);
const OWNER_STALE: Duration = Duration::from_secs(20);
static DEVICE_IO_ACTIVE: AtomicBool = AtomicBool::new(false);

struct DeviceIoSlot;
impl Drop for DeviceIoSlot {
    fn drop(&mut self) {
        DEVICE_IO_ACTIVE.store(false, Ordering::Release);
    }
}

pub(in crate::platform::windows) fn client_id(owner: &str) -> Uuid {
    let mut hash = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    hash.update(b"Rustyshine session monitor\0");
    hash.update(owner.as_bytes());
    let digest = hash.finish();
    Builder::from_custom_bytes(digest.as_ref()[..16].try_into().unwrap()).into_uuid()
}

/// The LUID of a GPU, in a form that crosses process boundaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::platform::windows) struct Gpu {
    pub(in crate::platform::windows) low: u32,
    pub(in crate::platform::windows) high: i32,
}

impl From<LUID> for Gpu {
    fn from(luid: LUID) -> Self {
        Self {
            low: luid.LowPart,
            high: luid.HighPart,
        }
    }
}

/// The GPU that will encode this stream, which should also render its monitor.
/// Without a match the driver keeps whatever GPU Windows chose.
pub(in crate::platform::windows) fn encoder_gpu(s: &VideoStreamContext) -> Option<Gpu> {
    match super::video::preferred_encoder_adapter(&s.windows_encoder, Some(s.video_format))
        // SAFETY: GetDesc1 fills a description owned by the returned value.
        .and_then(|adapter| Ok(unsafe { adapter.GetDesc1()? }.AdapterLuid))
    {
        Ok(luid) => Some(luid.into()),
        Err(error) => {
            tracing::debug!("No encoder GPU for the session monitor: {error:#}");
            None
        }
    }
}

/// Everything the driver needs to create the monitor of one stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::platform::windows) struct MonitorRequest {
    pub(in crate::platform::windows) client: Uuid,
    pub(in crate::platform::windows) hdr: bool,
    pub(in crate::platform::windows) width: u32,
    pub(in crate::platform::windows) height: u32,
    pub(in crate::platform::windows) fps: u32,
    #[serde(default)]
    pub(in crate::platform::windows) render: Option<Gpu>,
}

impl MonitorRequest {
    pub(in crate::platform::windows) fn new(
        client: Uuid,
        s: &VideoStreamContext,
        render: Option<Gpu>,
    ) -> Self {
        Self {
            client,
            hdr: s.video_format == VideoFormat::HevcMain10,
            width: s.width,
            height: s.height,
            fps: s.fps,
            render,
        }
    }

    fn mode(&self) -> String {
        format!("{}×{} {} Hz", self.width, self.height, self.fps)
    }
}

pub(in crate::platform::windows) fn interface() -> Result<Option<OsString>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    for _ in 0..3 {
        let mut size = 0;
        // SAFETY: INTERFACE and size live through the call. Null requests all present instances.
        let rc = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut size, &INTERFACE, PCWSTR::null(), flags)
        };
        ensure!(rc == CR_SUCCESS, "Rustyshine interface: CM {}", rc.0);
        ensure!((1..=65536).contains(&size), "Invalid interface list size");
        let mut buf = vec![0; size as usize];
        // SAFETY: the initialized UTF-16 buffer has the capacity reported by Config Manager.
        let rc =
            unsafe { CM_Get_Device_Interface_ListW(&INTERFACE, PCWSTR::null(), &mut buf, flags) };
        if rc == CR_BUFFER_SMALL {
            continue;
        }
        ensure!(rc == CR_SUCCESS, "Rustyshine interface: CM {}", rc.0);
        let end = buf
            .iter()
            .position(|&c| c == 0)
            .context("The interface name has no end")?;
        if end == 0 {
            return Ok(None);
        }
        ensure!(
            buf.get(end + 1) == Some(&0),
            "Exactly one Rustyshine adapter is required"
        );
        return Ok(Some(OsString::from_wide(&buf[..end])));
    }
    anyhow::bail!("The Rustyshine Virtual Display interface list keeps changing")
}

pub(in crate::platform::windows) fn hdr_supported() -> bool {
    use std::os::windows::ffi::OsStrExt;

    let Ok(Some(path)) = interface() else {
        return false;
    };
    let path: Vec<u16> = path.encode_wide().chain([0]).collect();
    let (mut value, mut size, mut kind) = (0, 1, DEVPROPTYPE::default());
    // SAFETY: path is NUL-terminated; the API gets a one-byte buffer with its exact size.
    let result = unsafe {
        CM_Get_Device_Interface_PropertyW(
            PCWSTR(path.as_ptr()),
            &HDR_PROPERTY,
            &mut kind,
            Some(&mut value),
            &mut size,
            0,
        )
    };
    result == CR_SUCCESS && kind == DEVPROP_TYPE_BOOLEAN && size == 1 && value == 0xff
}

fn ioctl(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> Result<()> {
    let mut written = 0;
    // SAFETY: the file is open synchronously. Buffers and byte count stay live through the call.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            code,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            (!output.is_empty()).then_some(output.as_mut_ptr().cast()),
            output.len() as u32,
            Some(&mut written),
            None,
        )
    }
    .with_context(|| format!("Rustyshine Virtual Display IOCTL {code:#x}"))?;
    ensure!(
        written as usize == output.len(),
        "Invalid driver reply size"
    );
    Ok(())
}

fn win32_error(error: &anyhow::Error) -> Option<WIN32_ERROR> {
    let code = error.downcast_ref::<windows::core::Error>()?.code();
    [
        ERROR_BUSY,
        ERROR_INVALID_FUNCTION,
        ERROR_NO_SYSTEM_RESOURCES,
        ERROR_NOT_READY,
        ERROR_NOT_SUPPORTED,
        ERROR_SHARING_VIOLATION,
    ]
    .into_iter()
    .find(|error| error.to_hresult() == code)
}

/// What the driver reports about itself through QUERY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::platform::windows) struct DriverCaps {
    pub(in crate::platform::windows) ready: bool,
    pub(in crate::platform::windows) hdr: bool,
    pub(in crate::platform::windows) render_select: bool,
    pub(in crate::platform::windows) version: [u16; 3],
}

fn parse_caps(data: &[u8; CAPS_SIZE]) -> Result<DriverCaps> {
    let word = |offset: usize| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
    let half = |offset: usize| u16::from_le_bytes([data[offset], data[offset + 1]]);
    ensure!(
        word(0) >= VERSION_2,
        "Incompatible Rustyshine driver protocol"
    );
    let flags = word(4);
    Ok(DriverCaps {
        ready: flags & 1 != 0,
        hdr: flags & 2 != 0,
        render_select: flags & 4 != 0,
        version: [half(28), half(30), half(32)],
    })
}

/// QUERY, or `None` from a driver that predates protocol 2.
fn query(file: &File) -> Result<Option<DriverCaps>> {
    let mut request = [0; 8];
    request[..4].copy_from_slice(&VERSION_2.to_le_bytes());
    let mut response = [0; CAPS_SIZE];
    match ioctl(file, QUERY, &request, &mut response) {
        Ok(()) => parse_caps(&response).map(Some),
        Err(error) if win32_error(&error) == Some(ERROR_INVALID_FUNCTION) => Ok(None),
        Err(error) => Err(error),
    }
}

fn acquire_request(request: &MonitorRequest, version: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(48);
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(&u32::from(request.hdr).to_le_bytes());
    bytes.extend_from_slice(&request.client.to_bytes_le());
    if version == VERSION_2 {
        let render = request.render.unwrap_or_default();
        for value in [request.width, request.height, request.fps, 1, render.low] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&render.high.to_le_bytes());
    }
    bytes
}

fn grant(data: [u8; GRANT_SIZE], version: u32) -> Result<(Target, [u8; 16])> {
    ensure!(
        data[..4] == version.to_le_bytes(),
        "Incompatible Rustyshine driver protocol"
    );
    ensure!(
        data[8..16] != [0; 8],
        "The driver returned an empty lease ID"
    );
    let target = Target {
        adapter: LUID {
            LowPart: u32::from_le_bytes(data[16..20].try_into()?),
            HighPart: i32::from_le_bytes(data[20..24].try_into()?),
        },
        id: u32::from_le_bytes(data[4..8].try_into()?),
    };
    let mut command = [0; 16];
    command[..4].copy_from_slice(&version.to_le_bytes());
    command[8..].copy_from_slice(&data[8..16]);
    Ok((target, command))
}

/// Turn a refusal of the driver into what the owner can act on.
fn refusal(error: anyhow::Error, request: &MonitorRequest) -> anyhow::Error {
    let message = match win32_error(&error) {
        Some(ERROR_NOT_SUPPORTED) if request.hdr => {
            "The Rustyshine virtual monitor does not support HDR10 on this computer".to_owned()
        }
        Some(ERROR_NOT_SUPPORTED) => format!(
            "The Rustyshine virtual monitor cannot run in mode {}",
            request.mode()
        ),
        Some(ERROR_SHARING_VIOLATION) => {
            "Virtual monitors already run on another graphics card. End the other stream".into()
        }
        Some(ERROR_NO_SYSTEM_RESOURCES) => "All Rustyshine virtual monitors are in use".into(),
        Some(ERROR_NOT_READY) => {
            "The Rustyshine Virtual Display adapter has not started yet".into()
        }
        _ => return error.context("The Rustyshine Virtual Display driver refused the monitor"),
    };
    error.context(message)
}

fn acquire(request: &MonitorRequest) -> Result<(File, Target, [u8; 16])> {
    let path = interface()?.context("Rustyshine Virtual Display driver not installed")?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .context("The Rustyshine interface requires SYSTEM or running as administrator")?;
    let version = match query(&file)? {
        Some(caps) => {
            let [major, minor, patch] = caps.version;
            tracing::debug!(
                ready = caps.ready,
                hdr = caps.hdr,
                render_select = caps.render_select,
                "Rustyshine Virtual Display {major}.{minor}.{patch}"
            );
            VERSION_2
        }
        None => {
            tracing::warn!(
                "Rustyshine Virtual Display predates protocol 2: the monitor offers only its catalog modes"
            );
            VERSION_1
        }
    };
    let input = acquire_request(request, version);
    let mut response = [0; GRANT_SIZE];
    let retry_until = Instant::now() + Duration::from_secs(2);
    loop {
        match ioctl(&file, ACQUIRE, &input, &mut response) {
            Ok(()) => break,
            // Closing the previous owner's file can take another driver timer tick.
            Err(error)
                if Instant::now() < retry_until && win32_error(&error) == Some(ERROR_BUSY) =>
            {
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(refusal(error, request)),
        }
    }
    let (target, command) = grant(response, version)?;
    Ok((file, target, command))
}

pub(in crate::platform::windows) struct Lease {
    stop: mpsc::Sender<()>,
    renewed: Arc<Mutex<Option<Instant>>>,
    owner_checked: Arc<Mutex<Instant>>,
    done: mpsc::Receiver<()>,
    pub(in crate::platform::windows) target: Target,
}

impl Lease {
    pub(in crate::platform::windows) fn open(request: MonitorRequest) -> Result<Self> {
        // Rustyshine serves one stream. A stalled driver call must not accumulate
        // detached I/O threads across reconnects.
        ensure!(
            !DEVICE_IO_ACTIVE.swap(true, Ordering::AcqRel),
            "The Rustyshine driver is still releasing the previous lease"
        );
        Self::open_with(
            move || {
                let (file, target, command) = acquire(&request)?;
                Ok((target, move |code| ioctl(&file, code, &command, &mut [])))
            },
            HEARTBEAT,
            Some(DeviceIoSlot),
        )
    }

    fn open_with<F: FnMut(u32) -> Result<()>>(
        acquire: impl FnOnce() -> Result<(Target, F)> + Send + 'static,
        heartbeat: Duration,
        slot: Option<DeviceIoSlot>,
    ) -> Result<Self> {
        let (ready, result) = mpsc::sync_channel(1);
        let (stop, stopping) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let now = Instant::now();
        let renewed = Arc::new(Mutex::new(Some(now)));
        let stamp = renewed.clone();
        let owner_checked = Arc::new(Mutex::new(now));
        let activity = owner_checked.clone();
        thread::Builder::new()
            .name("rustyshine-display-lease".into())
            .spawn(move || {
                let slot = slot;
                let (target, mut control) = match acquire() {
                    Ok(grant) => grant,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let now = Instant::now();
                *stamp.lock().unwrap() = Some(now);
                *activity.lock().unwrap() = now;
                // An abandoned or timed-out caller still visits Release, then closes the file.
                if ready.send(Ok(target)).is_ok() {
                    while stopping.recv_timeout(heartbeat) == Err(mpsc::RecvTimeoutError::Timeout) {
                        if activity.lock().unwrap().elapsed() >= OWNER_STALE {
                            break;
                        }
                        if let Err(error) = control(RENEW) {
                            tracing::warn!("Rustyshine virtual display lease renewal: {error:#}");
                            break;
                        }
                        *stamp.lock().unwrap() = Some(Instant::now());
                    }
                }
                // End the reported lease before Release, which can itself stall.
                *stamp.lock().unwrap() = None;
                if let Err(error) = control(RELEASE) {
                    tracing::debug!("Rustyshine virtual display lease release: {error:#}");
                }
                drop(control);
                drop(slot);
                drop(finished);
            })?;
        let target = result
            .recv_timeout(START_TIMEOUT)
            .context("Waiting for the Rustyshine virtual monitor")??;
        Ok(Self {
            stop,
            renewed,
            owner_checked,
            done,
            target,
        })
    }

    pub(in crate::platform::windows) fn check(&self) -> Result<()> {
        check_health(&self.done, *self.renewed.lock().unwrap())
            .context("The Rustyshine monitor lease was interrupted")?;
        *self.owner_checked.lock().unwrap() = Instant::now();
        Ok(())
    }
}

fn check_health(done: &mpsc::Receiver<()>, renewed: Option<Instant>) -> Result<()> {
    ensure!(
        done.try_recv() == Err(mpsc::TryRecvError::Empty),
        "The monitor handle is closed"
    );
    ensure!(
        renewed.is_some_and(|last| last.elapsed() < STALE),
        "The driver did not renew the monitor lease"
    );
    Ok(())
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        // If a synchronous driver call stalls, stop waiting and let the driver TTL expire.
        let _ = self.done.recv_timeout(Duration::from_millis(400));
    }
}

#[cfg(test)]
mod tests;
