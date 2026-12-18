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
        // Without a window, for package managers such as winget. Without the rights of an
        // administrator Windows asks for them, and the exit code is all the run says.
        (
            "QuietUninstallString",
            &format!("\"{}\" setup uninstall", exe.display()),
        ),
    ] {
        win::set_machine_value(UNINSTALL_KEY, name, win::Value::String(value))?;
    }
    for (name, value) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", size_kb)] {
        win::set_machine_value(UNINSTALL_KEY, name, win::Value::Dword(value))?;
    }
    Ok(())
}
/// Remove Rustyshine: the services, both drivers, the shortcut, the startup entry,
/// the program files and the service logs. Without `remove_profile` the profile of the
/// network service stays, and the ordinary host imports it, as `Startup.ps1 Disable`
/// did. With it the settings and pairings of both hosts go as well.
pub(super) fn uninstall(initiator: &win::Initiator, remove_profile: bool) -> Result<Outcome> {
    let owner = initiator.sid.as_str();
    let layout = Layout::new()?;
    let lock = update::lifecycle_lock(&layout.install)?;
    let recorded = fs::read_to_string(layout.install.join("owner.sid"))?;
    ensure!(
        recorded.trim() == owner,
        "Uninstall Rustyshine from the account that installed it"
    );
    log("Removing services");
    win::delete_service(NETWORK)?;
    win::delete_service(CONSOLE)?;
    // No stream can hold a monitor or a pad once the services are gone.
    if let Err(error) = driver::uninstall(&layout.install, &mut |l| log(l)) {
        log(&format!("Rustyshine drivers remain: {error:#}"));
    }
    for value in ["ApprovedInputOwner", "ElevatedGames"] {
        win::delete_value(
            win::HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Rustyshine\Console",
            value,
        )?;
    }
    win::delete_tree(win::HKEY_LOCAL_MACHINE, EVENT_SOURCE)?;
    if let Err(error) = crate::platform::windows::firewall::remove() {
        log(&format!("The firewall rule remains: {error:#}"));
    }
    // What Windows lists of a program: the shortcut and the startup entry.
    if let Err(error) = startup::remove_shortcut() {
        log(&format!("Start menu shortcut remains: {error:#}"));
    }
    if let Err(error) = startup::unregister(owner) {
        log(&format!("Startup entry remains: {error:#}"));
    }
    if !remove_profile && layout.store.exists() {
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
    log("Removing files");
    let mut later = Vec::new();
    // The running executable, of this Setup or the tray, goes at the next restart.
    let exe = layout.exe();
    let retired = if exe.exists() {
        retire_executable(&exe, |path| fs::remove_file(path), win::delete_at_reboot)?
    } else {
        None
    };
    later.extend(retired.clone());
    for entry in fs::read_dir(&layout.install)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "staging" || Some(entry.path()) == retired || kept(&name, remove_profile) {
            continue;
        }
        remove_tree(&entry.path(), &mut later)?;
    }
    drop(lock);
    remove_tree(&update::staging(&layout.install), &mut later)?;
    remove_tree(&layout.logs_root, &mut later)?;
    if remove_profile {
        if let Err(error) = initiator.with_profile(|local| match fs::remove_dir_all(local) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }) {
            log(&format!("The owner's Rustyshine folder remains: {error:#}"));
        }
        remove_tree(&layout.install, &mut later)?;
    }
    // The executable in use is met twice: once retired, once inside the folder.
    later.sort();
    later.dedup();
    Ok(uninstalled(remove_profile, &later))
}
/// What an uninstall leaves when the settings stay: the profile, the owner's folder
/// with the mark that hands the profile back, and the virtual display choice.
pub(super) fn kept(name: &str, remove_profile: bool) -> bool {
    !remove_profile
        && matches!(
            name,
            "profile" | "owner" | "owner.sid" | "virtual-display.json"
        )
}
/// Delete a file or a directory with everything in it. What is in use, Windows
/// deletes at the next restart; those paths are added to `later`.
pub(super) fn remove_tree(path: &Path, later: &mut Vec<PathBuf>) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        meta => meta?,
    };
    if meta.is_dir() && !win::is_reparse_point(path) {
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path(), later)?;
        }
        if fs::remove_dir(path).is_err() {
            win::delete_at_reboot(path)?;
            later.push(path.to_owned());
        }
    } else if let Err(error) = if meta.is_dir() {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    } {
        win::delete_at_reboot(path)
            .with_context(|| format!("Removing {}: {error}", path.display()))?;
        later.push(path.to_owned());
    }
    Ok(())
}
/// The last words of an uninstall.
fn uninstalled(remove_profile: bool, later: &[PathBuf]) -> Outcome {
    let mut message = if remove_profile {
        say!(
            "Настройки и сопряжения удалены вместе с программой.",
            "Settings and pairings were removed with the program."
        )
    } else {
        say!(
            "Настройки и сопряжения сохранены: если установить Rustyshine снова или запустить \
             его без установки, они подхватятся.",
            "Settings and pairings are kept: Rustyshine picks them up when you install it \
             again or run it without installing."
        )
    };
    if !later.is_empty() {
        message.push_str("\n\n");
        message.push_str(ui::pick(
            "Часть файлов сейчас занята, Windows удалит их после перезагрузки.",
            "Some files are in use; Windows removes them after a restart.",
        ));
    }
    Outcome {
        headline: say!("Rustyshine удалён", "Rustyshine uninstalled"),
        message,
        details: later
            .iter()
            .map(|path| {
                say!(
                    "После перезагрузки: {}",
                    "After a restart: {}",
                    path.display()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
pub(super) fn retire_executable(
    exe: &Path,
    remove: impl FnOnce(&Path) -> std::io::Result<()>,
    schedule: impl FnOnce(&Path) -> Result<()>,
) -> Result<Option<PathBuf>> {
    let retired = exe.with_file_name(format!("uninstalled-{}.exe", stamp()));
    fs::rename(exe, &retired)?;
    if let Err(error) = remove(&retired) {
        schedule(&retired).with_context(|| format!("Removing {}: {error}", retired.display()))?;
        return Ok(Some(retired));
    }
    Ok(None)
}
