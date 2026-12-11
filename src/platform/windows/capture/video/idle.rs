use super::*;
use rustyshine_protocol::seam::IdlePolicy;
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    Win32::{
        Foundation::{CloseHandle, RECT},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::*,
    },
    core::PWSTR,
};

pub(super) const DESKTOP_DELAY: Duration = Duration::from_millis(250);
pub(super) const GAME_DELAY: Duration = Duration::from_secs(3);

pub(super) struct IdleCadence {
    last_change: Instant,
    last_frame: Instant,
    delay: Duration,
    foreground: Option<Foreground>,
}

impl IdleCadence {
    pub(super) fn new(policy: &IdlePolicy, now: Instant) -> Self {
        let (delay, foreground) = match policy {
            IdlePolicy::Game => (GAME_DELAY, None),
            IdlePolicy::Desktop { games } => (
                DESKTOP_DELAY,
                Some(Foreground {
                    games: games.clone(),
                    next: now,
                    pid: 0,
                    listed: false,
                }),
            ),
        };
        Self {
            last_change: now,
            last_frame: now,
            delay,
            foreground,
        }
    }

    pub(super) fn update_foreground(&mut self, rect: RECT, now: Instant) {
        if let Some(fg) = &mut self.foreground
            && now >= fg.next
        {
            fg.next = now + DESKTOP_DELAY;
            self.delay = if fg.is_game(rect) {
                GAME_DELAY
            } else {
                DESKTOP_DELAY
            };
        }
    }

    pub(super) fn wake(&mut self, now: Instant) {
        self.last_change = now;
    }

    pub(super) fn should_encode(&mut self, now: Instant, changed: bool, idr: bool) -> bool {
        if changed || idr {
            self.wake(now);
        }
        if now.saturating_duration_since(self.last_change) >= self.delay
            && now.duration_since(self.last_frame) < Duration::from_millis(200)
        {
            return false;
        }
        self.last_frame = now;
        true
    }
}

struct Foreground {
    games: Vec<PathBuf>,
    next: Instant,
    pid: u32,
    listed: bool,
}

impl Foreground {
    fn is_game(&mut self, screen: RECT) -> bool {
        // SAFETY: window queries with locals as out-parameters; the window handle is only compared
        // and read.
        unsafe {
            let window = GetForegroundWindow();
            if window.is_invalid() {
                return false;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let mut shell_pid = 0;
            GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell_pid));
            if pid == 0 || pid == shell_pid {
                return false;
            }
            let mut bounds = RECT::default();
            if GetWindowRect(window, &mut bounds).is_err()
                || bounds.left >= screen.right
                || bounds.right <= screen.left
                || bounds.top >= screen.bottom
                || bounds.bottom <= screen.top
            {
                return false;
            }
            if bounds.left <= screen.left
                && bounds.top <= screen.top
                && bounds.right >= screen.right
                && bounds.bottom >= screen.bottom
            {
                return true;
            }
            if self.pid != pid {
                self.pid = pid;
                self.listed = !self.games.is_empty()
                    && process_path(pid).is_some_and(|path| {
                        self.games
                            .iter()
                            .any(|game| game.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                    });
            }
            self.listed
        }
    }
}

fn process_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: the process handle is closed once, and the name buffer is as long as the length
    // passed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_idles_after_three_seconds_and_input_wakes_before_new_pixels() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut cadence = IdleCadence::new(&IdlePolicy::Game, start);
        assert!(cadence.should_encode(at(2999), false, false));
        assert!(!cadence.should_encode(at(3000), false, false));
        assert!(cadence.should_encode(at(3199), false, false));
        assert!(!cadence.should_encode(at(3200), false, false));
        cadence.wake(at(3201));
        assert!(cadence.should_encode(at(3201), false, false));
        assert!(cadence.should_encode(at(6200), false, false));
        assert!(!cadence.should_encode(at(6201), false, false));
        assert!(cadence.should_encode(at(6202), true, false));
        assert!(cadence.should_encode(at(9201), false, false));
        assert!(!cadence.should_encode(at(9202), false, false));
        assert!(cadence.should_encode(at(9203), false, true));
    }
}
