#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
pub(super) mod activity;
mod gamepad;
pub(super) mod pointer;

use super::{check_session, placement::Placement};
use crate::settings::VirtualGamepad;
use gamepad::Gamepads;
use pointer::PointerInput;
use rustyshine_protocol::seam::{GamepadFeedbackSink, InputEvent, PointerSample, ReceivedInput};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, RECT},
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_NAME},
        Threading::GetCurrentThreadId,
    },
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{IShellDispatch, Shell},
        WindowsAndMessaging::*,
    },
};

type HeldButtons = (BTreeSet<u32>, BTreeSet<u32>);
thread_local! {
    static CONSOLE_RELEASES: RefCell<HeldButtons> = const {
        RefCell::new((BTreeSet::new(), BTreeSet::new()))
    };
}

pub(crate) fn retry_console_releases() {
    CONSOLE_RELEASES.with_borrow_mut(|(keys, buttons)| {
        if (!keys.is_empty() || !buttons.is_empty()) && super::check_session().is_ok() {
            keys.retain(|&keycode| !key(keycode, true));
            buttons.retain(|&button| !button_event(button, true));
        }
    });
}

/// The process is bound to one WTS session. Within it, keep login desktop state
/// separate from state for the user's Default desktop.
pub(super) fn thread_desktop_name() -> windows::core::Result<String> {
    let mut name = [0u16; 64];
    unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId())?;
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )?;
    }
    let len = name.iter().position(|&ch| ch == 0).unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..len]))
}

/// Capture bounds that a display mode change can move while input stays connected, and the
/// client's picture size, which says where the screen sits inside the picture.
#[derive(Clone)]
pub struct Bounds(Arc<Mutex<Area>>);
#[derive(Clone, Copy)]
struct Area {
    rect: RECT,
    frame: Option<(u32, u32)>,
}
impl Bounds {
    pub fn new(rect: RECT) -> Self {
        Self(Arc::new(Mutex::new(Area { rect, frame: None })))
    }
    /// The encoder fits a screen of another shape into this picture (see `placement`).
    pub fn with_frame(self, width: u32, height: u32) -> Self {
        self.area().frame = Some((width, height));
        self
    }
    fn area(&self) -> std::sync::MutexGuard<'_, Area> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get(&self) -> RECT {
        self.area().rect
    }
    pub fn set(&self, rect: RECT) {
        self.area().rect = rect;
    }
    /// A position given as a fraction of the client's picture, as a fraction of the screen.
    /// Positions on the bars around a screen of another shape go to its nearest edge.
    fn to_screen(&self, fx: f64, fy: f64) -> (f64, f64) {
        let Area { rect, frame } = *self.area();
        match frame {
            Some(frame) => {
                let size = (
                    (rect.right - rect.left).max(0) as u32,
                    (rect.bottom - rect.top).max(0) as u32,
                );
                Placement::fit(size, frame).to_screen(frame, fx, fy)
            }
            None => (fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0)),
        }
    }
    /// Pen and touch positions arrive as fractions of the picture.
    fn place_pointer(&self, event: InputEvent) -> InputEvent {
        let place = |mut sample: PointerSample| {
            let (x, y) = self.to_screen(sample.x.into(), sample.y.into());
            (sample.x, sample.y) = (x as f32, y as f32);
            sample
        };
        match event {
            InputEvent::Pen {
                action,
                tool,
                buttons,
                tilt,
                sample,
            } => InputEvent::Pen {
                action,
                tool,
                buttons,
                tilt,
                sample: place(sample),
            },
            InputEvent::Touch {
                action,
                pointer,
                sample,
            } => InputEvent::Touch {
                action,
                pointer,
                sample: place(sample),
            },
            other => other,
        }
    }
}
impl From<RECT> for Bounds {
    fn from(rect: RECT) -> Self {
        Self::new(rect)
    }
}

pub struct Input {
    // A true value marks a release Windows rejected after accepting the press.
    keys: BTreeMap<u32, bool>,
    buttons: BTreeMap<u32, bool>,
    gamepads: Gamepads,
    pointers: PointerInput,
    rect: Bounds,
    owner_desktop: bool,
    login_desktop: bool,
    console: bool,
    last_warning: Option<Instant>,
    modifiers: BTreeSet<u32>,
    desktop_shortcut_down: bool,
    shell_request: Option<std::thread::JoinHandle<()>>,
}
impl Input {
    pub fn new(
        rect: impl Into<Bounds>,
        feedback: GamepadFeedbackSink,
        virtual_gamepad: VirtualGamepad,
        owner_desktop: bool,
    ) -> Self {
        Self {
            keys: Default::default(),
            buttons: Default::default(),
            gamepads: Gamepads::new(feedback, virtual_gamepad),
            pointers: PointerInput::default(),
            rect: rect.into(),
            owner_desktop,
            login_desktop: false,
            console: false,
            last_warning: None,
            modifiers: BTreeSet::new(),
            desktop_shortcut_down: false,
            shell_request: None,
        }
    }
    pub(super) fn new_console(
        rect: impl Into<Bounds>,
        feedback: GamepadFeedbackSink,
        virtual_gamepad: VirtualGamepad,
    ) -> Self {
        let mut input = Self::new(rect, feedback, virtual_gamepad, true);
        input.console = true;
        let (keys, buttons) = CONSOLE_RELEASES.take();
        input.release_orphaned(keys, buttons);
        input
    }

    pub(super) fn bind_login(&mut self) {
        self.login_desktop = true;
    }

    fn can_release(&self) -> bool {
        if self.login_desktop {
            super::display::local_console() && super::service::native::locked_desktop()
        } else {
            super::check_session().is_ok()
        }
    }

    pub(super) fn release_orphaned(&mut self, keys: BTreeSet<u32>, buttons: BTreeSet<u32>) {
        self.keys.extend(keys.into_iter().map(|key| (key, true)));
        self.buttons
            .extend(buttons.into_iter().map(|button| (button, true)));
        self.retry_releases();
    }

    fn retry_releases(&mut self) {
        if self.has_pending_release() && self.can_release() {
            self.keys
                .retain(|keycode, pending| !*pending || !key(*keycode, true));
            self.buttons
                .retain(|button, pending| !*pending || !button_event(*button, true));
        }
    }

    pub(super) fn release_held(&mut self) {
        self.keys.values_mut().for_each(|pending| *pending = true);
        self.buttons
            .values_mut()
            .for_each(|pending| *pending = true);
        self.retry_releases();
    }

    pub(super) fn take_unreleased(&mut self, grace: Duration) -> HeldButtons {
        let deadline = Instant::now() + grace;
        self.release_held();
        while self.has_pending_release() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            self.retry_releases();
        }
        (
            std::mem::take(&mut self.keys).into_keys().collect(),
            std::mem::take(&mut self.buttons).into_keys().collect(),
        )
    }

    pub(super) fn held(&self) -> (BTreeSet<u32>, BTreeSet<u32>) {
        (
            self.keys.keys().copied().collect(),
            self.buttons.keys().copied().collect(),
        )
    }
    pub(super) fn has_pending_release(&self) -> bool {
        self.keys
            .values()
            .chain(self.buttons.values())
            .any(|pending| *pending)
    }
    pub fn deliver(&mut self, message: ReceivedInput) {
        let outcome = self.send(message.event);
        if let Some(trace) = message.trace {
            trace.record(outcome);
        }
    }
    fn send(&mut self, event: InputEvent) -> &'static str {
        use InputEvent::*;
        self.retry_releases();
        // A stale Win/Alt/Ctrl must not turn a new remote press into a shortcut.
        if matches!(event, KeyDown { .. } | Text { .. })
            && self.keys.values().any(|pending| *pending)
        {
            return "blocked";
        }
        let delivered = match event {
            KeyDown { keycode } => {
                if matches!(keycode, 0x10..=0x12 | 0xa0..=0xa5 | 0x5b | 0x5c) {
                    self.modifiers.insert(keycode);
                }
                if keycode == 0x44 && self.desktop_shortcut_down {
                    return "handled";
                }
                let shortcut = self.owner_desktop
                    && keycode == 0x44
                    && self.modifiers.len() == 1
                    && (self.modifiers.contains(&0x5b) || self.modifiers.contains(&0x5c));
                let sent = !(shortcut && super::service::native::foreground_elevated())
                    && key(keycode, false);
                if sent {
                    self.keys.insert(keycode, false);
                } else if shortcut {
                    // Explorer owns Show Desktop. Keep rejected input out of the elevated window.
                    self.desktop_shortcut_down = true;
                    if self
                        .shell_request
                        .as_ref()
                        .is_none_or(|job| job.is_finished())
                    {
                        self.shell_request = std::thread::Builder::new()
                            .name("show-desktop".into())
                            .spawn(|| {
                                if let Err(error) = show_desktop() {
                                    tracing::warn!("Show Desktop: {error:#}");
                                }
                            })
                            .ok();
                    }
                }
                sent
            }
            KeyUp { keycode } => {
                self.modifiers.remove(&keycode);
                if keycode == 0x44 && std::mem::take(&mut self.desktop_shortcut_down) {
                    return "handled";
                }
                let sent = key(keycode, true);
                if sent {
                    self.keys.remove(&keycode);
                } else if let Some(pending) = self.keys.get_mut(&keycode) {
                    *pending = true;
                }
                sent
            }
            Text { value } => {
                let input = unicode_events(&value);
                // SAFETY: The initialized keyboard records remain valid for the synchronous call.
                unsafe { SendInput(&input, size_of::<INPUT>() as i32) as usize == input.len() }
            }
            MouseButtonDown { button } => {
                let sent = button_event(button, false);
                if sent {
                    self.buttons.insert(button, false);
                }
                sent
            }
            MouseButtonUp { button } => {
                let sent = button_event(button, true);
                if sent {
                    self.buttons.remove(&button);
                } else if let Some(pending) = self.buttons.get_mut(&button) {
                    *pending = true;
                }
                sent
            }
            MouseMoveRelative { dx, dy } => mouse(MOUSEEVENTF_MOVE, dx.into(), dy.into(), 0),
            MouseMoveAbsolute {
                x,
                y,
                screen_width,
                screen_height,
            } if screen_width > 1 && screen_height > 1 => {
                let r = self.rect.get();
                let fraction = |v: i16, size: i16| f64::from(v) / f64::from(size - 1);
                let (ux, uy) = self
                    .rect
                    .to_screen(fraction(x, screen_width), fraction(y, screen_height));
                let px = r.left + (ux * f64::from((r.right - r.left - 1).max(0))).round() as i32;
                let py = r.top + (uy * f64::from((r.bottom - r.top - 1).max(0))).round() as i32;
                let norm = |v: i32, origin: i32, size: i32| {
                    ((i64::from(v - origin) * 65535) / i64::from((size - 1).max(1))) as i32
                };
                unsafe {
                    mouse(
                        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        norm(
                            px,
                            GetSystemMetrics(SM_XVIRTUALSCREEN),
                            GetSystemMetrics(SM_CXVIRTUALSCREEN),
                        ),
                        norm(
                            py,
                            GetSystemMetrics(SM_YVIRTUALSCREEN),
                            GetSystemMetrics(SM_CYVIRTUALSCREEN),
                        ),
                        0,
                    )
                }
            }
            ScrollVertical { amount } => mouse(MOUSEEVENTF_WHEEL, 0, 0, amount as u32),
            ScrollHorizontal { amount } => mouse(MOUSEEVENTF_HWHEEL, 0, 0, amount as u32),
            Pen { .. } | Touch { .. } | RefreshPointers => {
                if matches!(event, RefreshPointers) && !self.pointers.active() {
                    return "handled";
                }
                if !self.owner_desktop || super::check_session().is_err() {
                    self.pointers = PointerInput::default();
                    return "blocked";
                }
                self.pointers
                    .send(self.rect.place_pointer(event), self.rect.get())
            }
            other => {
                return if self.gamepads.send(other) {
                    "applied"
                } else {
                    "rejected"
                };
            }
        };
        if self.owner_desktop
            && !delivered
            && self
                .last_warning
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
        {
            super::service::input_blocked();
            self.last_warning = Some(Instant::now());
        }
        if delivered { "applied" } else { "rejected" }
    }
}
fn show_desktop() -> anyhow::Result<()> {
    super::check_session()?;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> windows::core::Result<()> {
            let shell: IShellDispatch = CoCreateInstance(&Shell, None, CLSCTX_INPROC_SERVER)?;
            shell.MinimizeAll()
        })();
        CoUninitialize();
        result?;
    }
    Ok(())
}
impl Drop for Input {
    fn drop(&mut self) {
        if self.owner_desktop && self.pointers.active() && super::check_session().is_ok() {
            self.pointers.cancel_all();
        }
        if self.console {
            CONSOLE_RELEASES.set(self.take_unreleased(Duration::ZERO));
        } else {
            self.release_held();
        }
    }
}
/// The scan code to inject for `vk`, given what the layout maps it to. Windows maps the
/// navigation keys (arrows, Home, End, Page Up and Down, Insert, Delete) to the bare codes of
/// their numeric keypad twins, without the E0 prefix: injected like that, the up arrow is the
/// keypad's 8 and types a digit while Num Lock is on.
fn scan_code(vk: u32, mapped: u32) -> u32 {
    let navigation = matches!(
        VIRTUAL_KEY(vk as u16),
        VK_PRIOR
            | VK_NEXT
            | VK_END
            | VK_HOME
            | VK_LEFT
            | VK_UP
            | VK_RIGHT
            | VK_DOWN
            | VK_INSERT
            | VK_DELETE
    );
    if navigation && mapped != 0 && mapped >> 8 == 0 {
        mapped | 0xe000
    } else {
        mapped
    }
}
fn key(vk: u32, up: bool) -> bool {
    let scan = scan_code(vk, unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX) });
    // E1-prefixed Pause uses the virtual-key path, as do keys with no hardware mapping.
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if scan != 0 && (scan >> 8) != 0xe1 {
        flags |= KEYEVENTF_SCANCODE;
        if (scan >> 8) == 0xe0 {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let data = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk as u16),
                wScan: (scan & 0xff) as u16,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[data], size_of::<INPUT>() as i32) == 1 }
}
fn button_event(button: u32, up: bool) -> bool {
    let (down, release, data) = match button {
        0x110 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        0x111 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        0x112 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        0x113 | 0x114 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, button - 0x112),
        _ => return true,
    };
    mouse(if up { release } else { down }, 0, 0, data)
}
fn unicode_events(value: &str) -> Vec<INPUT> {
    value
        .encode_utf16()
        .flat_map(|unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })
        })
        .collect()
}
fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> bool {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_input_pairs_key_edges_for_every_utf16_unit() {
        let events = unicode_events("Я🎮");
        let units = [0x042f, 0xd83c, 0xdfae];
        assert_eq!(events.len(), units.len() * 2);
        for (pair, unit) in events.as_chunks::<2>().0.iter().zip(units) {
            assert!(pair.iter().all(|input| input.r#type == INPUT_KEYBOARD));
            // SAFETY: The input type above selects the initialized keyboard field.
            let (down, up) = unsafe { (pair[0].Anonymous.ki, pair[1].Anonymous.ki) };
            assert_eq!((down.wVk, up.wVk), (VIRTUAL_KEY(0), VIRTUAL_KEY(0)));
            assert_eq!((down.wScan, up.wScan), (unit, unit));
            assert_eq!(down.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(up.dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn navigation_keys_get_the_extended_prefix_and_keypad_keys_do_not() {
        // What Windows maps them to: the keypad's codes for both.
        assert_eq!(scan_code(u32::from(VK_UP.0), 0x48), 0xe048);
        assert_eq!(scan_code(u32::from(VK_DELETE.0), 0x53), 0xe053);
        assert_eq!(scan_code(u32::from(VK_NUMPAD8.0), 0x48), 0x48);
        // Already extended, or with no hardware key: unchanged.
        assert_eq!(scan_code(u32::from(VK_RCONTROL.0), 0xe01d), 0xe01d);
        assert_eq!(scan_code(u32::from(VK_HOME.0), 0), 0);
        assert_eq!(scan_code(u32::from(VK_RETURN.0), 0x1c), 0x1c);
    }

    /// Injected keys the low-level hook saw: (virtual key, extended) of each key-down.
    static SEEN: Mutex<Vec<(u32, bool)>> = Mutex::new(Vec::new());

    unsafe extern "system" fn swallow_injected(
        code: i32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        // SAFETY: for HC_ACTION a low-level keyboard hook gets a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if code == HC_ACTION as i32 && event.flags.contains(LLKHF_INJECTED) {
            if wparam.0 as u32 == WM_KEYDOWN {
                SEEN.lock()
                    .unwrap()
                    .push((event.vkCode, event.flags.contains(LLKHF_EXTENDED)));
            }
            // The test's keys stop here: no window on the desktop gets them.
            return windows::Win32::Foundation::LRESULT(1);
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    #[test]
    #[ignore = "injects keys on the interactive desktop; a low-level hook takes them before any window"]
    fn navigation_keys_stay_navigation_keys_with_num_lock_on() -> anyhow::Result<()> {
        use std::sync::mpsc;
        // SendInput reaches only an unlocked desktop of the console session.
        if let Err(error) = super::super::display::require_user_desktop() {
            println!("Skipped, no desktop to type on: {error:#}");
            return Ok(());
        }
        let num_lock = unsafe { GetKeyState(i32::from(VK_NUMLOCK.0)) } & 1 != 0;
        println!("Num Lock is {}", if num_lock { "on" } else { "off" });
        let keys = [
            VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_INSERT,
            VK_DELETE,
        ];
        let (ready_tx, ready) = mpsc::channel();
        let hook_thread = std::thread::spawn(move || -> anyhow::Result<()> {
            let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? };
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(swallow_injected),
                    Some(module.into()),
                    0,
                )?
            };
            ready_tx.send(unsafe { GetCurrentThreadId() })?;
            let mut message = MSG::default();
            while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {}
            unsafe { UnhookWindowsHookEx(hook)? };
            Ok(())
        });
        let thread = ready.recv()?;
        SEEN.lock().unwrap().clear();
        for vk in keys {
            let vk = u32::from(vk.0);
            anyhow::ensure!(key(vk, false) && key(vk, true), "SendInput refused {vk:#x}");
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while SEEN.lock().unwrap().len() < keys.len() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        unsafe { PostThreadMessageW(thread, WM_QUIT, Default::default(), Default::default())? };
        hook_thread.join().expect("hook thread panicked")?;
        let seen = SEEN.lock().unwrap().clone();
        let expected: Vec<_> = keys.iter().map(|vk| (u32::from(vk.0), true)).collect();
        assert_eq!(
            seen, expected,
            "(virtual key, extended) as Windows read them"
        );
        Ok(())
    }
}
