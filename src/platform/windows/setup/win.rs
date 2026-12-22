//! Win32 calls the installer needs: ACLs from SDDL, the service control manager,
//! registry values, elevation and message boxes.
#![cfg_attr(
    test,
    expect(
        clippy::undocumented_unsafe_blocks,
        reason = "written before SAFETY comments were required"
    )
)]
mod initiator;
mod processes;
mod registry;
mod security;
mod services;
mod shell;
use anyhow::{Context, Result, bail, ensure};
pub(in crate::platform::windows::setup) use processes::*;
pub(in crate::platform::windows::setup) use registry::*;
pub(in crate::platform::windows::setup) use security::*;
pub(in crate::platform::windows::setup) use services::*;
pub(in crate::platform::windows::setup) use shell::*;
// What the diagnostics archive shares with Setup: who asked, elevation, message
// boxes and the state of the services.
pub(in crate::platform::windows) use initiator::Initiator;
pub(in crate::platform::windows) use services::service_state;
pub(in crate::platform::windows) use shell::{Apartment, Elevation, elevate, tell};
use std::os::windows::{
    ffi::OsStringExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::{
    ffi::OsStr,
    net::SocketAddr,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{Registry::*, Services::*, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};
pub(super) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn last_error(what: &str) -> anyhow::Error {
    anyhow::Error::from(std::io::Error::last_os_error()).context(what.to_owned())
}
pub(super) use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, REG_BINARY, REG_SZ,
};
pub(super) use windows_sys::Win32::System::Services::{SERVICE_RUNNING, SERVICE_STOPPED};
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_legacy_live_delete_blocks_reinstallation() {
        let live = Path::new(r"C:\Program Files\Rustyshine\rustyshine.exe");
        let ops = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .flat_map(|(from, to)| wide(from).into_iter().chain(wide(to)))
                .chain([0])
                .collect::<Vec<_>>()
        };
        let source = r"\??\C:\Program Files\Rustyshine\rustyshine.exe";
        let retired = r"\??\C:\Program Files\Rustyshine\uninstalled-123.exe";
        assert!(queued_delete(live, &ops(&[(retired, ""), (source, "")])));
        assert!(!queued_delete(
            live,
            &ops(&[(source, retired), (retired, "")])
        ));
    }

    #[test]
    fn installer_acl_accepts_readers_and_rejects_ordinary_owners_or_writers() -> Result<()> {
        assert!(trusted_owner("S-1-5-18"));
        assert!(!trusted_owner("S-1-5-21-1-2-3-1000"));
        for (grant, allowed) in [("GRGX", true), ("GW", false), ("WD", false), ("WO", false)] {
            unsafe {
                let mut sd = null_mut();
                ensure!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        wide(format!("O:BAD:P(A;;FA;;;SY)(A;;{grant};;;AU)")).as_ptr(),
                        SDDL_REVISION_1,
                        &mut sd,
                        null_mut()
                    ) != 0,
                    "Test SDDL"
                );
                let _sd = LocalGuard(sd);
                let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
                ensure!(GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) != 0);
                assert_eq!(trusted_dacl(acl, None).is_ok(), allowed);
            }
        }
        Ok(())
    }

    #[test]
    fn network_log_acl_allows_files_without_giving_control_of_the_directory() -> Result<()> {
        const LOGGER: &str = "S-1-5-21-1-2-3-1000";
        for (flags, access, allowed) in [
            ("", NETWORK_LOG_DIRECTORY_ACCESS, true),
            ("OIIO", NETWORK_LOG_FILE_ACCESS, true),
            ("", NETWORK_LOG_FILE_ACCESS, false),
            (
                "",
                NETWORK_LOG_DIRECTORY_ACCESS | FILE_ADD_SUBDIRECTORY,
                false,
            ),
            ("OICI", NETWORK_LOG_FILE_ACCESS, false),
        ] {
            unsafe {
                let mut sd = null_mut();
                ensure!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        wide(format!(
                            "O:BAD:P(A;;FA;;;SY)(A;{flags};{access:#x};;;{LOGGER})"
                        ))
                        .as_ptr(),
                        SDDL_REVISION_1,
                        &mut sd,
                        null_mut()
                    ) != 0,
                    "Test SDDL"
                );
                let _sd = LocalGuard(sd);
                let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
                ensure!(GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) != 0);
                assert_eq!(trusted_dacl(acl, Some(LOGGER)).is_ok(), allowed);
                assert!(
                    trusted_dacl(acl, None).is_err(),
                    "network write outside its own directory"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_refused_path_names_the_account_and_the_way_to_take_the_access_back() {
        let path = Path::new(r"C:\ProgramData\Rustyshine");
        let account = "S-1-5-21-1-2-3-1001";
        let told = refusal(UserWritable(account.into()).into(), path).to_string();
        assert!(
            told.starts_with(r"User-writable installer ACL: C:\ProgramData\Rustyshine. "),
            "{told}"
        );
        assert!(
            told.ends_with(r#"icacls "C:\ProgramData\Rustyshine" /remove *S-1-5-21-1-2-3-1001 /T"#),
            "{told}"
        );
        // Any other refusal keeps its own words and gets the path.
        let other = refusal(anyhow::anyhow!("Invalid installer ACL"), path).to_string();
        assert_eq!(other, r"Invalid installer ACL: C:\ProgramData\Rustyshine");
    }

    #[test]
    fn a_standard_user_can_query_services() -> Result<()> {
        // The owner's unelevated setup must see the broker to update without UAC.
        // Tests run without elevation, so this fails if a query asks for full access.
        let (state, pid) = service_state("EventLog")?.context("EventLog")?;
        assert_eq!(state, SERVICE_RUNNING);
        assert_ne!(pid, 0);
        assert!(service_exists("EventLog")?);
        assert!(service_command("EventLog")?.is_some());
        assert!(!service_exists("RustyshineNoSuchService")?);
        Ok(())
    }

    #[test]
    fn a_protected_dacl_applies_and_accounts_resolve() -> Result<()> {
        assert_eq!(account_sid(r"NT AUTHORITY\SYSTEM")?, "S-1-5-18");
        let dir = tempfile::tempdir()?;
        let me = owner_sid(dir.path())?;
        let file = dir.path().join("panel-port");
        std::fs::write(&file, b"47990")?;
        set_security(&file, &format!("D:P(A;;FA;;;SY)(A;;FA;;;{me})"))?;
        // The owner keeps access, and the file stays readable after the change.
        assert_eq!(std::fs::read(&file)?, b"47990");
        assert!(!is_reparse_point(&file));
        Ok(())
    }
}
