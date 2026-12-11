#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{
        AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle,
    },
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use windows::Win32::{
    Foundation::{ERROR_IO_PENDING, HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{ReadFile, WriteFile},
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, WaitForMultipleObjects, WaitForSingleObject},
    },
};

/// The capture client owns an overlapped pipe and has at most one operation in flight.
pub(in super::super) struct CapturePipe<'a> {
    file: File,
    event: OwnedHandle,
    pub deadline: Instant,
    cancelled: Cancellation<'a>,
    wake: Option<Arc<dyn Wake>>,
}

/// An event that is set when the cancellation of a pipe comes true. With it a wait sleeps
/// until the transfer, the event or the deadline; without it the wait looks at the
/// cancellation every 50 ms, which a listener that waits a day for its client should not.
pub(in super::super) trait Wake: Send + Sync {
    /// The event, open for as long as this value lives.
    fn event(&self) -> RawHandle;
}

/// The longest sleep with a wake event. The deadline is looked at again after it.
const WOKEN_WAIT_MS: u128 = 60_000;

enum Cancellation<'a> {
    Flags(&'a AtomicBool, &'a AtomicBool),
    Owned(Arc<dyn Fn() -> bool + Send + Sync>),
}

impl<'a> CapturePipe<'a> {
    pub fn new(
        file: File,
        deadline: Instant,
        stop: &'a AtomicBool,
        cancelled: &'a AtomicBool,
    ) -> io::Result<Self> {
        Self::with_cancellation(file, deadline, Cancellation::Flags(stop, cancelled))
    }

    pub fn owned(
        file: File,
        deadline: Instant,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> io::Result<CapturePipe<'static>> {
        CapturePipe::with_cancellation(file, deadline, Cancellation::Owned(cancelled))
    }

    fn with_cancellation(
        file: File,
        deadline: Instant,
        cancelled: Cancellation<'a>,
    ) -> io::Result<Self> {
        let handle = unsafe { CreateEventW(None, true, false, None) }?;
        Ok(Self {
            file,
            event: unsafe { OwnedHandle::from_raw_handle(handle.0) },
            deadline,
            cancelled,
            wake: None,
        })
    }

    /// Sleep through the waits of this pipe: `wake` is set when its cancellation comes true.
    pub fn woken_by(mut self, wake: Option<Arc<dyn Wake>>) -> Self {
        self.wake = wake;
        self
    }

    /// How long the next sleep may last: the time to the deadline. An error when the pipe
    /// is cancelled or the deadline has passed.
    fn remaining(&self) -> io::Result<u128> {
        let cancelled = match &self.cancelled {
            Cancellation::Flags(stop, cancelled) => {
                stop.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire)
            }
            Cancellation::Owned(cancelled) => cancelled(),
        };
        if cancelled {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Windows pipe operation cancelled",
            ));
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Windows pipe operation timed out",
            ));
        }
        Ok(remaining.as_millis())
    }

    fn wait_for_completion(&self, event: HANDLE) -> io::Result<()> {
        // The wake event may stay set although the pipe is not cancelled: a stopping
        // service whose pipe has another reason. Then it is no help, and the wait polls.
        let mut wake = self.wake.as_ref().map(|wake| HANDLE(wake.event()));
        loop {
            let remaining = self.remaining()?;
            let woken = match wake {
                Some(wake) => unsafe {
                    let sleep = remaining.clamp(1, WOKEN_WAIT_MS) as u32;
                    WaitForMultipleObjects(&[event, wake], false, sleep)
                },
                None => unsafe { WaitForSingleObject(event, remaining.clamp(1, 50) as u32) },
            };
            match woken {
                WAIT_OBJECT_0 => return Ok(()),
                WAIT_TIMEOUT => continue,
                WAIT_EVENT(index) if index == WAIT_OBJECT_0.0 + 1 => wake = None,
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    /// Wait for a client with the same cancellation and lifetime rules as a transfer.
    pub fn connect_server(&mut self) -> io::Result<()> {
        use windows::Win32::{Foundation::ERROR_PIPE_CONNECTED, System::Pipes::ConnectNamedPipe};
        match self.transfer(|pipe, op| unsafe { ConnectNamedPipe(pipe, Some(op)) }) {
            Ok(_) => Ok(()),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_CONNECTED.to_hresult().0) => {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn transfer(
        &mut self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> io::Result<usize> {
        self.remaining()?;
        let handle = HANDLE(self.file.as_raw_handle());
        let event = HANDLE(self.event.as_raw_handle());
        let mut operation = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let op = &raw mut operation;
        let mut transferred = 0;
        if let Err(error) = start(handle, op) {
            if error.code() != ERROR_IO_PENDING.to_hresult() {
                return Err(error.into());
            }
            if let Err(error) = self.wait_for_completion(event) {
                // Cancellation races with completion. Keep both the buffer and OVERLAPPED
                // alive until the kernel has finished with them, even if CancelIoEx lost.
                unsafe {
                    let _ = CancelIoEx(handle, Some(op));
                    let _ = GetOverlappedResult(handle, op, &mut transferred, true);
                }
                return Err(error);
            }
        }
        unsafe { GetOverlappedResult(handle, op, &mut transferred, false) }?;
        Ok(transferred as usize)
    }
}

impl Read for CapturePipe<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(|file, op| unsafe { ReadFile(file, Some(buf), None, Some(op)) })
    }
}

impl AsRawHandle for CapturePipe<'_> {
    fn as_raw_handle(&self) -> RawHandle {
        self.file.as_raw_handle()
    }
}

impl AsHandle for CapturePipe<'_> {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.file.as_handle()
    }
}

impl Write for CapturePipe<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(|file, op| unsafe { WriteFile(file, Some(buf), None, Some(op)) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
