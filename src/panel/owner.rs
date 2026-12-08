use crate::platform::{Os, Platform};
use anyhow::{Context, Result};
use std::{io::Write, path::Path};

/// Create the profile folder and make it private to its owner.
pub(crate) fn prepare(dir: &Path, default_profile: bool) -> Result<std::path::PathBuf> {
    let parent = dir
        .parent()
        .context("The profile directory must have a parent folder")?;
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
    }
    Os::protect_profile(dir, default_profile)
}

pub(crate) fn publish(dir: &Path, name: &str, port: u16, key: &str) -> Result<String> {
    let url = format!("http://127.0.0.1:{port}/#access={key}");
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(url.as_bytes())?;
    file.persist(dir.join(name))?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_profile_reopens_and_only_the_new_link_is_published() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let dir = parent.path().join("host");
        prepare(&dir, false)?;
        publish(&dir, "panel-url", 47990, "old")?;
        prepare(&dir, false)?;
        let fresh = publish(&dir, "panel-url", 47990, "new")?;
        assert_eq!(std::fs::read_to_string(dir.join("panel-url"))?, fresh);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            assert_eq!(std::fs::metadata(dir.join("panel-url"))?.mode() & 0o077, 0);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))?;
            assert!(prepare(&dir, false).is_err());
            prepare(&dir, true)?;
            assert_eq!(std::fs::metadata(&dir)?.mode() & 0o777, 0o700);
            std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o777))?;
            assert!(prepare(&dir, false).is_err());
        }
        #[cfg(windows)]
        {
            let grant = std::process::Command::new("icacls.exe")
                .arg(&dir)
                .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
                .output()?;
            assert!(grant.status.success());
            assert!(prepare(&dir, false).is_err());
            prepare(&dir, true)?;
            prepare(&dir, false)?;
        }
        Ok(())
    }
}
