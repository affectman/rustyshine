//! Temporary Windows display changes. Persist the original CCD paths and modes before
//! the first driver or topology mutation. All mutating hosts share one per-user journal.
use super::capture::video;
use crate::{
    platform::{DeviceOption, find_display, find_same_model},
    settings::DeviceProfile,
};
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::VideoStreamContext;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    mem::size_of,
    path::{Path, PathBuf},
    slice,
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
                CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
            },
            Display::*,
        },
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, LUID},
        Graphics::Gdi::*,
        System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
    },
    core::{HSTRING, PCWSTR, w},
};
mod journal;
pub(super) mod lease;
mod login;
mod modes;
mod recovery;
mod screen;
mod session;
mod topology;
pub use journal::*;
use lease::{Lease, MonitorRequest};
pub(super) use login::{show_sign_in_monitor, sign_in_monitor_wanted};
pub use modes::*;
pub(super) use recovery::Journal;
pub use screen::*;
pub use session::*;
pub use topology::*;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_is_at_rest_since_it_was_first_seen() -> Result<()> {
        let earlier = Instant::now()
            .checked_sub(Duration::from_secs(5))
            .context("The PC has just started")?;
        let mut other = Topology::empty();
        other.path_count = 1;
        let seen = Some((Topology::empty(), earlier));
        assert_eq!(unchanged(seen.clone(), Topology::empty()).1, earlier);
        let (now, since) = unchanged(seen, other.clone());
        assert!(now == other && since > earlier, "a change starts the wait");
        assert!(unchanged(None, other).1 > earlier);
        Ok(())
    }

    #[test]
    fn idle_recovery_only_skips_an_existing_lock_holder() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let guard = lock(dir.path())?;
        assert!(try_lock(dir.path())?.is_none());
        drop(guard);
        assert!(try_lock(dir.path())?.is_some());
        let invalid = tempfile::tempdir()?;
        fs::create_dir(invalid.path().join("lock"))?;
        let error = try_lock(invalid.path()).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        Ok(())
    }

    #[test]
    fn transient_driver_error_preserves_journal_until_removal_is_confirmed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("recovery.json");
        fs::write(&path, b"saved")?;
        let result = restore_monitor_layout(
            || Ok(()),
            || unreachable!(),
            || anyhow::bail!("monitor enumeration failed"),
        );
        assert!(finish_restore(&path, result, || unreachable!()).is_err());
        assert_eq!(fs::read(&path)?, b"saved");
        let result = restore_monitor_layout(|| Ok(()), || unreachable!(), || Ok(()));
        finish_restore(&path, result, || unreachable!())?;
        assert!(!path.try_exists()?);
        Ok(())
    }

    #[test]
    fn only_a_lone_system_generated_path_can_be_left_to_windows() -> Result<()> {
        // Version 1 journal from a 640x480 console after RDP disconnected.
        let topology: Topology = serde_json::from_str(
            r#"{
            "path_count":1,"mode_count":2,
            "paths":[91012,4294967296,390893563543553,0,18446744069414584320,4294967297,4294967360,4294967297,4294967313],
            "modes":[2,91012,4294967294,18446744069414584318,18446744069414584318,2061584302720,2061584302720,4294967551,1,91012,2061584302720,4,0,0,0,0]
        }"#,
        )?;
        let (paths, modes) = topology.arrays()?;
        assert!(system_fallback_path(paths, modes, false));
        assert!(!system_fallback_path(&[paths[0], paths[0]], modes, true));
        assert!(!system_fallback_path(paths, &[], true));
        let mut physical = paths[0];
        physical.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert!(!system_fallback_path(&[physical], modes, false));
        // A forced HDMI output is Windows' own only when it has no monitor.
        assert!(system_fallback_path(&[physical], modes, true));
        physical = paths[0];
        physical.targetInfo.statusFlags &= !DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM;
        assert!(!system_fallback_path(&[physical], modes, true));
        Ok(())
    }

    #[test]
    fn an_unverified_indirect_output_does_not_prove_physical_fallback() {
        assert!(!direct_output(
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
        ));
        assert!(!direct_output(
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
        ));
        assert!(!direct_output(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER));
        assert!(direct_output(DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI));
    }

    #[test]
    fn rustyshine_monitors_are_told_apart_by_their_device_path() {
        let ours =
            r"\\?\DISPLAY#RSV0002#5&1a2b3c4d&0&UID261#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert!(rustyshine_monitor_path(ours));
        assert!(rustyshine_monitor_path(&ours.replace("RSV0002", "rsv0001")));
        let physical =
            r"\\?\DISPLAY#DELA0F1#5&1a2b3c4d&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert!(!rustyshine_monitor_path(physical));
        // The product code alone, outside the hardware ID, does not count.
        assert!(!rustyshine_monitor_path(
            r"\\?\DISPLAY#ACRRSV0002#5&1&0&UID1#{x}"
        ));
    }

    #[test]
    fn failed_extended_desktop_leaves_the_active_journal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("recovery.json");
        fs::write(&path, b"original")?;

        let error = give_up_after(&path, "automatic restore failed".into(), || {
            bail!("extended desktop failed")
        });
        assert!(!error.is::<JournalArchived>());
        assert!(format!("{error:#}").contains("extended desktop failed"));
        assert_eq!(fs::read(&path)?, b"original");
        assert!(!dir.path().join("recovery.failed.json").exists());
        Ok(())
    }

    #[test]
    fn rustyshine_journal_survives_until_exact_recovery_after_departure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("recovery.json");
        fs::write(&path, b"original")?;
        let before_departure = restore_monitor_layout(
            || bail!("temporary target still present"),
            || Ok(()),
            || Ok(()),
        );
        assert!(finish_rustyshine_restore(&path, before_departure, || Ok(false)).is_err());
        assert_eq!(fs::read(&path)?, b"original");
        assert!(!dir.path().join("recovery.failed.json").exists());
        finish_rustyshine_restore(&path, Ok(None), || panic!("exact layout needs no fallback"))?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn fallback_failure_keeps_the_virtual_monitor_until_a_retry() -> Result<()> {
        let removal = std::cell::Cell::new(false);
        let error = restore_monitor_layout(
            || bail!("original layout unavailable"),
            || bail!("no fallback output"),
            || {
                removal.set(true);
                Ok(())
            },
        )
        .unwrap_err();
        assert!(!removal.get());
        assert!(format!("{error:#}").contains("no fallback output"));
        Ok(())
    }

    #[test]
    fn validated_fallback_allows_removal_then_exact_restore_is_retried() -> Result<()> {
        let operations = std::cell::RefCell::new(Vec::new());
        let restored = restore_monitor_layout(
            || {
                let mut operations = operations.borrow_mut();
                if operations.contains(&"remove") {
                    operations.push("restore again");
                    Ok(())
                } else {
                    operations.push("restore");
                    bail!("original layout unavailable")
                }
            },
            || {
                operations.borrow_mut().push("fallback");
                Ok(())
            },
            || {
                operations.borrow_mut().push("remove");
                Ok(())
            },
        )?;
        assert!(restored.is_none());
        assert_eq!(
            operations.into_inner(),
            ["restore", "fallback", "remove", "restore again"]
        );
        Ok(())
    }

    #[test]
    fn an_archived_journal_replaces_the_previous_archive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("recovery.json");
        fs::write(dir.path().join("recovery.failed.json"), b"older")?;
        fs::write(&path, b"{not json")?;
        let archive = archive_journal(&path)?;
        assert!(!path.exists());
        assert_eq!(fs::read(&archive)?, b"{not json");
        let error: anyhow::Error = JournalArchived {
            archive,
            reason: "test".into(),
        }
        .into();
        assert!(error.is::<JournalArchived>());
        Ok(())
    }

    #[test]
    fn idle_native_restore_archives_only_after_proof_of_a_safe_partial_layout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("recovery.json");
        fs::write(&path, b"original layout")?;
        let failed = || Ok(Some(anyhow::anyhow!("saved output unavailable")));
        let pending = finish_rustyshine_restore(&path, failed(), || Ok(false)).unwrap_err();
        assert!(!pending.is::<JournalArchived>());
        let unreadable =
            finish_rustyshine_restore(&path, failed(), || bail!("PnP unavailable")).unwrap_err();
        assert!(format!("{unreadable:#}").contains("PnP unavailable"));
        assert_eq!(fs::read(&path)?, b"original layout");
        let archived = finish_rustyshine_restore(&path, failed(), || Ok(true)).unwrap_err();
        assert!(archived.is::<JournalArchived>());
        assert!(!path.exists());
        assert_eq!(
            fs::read(dir.path().join("recovery.failed.json"))?,
            b"original layout"
        );
        Ok(())
    }
}
