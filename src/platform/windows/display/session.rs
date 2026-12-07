//! Whose desktop this process may change: the local console, with the user's desktop
//! open.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSFreeMemory, WTSINFOEX_LEVEL1_W,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};

/// While Windows moves the console to another session, a monitor that is plugged or
/// removed can leave the display stack of the whole machine unusable until a reboot:
/// display queries fail in every session and the session cannot be reconnected. A
/// session is left alone for this long after Windows attached it.
const CONSOLE_ATTACH_SETTLE: Duration = Duration::from_secs(3);

/// What Windows reports about a session.
pub(super) struct SessionAttachment {
    pub(super) signed_in: bool,
    /// Time since the session was last attached to its display, if Windows knows it.
    pub(super) attached_for: Option<Duration>,
}

impl SessionAttachment {
    /// Windows has had `CONSOLE_ATTACH_SETTLE` since it attached the session.
    pub(super) fn settled(&self) -> bool {
        self.attached_for
            .is_none_or(|attached| attached >= CONSOLE_ATTACH_SETTLE)
    }
}

/// Level 1 of `WTSSessionInfoEx` for a session.
fn session_info(session: u32) -> windows::core::Result<Option<WTSINFOEX_LEVEL1_W>> {
    let mut data = windows::core::PWSTR::null();
    let mut size = 0;
    unsafe {
        WTSQuerySessionInformationW(None, session, WTSSessionInfoEx, &mut data, &mut size)?;
        let info = (!data.is_null() && size as usize >= size_of::<WTSINFOEXW>())
            .then(|| &*data.0.cast::<WTSINFOEXW>())
            .filter(|info| info.Level == 1)
            .map(|info| info.Data.WTSInfoExLevel1);
        WTSFreeMemory(data.0.cast());
        Ok(info)
    }
}

/// The session of this process.
pub(super) fn session_attachment() -> Result<SessionAttachment> {
    attachment_of(WTS_CURRENT_SESSION)
}

fn attachment_of(session: u32) -> Result<SessionAttachment> {
    let info = session_info(session)?.context("Windows не сообщает состояние сеанса")?;
    Ok(SessionAttachment {
        signed_in: info.UserName[0] != 0,
        attached_for: attached_for(info.ConnectTime, info.CurrentTime),
    })
}

/// Whether the session that holds the console has had `CONSOLE_ATTACH_SETTLE`. For the
/// broker, which runs outside that session. While Windows has no console session, the
/// console is on its way to one.
pub(in crate::platform::windows) fn active_console_settled() -> bool {
    // SAFETY: this function has no pointer arguments.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    console != WTS_CURRENT_SESSION && attachment_of(console).is_ok_and(|session| session.settled())
}

/// Both times are FILETIME ticks of 100 ns.
fn attached_for(connected: i64, now: i64) -> Option<Duration> {
    (connected > 0 && now >= connected)
        .then(|| Duration::from_nanos((now - connected) as u64 * 100))
}

/// Whether Windows has had `CONSOLE_ATTACH_SETTLE` since it attached this session.
pub(in crate::platform::windows) fn console_attachment_settled() -> Result<bool> {
    Ok(session_attachment()?.settled())
}

/// Wait out `CONSOLE_ATTACH_SETTLE` before the first change to the displays.
pub(super) fn wait_for_console_attachment() -> Result<()> {
    loop {
        super::super::check_session()?;
        if console_attachment_settled()? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(120));
    }
}

pub(in crate::platform::windows) fn require_user_desktop() -> Result<()> {
    use windows::Win32::{Foundation::HANDLE, System::StationsAndDesktops::*};
    // The Default desktop can still be reported while LockApp is active.
    let unlocked = session_info(WTS_CURRENT_SESSION)?.is_some_and(|info| {
        info.SessionState == WTSActive && info.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
    });
    ensure!(
        unlocked,
        "Windows заблокирована. Войдите в Windows и снова откройте Desktop"
    );
    let desktop = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
        .context("Рабочий стол недоступен. Разблокируйте Windows или завершите системный запрос и повторите подключение")?;
    let mut name = [0u16; 64];
    let result = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
    };
    unsafe { CloseDesktop(desktop)? };
    result?;
    ensure!(
        name.iter()
            .copied()
            .take_while(|&ch| ch != 0)
            .eq("Default".encode_utf16()),
        "Разблокируйте Windows или завершите системный запрос и повторите подключение"
    );
    Ok(())
}
pub fn local_console() -> bool {
    let mut session = 0;
    unsafe {
        ProcessIdToSessionId(std::process::id(), &mut session).is_ok()
            && WTSGetActiveConsoleSessionId() == session
    }
}
pub fn require_local_console() -> Result<()> {
    ensure!(
        local_console(),
        "Физические экраны недоступны в этой сессии Windows. Ожидание возврата к локальной консоли"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_age_is_known_only_for_a_connect_time_in_the_past() {
        let second = 10_000_000;
        assert_eq!(
            attached_for(5 * second, 8 * second),
            Some(Duration::from_secs(3))
        );
        assert_eq!(attached_for(second, second), Some(Duration::ZERO));
        // Windows has no connect time, or the clock went back.
        assert_eq!(attached_for(0, 8 * second), None);
        assert_eq!(attached_for(8 * second, 5 * second), None);
    }
}
