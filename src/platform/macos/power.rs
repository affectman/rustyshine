//! Keeps macOS awake while a client holds a session, with an IOKit power assertion
//! that `pmset -g assertions` lists under the host's name.
use std::ffi::{CString, c_char, c_void};

type CFStringRef = *const c_void;
const UTF8: u32 = 0x0800_0100;
const LEVEL_ON: u32 = 255;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        text: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFRelease(object: *const c_void);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        kind: CFStringRef,
        level: u32,
        name: CFStringRef,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

fn cf_string(text: &str) -> Option<CFStringRef> {
    let text = CString::new(text).ok()?;
    // SAFETY: A NUL-terminated UTF-8 string; the caller releases the result.
    let string = unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) };
    (!string.is_null()).then_some(string)
}

pub(super) struct KeepAwake(Vec<u32>);

impl KeepAwake {
    pub(super) fn new() -> Option<Self> {
        let name = cf_string("Rustyshine: a client is connected to the stream")?;
        let mut ids = Vec::new();
        for kind in ["PreventUserIdleSystemSleep", "PreventUserIdleDisplaySleep"] {
            let Some(kind) = cf_string(kind) else {
                continue;
            };
            let mut id = 0;
            // SAFETY: Both strings are live CFStrings and `id` receives the assertion.
            if unsafe { IOPMAssertionCreateWithName(kind, LEVEL_ON, name, &mut id) } == 0 {
                ids.push(id);
            }
            // SAFETY: Created above and no longer used.
            unsafe { CFRelease(kind) };
        }
        // SAFETY: Created above and no longer used.
        unsafe { CFRelease(name) };
        (!ids.is_empty()).then_some(Self(ids))
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            // SAFETY: Each id came from IOPMAssertionCreateWithName and is released once.
            unsafe { IOPMAssertionRelease(id) };
        }
    }
}
