//! What Linux and macOS share: termination signals and the owner's private profile.
use anyhow::Result;
use signal_hook::{
    SigId,
    consts::{SIGINT, SIGTERM},
    flag, low_level,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub struct Shutdown(Vec<SigId>);
impl Shutdown {
    pub fn register(stop: Arc<AtomicBool>) -> Result<Self> {
        let mut guard = Self(Vec::new());
        for signal in [SIGINT, SIGTERM] {
            guard.0.push(flag::register(signal, stop.clone())?);
        }
        Ok(guard)
    }
}
impl Drop for Shutdown {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            low_level::unregister(id);
        }
    }
}

/// Existing custom paths may serve other applications; their owner chooses the permissions.
pub fn private_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let metadata = std::fs::symlink_metadata(dir)?;
    // SAFETY: `geteuid` takes nothing and cannot fail.
    let user = unsafe { libc::geteuid() };
    anyhow::ensure!(
        metadata.is_dir() && metadata.uid() == user,
        "The profile directory must belong to the host user"
    );
    let resolved = std::fs::canonicalize(dir)?;
    for ancestor in resolved.ancestors().skip(1) {
        let parent = std::fs::metadata(ancestor)?;
        let trusted_owner = parent.uid() == 0 || parent.uid() == metadata.uid();
        anyhow::ensure!(
            trusted_owner && (parent.mode() & 0o022 == 0 || parent.mode() & 0o1000 != 0),
            "Other users can replace directories inside {}",
            ancestor.display()
        );
    }
    let verified = std::fs::symlink_metadata(&resolved)?;
    anyhow::ensure!(
        metadata.dev() == verified.dev() && metadata.ino() == verified.ino(),
        "The profile directory changed while it was being opened"
    );
    if metadata.mode() & 0o077 != 0 {
        anyhow::ensure!(
            default_profile,
            "Directory {} needs permissions 0700",
            dir.display()
        );
        std::fs::set_permissions(&resolved, std::fs::Permissions::from_mode(0o700))?;
        anyhow::ensure!(
            std::fs::metadata(&resolved)?.mode() & 0o077 == 0,
            "The profile file system must support owner permissions"
        );
    }
    Ok(resolved)
}
