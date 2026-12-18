use anyhow::{Context, Result};
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount},
        UI::{
            Input::{
                KeyboardAndMouse::{
                    VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL, VK_RMENU,
                    VK_RSHIFT, VK_SHIFT,
                },
                *,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

use crate::platform::windows::{pick, say};

const CHORD: &str = "Ctrl+Alt+Shift+F";
const KEYBOARD: windows::core::PCWSTR = w!("Rustyshine.ClipboardKeyboard");
const CONFIRM: windows::core::PCWSTR = w!("Rustyshine.ClipboardConfirm");
const CANCEL: usize = 2;
static KEYBOARD_INSTANCE: Mutex<()> = Mutex::new(());
thread_local! {
    static ACTIVE_CONFIRMATION: RefCell<Option<Arc<PhysicalApproval>>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(super) struct PhysicalApproval {
    hwnd: AtomicIsize,
    shown_at: AtomicU32,
    activation: AtomicU64,
    next_epoch: AtomicU32,
    accepted: AtomicU64,
}

impl PhysicalApproval {
    pub(super) fn accept_if_foreground(&self, timestamp: u32) {
        let hwnd = self.hwnd.load(Ordering::Acquire);
        // SAFETY: this checks the foreground handle without dereferencing it.
        let foreground = unsafe { GetForegroundWindow().0 as isize };
        if hwnd != 0
            && foreground == hwnd
            && let Some(activation) = self.eligible_for_focus(timestamp)
        {
            self.accepted.store(activation, Ordering::Release);
        }
    }

    fn focus(&self, active_since: Option<u32>) {
        let activation = active_since.map_or(0, |timestamp| {
            let epoch = self
                .next_epoch
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            (u64::from(epoch) << 32) | u64::from(timestamp)
        });
        self.activation.store(activation, Ordering::Release);
    }

    fn eligible_for_focus(&self, timestamp: u32) -> Option<u64> {
        let activation = self.activation.load(Ordering::Acquire);
        (activation != 0
            && after(timestamp, activation as u32)
            && after(timestamp, self.shown_at.load(Ordering::Acquire)))
        .then_some(activation)
    }

    fn accepted_for_focus(&self) -> bool {
        let activation = self.activation.load(Ordering::Acquire);
        activation != 0 && self.accepted.load(Ordering::Acquire) == activation
    }
}

pub(super) struct Keyboard {
    hwnd: HWND,
    chord: Chord,
    _instance: MutexGuard<'static, ()>,
}

#[derive(Default)]
struct Chord {
    ctrl: bool,
    alt: bool,
    shift: bool,
    f: bool,
}

impl Chord {
    fn update(&mut self, physical: bool, key: u16, pressed: bool) -> bool {
        if !physical {
            return false;
        }
        match key {
            key if [VK_CONTROL.0, VK_LCONTROL.0, VK_RCONTROL.0].contains(&key) => {
                self.ctrl = pressed
            }
            key if [VK_MENU.0, VK_LMENU.0, VK_RMENU.0].contains(&key) => self.alt = pressed,
            key if [VK_SHIFT.0, VK_LSHIFT.0, VK_RSHIFT.0].contains(&key) => self.shift = pressed,
            0x46 => {
                let prior = std::mem::replace(&mut self.f, pressed);
                return pressed && !prior && self.ctrl && self.alt && self.shift;
            }
            _ => {}
        }
        false
    }
}

impl Keyboard {
    pub(super) fn open() -> Result<Self> {
        let instance_slot = KEYBOARD_INSTANCE.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: this thread owns the receiver window and its raw-device registration.
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let _ = RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(input_proc),
                lpszClassName: KEYBOARD,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                KEYBOARD,
                w!("Rustyshine keyboard"),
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
            let devices = [RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 6,
                dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                hwndTarget: hwnd,
            }];
            if let Err(error) =
                RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32)
            {
                let _ = DestroyWindow(hwnd);
                return Err(error.into());
            }
            Ok(Self {
                hwnd,
                chord: Chord::default(),
                _instance: instance_slot,
            })
        }
    }

    pub(super) fn take_chord(&mut self) -> Option<u32> {
        let mut pressed = None;
        let mut msg = MSG::default();
        // SAFETY: only messages for this thread's window are processed. Raw input is copied
        // from the OS using its supplied handle before cleanup via DispatchMessageW.
        unsafe {
            while PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_INPUT_DEVICE_CHANGE && msg.wParam.0 == GIDC_REMOVAL as usize {
                    self.chord = Chord::default();
                    pressed = None;
                } else if msg.message == WM_INPUT {
                    let mut input = RAWINPUT::default();
                    let mut size = size_of::<RAWINPUT>() as u32;
                    let copied = GetRawInputData(
                        HRAWINPUT(msg.lParam.0 as _),
                        RID_INPUT,
                        Some((&raw mut input).cast()),
                        &mut size,
                        size_of::<RAWINPUTHEADER>() as u32,
                    );
                    if copied != u32::MAX
                        && copied as usize >= size_of::<RAWINPUTHEADER>() + size_of::<RAWKEYBOARD>()
                        && input.header.dwType == RIM_TYPEKEYBOARD.0
                    {
                        // Raw keyboard packets with a device handle are distinct from the
                        // ordinary WM_KEYDOWN messages injected by the streaming input route.
                        let key = input.data.keyboard;
                        if self.chord.update(
                            !input.header.hDevice.0.is_null(),
                            key.VKey,
                            key.Flags & RI_KEY_BREAK as u16 == 0,
                        ) {
                            pressed = Some(msg.time);
                        }
                    }
                }
                DispatchMessageW(&msg);
            }
        }
        pressed
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // SAFETY: the receiver is dropped on the thread that owns its window.
        unsafe {
            let devices = [RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 6,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            }];
            let _ = RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub(super) fn confirm(
    incoming: Option<&str>,
    path: Option<&Path>,
    approval: &Arc<PhysicalApproval>,
    active: &dyn Fn() -> bool,
) -> Result<bool> {
    if !active() {
        return Ok(false);
    }
    let _binding = ConfirmationBinding::new(approval.clone());
    // SAFETY: all window creation, message dispatch and destruction happen on this thread.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let _ = RegisterClassW(&WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(window_proc),
            lpszClassName: CONFIRM,
            ..Default::default()
        });
        let title = HSTRING::from(match (incoming, path) {
            (Some(_), None) => pick(
                "Rustyshine — предложен файл",
                "Rustyshine — a file is offered",
            ),
            (Some(_), Some(_)) => pick(
                "Rustyshine — подтвердить приём",
                "Rustyshine — confirm receiving",
            ),
            _ => pick(
                "Rustyshine — подтвердить отправку",
                "Rustyshine — confirm sending",
            ),
        });
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            CONFIRM,
            &title,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            720,
            300,
            None,
            None,
            Some(instance),
            None,
        )?;
        let window = ConfirmationWindow(hwnd);
        let action = match (incoming, path) {
            (Some(name), None) => say!(
                "Клиент предлагает файл «{name}».\r\n\r\nЧтобы выбрать папку, активируйте это окно и нажмите {CHORD} на клавиатуре этой машины.",
                "The client offers the file “{name}”.\r\n\r\nTo choose a folder, activate this window and press {CHORD} on the keyboard of this computer."
            ),
            (Some(name), Some(path)) => say!(
                "Принять файл «{name}» и сохранить по пути:\r\n{}\r\n\r\nПодтвердите на этой машине клавишами {CHORD}.",
                "Receive the file “{name}” and save it as:\r\n{}\r\n\r\nConfirm with {CHORD} on this computer.",
                path.display()
            ),
            (None, Some(path)) => say!(
                "Предложить клиенту файл:\r\n{}\r\n\r\nПодтвердите на этой машине клавишами {CHORD}.",
                "Offer this file to the client:\r\n{}\r\n\r\nConfirm with {CHORD} on this computer.",
                path.display()
            ),
            (None, None) => return Ok(false),
        };
        let text = HSTRING::from(action);
        let edit_style = WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32);
        CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            &text,
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | edit_style,
            16,
            16,
            670,
            163,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )
        .context("Could not show the file path")?;
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            &HSTRING::from(pick("Отмена", "Cancel")),
            WS_CHILD | WS_VISIBLE,
            548,
            191,
            138,
            36,
            Some(hwnd),
            Some(HMENU(CANCEL as *mut _)),
            Some(instance),
            None,
        )?;
        if path.is_some() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        approval.shown_at.store(GetTickCount(), Ordering::Release);
        approval.hwnd.store(hwnd.0 as isize, Ordering::Release);
        let mut msg = MSG::default();
        while active() && IsWindow(Some(hwnd)).as_bool() {
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if IsWindow(Some(hwnd)).as_bool()
                && GetForegroundWindow() == hwnd
                && approval.accepted_for_focus()
            {
                return Ok(active());
            }
            thread::sleep(Duration::from_millis(20));
        }
        drop(window);
        Ok(false)
    }
}

struct ConfirmationWindow(HWND);
impl Drop for ConfirmationWindow {
    fn drop(&mut self) {
        // SAFETY: owned by the confirmation thread. The cancel button may already have closed it.
        unsafe {
            if IsWindow(Some(self.0)).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

struct ConfirmationBinding;

impl ConfirmationBinding {
    fn new(approval: Arc<PhysicalApproval>) -> Self {
        ACTIVE_CONFIRMATION.with_borrow_mut(|slot| *slot = Some(approval));
        Self
    }
}

impl Drop for ConfirmationBinding {
    fn drop(&mut self) {
        ACTIVE_CONFIRMATION.with_borrow_mut(|slot| {
            slot.take();
        });
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(msg, WM_ACTIVATE | WM_NCDESTROY) {
        ACTIVE_CONFIRMATION.with_borrow(|slot| {
            if let Some(approval) = slot.as_ref() {
                let activated = msg == WM_ACTIVATE && w.0 & 0xffff != WA_INACTIVE as usize;
                // SAFETY: GetTickCount takes no arguments and uses the message-time clock.
                approval.focus(activated.then(|| unsafe { GetTickCount() }));
            }
        });
    }
    if msg == WM_CLOSE || msg == WM_COMMAND && w.0 & 0xffff == CANCEL {
        // SAFETY: hwnd is the confirmation window on the caller's UI thread.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    // SAFETY: forwarded unchanged to the default Win32 window procedure.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

unsafe extern "system" fn input_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarded unchanged to the default procedure for raw-input cleanup.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn after(event: u32, shown_at: u32) -> bool {
    (1..(1 << 31)).contains(&event.wrapping_sub(shown_at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_chord_requires_a_new_physical_keydown() {
        let mut keys = Chord::default();
        keys.update(false, VK_CONTROL.0, true);
        keys.update(true, VK_MENU.0, true);
        keys.update(true, VK_SHIFT.0, true);
        assert!(!keys.update(true, b'F' as u16, true));
        keys.update(true, b'F' as u16, false);
        keys.update(true, VK_CONTROL.0, true);
        assert!(!keys.update(false, b'F' as u16, true));
        assert!(keys.update(true, b'F' as u16, true));
        assert!(!after(100, 100));
        assert!(!after(99, 100));
        assert!(after(101, 100));
        assert!(after(1, u32::MAX));
        assert!(!keys.update(true, b'F' as u16, true));
        keys.update(true, b'F' as u16, false);
        assert!(keys.update(true, b'F' as u16, true));
    }

    #[test]
    fn rejects_chord_queued_before_latest_focus_activation() {
        let approval = PhysicalApproval::default();
        approval.shown_at.store(30, Ordering::Release);
        approval.focus(Some(40));
        let prior = approval.eligible_for_focus(45).unwrap();
        approval.accepted.store(prior, Ordering::Release);
        assert!(approval.accepted_for_focus());
        approval.focus(None);
        assert!(!approval.accepted_for_focus());
        approval.focus(Some(60));
        assert!(approval.eligible_for_focus(45).is_none());
        assert!(!approval.accepted_for_focus());
        assert_ne!(approval.eligible_for_focus(61), Some(prior));
        assert!(approval.eligible_for_focus(61).is_some());
    }
}
