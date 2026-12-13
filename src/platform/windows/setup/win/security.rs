//! Owners and ACLs: setting them from SDDL, and refusing to write through a path
//! somebody else controls.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

/// Replace the owner and DACL of a file or directory with an SDDL descriptor.
/// "P" in the DACL blocks inheritance from the parent, like `SetAccessRuleProtection`.
pub(in crate::platform::windows::setup) fn set_security(path: &Path, sddl: &str) -> Result<()> {
    unsafe {
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(last_error("SDDL"));
        }
        let _free = LocalGuard(sd);
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = null_mut();
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0 {
            return Err(last_error("DACL"));
        }
        let mut owner: PSID = null_mut();
        GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted);
        let mut info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if !owner.is_null() {
            info |= OWNER_SECURITY_INFORMATION;
        }
        let rc = SetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            info,
            owner,
            null_mut(),
            dacl,
            null_mut(),
        );
        ensure!(rc == 0, "Permissions on {}: code {rc}", path.display());
        Ok(())
    }
}
/// The owner SID of a file or directory.
#[cfg(test)]
pub(super) fn owner_sid(path: &Path) -> Result<String> {
    unsafe {
        let mut owner: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        );
        ensure!(
            rc == 0,
            "Reading the owner of {}: error {rc}",
            path.display()
        );
        let _free = LocalGuard(sd);
        sid_string(owner)
    }
}
pub(super) unsafe fn sid_string(sid: PSID) -> Result<String> {
    unsafe {
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(last_error("SID"));
        }
        let _free = LocalGuard(text.cast());
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
            text,
            (0..).take_while(|&i| *text.add(i) != 0).count(),
        )))
    }
}
/// The SID of an account name such as `NT SERVICE\RustyshineNetwork`.
pub(in crate::platform::windows::setup) fn account_sid(name: &str) -> Result<String> {
    unsafe {
        let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_len = sid.len() as u32;
        let mut domain = vec![0u16; 256];
        let mut domain_len = domain.len() as u32;
        let mut kind = 0;
        if LookupAccountNameW(
            null(),
            wide(name).as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        ) == 0
        {
            return Err(last_error(name));
        }
        sid_string(sid.as_mut_ptr().cast())
    }
}
pub(super) struct LocalGuard(pub(super) *mut core::ffi::c_void);
impl Drop for LocalGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}
pub(super) fn trusted_owner(sid: &str) -> bool {
    matches!(
        sid,
        "S-1-5-18"
            | "S-1-5-32-544"
            | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    )
}
pub(super) const NETWORK_LOG_DIRECTORY_ACCESS: u32 =
    FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | FILE_ADD_FILE;
pub(super) const NETWORK_LOG_FILE_ACCESS: u32 =
    FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;
pub(super) fn trusted_dacl(dacl: *const ACL, network_logger: Option<&str>) -> Result<()> {
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    };
    ensure!(!dacl.is_null(), "Unprotected installer ACL");
    let read = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_EXECUTE | GENERIC_READ;
    unsafe {
        for index in 0..(*dacl).AceCount {
            let mut ace = null_mut();
            ensure!(
                GetAce(dacl, index.into(), &mut ace) != 0,
                "Invalid installer ACL"
            );
            let header = &*ace.cast::<ACE_HEADER>();
            if u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE {
                continue;
            }
            ensure!(
                u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE,
                "Unsupported installer ACL"
            );
            let allow = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            if allow.Mask & !read == 0 {
                continue;
            }
            let sid = sid_string((&raw const allow.SidStart).cast_mut().cast())?;
            let flags = u32::from(header.AceFlags);
            let creator = sid == "S-1-3-0" && flags & INHERIT_ONLY_ACE != 0;
            let logger = network_logger == Some(sid.as_str())
                && match flags & (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | INHERIT_ONLY_ACE) {
                    0 => allow.Mask & !NETWORK_LOG_DIRECTORY_ACCESS == 0,
                    inheritance if inheritance == (OBJECT_INHERIT_ACE | INHERIT_ONLY_ACE) => {
                        allow.Mask & !NETWORK_LOG_FILE_ACCESS == 0
                    }
                    _ => false,
                };
            if !(creator || logger || trusted_owner(&sid)) {
                return Err(UserWritable(sid).into());
            }
        }
    }
    Ok(())
}
/// An account other than the system's may write to a path of the installation. Setup
/// refuses such a path rather than mend it: what the account put there meanwhile
/// cannot be told from what belongs there.
#[derive(Debug)]
pub(super) struct UserWritable(pub(super) String);
impl std::fmt::Display for UserWritable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("User-writable installer ACL")
    }
}
impl std::error::Error for UserWritable {}
/// What the owner reads about a refused path: which account, how it usually got
/// there, and the command that takes the access back.
pub(super) fn refusal(error: anyhow::Error, path: &Path) -> anyhow::Error {
    let path = path.display();
    match error.downcast_ref::<UserWritable>() {
        Some(UserWritable(sid)) => anyhow::anyhow!(
            "{error}: {path}. The account {sid} may write there; Windows Explorer grants that when the folder is opened with \"Continue\". Take it back in an administrator terminal and run Setup again: icacls \"{path}\" /remove *{sid} /T"
        ),
        None => anyhow::anyhow!("{error}: {path}"),
    }
}
pub(super) fn inspect_object(
    file: HANDLE,
    path: &Path,
    network_logger: Option<&str>,
) -> Result<bool> {
    let flags = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    unsafe {
        let (mut existing, mut acl, mut descriptor) = (null_mut(), null_mut(), null_mut());
        let rc = GetSecurityInfo(
            file,
            SE_FILE_OBJECT,
            flags,
            &mut existing,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        );
        ensure!(rc == ERROR_SUCCESS, "Cannot verify installation ACL: {rc}");
        let _guard = LocalGuard(descriptor);
        ensure!(
            !existing.is_null() && trusted_owner(&sid_string(existing)?),
            "Untrusted install directory owner: {}",
            path.display()
        );
        // The path tells the owner where to look: Explorer grants an account full
        // control of a protected folder when its owner clicks "Continue" on the way in.
        trusted_dacl(acl, network_logger).map_err(|error| refusal(error, path))?;
        let (mut control, mut revision) = (0, 0);
        ensure!(
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) != 0,
            "Cannot verify protected ACL"
        );
        Ok(control & SE_DACL_PROTECTED != 0)
    }
}
pub(in crate::platform::windows::setup) fn verify_lock(
    file: &std::fs::File,
    path: &Path,
) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let info = file.metadata()?;
    ensure!(
        info.is_file() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Unexpected lifecycle lock"
    );
    inspect_object(file.as_raw_handle(), path, None)?;
    Ok(())
}
pub(in crate::platform::windows::setup) fn verify_entry(path: &Path) -> Result<()> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    ensure!(
        file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Unexpected setup link: {}",
        path.display()
    );
    inspect_object(file.as_raw_handle(), path, None)?;
    Ok(())
}
/// An existing user-owned or writable directory may already contain untrusted
/// children. Reject it before changing the owner or using any of its contents.
pub(in crate::platform::windows::setup) fn protect_directory(
    path: &Path,
    public_read: bool,
) -> Result<()> {
    protect_directory_impl(path, public_read, None)
}
pub(in crate::platform::windows::setup) fn protect_network_log_directory(
    path: &Path,
    network_logger: &str,
) -> Result<()> {
    protect_directory_impl(path, false, Some(network_logger))
}
pub(super) fn protect_directory_impl(
    path: &Path,
    public_read: bool,
    network_logger: Option<&str>,
) -> Result<()> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let owner = if super::super::current_user()?.0 == "S-1-5-18" {
        "SY"
    } else {
        "BA"
    };
    let readers = if public_read {
        "(A;OICI;GRGX;;;AU)"
    } else {
        ""
    };
    // The network identity can create files and rotate its own logs. Its file
    // permissions do not grant directory deletion, attribute writes, or subdirectories.
    let network = network_logger.map_or_else(String::new, |sid| {
        format!(
            "(A;;{NETWORK_LOG_DIRECTORY_ACCESS:#x};;;{sid})(A;OIIO;{NETWORK_LOG_FILE_ACCESS:#x};;;{sid})"
        )
    });
    let sddl = wide(format!(
        "O:{owner}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA){readers}{network}"
    ));
    unsafe {
        let mut sd = null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut()
            ) != 0,
            "Invalid installer permissions"
        );
        let _sd = LocalGuard(sd);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        if CreateDirectoryW(wide(path).as_ptr(), &attributes) == 0
            && GetLastError() != ERROR_ALREADY_EXISTS
        {
            return Err(last_error("Creating protected install directory"));
        }
        let file = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Unexpected installation path: {}",
            path.display()
        );
        let flags = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        inspect_object(file.as_raw_handle(), path, network_logger)?;
        // Apply only to this handle. Existing protected service profile ACLs
        // and private files must not acquire the public binary directory ACL.
        ensure!(
            SetKernelObjectSecurity(
                file.as_raw_handle(),
                flags | PROTECTED_DACL_SECURITY_INFORMATION,
                sd
            ) != 0,
            "Protecting {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
        ensure!(
            inspect_object(file.as_raw_handle(), path, network_logger)?,
            "Installer directory still inherits permissions"
        );
    }
    Ok(())
}
pub(in crate::platform::windows::setup) fn is_reparse_point(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    })
}
