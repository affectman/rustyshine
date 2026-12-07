#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use anyhow::{Context, Result};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::Once,
    thread,
    time::Duration,
};
use windows::Win32::{Media::Audio::Endpoints::IAudioEndpointVolume, System::Com::CLSCTX_ALL};

pub(super) fn volume(endpoint: &str) -> Result<IAudioEndpointVolume> {
    Ok(unsafe { super::endpoint_by_id(endpoint)?.Activate(CLSCTX_ALL, None)? })
}

fn state_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("LocalAppData")?
        .join("Rustyshine/audio-state"))
}

fn try_lock(dir: &Path) -> Result<Option<File>> {
    fs::create_dir_all(dir)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn unmute(control: &IAudioEndpointVolume) -> Result<()> {
    unsafe {
        if control.GetMute()?.as_bool() {
            control.SetMute(false, std::ptr::null())?;
        }
    }
    Ok(())
}

fn is_journal(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
}

// A console worker can be terminated during a desktop transition. Replay only
// changes made by Rustyshine, and retain unplugged devices for a later attempt.
fn recover(dir: &Path, mut restore: impl FnMut(&str) -> Result<()>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => {
                tracing::warn!(%error, "Не удалось прочитать запись каталога звуковых журналов");
                continue;
            }
        };
        if !is_journal(&path) {
            continue;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(%error, ?path, "Не удалось прочитать журнал звука Windows");
                continue;
            }
        };
        let endpoint: String = match serde_json::from_slice(&bytes) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let archived = path.with_extension(format!("{}.invalid", uuid::Uuid::new_v4()));
                match fs::rename(&path, &archived) {
                    Ok(()) => {
                        tracing::warn!(%error, ?archived, "Повреждённый журнал звука сохранён отдельно")
                    }
                    Err(rename) => {
                        tracing::warn!(%error, %rename, ?path, "Не удалось отложить повреждённый журнал звука")
                    }
                }
                continue;
            }
        };
        if let Err(error) = restore(&endpoint) {
            // A no-longer-active endpoint can become available again at any time.
            tracing::debug!(error = %format!("{error:#}"), ?path, "Отложено восстановление звука Windows");
        } else if let Err(error) = fs::remove_file(&path) {
            tracing::warn!(%error, ?path, "Не удалось удалить восстановленный журнал звука");
        }
    }
    Ok(())
}

fn recover_idle(dir: &Path, restore: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if dir.try_exists()?
        && fs::read_dir(dir)?.any(|entry| match entry {
            Ok(entry) => is_journal(&entry.path()),
            Err(_) => true, // Let the recovery pass report directory entry errors.
        })
        && let Some(_lock) = try_lock(dir)?
    {
        restore(dir)?;
    }
    Ok(())
}

fn recover_playback_once() -> Result<()> {
    let dir = state_dir()?;
    recover_idle(&dir, |dir| {
        let _apartment = super::Apartment::enter()?;
        recover(dir, |endpoint| unmute(&volume(endpoint)?))
    })
}

pub(super) fn recover_playback() {
    if let Err(error) = recover_playback_once() {
        tracing::warn!("Восстановление звука Windows: {error:#}");
    }
}

pub(crate) fn start_playback_recovery() {
    static START: Once = Once::new();
    START.call_once(|| {
        if let Err(error) = thread::Builder::new()
            .name("playback-recovery".into())
            .spawn(|| {
                let mut last_error = None;
                loop {
                    let error = recover_playback_once()
                        .err()
                        .map(|error| format!("{error:#}"));
                    if error != last_error
                        && let Some(error) = &error
                    {
                        tracing::warn!("Восстановление звука Windows: {error}");
                    }
                    last_error = error;
                    thread::sleep(Duration::from_secs(5));
                }
            })
        {
            tracing::warn!(%error, "Не удалось запустить восстановление звука Windows");
        }
    });
}

pub(super) struct MuteGuard {
    control: IAudioEndpointVolume,
    journal: Option<PathBuf>,
    _lock: File,
}

impl MuteGuard {
    pub(super) fn acquire(endpoint: &str) -> Result<Self> {
        let dir = state_dir()?;
        let lock = try_lock(&dir)?.context("Звуком управляет другой экземпляр Rustyshine")?;
        recover(&dir, |endpoint| unmute(&volume(endpoint)?))?;
        let mut guard = Self {
            control: volume(endpoint)?,
            journal: None,
            _lock: lock,
        };
        if !unsafe { guard.control.GetMute()? }.as_bool() {
            let path = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
            crate::settings::save_json(&path, &endpoint)?;
            guard.journal = Some(path);
            unsafe { guard.control.SetMute(true, std::ptr::null())? };
        }
        Ok(guard)
    }
}

impl Drop for MuteGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.journal
            && let Err(error) =
                unmute(&self.control).and_then(|()| fs::remove_file(path).map_err(Into::into))
        {
            tracing::warn!("Восстановление звука Windows: {error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_recovery_without_journals_does_not_contend_for_the_playback_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("archived.invalid"), [])?;
        recover_idle(dir.path(), |_| panic!("no audio recovery is needed"))?;
        assert!(!dir.path().join("lock").exists());
        Ok(())
    }
    use anyhow::ensure;

    #[test]
    fn malformed_journal_is_quarantined_without_failing_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let broken = dir.path().join("broken.json");
        fs::write(&broken, b"truncated")?;

        recover(dir.path(), |_| {
            panic!("damaged journal must not reach the audio API")
        })?;
        assert!(!broken.exists());
        let files = fs::read_dir(dir.path())?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(files[0].path())?, b"truncated");
        Ok(())
    }

    #[test]
    fn unfinished_journals_are_independent_and_retried_in_idle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let broken = dir.path().join("broken.json");
        let unavailable = dir.path().join("unavailable.json");
        let available = dir.path().join("available.json");
        fs::write(&broken, b"truncated")?;
        fs::write(&unavailable, br#""disconnected""#)?;
        fs::write(&available, br#""connected""#)?;

        recover_idle(dir.path(), |dir| {
            recover(dir, |endpoint| {
                ensure!(endpoint == "connected", "device still disconnected");
                Ok(())
            })
        })?;
        assert!(!broken.exists());
        assert!(!available.exists());
        assert!(unavailable.exists());

        recover_idle(dir.path(), |dir| {
            recover(dir, |endpoint| {
                assert_eq!(endpoint, "disconnected");
                Ok(())
            })
        })?;
        assert!(!unavailable.exists());
        Ok(())
    }

    #[test]
    fn idle_recovery_does_not_unmute_an_active_capture() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let journal = dir.path().join("active.json");
        fs::write(&journal, br#""active""#)?;
        let lock = try_lock(dir.path())?.unwrap();
        recover_idle(dir.path(), |_| {
            panic!("capture still owns the mute journal")
        })?;
        assert!(journal.exists());
        drop(lock);

        recover_idle(dir.path(), |dir| recover(dir, |_| Ok(())))?;
        assert!(!journal.exists());
        Ok(())
    }

    #[test]
    #[ignore = "briefly mutes the default Windows output"]
    fn recovers_interrupted_mute_and_preserves_an_already_muted_endpoint() -> Result<()> {
        let _com = super::super::Apartment::enter()?;
        let endpoint = wasapi::DeviceEnumerator::new()?
            .get_default_device(&wasapi::Direction::Render)?
            .get_id()?;
        let control = volume(&endpoint)?;
        let original = unsafe { control.GetMute()? }.as_bool();
        let mut guard = MuteGuard::acquire(&endpoint)?;
        guard.journal.take(); // Simulate losing the worker before its destructor runs.
        drop(guard);
        recover_playback();
        ensure!(unsafe { control.GetMute()? }.as_bool() == original);

        // An external mute predating the stream must survive its release.
        unsafe { control.SetMute(true, std::ptr::null())? };
        let observed = MuteGuard::acquire(&endpoint).and_then(|guard| {
            drop(guard);
            Ok(unsafe { control.GetMute()? }.as_bool())
        });
        unsafe { control.SetMute(original, std::ptr::null())? };
        ensure!(observed?);
        Ok(())
    }
}
