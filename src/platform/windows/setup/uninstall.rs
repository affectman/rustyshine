//! Removing an installation, and its entry in the list of installed programs.
use super::*;

pub(super) fn register_uninstall(layout: &Layout) -> Result<()> {
    let exe = layout.exe();
    let size_kb = fs::metadata(&exe).map_or(0, |m| m.len() / 1024) as u32;
    for (name, value) in [
        ("DisplayName", "Rustyshine"),
        ("DisplayVersion", VERSION),
        ("Publisher", "Rustyshine"),
        ("InstallLocation", &layout.install.display().to_string()),
        ("DisplayIcon", &exe.display().to_string()),
        (
            "UninstallString",
            &format!("\"{}\" setup uninstall --gui", exe.display()),
        ),
    ] {
        win::set_machine_value(UNINSTALL_KEY, name, win::Value::String(value))?;
    }
    for (name, value) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", size_kb)] {
        win::set_machine_value(UNINSTALL_KEY, name, win::Value::Dword(value))?;
    }
    Ok(())
}
/// Remove the services. The profile stays and the ordinary host imports it, as
/// `Startup.ps1 Disable` did.
pub(super) fn uninstall(owner: &str) -> Result<()> {
    let layout = Layout::new()?;
    let _lock = update::lifecycle_lock(&layout.install)?;
    let recorded = fs::read_to_string(layout.install.join("owner.sid"))?;
    ensure!(
        recorded.trim() == owner,
        "Удалите Rustyshine из учётной записи, которая его установила"
    );
    log("Удаление служб");
    win::delete_service(NETWORK)?;
    win::delete_service(CONSOLE)?;
    // No stream can hold a monitor or a pad once the services are gone.
    if let Err(error) = driver::uninstall(&layout.install, &mut |l| log(l)) {
        log(&format!("Драйверы Rustyshine остались: {error:#}"));
    }
    win::delete_value(
        win::HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Rustyshine\Console",
        "ApprovedInputOwner",
    )?;
    win::delete_tree(win::HKEY_LOCAL_MACHINE, EVENT_SOURCE)?;
    if layout.store.exists() {
        // The next ordinary host imports the snapshot with the owner token.
        win::set_security(
            &layout.store,
            &dacl(None, &[("SY", FULL), ("BA", FULL), (owner, READ_EXECUTE)]),
        )?;
        ensure_dir(&layout.owner)?;
        fs::write(
            layout.owner.join("retired"),
            uuid::Uuid::new_v4().to_string(),
        )?;
    }
    win::delete_tree(win::HKEY_LOCAL_MACHINE, UNINSTALL_KEY)?;
    // The running executable is removed at the next reboot; the profile stays.
    let exe = layout.exe();
    if exe.exists() {
        retire_executable(&exe, |path| fs::remove_file(path), win::delete_at_reboot)?;
    }
    Ok(())
}
pub(super) fn retire_executable(
    exe: &Path,
    remove: impl FnOnce(&Path) -> std::io::Result<()>,
    schedule: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let retired = exe.with_file_name(format!("uninstalled-{}.exe", stamp()));
    fs::rename(exe, &retired)?;
    if let Err(error) = remove(&retired) {
        schedule(&retired).with_context(|| format!("Removing {}: {error}", retired.display()))?;
    }
    Ok(())
}
