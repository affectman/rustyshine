//! Keeps Windows awake while a client holds a session.
//!
//! Injected input resets the idle timer, but a client that only watches (a video, a
//! long loading screen) sends none, and the PC would sleep in the middle of the stream
//! or during the minute it waits for the client to reconnect. A power request is not
//! tied to a thread, works from the network service in session 0 and shows up with its
//! reason in `powercfg /requests`.
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Power::{
            POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
            PowerRequestSystemRequired, PowerSetRequest,
        },
        SystemServices::POWER_REQUEST_CONTEXT_VERSION,
        Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
    },
};

pub(super) struct KeepAwake {
    request: HANDLE,
    set: Vec<POWER_REQUEST_TYPE>,
}

impl KeepAwake {
    pub(super) fn new() -> std::io::Result<Self> {
        let mut reason: Vec<u16> = "Rustyshine: клиент подключён к трансляции"
            .encode_utf16()
            .chain([0])
            .collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: The context and its string live until the call returns.
        let request = unsafe { PowerCreateRequest(&context) };
        if request.is_null() || request == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut awake = Self {
            request,
            set: Vec::new(),
        };
        // The system must stay up. The display request keeps a captured physical
        // monitor from blanking; Windows may ignore it from session 0, which is fine.
        for kind in [PowerRequestSystemRequired, PowerRequestDisplayRequired] {
            // SAFETY: The request handle is open.
            if unsafe { PowerSetRequest(request, kind) } != 0 {
                awake.set.push(kind);
            } else if kind == PowerRequestSystemRequired {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(awake)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        for kind in self.set.drain(..) {
            // SAFETY: The request is open and this kind was set on it.
            unsafe { PowerClearRequest(self.request, kind) };
        }
        // SAFETY: The handle came from PowerCreateRequest and is closed once.
        unsafe { CloseHandle(self.request) };
        self.request = null_mut();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_power_request_is_created_and_released() {
        let awake = KeepAwake::new().unwrap();
        assert!(awake.set.contains(&PowerRequestSystemRequired));
        drop(awake);
    }
}
