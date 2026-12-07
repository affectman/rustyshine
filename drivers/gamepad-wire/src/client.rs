//! The host side of the control interface: open the driver, plug pads, send
//! their reports and listen for what games write back.

use crate::{
    Capabilities, FEEDBACK, FEEDBACK_LEN, Feedback, INTERFACE, PLUG, Plug, QUERY, REPORT, UNPLUG,
};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    sync::Arc,
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
            CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
        },
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::FILE_FLAG_OVERLAPPED,
        System::{
            IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
        },
    },
    core::{GUID, PCWSTR},
};

const GUID_INTERFACE: GUID = GUID::from_values(INTERFACE.0, INTERFACE.1, INTERFACE.2, INTERFACE.3);

/// The path of the driver's control interface, or `None` when it is not installed or not running.
pub fn interface() -> io::Result<Option<OsString>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    for _ in 0..3 {
        let mut size = 0;
        // SAFETY: the GUID and size live through the call. Null asks for every device.
        let rc = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut size, &GUID_INTERFACE, PCWSTR::null(), flags)
        };
        if rc != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "CM_Get_Device_Interface_List_Size {}",
                rc.0
            )));
        }
        let mut list = vec![0u16; size.max(1) as usize];
        // SAFETY: the buffer has the capacity Configuration Manager reported.
        let rc = unsafe {
            CM_Get_Device_Interface_ListW(&GUID_INTERFACE, PCWSTR::null(), &mut list, flags)
        };
        if rc == CR_BUFFER_SMALL {
            continue;
        }
        if rc != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "CM_Get_Device_Interface_List {}",
                rc.0
            )));
        }
        let end = list.iter().position(|&c| c == 0).unwrap_or(0);
        return Ok((end > 0).then(|| OsString::from_wide(&list[..end])));
    }
    Err(io::Error::other(
        "the gamepad interface list keeps changing",
    ))
}

/// An open control handle. Pads plugged through it go when it is dropped.
pub struct Control {
    file: File,
}

struct Event(HANDLE);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: an unnamed manual-reset event, closed on drop.
        Ok(Self(unsafe {
            CreateEventW(None, true, false, PCWSTR::null())
        }?))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the event handle this value owns.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// SAFETY: an event handle can be signalled and waited on from any thread.
unsafe impl Send for Event {}
// SAFETY: as above: signalling and waiting need no exclusive access.
unsafe impl Sync for Event {}

impl Control {
    /// Open the driver. `Ok(None)` when it is not installed.
    pub fn open() -> io::Result<Option<Self>> {
        let Some(path) = interface()? else {
            return Ok(None);
        };
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(path)?;
        Ok(Some(Self { file }))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.file.as_raw_handle())
    }

    /// One request. With `stop`, a signalled `stop` cancels the wait.
    fn call(
        &self,
        code: u32,
        input: &[u8],
        output: &mut [u8],
        stop: Option<&Event>,
    ) -> io::Result<usize> {
        let done = Event::new()?;
        let mut overlapped = OVERLAPPED {
            hEvent: done.0,
            ..Default::default()
        };
        // SAFETY: the buffers and OVERLAPPED stay alive until the request completes below.
        let started = unsafe {
            DeviceIoControl(
                self.handle(),
                code,
                Some(input.as_ptr().cast()),
                input.len() as u32,
                (!output.is_empty()).then_some(output.as_mut_ptr().cast()),
                output.len() as u32,
                None,
                Some(&mut overlapped),
            )
        };
        if let Err(error) = started
            && error.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(error.into());
        }
        if let Some(stop) = stop {
            // SAFETY: both handles stay open during the wait.
            let woken = unsafe { WaitForMultipleObjects(&[done.0, stop.0], false, INFINITE) };
            if woken != WAIT_OBJECT_0 {
                // SAFETY: cancels only this request; its completion is awaited below.
                let _ = unsafe { CancelIoEx(self.handle(), Some(&overlapped)) };
            }
        }
        let mut written = 0;
        // SAFETY: waits for the request started above to finish with its buffers.
        unsafe { GetOverlappedResult(self.handle(), &overlapped, &mut written, true) }?;
        Ok(written as usize)
    }

    fn exact(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<()> {
        let written = self.call(code, input, output, None)?;
        if written != output.len() {
            return Err(io::Error::other(format!(
                "the driver answered {written} bytes"
            )));
        }
        Ok(())
    }

    pub fn query(&self) -> io::Result<Capabilities> {
        let mut output = [0; crate::CAPABILITIES_LEN];
        self.exact(QUERY, &crate::query(), &mut output)?;
        Capabilities::decode(&output).ok_or_else(|| io::Error::other("bad capabilities"))
    }

    pub fn plug(&self, plug: Plug) -> io::Result<u16> {
        let mut output = [0; crate::PAD_LEN];
        self.exact(PLUG, &plug.encode(), &mut output)?;
        crate::decode_pad(&output).ok_or_else(|| io::Error::other("bad pad"))
    }

    pub fn unplug(&self, pad: u16) -> io::Result<()> {
        self.exact(UNPLUG, &crate::unplug(pad), &mut [])
    }

    pub fn report(&self, pad: u16, report: &[u8]) -> io::Result<()> {
        self.exact(REPORT, &crate::report(pad, report), &mut [])
    }

    /// Call `on` with every output report games write to this handle's pads,
    /// on a thread of its own, until the listener is dropped.
    pub fn listen(
        self: &Arc<Self>,
        mut on: impl FnMut(Feedback) + Send + 'static,
    ) -> io::Result<Listener> {
        let stop = Arc::new(Event::new()?);
        let (control, signal) = (self.clone(), stop.clone());
        let worker = thread::Builder::new()
            .name("gamepad-feedback".into())
            .spawn(move || {
                let mut output = [0; FEEDBACK_LEN];
                loop {
                    match control.call(
                        FEEDBACK,
                        &crate::feedback_request(),
                        &mut output,
                        Some(&signal),
                    ) {
                        Ok(FEEDBACK_LEN) => {
                            if let Some(feedback) = Feedback::decode(&output) {
                                on(feedback);
                            }
                        }
                        Ok(_) => {}
                        Err(error)
                            if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED.0 as i32) =>
                        {
                            return Ok(());
                        }
                        Err(error) => return Err(error),
                    }
                }
            })?;
        Ok(Listener {
            stop,
            worker: Some(worker),
        })
    }
}

/// Stops its feedback thread when dropped.
pub struct Listener {
    stop: Arc<Event>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl Listener {
    /// Whether the thread ended on its own, with the reason.
    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the event outlives the worker, which holds its own reference.
        let _ = unsafe { SetEvent(self.stop.0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
