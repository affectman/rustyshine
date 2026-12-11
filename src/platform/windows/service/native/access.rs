use super::*;
pub(in crate::platform::windows) fn admin_input_approved() -> bool {
    registry_sid(w!("SessionOwner")).is_some_and(|sid| approved(&sid))
}
/// This process was elevated by the host's owner, from the session where the owner's
/// panel runs: what an owner's choice made through the UAC prompt must be. The SID.
pub(super) fn elevated_owner() -> Option<String> {
    // SAFETY: `t` owns the token handle for the whole block, and `session` is a live
    // out-parameter.
    unsafe {
        let t = token(GetCurrentProcess(), TOKEN_QUERY).ok()?;
        if !elevated(t.as_raw_handle()) {
            return None;
        }
        let sid = user_sid(t.as_raw_handle()).ok()?;
        let mut session = 0;
        if registry_sid(w!("SessionOwner")).as_ref() != Some(&sid)
            || ProcessIdToSessionId(std::process::id(), &mut session) == 0
            || !registered(w!("Panel"))
                .is_some_and(|p| p.pid != 0 && p.role() == Role::Owner && p.session == session)
        {
            return None;
        }
        Some(sid)
    }
}
pub(in crate::platform::windows) fn write_session_access(admin: bool) -> u32 {
    // SAFETY: the value written points into `sid` with its byte length.
    unsafe {
        let Some(sid) = elevated_owner() else {
            return ERROR_ACCESS_DENIED;
        };
        if admin {
            let sid = wide(&sid);
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                REGISTRY,
                w!("ApprovedInputOwner"),
                REG_SZ,
                sid.as_ptr().cast(),
                (sid.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, REGISTRY, w!("ApprovedInputOwner")) {
                ERROR_FILE_NOT_FOUND => 0,
                code => code,
            }
        }
    }
}
pub(in crate::platform::windows) fn request_session_access(admin: bool) -> u32 {
    if !current_owner_panel() {
        return ERROR_ACCESS_DENIED;
    }
    if admin_input_approved() == admin {
        return ERROR_SUCCESS;
    }
    run_elevated(if admin {
        "--set-session-access administrator"
    } else {
        "--set-session-access standard"
    })
}
/// Run this program with `parameters` through the UAC prompt and wait for it. Its
/// exit code, or the Windows error that kept it from running: 1223 when the owner
/// closed the prompt.
pub(super) fn run_elevated(parameters: &str) -> u32 {
    let Ok(path) = std::env::current_exe() else {
        return ERROR_FILE_NOT_FOUND;
    };
    use std::os::windows::ffi::OsStrExt;
    let exe: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let parameters = wide(parameters);
    // SAFETY: the verb, `exe` and `parameters` outlive ShellExecuteExW. `handle` owns
    // the child handle before the wait, and COM is released only if this call took it.
    unsafe {
        let initialized = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let mut launch = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: exe.as_ptr(),
            lpParameters: parameters.as_ptr(),
            nShow: SW_HIDE,
            ..Default::default()
        };
        let result = ok(ShellExecuteExW(&mut launch)).and_then(|()| {
            let child = handle(launch.hProcess)?;
            let mut code = 0;
            if WaitForSingleObject(child.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(child.as_raw_handle(), &mut code) == 0
            {
                return Err(ERROR_PROCESS_ABORTED);
            }
            Ok(code)
        });
        if initialized >= 0 {
            CoUninitialize();
        }
        result.unwrap_or_else(|code| code)
    }
}
pub(crate) fn private_profile(path: &std::path::Path, migrate: bool) -> WinResult<()> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `path` is NUL-terminated. The directory handle, `desired` and the
    // descriptor that `_allocation` frees stay alive while their pointers are read,
    // and every ACE comes from GetAce on that DACL, below its AceCount.
    unsafe {
        let t = token(GetCurrentProcess(), TOKEN_QUERY)?;
        let user = user_sid(t.as_raw_handle())?;
        let desired = descriptor(&format!(
            "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        ))?;
        match ok(CreateDirectoryW(path.as_ptr(), &attrs(&desired))) {
            Ok(()) | Err(ERROR_ALREADY_EXISTS) => {}
            other => other?,
        }
        let dir = handle(CreateFileW(
            path.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES | if migrate { WRITE_DAC } else { 0 },
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        ))?;
        let raw = dir.as_raw_handle();
        let mut flags = 0;
        ok(GetVolumeInformationByHandleW(
            raw,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        ))?;
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        ok(GetFileInformationByHandle(raw, &mut info))?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != FILE_ATTRIBUTE_DIRECTORY
        {
            return Err(ERROR_ACCESS_DENIED);
        }
        let mut current = null_mut();
        let mut ignored = 0;
        let mut private = null_mut();
        let mut present = 0;
        ok(GetSecurityDescriptorOwner(
            desired.0,
            &mut current,
            &mut ignored,
        ))?;
        ok(GetSecurityDescriptorDacl(
            desired.0,
            &mut present,
            &mut private,
            &mut ignored,
        ))?;
        let mut owner = null_mut();
        let mut acl = null_mut();
        let mut original = null_mut();
        let result = GetSecurityInfo(
            raw,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut original,
        );
        if result != 0 {
            return Err(result);
        }
        let _allocation = Local(original);
        let trusted = |sid| {
            EqualSid(sid, current) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        };
        if owner.is_null() || !trusted(owner) {
            return Err(ERROR_INVALID_OWNER);
        }
        let mut restricted = !acl.is_null();
        if restricted {
            for i in 0..(*acl).AceCount {
                let mut raw = null_mut();
                ok(GetAce(acl, i.into(), &mut raw))?;
                let header = &*raw.cast::<ACE_HEADER>();
                if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
                    continue;
                }
                if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
                    restricted = false;
                    break;
                }
                let sid =
                    std::ptr::addr_of_mut!((*raw.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                if !trusted(sid) && IsWellKnownSid(sid, WinCreatorOwnerSid) == 0 {
                    restricted = false;
                    break;
                }
            }
        }
        if restricted {
            return Ok(());
        }
        if !migrate {
            return Err(ERROR_ACCESS_DENIED);
        }
        match SetSecurityInfo(
            raw,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            private,
            null(),
        ) {
            0 => Ok(()),
            e => Err(e),
        }
    }
}
