#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use std::cell::RefCell;
struct Desktop(HDESK);
impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            CloseDesktop(self.0);
        }
    }
}
struct Binding {
    original: HDESK,
    _bound: Desktop,
    name: String,
}
thread_local! {static BINDING:RefCell<Option<Binding>>=const {RefCell::new(None)};}
fn login_name(desktop: HDESK) -> Option<String> {
    unsafe {
        let mut session = 0;
        if ProcessIdToSessionId(std::process::id(), &mut session) == 0
            || session != WTSGetActiveConsoleSessionId()
        {
            return None;
        }
        let info = session_info(session)?;
        let empty = info.UserName[0] == 0;
        if !(info.SessionState == WTSActive || info.SessionState == WTSConnected && empty)
            || !(info.SessionFlags == WTS_SESSIONSTATE_LOCK as i32 || empty)
        {
            return None;
        }
        let mut name = [0u16; 64];
        let mut bytes = 0;
        if GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut bytes,
        ) == 0
        {
            return None;
        }
        let name = String::from_utf16_lossy(&name[..name.iter().position(|&x| x == 0)?]);
        matches!(name.as_str(), "Winlogon" | "Default").then_some(name)
    }
}
pub(in crate::platform::windows) fn attach_login() -> bool {
    BINDING.with_borrow_mut(|slot| unsafe {
        if slot.is_some() {
            return false;
        }
        let original = GetThreadDesktop(GetCurrentThreadId());
        let desk = OpenInputDesktop(0, 0, GENERIC_READ | GENERIC_WRITE);
        if desk.is_null() {
            return false;
        }
        let desk = Desktop(desk);
        let Some(name) = login_name(desk.0) else {
            return false;
        };
        if original.is_null() || SetThreadDesktop(desk.0) == 0 {
            return false;
        }
        *slot = Some(Binding {
            original,
            _bound: desk,
            name,
        });
        true
    })
}
pub(in crate::platform::windows) fn detach_login() {
    BINDING.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|b| unsafe { SetThreadDesktop(b.original) } != 0)
        {
            *slot = None;
        }
    });
}
pub(in crate::platform::windows) fn locked_desktop() -> bool {
    BINDING.with_borrow(|slot| unsafe {
        let Some(bound) = slot.as_ref() else {
            return false;
        };
        let desk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desk.is_null() {
            return false;
        }
        let desk = Desktop(desk);
        login_name(desk.0).as_ref() == Some(&bound.name)
    })
}
