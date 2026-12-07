//! The journal of what a stream changed, and putting the displays back from it: at
//! the end of a stream, and at the next start after a crash.
use super::*;

pub(super) fn root() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("LocalAppData")?
        .join("Rustyshine")
        .join("display-state"))
}
pub(super) fn lock(dir: &Path) -> Result<File> {
    try_lock(dir)?.context("Экраны заняты другим экземпляром Rustyshine")
}
pub(super) fn try_lock(dir: &Path) -> Result<Option<File>> {
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error).context("Блокировка журнала экранов"),
    }
}
pub(super) fn save_journal(path: &Path, journal: Journal) -> Result<()> {
    let dir = path.parent().context("Не найден каталог журнала экранов")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(&journal)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}
/// The journal could not be applied and was moved aside. Later streams may start.
#[derive(Debug)]
pub struct JournalArchived {
    pub(super) archive: PathBuf,
    pub(super) reason: String,
}
impl std::fmt::Display for JournalArchived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Журнал экранов не применён и архивирован в {}: {}",
            self.archive.display(),
            self.reason
        )
    }
}
impl std::error::Error for JournalArchived {}
pub(super) fn archive_journal(path: &Path) -> Result<PathBuf> {
    let failed = path.with_file_name("recovery.failed.json");
    let _ = fs::remove_file(&failed);
    fs::rename(path, &failed).context("Архивирование журнала экранов")?;
    Ok(failed)
}
// An unusable journal must not block every later stream. Ask Windows for an
// extended desktop so no output stays dark, keep the file for inspection, and
// report a JournalArchived error that Screen::prepare treats as a warning.
pub(super) fn give_up_after(
    path: &Path,
    reason: String,
    fallback: impl FnOnce() -> Result<()>,
) -> anyhow::Error {
    if let Err(error) = fallback() {
        return error.context(reason);
    }
    archive_failed_restore(path, reason)
}
pub(super) fn archive_failed_restore(path: &Path, reason: String) -> anyhow::Error {
    match archive_journal(path) {
        Ok(archive) => JournalArchived { archive, reason }.into(),
        Err(e) => e.context(reason),
    }
}
pub(super) fn restore_monitor_layout(
    mut original: impl FnMut() -> Result<()>,
    fallback: impl FnOnce() -> Result<()>,
    remove: impl FnOnce() -> Result<()>,
) -> Result<Option<anyhow::Error>> {
    let original_error = original().err();
    if let Some(error) = &original_error {
        fallback().with_context(|| format!("Исходная раскладка не применена: {error:#}"))?;
    }
    remove()?;
    // Some drivers can only apply the exact layout after the virtual target departs.
    Ok(original_error.and_then(|first| {
        original()
            .with_context(|| format!("Первая попытка восстановления: {first:#}"))
            .err()
    }))
}
pub(super) fn restore(path: &Path) -> Result<()> {
    restore_with_lease(path, None, true)
}
pub(super) fn restore_with_lease(path: &Path, lease: Option<Lease>, idle: bool) -> Result<()> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let parsed = serde_json::from_slice::<Journal>(&data)
        .map_err(anyhow::Error::from)
        .and_then(|journal| {
            journal.validate()?;
            Ok(journal)
        });
    let journal = match parsed {
        Ok(parsed) => parsed,
        Err(e) => {
            return Err(give_up_after(
                path,
                format!("повреждённый журнал: {e:#}"),
                || recover_extended_with_original(None),
            ));
        }
    };
    super::super::check_session()?;
    let restore_layout = || journal.restore_layout();
    if journal.is_rustyshine() {
        let result = restore_monitor_layout(
            restore_layout,
            || recover_extended_with_original(Some(&journal)),
            || {
                drop(lease);
                Ok(())
            },
        );
        return finish_rustyshine_restore(path, result, || {
            if !idle {
                return Ok(false);
            }
            Topology::wait_until_stable()?;
            Ok(journal.has_safe_partial_layout()? && native_session_monitor_departed()?)
        });
    }
    // A journal from before the Rustyshine monitor may name a SudoVDA monitor.
    // SudoVDA removes it on its own once its watchdog stops, so only the layout
    // is restored here.
    let result = if journal.monitor.is_some() {
        restore_monitor_layout(
            restore_layout,
            || recover_extended_with_original(Some(&journal)),
            || Ok(()),
        )
    } else {
        Ok(restore_layout().err())
    };
    finish_restore(path, result, || {
        recover_extended_with_original(Some(&journal))
    })
}
/// A stream's Rustyshine monitor exists right now.
pub(in crate::platform::windows) fn session_monitor_present() -> Result<bool> {
    Ok(!native_session_monitor_departed()?)
}
pub(super) fn native_session_monitor_departed() -> Result<bool> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut size = 0;
        // SAFETY: the enumerator is a static NUL-terminated string and size is writable.
        let status = unsafe { CM_Get_Device_ID_List_SizeW(&mut size, w!("DISPLAY"), flags) };
        ensure!(
            status == CR_SUCCESS,
            "Список мониторов PnP: CM {}",
            status.0
        );
        ensure!(
            (1..=65536).contains(&size),
            "Некорректный размер списка мониторов"
        );
        let mut ids = vec![0; size as usize];
        // SAFETY: ids has the capacity reported by Configuration Manager and is writable.
        let status = unsafe { CM_Get_Device_ID_ListW(w!("DISPLAY"), &mut ids, flags) };
        if status == CR_BUFFER_SMALL {
            continue;
        }
        ensure!(
            status == CR_SUCCESS,
            "Список мониторов PnP: CM {}",
            status.0
        );
        ensure!(ids.ends_with(&[0]), "Некорректный список мониторов PnP");
        for id in ids.split(|&word| word == 0).take_while(|id| !id.is_empty()) {
            if String::from_utf16(id)?
                .to_ascii_uppercase()
                .starts_with(r"DISPLAY\RSV0002\")
            {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    bail!("Список мониторов PnP продолжает меняться")
}
pub(super) fn finish_rustyshine_restore(
    path: &Path,
    layout: Result<Option<anyhow::Error>>,
    safe_partial_restore: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if let Some(error) = layout? {
        return match safe_partial_restore() {
            Ok(true) => Err(archive_failed_restore(path, format!("{error:#}"))),
            Ok(false) => {
                Err(error).context("Исходная раскладка сохранена для повторного восстановления")
            }
            Err(probe) => Err(error).context(format!(
                "Не удалось подтвердить безопасную раскладку: {probe:#}"
            )),
        };
    }
    fs::remove_file(path)?;
    Ok(())
}
pub(super) fn finish_restore(
    path: &Path,
    layout: Result<Option<anyhow::Error>>,
    fallback: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if let Some(error) = layout? {
        return Err(give_up_after(path, format!("{error:#}"), fallback));
    }
    fs::remove_file(path)?;
    Ok(())
}
pub(super) fn recover_extended_with_original(journal: Option<&Journal>) -> Result<()> {
    super::super::check_session()?;
    extend_desktop()?;
    let active = Topology::read()?;
    let (paths, _) = active.arrays()?;
    let direct = paths.iter().any(physical_output);
    ensure!(
        direct
            || journal
                .map(|saved| saved.original_output_active(&active))
                .transpose()?
                .unwrap_or(false),
        "Windows не подтвердила активный исходный или физический выход"
    );
    Ok(())
}
pub fn discard_journal() -> Result<()> {
    let dir = root()?;
    let _lock = lock(&dir)?;
    let path = dir.join("recovery.json");
    if path.try_exists()? {
        archive_journal(&path)?;
    }
    Ok(())
}
pub fn recovery_pending() -> Result<bool> {
    Ok(root()?.join("recovery.json").try_exists()?)
}
pub fn wait_for_recovery() -> Result<()> {
    while recovery_pending()? && !local_console() {
        thread::sleep(Duration::from_secs(2));
    }
    retry(recover)
}
pub fn recover() -> Result<()> {
    let dir = root()?;
    let path = dir.join("recovery.json");
    if !path.try_exists()? {
        return Ok(());
    }
    require_local_console()?;
    let _lock = lock(&dir)?;
    restore(&path)
}
/// Apply a leftover journal unless a stream holds the displays. Return whether
/// one was applied. Nothing happens while the session is locked or remote.
pub fn recover_idle() -> Result<bool> {
    let dir = root()?;
    let path = dir.join("recovery.json");
    if !path.try_exists()? || !local_console() || super::super::check_session().is_err() {
        return Ok(false);
    }
    // The layout is not touched while Windows is still attaching the session, nor
    // while a stream's monitor is here: its stream restores the layout when it ends,
    // and after a lock the next worker takes the monitor over as it stands.
    if !console_attachment_settled()? || session_monitor_present()? {
        return Ok(false);
    }
    // A running or parked stream holds the lock and restores the layout itself.
    let Some(_lock) = try_lock(&dir)? else {
        return Ok(false);
    };
    restore(&path)?;
    Ok(true)
}
