//! Rustyshine among the programs of Windows: the shortcut in the Start menu, the
//! entry in the startup apps of Task Manager and Settings, and starting or stopping
//! the services on behalf of their owner.
//!
//! The startup entry is the switch. Task Manager and the panel write its state to
//! `StartupApproved`, the broker reads it and starts the services with Windows or only
//! on request. The entry itself runs `--autostart` at sign-in, which starts services
//! that were set to manual start while the switch was off.
use super::*;

/// The name of the value in `Run` and `StartupApproved\Run`. `Startup.ps1 Enable`
/// used the same name for the host without installation, which Setup replaces.
const VALUE: &str = "Rustyshine";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Undocumented, but Task Manager and Settings have kept it since Windows 8: twelve
/// bytes, an even first byte for an enabled entry and an odd one for a disabled one,
/// then the time it was disabled.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const SHORTCUT: &str = "Rustyshine.lnk";
/// How long the Start menu waits for the services and the icon in the tray.
const OPEN_TIMEOUT: Duration = Duration::from_secs(45);

/// Whether an entry with this `StartupApproved` data runs at sign-in. Windows treats
/// a missing value as enabled.
pub(super) fn approved(data: Option<&[u8]>) -> bool {
    data.and_then(<[u8]>::first)
        .is_none_or(|first| first & 1 == 0)
}

/// What Task Manager writes when it switches an entry on or off.
pub(super) fn approval(enabled: bool, disabled_at: u64) -> [u8; 12] {
    let mut data = [0u8; 12];
    if enabled {
        data[0] = 2;
    } else {
        data[0] = 3;
        data[4..].copy_from_slice(&disabled_at.to_le_bytes());
    }
    data
}

pub(super) fn command(exe: &Path) -> String {
    format!("\"{}\" --autostart", exe.display())
}

/// The current time as a FILETIME, the unit of `StartupApproved`.
fn filetime_now() -> u64 {
    // 100 ns intervals between 1601-01-01 and 1970-01-01.
    const UNIX_EPOCH: u64 = 116_444_736_000_000_000;
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_EPOCH + (since.as_nanos() / 100) as u64
}

/// Write the startup entry into the owner's registry. A fresh installation also
/// forgets an old «off» of the same name, from the host without installation.
/// Windows loads that registry only while the owner is signed in.
pub(super) fn register(layout: &Layout, owner: &str, fresh: bool) -> Result<bool> {
    if !win::key_exists(win::HKEY_USERS, owner)? {
        return Ok(false);
    }
    win::set_value(
        win::HKEY_USERS,
        &format!(r"{owner}\{RUN}"),
        VALUE,
        win::Value::String(&command(&layout.exe())),
    )?;
    if fresh {
        win::delete_value(win::HKEY_USERS, &format!(r"{owner}\{APPROVED}"), VALUE)?;
    }
    Ok(true)
}

pub(super) fn unregister(owner: &str) -> Result<()> {
    if !win::key_exists(win::HKEY_USERS, owner)? {
        return Ok(());
    }
    win::delete_value(win::HKEY_USERS, &format!(r"{owner}\{RUN}"), VALUE)?;
    win::delete_value(win::HKEY_USERS, &format!(r"{owner}\{APPROVED}"), VALUE)
}

/// The owner's choice, or None while it is unknown: the owner is signed out, or the
/// entry is gone. Then the services keep their start type.
fn owner_choice(owner: &str) -> Result<Option<bool>> {
    if win::read_value(win::HKEY_USERS, &format!(r"{owner}\{RUN}"), VALUE)?.is_none() {
        return Ok(None);
    }
    let data = win::read_value(win::HKEY_USERS, &format!(r"{owner}\{APPROVED}"), VALUE)?;
    Ok(Some(approved(
        data.as_ref().map(|(_, bytes)| bytes.as_slice()),
    )))
}

/// Run by the broker every few seconds: the services start with Windows exactly
/// when the owner's startup entry is on.
#[derive(Default)]
pub(crate) struct AutostartMirror {
    failure: Option<String>,
}

impl AutostartMirror {
    pub(crate) fn update(&mut self, owner: &str) {
        let result = (|| -> Result<()> {
            let Some(enabled) = owner_choice(owner)? else {
                return Ok(());
            };
            for name in [CONSOLE, NETWORK] {
                if win::starts_automatically(name)? != Some(enabled) {
                    win::set_automatic_start(name, enabled)?;
                    tracing::info!(
                        "{name} starts {}",
                        if enabled {
                            "with Windows"
                        } else {
                            "on request only"
                        }
                    );
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.failure = None,
            Err(error) => {
                let text = format!("{error:#}");
                if self.failure.as_ref() != Some(&text) {
                    tracing::warn!("Startup choice of the owner: {text}");
                    self.failure = Some(text);
                }
            }
        }
    }
}

/// For the panel of the owner: whether Rustyshine starts with Windows. Without the
/// startup entry the start type of the services answers.
pub(crate) fn autostart() -> Option<bool> {
    let entry = win::read_value(win::HKEY_CURRENT_USER, RUN, VALUE).ok()?;
    if entry.is_some() {
        let data = win::read_value(win::HKEY_CURRENT_USER, APPROVED, VALUE).ok()?;
        return Some(approved(data.as_ref().map(|(_, bytes)| bytes.as_slice())));
    }
    win::starts_automatically(CONSOLE).ok()?
}

/// For the panel of the owner: switch the startup entry the way Task Manager does.
/// The broker applies it to the services within a few seconds.
pub(crate) fn set_autostart(enabled: bool) -> Result<()> {
    let layout = Layout::new()?;
    ensure!(
        win::service_exists(CONSOLE)?,
        "Rustyshine is not installed as a Windows service"
    );
    win::set_value(
        win::HKEY_CURRENT_USER,
        RUN,
        VALUE,
        win::Value::String(&command(&layout.exe())),
    )?;
    win::set_value(
        win::HKEY_CURRENT_USER,
        APPROVED,
        VALUE,
        win::Value::Raw(win::REG_BINARY, approval(enabled, filetime_now()).to_vec()),
    )
}

/// `rustyshine.exe --autostart`, run by Windows at sign-in while the startup entry is
/// on. The services normally run already; after «Выход» or a switch that the broker
/// did not see, this starts them, and the broker sets them to start with Windows.
pub(crate) fn autostart_command() -> Result<()> {
    let layout = Layout::new()?;
    let installed = fs::read_to_string(layout.install.join("owner.sid")).unwrap_or_default();
    if installed.trim() != current_user()?.0 || !win::service_exists(CONSOLE)? {
        return Ok(());
    }
    start_services_as_owner()
}

fn start_services_as_owner() -> Result<()> {
    for name in [CONSOLE, NETWORK] {
        win::start_as_owner(name, Duration::from_secs(30))?;
    }
    Ok(())
}

/// «Выход» in the tray of the installed host: stop Rustyshine until the Start menu,
/// the next sign-in or the next start of Windows. The network service goes first, it
/// depends on the console service; stopping that one ends this process as well.
pub(crate) fn stop_services_as_owner() -> Result<()> {
    win::stop_as_owner(NETWORK, Some(Duration::from_secs(30)))?;
    win::stop_as_owner(CONSOLE, None)
}

/// `rustyshine.exe open`, the Start menu shortcut: start the services if they are
/// stopped, wait for the icon in the tray and open the owner's panel.
pub(crate) fn open_command() -> Result<()> {
    let result = open_panel();
    if let Err(error) = &result {
        ui::show(
            &ui::Page::new(
                "Rustyshine",
                ui::pick("Не удалось открыть Rustyshine", "Could not open Rustyshine"),
            )
            .content(format!("{error:#}"))
            .error()
            .button(ui::CANCEL, ui::close()),
        );
    }
    result
}

pub(super) fn open_panel() -> Result<()> {
    let layout = Layout::new()?;
    let installed = fs::read_to_string(layout.install.join("owner.sid"))
        .context("Rustyshine is not installed as a Windows service")?;
    ensure!(
        installed.trim() == current_user()?.0,
        "Rustyshine on this PC belongs to another Windows account. Sign in to that account to open its panel"
    );
    let started = std::time::SystemTime::now();
    let running = win::service_state(NETWORK)?.is_some_and(|(state, _)| state == SERVICE_RUNNING);
    if !running {
        start_services_as_owner()?;
    }
    let link = dirs::data_local_dir()
        .context("LocalAppData")?
        .join("Rustyshine")
        .join("service-panel-url");
    let deadline = Instant::now() + OPEN_TIMEOUT;
    let url = loop {
        let fresh = running
            || fs::metadata(&link)
                .and_then(|m| m.modified())
                .is_ok_and(|modified| modified >= started);
        let url = fresh
            .then(|| fs::read_to_string(&link).ok())
            .flatten()
            .filter(|url| {
                super::super::local_panel::endpoint(url).is_some_and(|(port, key)| {
                    super::super::local_panel::get(
                        port,
                        &key,
                        "/notices",
                        64 * 1024,
                        Duration::from_secs(2),
                    )
                    .is_some()
                })
            });
        if let Some(url) = url {
            break url;
        }
        ensure!(
            Instant::now() < deadline,
            "The Rustyshine panel did not answer. Sign out of Windows and back in, or restart the computer"
        );
        std::thread::sleep(Duration::from_millis(300));
    };
    open_url(url.trim())
}

fn open_url(url: &str) -> Result<()> {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{HSTRING, w},
    };
    // SAFETY: the strings live for the call; Windows hands the address to the browser.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result.0 as isize > 32,
        "Could not open the browser: {}",
        result.0 as isize
    );
    Ok(())
}

fn shortcut() -> Result<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_CommonPrograms;
    Ok(win::known_folder(&FOLDERID_CommonPrograms, std::ptr::null_mut())?.join(SHORTCUT))
}

/// The Start menu shortcut, for an installation and every update.
pub(super) fn create_shortcut(layout: &Layout) -> Result<PathBuf> {
    let link = shortcut()?;
    win::create_shortcut(&link, &layout.exe(), "open", "Open the Rustyshine panel")?;
    Ok(link)
}

pub(super) fn remove_shortcut() -> Result<()> {
    match fs::remove_file(shortcut()?) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_approved_reads_like_task_manager() {
        assert!(approved(None));
        assert!(approved(Some(&[])));
        assert!(approved(Some(&approval(true, 0))));
        assert!(approved(Some(&[6, 0, 0, 0])));
        assert!(!approved(Some(&approval(false, 1))));
        assert!(!approved(Some(&[7, 0, 0, 0])));
        let off = approval(false, 0x0102_0304_0506_0708);
        assert_eq!(off[..4], [3, 0, 0, 0]);
        assert_eq!(off[4..], 0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(approval(true, 99), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn the_startup_entry_runs_the_installed_executable() {
        assert_eq!(
            command(Path::new(r"C:\Program Files\Rustyshine\rustyshine.exe")),
            r#""C:\Program Files\Rustyshine\rustyshine.exe" --autostart"#
        );
        // The clock of Windows counts from 1601: any time now is past 2020.
        assert!(filetime_now() > 132_223_104_000_000_000);
    }
}
