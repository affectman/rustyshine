#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
mod notices;

use anyhow::{Context, Result, anyhow};
use notices::Announcement;
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, w},
};

const CLASS: PCWSTR = w!("Rustyshine.Tray");
const ICON: u32 = 1;
/// The tray's own icon, the panel's amber chevron (rustyshine.rc, 102). The
/// executable keeps its application icon (101).
const RESOURCE: PCWSTR = PCWSTR(102 as *const u16);
const CALLBACK: u32 = WM_APP + 1;
/// The watcher queued announcements for the window to show.
const NOTICE: u32 = WM_APP + 2;
const POLL: Duration = Duration::from_secs(2);
const SELECT_KEY: u32 = NIN_SELECT | NINF_KEY;
const RETRY: usize = 1;
const OPEN: usize = 1;
const EXIT: usize = 2;

/// The tray menu speaks the language of the Windows interface: Russian on a Russian
/// Windows, English everywhere else.
struct MenuLabels {
    open: PCWSTR,
    diagnostics: PCWSTR,
    exit: PCWSTR,
}

impl MenuLabels {
    fn for_language(language: u16) -> Self {
        if super::is_russian(language) {
            Self {
                open: w!("Открыть панель"),
                diagnostics: w!("Собрать диагностику…"),
                exit: w!("Выход"),
            }
        } else {
            Self {
                open: w!("Open panel"),
                diagnostics: w!("Collect diagnostics…"),
                exit: w!("Exit"),
            }
        }
    }
}
const DIAGNOSTICS: usize = 3;

pub struct Tray {
    /// The owner chose «Выход», unlike the end of the session, which stops it too.
    exit: Arc<AtomicBool>,
    owner: isize,
    thread_id: u32,
    worker: Option<thread::JoinHandle<Result<()>>>,
    closed: Arc<AtomicBool>,
    watcher: Option<thread::JoinHandle<()>>,
}

type Queue = Arc<Mutex<Vec<Announcement>>>;

impl Tray {
    pub fn with_url(url: String, stop: Arc<AtomicBool>) -> Result<Self> {
        let (ready, opened) = mpsc::channel();
        let queue = Queue::default();
        let exit = Arc::new(AtomicBool::new(false));
        let endpoint = super::local_panel::endpoint(&url);
        let worker = thread::Builder::new()
            .name("notification-area".into())
            .spawn({
                let queue = queue.clone();
                let exit = exit.clone();
                move || run(url, stop, exit, ready, queue)
            })?;
        match opened.recv() {
            Ok((owner, thread_id)) => {
                let closed = Arc::new(AtomicBool::new(false));
                let watcher = endpoint.and_then(|(port, key)| {
                    let closed = closed.clone();
                    thread::Builder::new()
                        .name("tray-notices".into())
                        .spawn(move || watch(port, &key, owner, &queue, &closed))
                        .inspect_err(|e| tracing::warn!("Tray notifications are unavailable: {e}"))
                        .ok()
                });
                Ok(Self {
                    exit,
                    owner,
                    thread_id,
                    worker: Some(worker),
                    closed,
                    watcher,
                })
            }
            Err(_) => {
                worker
                    .join()
                    .map_err(|_| anyhow!("The icon thread ended"))??;
                Err(anyhow!("Could not create the icon window"))
            }
        }
    }
}

impl Tray {
    /// Whether the owner ended the tray with «Выход».
    pub fn exit_chosen(&self) -> bool {
        self.exit.load(Ordering::Acquire)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(watcher) = self.watcher.take() {
            // It sleeps between two questions to the panel.
            watcher.thread().unpark();
            let _ = watcher.join();
        }
        let hwnd = HWND(self.owner as _);
        unsafe {
            if GetWindowThreadProcessId(hwnd, None) == self.thread_id {
                let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Poll the panel and queue what the owner should hear about. The first answer only
/// sets the baseline, so a stream already running when the tray starts is not news.
fn watch(port: u16, key: &str, owner: isize, queue: &Queue, closed: &AtomicBool) {
    let mut last = None;
    while !closed.load(Ordering::Acquire) {
        if let Some(next) = notices::fetch(port, key) {
            let news = last.as_ref().map_or_else(Vec::new, |previous| {
                notices::announcements(previous, &next, super::russian_interface())
            });
            if !news.is_empty() {
                queue.lock().unwrap().extend(news);
                // SAFETY: Posting to a window of another thread; a closed window fails.
                unsafe {
                    let _ = PostMessageW(Some(HWND(owner as _)), NOTICE, WPARAM(0), LPARAM(0));
                }
            }
            last = Some(next);
        }
        // `Drop` wakes this thread. A park may also end for no reason.
        let until = Instant::now() + POLL;
        while !closed.load(Ordering::Acquire) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            thread::park_timeout(left);
        }
    }
}

struct State {
    stop: Arc<AtomicBool>,
    exit: Arc<AtomicBool>,
    queue: Queue,
    url: HSTRING,
    icon: HICON,
    menu: HMENU,
    taskbar_created: u32,
    modern: Cell<bool>,
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = unsafe { DestroyMenu(self.menu) };
    }
}

fn run(
    url: String,
    stop: Arc<AtomicBool>,
    exit: Arc<AtomicBool>,
    ready: mpsc::Sender<(isize, u32)>,
    queue: Queue,
) -> Result<()> {
    // The tray thread owns the window, menu and all Shell callbacks for their full lifetimes.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = run_window(url, stop, exit, ready, queue);
        CoUninitialize();
        result
    }
}

fn run_window(
    url: String,
    stop: Arc<AtomicBool>,
    exit: Arc<AtomicBool>,
    ready: mpsc::Sender<(isize, u32)>,
    queue: Queue,
) -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let image = LoadImageW(
            Some(instance),
            RESOURCE,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .context("Could not load the icon from Rustyshine.exe")?;
        let state = State {
            stop,
            exit,
            queue,
            url: url.into(),
            icon: HICON(image.0),
            menu: CreatePopupMenu()?,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            modern: Cell::new(false),
        };
        // GetUserDefaultUILanguage takes no arguments and only reads the user's settings.
        let labels =
            MenuLabels::for_language(windows_sys::Win32::Globalization::GetUserDefaultUILanguage());
        AppendMenuW(state.menu, MF_STRING, OPEN, labels.open)?;
        AppendMenuW(state.menu, MF_STRING, DIAGNOSTICS, labels.diagnostics)?;
        AppendMenuW(state.menu, MF_SEPARATOR, 0, PCWSTR::null())?;
        AppendMenuW(state.menu, MF_STRING, EXIT, labels.exit)?;
        let class = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        // A hidden top-level window, unlike HWND_MESSAGE, receives Explorer's broadcasts.
        let result = (|| -> Result<()> {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Rustyshine"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &state as *const State as isize);
            // Explorer normally runs at medium integrity even when the host is elevated.
            let _ = ChangeWindowMessageFilterEx(hwnd, CALLBACK, MSGFLT_ALLOW, None);
            if state.taskbar_created != 0 {
                let _ =
                    ChangeWindowMessageFilterEx(hwnd, state.taskbar_created, MSGFLT_ALLOW, None);
            }
            let _ = ready.send((hwnd.0 as isize, GetCurrentThreadId()));
            state.install(hwnd);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            Ok(())
        })();
        let _ = UnregisterClassW(CLASS, Some(instance));
        result
    }
}

/// Start `rustyshine diagnostics --gui` and let it go: it asks for administrator
/// rights when the archive needs them, and shows the archive when it is written.
fn collect_diagnostics() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    let started = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .args(["diagnostics", "--gui"])
            // It answers in windows of its own. The console of a host started by
            // hand stays the log of that host.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
    });
    if let Err(error) = started {
        tracing::warn!("Collecting diagnostics did not start: {error}");
    }
}

/// Copy text into a fixed Shell buffer, cut to fit and always terminated.
fn fill(buffer: &mut [u16], text: &str) {
    let room = buffer.len().saturating_sub(1);
    let mut length = 0;
    for (slot, unit) in buffer.iter_mut().zip(text.encode_utf16().take(room)) {
        *slot = unit;
        length += 1;
    }
    // Do not leave half of a surrogate pair at the cut.
    if length > 0 && (0xd800..0xdc00).contains(&buffer[length - 1]) {
        length -= 1;
    }
    buffer[length] = 0;
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON,
        ..Default::default()
    }
}

impl State {
    fn install(&self, hwnd: HWND) {
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
        data.hIcon = self.icon;
        data.uCallbackMessage = CALLBACK;
        for (slot, ch) in data.szTip.iter_mut().zip("Rustyshine".encode_utf16()) {
            *slot = ch;
        }
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
            {
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                self.modern
                    .set(Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool());
                let _ = KillTimer(Some(hwnd), RETRY);
            } else {
                // Explorer may still be starting after logon, even after TaskbarCreated.
                SetTimer(Some(hwnd), RETRY, 3000, None);
            }
        }
    }

    fn command(&self, hwnd: HWND, id: usize) {
        if id == OPEN {
            let result = unsafe {
                ShellExecuteW(Some(hwnd), w!("open"), &self.url, None, None, SW_SHOWNORMAL)
            };
            if result.0 as isize <= 32 {
                tracing::warn!("Could not open the panel: {}", result.0 as isize);
            }
        } else if id == DIAGNOSTICS {
            collect_diagnostics();
        } else if id == EXIT {
            self.exit.store(true, Ordering::Release);
            self.stop.store(true, Ordering::Release);
        }
    }

    /// Show what the watcher queued as Windows notifications from the tray icon.
    fn announce(&self, hwnd: HWND) {
        let news = std::mem::take(&mut *self.queue.lock().unwrap());
        for item in news {
            let mut data = icon_data(hwnd);
            data.uFlags = NIF_INFO;
            fill(&mut data.szInfoTitle, &item.title);
            fill(&mut data.szInfo, &item.text);
            data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            data.hBalloonIcon = self.icon;
            // SAFETY: The icon belongs to this window and the strings are terminated.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    fn popup(&self, hwnd: HWND) {
        unsafe {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd,
                uID: ICON,
                ..Default::default()
            };
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            if let Ok(rect) = Shell_NotifyIconGetRect(&id)
                && (!(rect.left..rect.right).contains(&point.x)
                    || !(rect.top..rect.bottom).contains(&point.y))
            {
                point = POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                };
            }
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                self.menu,
                TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = Shell_NotifyIconW(NIM_SETFOCUS, &icon_data(hwnd));
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        let Some(state) = ptr.as_ref() else {
            return DefWindowProcW(hwnd, message, w, l);
        };
        match message {
            msg if msg != 0 && msg == state.taskbar_created => state.install(hwnd),
            WM_TIMER if w.0 == RETRY => state.install(hwnd),
            CALLBACK => {
                let event = (l.0 as u32) & 0xffff;
                match event {
                    NIN_SELECT | SELECT_KEY | NIN_BALLOONUSERCLICK => state.command(hwnd, OPEN),
                    WM_LBUTTONUP if !state.modern.get() => state.command(hwnd, OPEN),
                    WM_CONTEXTMENU => state.popup(hwnd),
                    WM_RBUTTONUP if !state.modern.get() => state.popup(hwnd),
                    _ => {}
                }
            }
            NOTICE => state.announce(hwnd),
            WM_CONTEXTMENU => state.popup(hwnd),
            WM_COMMAND => state.command(hwnd, w.0 & 0xffff),
            WM_ENDSESSION if w.0 != 0 => state.stop.store(true, Ordering::Release),
            WM_DESTROY => {
                state.stop.store(true, Ordering::Release);
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, message, w, l),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuLabels, fill};

    #[test]
    fn menu_follows_the_windows_interface_language() {
        // SAFETY: the labels are static NUL-terminated UTF-16 strings from `w!`.
        let open = |language| unsafe { MenuLabels::for_language(language).open.to_string() };
        assert_eq!(open(0x0419).unwrap(), "Открыть панель");
        assert_eq!(open(0x0409).unwrap(), "Open panel");
        assert_eq!(open(0x0804).unwrap(), "Open panel");
    }

    #[test]
    fn shell_text_is_cut_to_fit_and_terminated() {
        let mut buffer = [0xffffu16; 8];
        fill(&mut buffer, "Подключено");
        assert_eq!(String::from_utf16(&buffer[..7]).unwrap(), "Подключ");
        assert_eq!(buffer[7], 0);
        let mut buffer = [0xffffu16; 4];
        // Two letters and the first half of an emoji fit; the half is dropped.
        fill(&mut buffer, "ab\u{1f3ae}");
        assert_eq!(&buffer[..3], &[u16::from(b'a'), u16::from(b'b'), 0]);
    }
}
