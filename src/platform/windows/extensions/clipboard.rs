//! Text clipboard of the current desktop for Rustylight's clipboard extension.
//!
//! A message-only window listens for clipboard updates and applies text from the
//! client on its own thread, so OpenClipboard always has an owner window. Text on
//! the wire uses `\n`; Windows gets `\r\n`.
use anyhow::{Context, Result};
use rustyshine_protocol::extensions::CLIPBOARD_LIMIT;
use std::{
    cell::Cell,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RemoveClipboardFormatListener, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

const APPLY: u32 = WM_APP + 7;

pub struct Clipboard {
    thread_id: u32,
    inbox: Arc<Mutex<Option<String>>>,
    worker: Option<thread::JoinHandle<()>>,
}

struct State {
    changed: Box<dyn Fn(String) + Send>,
    inbox: Arc<Mutex<Option<String>>>,
    applied: Cell<Option<u32>>,
}

impl Clipboard {
    /// Watch this desktop's clipboard. `changed` receives text copied on the host.
    pub fn start(changed: impl Fn(String) + Send + 'static) -> Result<Self> {
        let inbox = Arc::new(Mutex::new(None));
        let pending = Arc::clone(&inbox);
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let worker = thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let state = State {
                    changed: Box::new(changed),
                    inbox: pending,
                    applied: Cell::new(None),
                };
                // SAFETY: `state` lives on this thread until `run` returns, and `run`
                // destroys the window that points at it before that.
                if let Err(error) = unsafe { run(&state, &ready_tx) } {
                    let _ = ready_tx.send(Err(error));
                }
            })?;
        let thread_id = ready
            .recv_timeout(Duration::from_secs(5))
            .context("The clipboard did not respond")??;
        Ok(Self {
            thread_id,
            inbox,
            worker: Some(worker),
        })
    }

    /// Put client text on the host clipboard.
    pub fn set(&self, text: String) {
        if text.len() <= CLIPBOARD_LIMIT
            // SAFETY: posting to a thread takes only values; a thread that has ended
            // makes the call fail, which is reported.
            && let Err(error) = enqueue(&self.inbox, text, || unsafe {
                Ok(PostThreadMessageW(
                    self.thread_id,
                    APPLY,
                    WPARAM(0),
                    LPARAM(0),
                )?)
            })
        {
            tracing::warn!("Could not pass the text to the clipboard: {error}");
        }
    }
}

fn enqueue(
    inbox: &Mutex<Option<String>>,
    text: String,
    wake: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut slot = inbox.lock().unwrap();
    if slot.replace(text).is_none()
        && let Err(error) = wake()
    {
        slot.take();
        return Err(error);
    }
    Ok(())
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: as in `set`: only values, and a thread that has ended fails the call.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn own_update(applied: &Cell<Option<u32>>, sequence: u32) -> bool {
    if sequence != 0 && applied.get() == Some(sequence) {
        return true;
    }
    applied.set(None);
    false
}

/// # Safety
/// `state` must outlive the call: the window keeps a pointer to it until it is
/// destroyed here.
unsafe fn run(state: &State, ready: &std::sync::mpsc::Sender<Result<u32>>) -> Result<()> {
    // SAFETY: the window and its class belong to this thread, which runs their message
    // loop. The window holds a pointer to `state`, alive for the whole call, and is
    // destroyed before the call returns.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            hInstance: instance.into(),
            lpfnWndProc: Some(window_proc),
            lpszClassName: w!("Rustyshine.Clipboard"),
            ..Default::default()
        };
        // A second instance in the same process reuses the registered class.
        let _ = RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Rustyshine.Clipboard"),
            w!("Rustyshine clipboard"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as *const State as isize);
        AddClipboardFormatListener(hwnd)?;
        if ready.send(Ok(GetCurrentThreadId())).is_err() {
            let _ = RemoveClipboardFormatListener(hwnd);
            DestroyWindow(hwnd)?;
            return Ok(());
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == APPLY {
                apply(hwnd, state);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
        Ok(())
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows calls this on the thread of `run` for its own window, whose user
    // data is null or the `State` that `run` keeps alive.
    unsafe {
        if message == WM_CLIPBOARDUPDATE {
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
            if let Some(state) = state.as_ref()
                && let Some((text, sequence)) = read(hwnd)
            {
                let wire = text.replace("\r\n", "\n");
                if !own_update(&state.applied, sequence) {
                    (state.changed)(wire);
                }
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

/// Another process may hold the clipboard for a moment.
unsafe fn open(hwnd: HWND) -> bool {
    for _ in 0..10 {
        // SAFETY: `hwnd` is the clipboard window of this thread, as callers promise.
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

unsafe fn read(hwnd: HWND) -> Option<(String, u32)> {
    // SAFETY: the clipboard is open by this thread while its data is read. The locked
    // memory holds `GlobalSize` bytes, and no more than that many units are read.
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).ok()?;
        if !open(hwnd) {
            return None;
        }
        let text = (|| {
            let handle = GetClipboardData(u32::from(CF_UNICODETEXT.0)).ok()?;
            let memory = HGLOBAL(handle.0);
            let units = GlobalSize(memory) / 2;
            // UTF-16 can take up to 3 UTF-8 bytes per unit; read no more than the limit needs.
            if units == 0 || units > CLIPBOARD_LIMIT {
                return None;
            }
            let data = GlobalLock(memory) as *const u16;
            if data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(data, units);
            let end = slice.iter().position(|&u| u == 0).unwrap_or(units);
            let text = String::from_utf16(&slice[..end]).ok();
            let _ = GlobalUnlock(memory);
            text.filter(|t| t.len() <= CLIPBOARD_LIMIT)
                .map(|t| (t, GetClipboardSequenceNumber()))
        })();
        let _ = CloseClipboard();
        text
    }
}

unsafe fn apply(hwnd: HWND, state: &State) {
    let Some(text) = state.inbox.lock().unwrap().take() else {
        return;
    };
    let windows_text = text.replace('\n', "\r\n");
    let units: Vec<u16> = windows_text.encode_utf16().chain([0]).collect();
    let written = replace_text(
        &units,
        // SAFETY: an allocation takes only its flags and size.
        |size| unsafe { Ok(GlobalAlloc(GMEM_MOVEABLE, size)?) },
        // SAFETY: `hwnd` is the window of this thread; `memory` came from `GlobalAlloc`
        // above and holds the text. A successful `SetClipboardData` takes it over.
        |memory| unsafe {
            anyhow::ensure!(open(hwnd), "The clipboard is held by another application");
            let written = EmptyClipboard().and_then(|()| {
                SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(memory.0)))
            });
            if written.is_ok() {
                state.applied.set(Some(GetClipboardSequenceNumber()));
            }
            let _ = CloseClipboard();
            written?;
            Ok(())
        },
    );
    if let Err(error) = written {
        tracing::warn!("Writing to the clipboard: {error:#}");
    }
}

// A successful commit transfers the global allocation to Windows.
fn replace_text(
    units: &[u16],
    allocate: impl FnOnce(usize) -> Result<HGLOBAL>,
    commit: impl FnOnce(HGLOBAL) -> Result<()>,
) -> Result<()> {
    let memory = allocate(std::mem::size_of_val(units))?;
    // SAFETY: `allocate` returns a movable global allocation of the requested size, so
    // the locked pointer has room for every unit. A failed commit frees the memory,
    // which Windows does not own then.
    unsafe {
        let data = GlobalLock(memory) as *mut u16;
        if data.is_null() {
            let _ = GlobalFree(Some(memory));
            anyhow::bail!("GlobalLock");
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), data, units.len());
        let _ = GlobalUnlock(memory);
        if let Err(error) = commit(memory) {
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_failure_preserves_existing_clipboard() {
        let mut clipboard = "old";
        let result = replace_text(
            &[65, 0],
            |_| anyhow::bail!("out of memory"),
            |_| {
                clipboard = "new";
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(clipboard, "old");
    }

    #[test]
    fn stalled_desktop_keeps_the_latest_incoming_copy_with_one_wakeup() -> Result<()> {
        let inbox = Mutex::new(None);
        enqueue(&inbox, "a".into(), || Ok(()))?;
        enqueue(&inbox, "b".into(), || panic!("already queued"))?;
        assert_eq!(inbox.lock().unwrap().take().as_deref(), Some("b"));
        assert!(enqueue(&inbox, "c".into(), || anyhow::bail!("queue unavailable")).is_err());
        assert!(inbox.lock().unwrap().is_none());
        Ok(())
    }

    #[test]
    fn only_the_clients_write_is_an_echo_even_when_text_repeats() {
        let applied = Cell::new(Some(12));
        assert!(own_update(&applied, 12));
        assert!(!own_update(&applied, 13));
        assert!(!own_update(&applied, 14));
    }
}
