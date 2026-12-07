//! The interactive user who started Setup: found before elevation, and trusted with
//! the installation afterwards.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

pub(in crate::platform::windows) struct Initiator {
    pub sid: String,
    pub(super) token: OwnedHandle,
}
impl Initiator {
    pub fn resolve(caller: Option<u32>) -> Result<Self> {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let mut session = 0;
        ensure!(
            unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } != 0 && session != 0,
            "Setup requires an interactive Windows session"
        );
        use windows_sys::Win32::System::RemoteDesktop::{
            WTSDomainName, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
        };
        let field = |class| -> Result<String> {
            let mut buf = null_mut();
            let mut bytes = 0;
            ensure!(
                unsafe {
                    WTSQuerySessionInformationW(null_mut(), session, class, &mut buf, &mut bytes)
                } != 0,
                "Cannot identify the signed-in Windows user"
            );
            let text = if buf.is_null() {
                String::new()
            } else {
                let data = unsafe { std::slice::from_raw_parts(buf, bytes as usize / 2) };
                String::from_utf16_lossy(data.strip_suffix(&[0]).unwrap_or(data))
            };
            unsafe { WTSFreeMemory(buf.cast()) };
            Ok(text)
        };
        let user = field(WTSUserName)?;
        let domain = field(WTSDomainName)?;
        ensure!(
            !user.is_empty() && !domain.is_empty(),
            "Cannot identify the signed-in Windows user"
        );
        let expected = account_sid(&format!("{domain}\\{user}"))?;
        let pid = caller.unwrap_or_else(|| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
            pid
        });
        let token = interactive_owner_token(pid, session, &expected)?;
        Ok(Self {
            sid: expected,
            token,
        })
    }

    /// Read the portable profile with exactly the access of the initiating user.
    pub fn with_profile<T>(&self, read: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
        self.impersonate(|| read(&self.folder(&FOLDERID_LocalAppData)?.join("Rustyshine")))
    }

    /// Run `work` with exactly the access of the initiating user. Folders that user
    /// controls are read and written this way, whatever this process could do itself.
    pub fn impersonate<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        struct Impersonation;
        impl Drop for Impersonation {
            fn drop(&mut self) {
                // SAFETY: Reverting takes no arguments. A thread that cannot drop the
                // borrowed identity must not go on, so the process ends instead.
                if unsafe { RevertToSelf() } == 0 {
                    std::process::abort();
                }
            }
        }
        // SAFETY: The token is an open handle this value owns, and the guard below
        // reverts the thread before it returns.
        ensure!(
            unsafe { ImpersonateLoggedOnUser(self.token.as_raw_handle()) } != 0,
            "Cannot access the original user profile"
        );
        let _guard = Impersonation;
        work()
    }

    /// A known folder of the initiating user, such as the desktop. Call it inside
    /// [`Self::impersonate`], the way the profile is read.
    pub fn folder(&self, id: &windows_sys::core::GUID) -> Result<std::path::PathBuf> {
        known_folder(id, self.token.as_raw_handle())
    }
}
pub(super) fn interactive_owner_token(
    pid: u32,
    session: u32,
    expected_sid: &str,
) -> Result<OwnedHandle> {
    use super::super::super::service::native;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;

    let mut caller_session = 0;
    // SAFETY: Windows writes the session ID to a valid DWORD on success.
    ensure!(
        pid != 0
            && session != 0
            && unsafe { ProcessIdToSessionId(pid, &mut caller_session) } != 0
            && caller_session == session,
        "Cannot verify the original interactive session"
    );
    let open = || {
        // SAFETY: the returned nonnull process handle is exclusively owned here.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(unsafe { GetLastError() });
        }
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        native::token(
            process.as_raw_handle(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE,
        )
    };
    let open_error = |code| std::io::Error::from_raw_os_error(code as i32);
    let token = match open() {
        Err(ERROR_ACCESS_DENIED) if super::super::current_user()?.0 != expected_sid => {
            with_setup_debug_token(|| open().map_err(|code| open_error(code).into()))
        }
        result => result.map_err(|code| open_error(code).into()),
    }
    .context("Cannot open the original user token")?;
    let sid = native::user_sid(token.as_raw_handle()).map_err(open_error)?;
    let mut token_session = 0u32;
    let mut bytes = 0;
    // SAFETY: TokenSessionId returns a DWORD in a correctly sized writable buffer.
    let session_read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenSessionId,
            (&mut token_session as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut bytes,
        )
    };
    ensure!(
        sid == expected_sid
            && session_read != 0
            && token_session == session
            && native::token_elevated(token.as_raw_handle()).is_ok_and(|elevated| !elevated),
        "Cannot verify the original interactive user"
    );
    Ok(token)
}
pub(super) fn with_setup_debug_token<T>(open: impl FnOnce() -> Result<T>) -> Result<T> {
    use super::super::super::service::native;

    ensure!(super::super::current_user()?.1, "Administrator required");
    struct RevertThread;
    impl Drop for RevertThread {
        fn drop(&mut self) {
            // SAFETY: the calling thread installed its own temporary token.
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort();
            }
        }
    }
    // SAFETY: all Win32 outputs point to writable stack slots. Nonnull handles
    // returned on success are owned locally. The original process token is
    // opened only for duplication and remains unchanged.
    unsafe {
        let mut prior = null_mut();
        if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut prior) != 0 {
            let _prior = OwnedHandle::from_raw_handle(prior);
            bail!("Cannot retry launcher token access while impersonating");
        }
        if GetLastError() != ERROR_NO_TOKEN {
            return Err(last_error("Checking setup thread token"));
        }
        let process = native::token(GetCurrentProcess(), TOKEN_DUPLICATE)
            .map_err(|code| std::io::Error::from_raw_os_error(code as i32))?;
        let mut thread = null_mut();
        if DuplicateTokenEx(
            process.as_raw_handle(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_IMPERSONATE,
            null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut thread,
        ) == 0
        {
            return Err(last_error("Duplicating setup token"));
        }
        let thread = OwnedHandle::from_raw_handle(thread);
        let mut debug = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        if LookupPrivilegeValueW(null(), SE_DEBUG_NAME, &mut debug.Privileges[0].Luid) == 0 {
            return Err(last_error("Looking up setup token privilege"));
        }
        debug.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let adjusted =
            AdjustTokenPrivileges(thread.as_raw_handle(), 0, &debug, 0, null_mut(), null_mut());
        if adjusted == 0 || GetLastError() != ERROR_SUCCESS {
            return Err(last_error("Enabling privilege on temporary setup token"));
        }
        if SetThreadToken(null(), thread.as_raw_handle()) == 0 {
            return Err(last_error("Attaching temporary setup token"));
        }
        let _revert = RevertThread;
        open()
    }
}
#[cfg(test)]
pub(super) mod initiator_tests {
    use super::*;

    #[test]
    fn launcher_outside_the_interactive_session_is_rejected_before_open() {
        assert!(
            interactive_owner_token(std::process::id(), 0, "unused")
                .unwrap_err()
                .to_string()
                .contains("verify the original interactive session")
        );
    }

    #[test]
    fn temporary_debug_token_does_not_outlive_the_operation() -> Result<()> {
        let require_debug = std::env::var_os("RUSTYSHINE_LAB_DEBUG_PRIVILEGE").is_some();
        if !super::super::super::current_user()?.1 {
            ensure!(!require_debug, "The lab test requires an elevated token");
            let result = with_setup_debug_token(|| -> Result<()> {
                panic!("ordinary setup must not reach the privileged retry")
            });
            assert_eq!(result.unwrap_err().to_string(), "Administrator required");
        } else {
            let ran = std::cell::Cell::new(false);
            let result = with_setup_debug_token(|| -> Result<()> {
                ran.set(true);
                bail!("controlled error during the token operation")
            });
            let error = result.unwrap_err();
            if !ran.get() {
                // Some administrator accounts lack SeDebugPrivilege by policy.
                ensure!(
                    !require_debug
                        && error.downcast_ref::<std::io::Error>().is_some_and(
                            |e| e.raw_os_error() == Some(ERROR_NOT_ALL_ASSIGNED as i32)
                        ),
                    "The temporary setup token was not attached: {error:#}"
                );
            } else {
                let mut prior = null_mut();
                // SAFETY: Windows may write one token handle to a valid slot.
                let attached =
                    unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut prior) };
                if attached != 0 {
                    drop(unsafe { OwnedHandle::from_raw_handle(prior) });
                    panic!("the administrator thread retained the temporary token");
                }
                assert_eq!(unsafe { GetLastError() }, ERROR_NO_TOKEN);
            }
        }
        Ok(())
    }
}
