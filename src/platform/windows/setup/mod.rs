//! `Rustyshine-Setup.exe` and `rustyshine.exe setup`: install the Windows services,
//! update them in place with a rollback, and uninstall. This replaces
//! `Startup.ps1 Service`, `ConsoleService.ps1` and the SudoVDA install script.
//!
//! The setup executable is `rustyshine.exe` with the package appended (see `payload`).
//! Double-clicking it asks once, elevates through UAC and runs `setup install --gui`,
//! which shows its steps and its outcome in a window of its own (see `ui`).
mod acl;
mod driver;
mod files;
mod install;
mod layout;
mod options;
mod payload;
pub(super) mod profile;
mod readiness;
mod receipt;
mod startup;
mod ui;
mod uninstall;
mod update;
mod upgrade;
mod win;
use acl::*;
use anyhow::{Context, Result, bail, ensure};
use files::*;
use install::*;
pub(crate) use layout::*;
use options::*;
use readiness::*;
use receipt::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use ui::say;
use uninstall::*;
use upgrade::*;
use win::{SERVICE_RUNNING, ServiceSpec};
// What the diagnostics archive and the firewall rule share with Setup.
pub(super) use win::{Apartment, Elevation, Initiator, elevate, service_state, tell};
// The Start menu, the startup apps, the tray and the broker.
pub(crate) use startup::{
    AutostartMirror, autostart, autostart_command, open_command, set_autostart,
    stop_services_as_owner,
};
pub(super) const CONSOLE: &str = "RustyshineConsole";
pub(super) const NETWORK: &str = "RustyshineNetwork";
const ACCOUNT: &str = r"NT SERVICE\RustyshineNetwork";
/// Scripts for the portable modes stay in the ZIP. The service install does not need them.
const NOT_INSTALLED: [&str; 2] = ["ConsoleService.ps1", "Startup.ps1"];
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Rustyshine";
const EVENT_SOURCE: &str = r"SYSTEM\CurrentControlSet\Services\EventLog\Application\Rustyshine";
fn title() -> &'static str {
    ui::pick("Установка Rustyshine", "Rustyshine Setup")
}
fn uninstall_title() -> &'static str {
    ui::pick("Удаление Rustyshine", "Uninstall Rustyshine")
}
/// The exit code of an elevated Setup whose owner pressed Open the Rustyshine panel:
/// the process that asked for elevation opens the panel, with the owner's own rights.
const OPEN_PANEL_EXIT: u32 = 0x5253_0001;
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("RUSTYSHINE_COMMIT"));
/// A setup executable started without arguments, for example by a double click.
pub fn launched_as_installer(args: &[String]) -> Option<Result<()>> {
    if !args.is_empty() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    payload::present(&exe).then(|| {
        // Setup answers in windows of its own.
        super::release_own_console();
        let layout = Layout::new()?;
        if let Some(installed) = broker_update_possible(&layout, &exe) {
            return update_through_broker(&layout, &installed);
        }
        let answer = ui::show(
            &ui::Page::new(
                title(),
                say!(
                    "Установить Rustyshine {VERSION}?",
                    "Install Rustyshine {VERSION}?"
                ),
            )
            .content(ui::pick(
                "Rustyshine установится как служба Windows: он будет запускаться вместе с \
                 Windows и принимать Moonlight ещё до входа в систему. Если Rustyshine уже \
                 установлен, он обновится, сопряжения и настройки сохранятся.\n\n\
                 Windows попросит подтвердить права администратора.",
                "Rustyshine installs as a Windows service: it starts with Windows and accepts \
                 Moonlight before anyone signs in. If Rustyshine is already installed, it is \
                 updated, and its pairings and settings stay.\n\n\
                 Windows will ask for administrator rights.",
            ))
            .button(ui::ACCEPT, ui::pick("Установить", "Install"))
            .button(ui::CANCEL, ui::cancel()),
        );
        if answer.button != ui::ACCEPT {
            return Ok(());
        }
        elevate_then("setup install --gui", true)
    })
}
/// A signed package for the owner: the broker installs it without UAC, and this
/// window follows it to the end.
fn update_through_broker(layout: &Layout, installed: &str) -> Result<()> {
    let update_button = || ui::pick("Обновить", "Update");
    let answer = ui::show(
        &ui::Page::new(
            title(),
            say!(
                "Обновить Rustyshine до {VERSION}?",
                "Update Rustyshine to {VERSION}?"
            ),
        )
        .content(say!(
            "Сейчас установлен Rustyshine {installed}. Пакет подписан ключом выпуска, \
             поэтому служба Rustyshine установит его сама, без запроса прав администратора.\n\n\
             Сопряжения и настройки сохранятся. Во время трансляции Moonlight обновление \
             не начнётся.",
            "Installed now: Rustyshine {installed}. The package is signed with the release key, \
             so the Rustyshine service installs it by itself, without asking for administrator \
             rights.\n\n\
             Pairings and settings stay. The update does not start while Moonlight is streaming."
        ))
        .button(ui::ACCEPT, update_button())
        .button(ui::CANCEL, ui::cancel()),
    );
    if answer.button != ui::ACCEPT {
        return Ok(());
    }
    let (result, answer) = ui::run(
        ui::Page::new(
            title(),
            say!(
                "Обновление до Rustyshine {VERSION}",
                "Updating to Rustyshine {VERSION}"
            ),
        )
        .content(ui::pick(
            "Служба Rustyshine устанавливает обновление…",
            "The Rustyshine service is installing the update…",
        )),
        || {
            let result = update::request(&layout.install, &mut |l| log(l))
                .and_then(|receipt| receipt_outcome(layout, &receipt));
            let page = match &result {
                Ok(outcome) => outcome_page(title(), outcome, true),
                Err(error) if error.is::<update::Refused>() => ui::Page::new(
                    title(),
                    ui::pick("Нужны права администратора", "Administrator rights needed"),
                )
                .content(say!(
                    "Rustyshine {installed} не принял обновление сам. Версии до 1.9.0 ещё не \
                     знают ключа, которым подписаны новые выпуски.\n\n\
                     Нажмите «Обновить», чтобы установить его с правами администратора. \
                     Сопряжения и настройки сохранятся.\n\n\
                     Причина отказа: {error}.",
                    "Rustyshine {installed} did not take the update by itself. Versions before \
                     1.9.0 do not know the key that newer releases are signed with.\n\n\
                     Press Update to install it with administrator rights. Pairings and \
                     settings stay.\n\n\
                     Reason for the refusal: {error}."
                ))
                .button(ui::ACCEPT, update_button())
                .button(ui::CANCEL, ui::cancel()),
                Err(error) => failure_page(
                    title(),
                    ui::pick("Обновление не выполнено", "The update failed"),
                    error,
                ),
            };
            (result, page)
        },
    );
    match result {
        Err(error) if error.is::<update::Refused>() => {
            if answer.button == ui::ACCEPT {
                elevate_then("setup install --gui", true)
            } else {
                Ok(())
            }
        }
        result => finish(result, answer, None),
    }
}
/// The page a run of Setup ends with when it succeeded.
fn outcome_page(title: &'static str, outcome: &Outcome, panel: bool) -> ui::Page {
    let mut page = ui::Page::new(title, &outcome.headline)
        .content(&outcome.message)
        .details(&outcome.details);
    if panel {
        page = page.button(ui::OPEN_PANEL, ui::open_panel());
    }
    page.button(ui::CANCEL, ui::close())
}
fn failure_page(title: &'static str, headline: &str, error: &anyhow::Error) -> ui::Page {
    ui::Page::new(title, headline)
        .content(format!("{error:#}"))
        .error()
        .button(ui::CANCEL, ui::close())
}
/// Run a step of Setup under its window. The owner may open the panel from the last
/// page of an installation.
fn with_window(
    title: &'static str,
    running: &str,
    failed: &str,
    panel: bool,
    work: impl FnOnce() -> Result<Outcome> + Send,
) -> (Result<Outcome>, ui::Answer) {
    ui::run(
        ui::Page::new(title, running).content(ui::pick("Подготовка…", "Preparing…")),
        || {
            let result = work();
            let page = match &result {
                Ok(outcome) => outcome_page(title, outcome, panel),
                Err(error) => failure_page(title, failed, error),
            };
            (result, page)
        },
    )
}
/// The end of a run with a window. An elevated Setup hands Open the Rustyshine panel to
/// the process that asked for elevation: that one runs with the owner's own rights.
fn finish(result: Result<Outcome>, answer: ui::Answer, caller: Option<u32>) -> Result<()> {
    if let Err(error) = &result {
        eprintln!("{error:#}");
    }
    let result = result.map(|outcome| println!("{outcome}"));
    if result.is_ok() && answer.button == ui::OPEN_PANEL {
        if caller.is_some() {
            std::process::exit(OPEN_PANEL_EXIT as i32);
        }
        return startup::open_command();
    }
    result
}
/// The installed version, when this signed package can update it through the broker
/// on behalf of this user.
fn broker_update_possible(layout: &Layout, exe: &Path) -> Option<String> {
    let (me, elevated) = current_user().ok()?;
    let owner = fs::read_to_string(layout.install.join("owner.sid")).ok()?;
    let package = payload::read(exe).ok()?;
    (!elevated
        && owner.trim() == me
        && package.signed
        && update::available()
        && win::service_state(CONSOLE).ok()??.0 == SERVICE_RUNNING)
        .then(|| installed_version(layout))
}
fn installed_version(layout: &Layout) -> String {
    std::process::Command::new(layout.exe())
        .args(["setup", "version"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| ui::pick("текущей версии", "(version unknown)").into())
}
/// Run by the broker: accept signed updates from the owner until the service stops.
pub fn serve_updates(owner: &str) {
    match Layout::new() {
        Ok(layout) => update::serve(owner, &layout.install, super::service::native::stopping),
        Err(e) => tracing::warn!("Update pipe: {e:#}"),
    }
}
/// Run `args` with administrator rights. A failure to get them is told in a message box
/// when the run has a window of its own, and by the returned error alone when it has none.
fn elevate_then(args: &str, windowed: bool) -> Result<()> {
    if current_user()?.1 {
        return run(&args
            .split(' ')
            .skip(1)
            .map(str::to_owned)
            .collect::<Vec<_>>());
    }
    match win::run_elevated(args) {
        Ok(0) => Ok(()),
        Ok(OPEN_PANEL_EXIT) => startup::open_command(),
        Ok(code) => std::process::exit(code as i32),
        Err(e) => {
            if windowed {
                win::tell(title(), &format!("{e:#}"), true);
            }
            Err(e)
        }
    }
}
/// The command of the elevated run of an uninstall. A run with a window carries the owner's
/// answer; a run without one stays without one, so the exit code is all it says.
fn elevated_uninstall(gui: bool, remove_profile: bool) -> String {
    format!(
        "setup uninstall{}{}",
        if gui { " --gui --confirmed" } else { "" },
        if remove_profile {
            " --remove-profile"
        } else {
            ""
        }
    )
}
/// The driver files a release must carry, and the versions their INFs declare.
/// The driver versions in a setup package, for `setup verify`. CI builds its package
/// without drivers (`scripts/package.ps1 -WithoutDriver`), and verify says so; a package
/// with only some of the driver files is broken.
fn verify_driver_package(entries: &[payload::Entry]) -> Result<String> {
    if !entries.iter().any(|e| e.path.starts_with("drivers/")) {
        return Ok("не включён".into());
    }
    let mut versions = Vec::new();
    for spec in [&driver::DISPLAY, &driver::GAMEPAD] {
        let entry = |file: &str| {
            let path = format!("{}/{file}", spec.package_dir);
            entries
                .iter()
                .find(|e| e.path == path)
                .with_context(|| format!("The package has no {path}"))
        };
        for file in spec.files {
            entry(file)?;
        }
        let inf = std::str::from_utf8(&entry(spec.inf)?.data)?;
        let version = driver::package_version(inf)?.map(|part| part.to_string());
        versions.push(format!("{} {}", spec.receipt, version.join(".")));
    }
    Ok(versions.join(", "))
}
/// The Rustyshine Virtual Display adapter, for the hardware passport.
pub(crate) fn display_driver_status() -> driver::Status {
    driver::status(&driver::DISPLAY)
}
/// Called by the broker regularly: finish driver updates that the installer
/// deferred because a stream used the device.
pub(crate) fn apply_pending_drivers() -> Result<()> {
    let layout = Layout::new()?;
    for spec in [&driver::DISPLAY, &driver::GAMEPAD] {
        if let Some(outcome) = driver::apply_pending(spec, &layout.install)? {
            tracing::info!("{} {}: {}", spec.name, outcome.version, outcome.state);
        }
    }
    Ok(())
}
/// The question before an uninstall. Its check box removes the settings and pairings too.
fn uninstall_question() -> ui::Page {
    ui::Page::new(
        uninstall_title(),
        ui::pick(
            "Удалить Rustyshine с этого компьютера?",
            "Remove Rustyshine from this computer?",
        ),
    )
    .content(ui::pick(
        "Будут удалены службы Rustyshine, драйверы виртуального монитора и геймпадов, \
         ярлык в меню «Пуск», автозапуск и файлы программы. Moonlight больше не сможет \
         подключиться к этому компьютеру.",
        "This removes the Rustyshine services, the virtual display and gamepad drivers, \
         the Start menu shortcut, the startup entry and the program files. Moonlight will \
         no longer connect to this computer.",
    ))
    .check(
        ui::pick(
            "Удалить также настройки и сопряжения",
            "Also remove settings and pairings",
        ),
        false,
    )
    .button(ui::ACCEPT, ui::pick("Удалить", "Uninstall"))
    .button(ui::CANCEL, ui::cancel())
}
/// `setup uninstall [--gui] [--confirmed] [--remove-profile]`: with a window it asks
/// first, unless the elevated run carries the answer. Without `--gui` no window opens at
/// all: that is how a package manager removes the program (`QuietUninstallString`).
fn uninstall_command(args: &[String], gui: bool, caller: Option<u32>) -> Result<()> {
    let mut remove_profile = args.iter().any(|a| a == "--remove-profile");
    if gui && !args.iter().any(|a| a == "--confirmed") {
        let answer = ui::show(&uninstall_question());
        if answer.button != ui::ACCEPT {
            return Ok(());
        }
        remove_profile = answer.checked;
    }
    if !current_user()?.1 {
        elevate_then(&elevated_uninstall(gui, remove_profile), gui)?;
        if !gui {
            // The elevated run had no window and no console to say it in.
            println!(
                "{}",
                ui::pick("Rustyshine удалён", "Rustyshine uninstalled")
            );
        }
        return Ok(());
    }
    let initiator = win::Initiator::resolve(caller)?;
    if !gui {
        return finish(
            uninstall(&initiator, remove_profile),
            ui::Answer::default(),
            caller,
        );
    }
    let (result, answer) = with_window(
        uninstall_title(),
        ui::pick("Удаление Rustyshine", "Uninstalling Rustyshine"),
        ui::pick(
            "Rustyshine удалён не полностью",
            "Rustyshine was not removed completely",
        ),
        false,
        || uninstall(&initiator, remove_profile),
    );
    finish(result, answer, caller)
}
/// `rustyshine.exe setup install|uninstall [--gui] [--bind IPv4] [--port N] [--no-virtual-display] [--remove-profile]`
pub fn run(args: &[String]) -> Result<()> {
    let (args, caller) = match args {
        [rest @ .., flag, pid] if flag == "--caller-pid" => (rest, Some(pid.parse::<u32>()?)),
        _ => (args, None),
    };
    let gui = args.iter().any(|a| a == "--gui");
    let result = match args.first().map(String::as_str) {
        Some("install") => {
            let options = Options::parse(&args[1..])?;
            if !current_user()?.1 {
                ensure!(gui, "Run the setup as administrator");
                return elevate_then(&format!("setup {}", args.join(" ")), true);
            }
            let initiator = win::Initiator::resolve(caller)?;
            if !gui {
                return finish(install(&options, &initiator), ui::Answer::default(), caller);
            }
            let (result, answer) = with_window(
                title(),
                &say!(
                    "Установка Rustyshine {VERSION}",
                    "Installing Rustyshine {VERSION}"
                ),
                ui::pick("Установка не выполнена", "The installation failed"),
                true,
                || install(&options, &initiator),
            );
            return finish(result, answer, caller);
        }
        Some("uninstall") => return uninstall_command(args, gui, caller),
        Some("verify") => {
            let package = payload::read(&std::env::current_exe()?)?;
            ensure!(
                package.entries.iter().any(|e| e.path == "rustyshine.exe"),
                "The package has no rustyshine.exe"
            );
            let driver = verify_driver_package(&package.entries)?;
            Ok(format!(
                "Rustyshine {}: пакет проверен, файлов: {}, сборка {}, драйвер {driver}, {}",
                package.manifest.version,
                package.entries.len(),
                package.manifest.serial,
                if package.signed {
                    "подписан ключом выпуска"
                } else {
                    "без подписи: обновление только с правами администратора"
                }
            ))
        }
        Some("remove-sudovda") => {
            if !current_user()?.1 {
                ensure!(gui, "Run the command as administrator");
                return elevate_then("setup remove-sudovda --gui", true);
            }
            driver::remove_sudovda()?;
            Ok(ui::pick(
                "SudoVDA удалён: устройство, пакет драйвера и сертификат издателя.",
                "SudoVDA removed: the device, the driver package and the publisher certificate.",
            )
            .to_owned())
        }
        Some("protect-lifecycle") => {
            ensure!(current_user()?.1, "Administrator required");
            let layout = Layout::new()?;
            update::prepare_lifecycle(&layout.install)?;
            if args.get(1).is_some_and(|flag| flag == "--install") {
                win::check_reboot_queue(&layout.exe())?;
                for file in [layout.exe(), layout.install.join("owner.sid")] {
                    if file.try_exists()? {
                        win::verify_entry(&file)?;
                    }
                }
            }
            Ok(String::new())
        }
        Some("protect-service-data") => {
            ensure!(current_user()?.1, "Administrator required");
            let layout = Layout::new()?;
            let service = win::account_sid(ACCOUNT)?;
            protect_profile(&layout.store, &service)?;
            register_logs(&layout, &service)?;
            Ok(String::new())
        }
        Some("interactive-owner") => Ok(win::Initiator::resolve(caller)?.sid),
        Some("import-profile") => legacy_import(),
        Some("version") => Ok(VERSION.to_owned()),
        Some("apply") => apply(&args[1..]).map(|outcome| outcome.to_string()),
        Some("pack") => pack(&args[1..]),
        Some("keygen") => {
            let path = args.get(1).context("rustyshine setup keygen <file>")?;
            let public = update::keygen(Path::new(path))?;
            Ok(format!(
                "Ключ выпуска сохранён под DPAPI в {path}.\n\
                 Добавьте открытый ключ в src/platform/windows/setup/release-keys.txt:\n{public}"
            ))
        }
        _ => bail!(
            "rustyshine setup install [--bind IPv4] [--port 47989] [--no-virtual-display]\n\
             rustyshine setup uninstall [--remove-profile]\n\
             rustyshine setup verify\n\
             rustyshine setup pack --payload <file> --out <setup.exe> [--key <key>]\n\
             rustyshine setup keygen <file>"
        ),
    };
    match &result {
        Ok(message) => {
            println!("{message}");
            if gui {
                win::tell(title(), message, false);
            }
        }
        Err(e) => {
            eprintln!("{e:#}");
            if gui {
                win::tell(
                    title(),
                    &say!("Установка не выполнена.\n\n{e:#}", "Setup failed.\n\n{e:#}"),
                    true,
                );
            }
        }
    }
    result.map(|_| ())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> payload::Entry {
        payload::Entry {
            path: path.into(),
            sha256: [0; 32],
            data: Vec::new(),
        }
    }

    #[test]
    fn verify_names_a_package_without_drivers_and_refuses_a_partial_one() {
        let ci = [entry("rustyshine.exe")];
        assert_eq!(verify_driver_package(&ci).unwrap(), "не включён");
        let partial = [
            entry("rustyshine.exe"),
            entry("drivers/vdisplay/RustyshineVDisplay.inf"),
        ];
        let error = verify_driver_package(&partial).unwrap_err().to_string();
        assert!(error.contains("drivers/vdisplay/"), "{error}");
    }

    fn test_layout(dir: &Path) -> Layout {
        Layout {
            install: dir.into(),
            store: dir.join("profile"),
            owner: dir.join("owner"),
            logs_root: dir.join("logs"),
        }
    }

    #[test]
    fn busy_portable_profile_can_retry_under_the_reserved_owner() -> Result<()> {
        let install = tempfile::tempdir()?;
        let portable = tempfile::tempdir()?;
        let active = portable_lock(portable.path())?;
        reserve_owner(install.path(), "owner-a", false)?;
        fs::create_dir(install.path().join("profile"))?;
        assert!(portable_lock(portable.path()).is_err());
        fs::write(install.path().join("release-1.json"), b"failed")?;
        drop(active);
        assert!(reserve_owner(install.path(), "owner-b", false).is_err());
        reserve_owner(install.path(), "owner-a", false)?;
        let _retry = portable_lock(portable.path())?;
        Ok(())
    }

    #[test]
    fn legacy_update_keeps_driver_opt_out_and_treats_missing_choice_as_disabled() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(!display_enabled(true, None, dir.path(), true)?);
        assert!(display_enabled(true, None, dir.path(), false)?);
        let legacy = |id: &str, driver: Option<&str>| -> Result<()> {
            let mut value =
                json!({"id":id,"status":"installed","mode":"install","finished":"unix:1"});
            if let Some(driver) = driver {
                value["virtual_display"] = json!(driver);
            }
            fs::write(
                dir.path().join(format!("release-{id}.json")),
                serde_json::to_vec(&value)?,
            )?;
            Ok(())
        };
        legacy("1", Some("ready"))?;
        assert!(display_enabled(true, None, dir.path(), true)?);
        legacy("2", None)?;
        fs::write(dir.path().join("release-3.json"), br#"{"id":"3","status":"installed","mode":"update-without-uac","finished":"unix:3","virtual_display":"ready"}"#)?;
        assert!(!display_enabled(true, None, dir.path(), true)?);
        assert!(!display_enabled(false, Some(true), dir.path(), true)?);
        assert!(!display_enabled(true, Some(false), dir.path(), true)?);
        Ok(())
    }

    #[test]
    fn rollback_covers_partial_stop_and_final_verification() -> Result<()> {
        for before_writes in [true, false] {
            let dir = tempfile::tempdir()?;
            let layout = test_layout(dir.path());
            fs::create_dir(&layout.store)?;
            let backup = dir.path().join("backup");
            fs::create_dir(&backup)?;
            fs::write(layout.exe(), b"old")?;
            fs::write(backup.join("rustyshine.exe"), b"old")?;
            let old_id = uuid::Uuid::new_v4();
            fs::write(
                layout.store.join("trust.toml"),
                format!("unique_id = '{old_id}'"),
            )?;
            let entries = ["rustyshine.exe", "extra.txt"].map(|path| payload::Entry {
                path: path.into(),
                data: b"new".to_vec(),
                sha256: payload::sha256(b"new"),
            });
            let mut receipt = Receipt {
                path: dir.path().join("receipt"),
                data: Default::default(),
            };
            let active = std::cell::Cell::new([true, true]);
            let result = transaction(
                &mut receipt,
                |saved, _| {
                    active.set([true, false]);
                    ensure!(!before_writes, "Second service stop failed");
                    let (_, replaced) =
                        saved.insert((profile::RestartState::read(&layout.store)?, Vec::new()));
                    write_files(&layout, &entries, replaced, Duration::ZERO, || Ok(()))?;
                    fs::write(layout.store.join("trust.toml"), b"changed")?;
                    bail!("Final SCM verification failed")
                },
                |saved| {
                    assert_eq!(saved.is_none(), before_writes);
                    if let Some((saved, replaced)) = saved {
                        let saved_files = ["rustyshine.exe".into()];
                        restore_files(
                            &layout,
                            &backup,
                            &replaced,
                            &saved_files,
                            Duration::ZERO,
                            || Ok(()),
                        )?;
                        saved.restore(&layout.store)?;
                    }
                    active.set([true, true]);
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(active.get(), [true, true]);
            assert_eq!(fs::read(layout.exe())?, b"old");
            assert!(!dir.path().join("extra.txt").exists());
            assert_eq!(host_uuid(&layout.store)?, old_id.to_string());
            assert!(receipt.data.contains_key("rollback"));
        }
        Ok(())
    }

    #[test]
    fn rollback_skips_the_locked_path_that_failed_before_replacement() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let temp = tempfile::tempdir()?;
        let layout = test_layout(temp.path());
        let backup = temp.path().join("backup");
        fs::create_dir(&backup)?;
        let entries = ["rustyshine.exe", "locked.txt"].map(|path| payload::Entry {
            path: path.into(),
            data: b"new".to_vec(),
            sha256: payload::sha256(b"new"),
        });
        for entry in &entries {
            fs::write(layout.install.join(&entry.path), b"old")?;
            fs::write(backup.join(&entry.path), b"old")?;
        }
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(layout.install.join("locked.txt"))?;
        let locked = std::cell::Cell::new(Some(locked));
        let mut replaced = Vec::new();
        let keep = || Ok(());
        assert!(write_files(&layout, &entries, &mut replaced, Duration::ZERO, keep).is_err());
        assert_eq!(replaced.len(), 1);
        assert_eq!(fs::read(layout.exe())?, b"new");
        restore_files(
            &layout,
            &backup,
            &replaced,
            &["rustyshine.exe".into(), "locked.txt".into()],
            Duration::ZERO,
            keep,
        )?;
        assert_eq!(fs::read(layout.exe())?, b"old");
        assert_eq!(fs::read(layout.install.join("locked.txt"))?, b"old");

        // A program that starts in the middle of an update is stopped, and the file replaced.
        let release = || {
            locked.take();
            Ok(())
        };
        write_files(&layout, &entries, &mut Vec::new(), REPLACE_TIMEOUT, release)?;
        assert_eq!(fs::read(layout.install.join("locked.txt"))?, b"new");
        Ok(())
    }

    #[test]
    fn a_running_copy_of_the_replaced_program_is_ended() -> Result<()> {
        use std::process::{Command, Stdio};

        let temp = tempfile::tempdir()?;
        let layout = test_layout(temp.path());
        let shell = Path::new(&std::env::var_os("SystemRoot").context("SystemRoot")?)
            .join("System32")
            .join("cmd.exe");
        let run = |program: &Path| {
            fs::copy(&shell, program)?;
            // It reads commands until its input closes, which it does not here.
            Command::new(program)
                .args(["/q", "/k"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        let mut old = run(&layout.exe())?;
        fs::create_dir(temp.path().join("other"))?;
        let mut namesake = run(&temp.path().join("other").join("rustyshine.exe"))?;
        let entries = [payload::Entry {
            path: "rustyshine.exe".into(),
            data: b"new".to_vec(),
            sha256: payload::sha256(b"new"),
        }];
        let mut replaced = Vec::new();
        let keep = || Ok(());
        assert!(write_files(&layout, &entries, &mut replaced, Duration::ZERO, keep).is_err());
        assert!(old.try_wait()?.is_none());

        let release = || {
            win::end_processes(&layout.exe());
            Ok(())
        };
        write_files(&layout, &entries, &mut replaced, REPLACE_TIMEOUT, release)?;
        assert_eq!(fs::read(layout.exe())?, b"new");
        assert!(old.wait()?.code().is_some());
        // A program of the same name elsewhere is not ours to end.
        assert!(namesake.try_wait()?.is_none());
        namesake.kill()?;
        namesake.wait()?;
        Ok(())
    }

    #[test]
    fn pending_and_confirmed_listeners_and_unknown_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("network.json"), br#"{"pending":{"bind":"::","base":50001},"confirmed":{"bind":"0.0.0.0","base":50002}}"#)?;
        assert_eq!(
            listen_addresses(dir.path(), "x", false)?,
            ["127.0.0.1:50002".parse()?]
        );
        assert_eq!(
            listen_addresses(dir.path(), "x", true)?,
            ["127.0.0.1:50002".parse()?, "[::1]:50001".parse()?]
        );
        assert_eq!(
            listen_addresses(dir.path(), "x --bind 127.0.0.1", true)?,
            ["127.0.0.1:50002".parse()?, "127.0.0.1:50001".parse()?]
        );
        fs::write(dir.path().join("network.json"), br#"{"pending":{"bind":"fe80::ffff:ffee:ccdd:aa99","base":50001},"confirmed":{"bind":"127.0.0.1","base":50002}}"#)?;
        assert_eq!(
            listen_addresses(dir.path(), "x", true)?,
            ["127.0.0.1:50002".parse()?]
        );
        assert!(listen_addresses(dir.path(), "x --bind 192.0.2.27", true).is_err());
        assert!(require_idle(Err(anyhow::anyhow!("listener unavailable"))).is_err());
        assert!(
            require_idle(Ok(ServerInfo {
                uniqueid: "id".into(),
                state: "RUSTYSHINE_SERVER_BUSY".into(),
                suspended: None,
            }))
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn an_update_waits_for_a_device_that_just_left_and_not_for_a_stream() {
        use std::cell::Cell;
        let info = |state: &str, suspended| {
            Ok(ServerInfo {
                uniqueid: "id".into(),
                state: format!("RUSTYSHINE_SERVER_{state}"),
                suspended,
            })
        };
        assert_eq!(session(info("FREE", Some(false))).unwrap(), Session::Free);
        assert_eq!(session(info("BUSY", Some(true))).unwrap(), Session::Leaving);
        assert_eq!(
            session(info("BUSY", Some(false))).unwrap(),
            Session::Streaming
        );
        // A host before 1.9 does not say which: the update gives it the minute.
        assert_eq!(session(info("BUSY", None)).unwrap(), Session::Leaving);
        assert!(session(Err(anyhow::anyhow!("no answer"))).is_err());

        let short = Duration::from_millis(1);
        // The host lets the session go on the third look.
        let looks = Cell::new(0);
        let leaving = || {
            looks.set(looks.get() + 1);
            Ok(if looks.get() < 3 {
                Session::Leaving
            } else {
                Session::Free
            })
        };
        wait_idle(leaving, Duration::from_secs(30), short).unwrap();
        assert_eq!(looks.get(), 3);
        // A stream ends the wait at once, also one that began while the update waited.
        let looks = Cell::new(0);
        let returned = || {
            looks.set(looks.get() + 1);
            Ok(if looks.get() < 2 {
                Session::Leaving
            } else {
                Session::Streaming
            })
        };
        assert!(wait_idle(returned, Duration::from_secs(30), short).is_err());
        assert_eq!(looks.get(), 2);
        // A session that never goes away does not hold the update for ever.
        assert!(wait_idle(|| Ok(Session::Leaving), Duration::ZERO, short).is_err());
        // What the host could not say is an error of its own, not a stream.
        assert!(wait_idle(|| Err(anyhow::anyhow!("no answer")), short, short).is_err());
    }

    #[test]
    fn reinstall_survives_scheduled_removal_of_the_old_image() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("rustyshine.exe");
        fs::write(&exe, b"old")?;
        let mut pending = None;
        let later = retire_executable(
            &exe,
            |_| Err(std::io::Error::from_raw_os_error(32)),
            |path| {
                pending = Some(path.to_owned());
                Ok(())
            },
        )?;
        let old = pending.unwrap();
        assert_eq!(later.as_ref(), Some(&old));
        assert!(leftover_of_uninstall(
            &old.file_name().unwrap().to_string_lossy()
        ));
        assert_ne!(old, exe);
        fs::write(&exe, b"new")?;
        fs::remove_file(old)?;
        assert_eq!(fs::read(exe)?, b"new");
        Ok(())
    }

    #[test]
    fn an_uninstall_asked_without_a_window_gets_none_after_elevation() {
        // QuietUninstallString: a package manager must not be left waiting for a click.
        assert_eq!(elevated_uninstall(false, false), "setup uninstall");
        assert_eq!(
            elevated_uninstall(false, true),
            "setup uninstall --remove-profile"
        );
        // The window asked already; its elevated run carries the answer.
        assert_eq!(
            elevated_uninstall(true, true),
            "setup uninstall --gui --confirmed --remove-profile"
        );
    }

    #[test]
    fn an_uninstall_keeps_only_the_profile_it_was_asked_to_keep() -> Result<()> {
        for name in ["profile", "owner", "owner.sid", "virtual-display.json"] {
            assert!(kept(name, false), "{name}");
            assert!(!kept(name, true), "{name}");
        }
        for name in [
            "rustyshine.exe",
            "drivers",
            "docs",
            "release-1.json",
            "rollback-1",
        ] {
            assert!(!kept(name, false), "{name}");
        }
        // What a reinstall finds in the directory before Windows restarts.
        assert!(leftover_of_uninstall("staging"));
        assert!(leftover_of_uninstall("uninstalled-123.exe"));
        assert!(!leftover_of_uninstall("uninstalled-.exe"));
        assert!(!leftover_of_uninstall("uninstalled-x.exe"));
        assert!(!leftover_of_uninstall("profile"));
        // Files and folders go at once when nothing holds them.
        let dir = tempfile::tempdir()?;
        let tree = dir.path().join("drivers");
        fs::create_dir_all(tree.join("vdisplay"))?;
        fs::write(tree.join("vdisplay/driver.inf"), b"inf")?;
        let mut later = Vec::new();
        remove_tree(&tree, &mut later)?;
        remove_tree(&dir.path().join("missing"), &mut later)?;
        assert!(!tree.exists());
        assert!(later.is_empty());
        Ok(())
    }

    #[test]
    fn the_owner_may_start_and_stop_the_services_and_nothing_more() -> Result<()> {
        let owner = "S-1-5-21-1-2-3-1001";
        let sddl = win::service_sddl(owner)?;
        assert!(sddl.ends_with(&format!("(A;;CCLCSWRPWPLORC;;;{owner})")));
        // Windows' own entries for a new service stay as they were.
        assert!(
            sddl.starts_with("D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)")
        );
        assert!(win::service_sddl("S-1-5-21)(A;;GA;;;WD").is_err());
        assert!(win::service_sddl("Everyone").is_err());
        Ok(())
    }

    #[test]
    fn receipts_are_fallible_and_only_owned_previous_backups_are_pruned() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let layout = test_layout(dir.path());
        let mut receipt = Receipt {
            path: layout.install.clone(),
            data: Default::default(),
        };
        assert!(receipt.save().is_err());
        for id in ["1", "2", "3"] {
            let backup = layout.install.join(format!("rollback-{id}"));
            fs::create_dir(&backup)?;
            fs::write(backup.join("rustyshine.exe"), b"old")?;
            receipt.path = layout.install.join(format!("release-{id}.json"));
            receipt.set("id", id);
            receipt.set("backup_dir", backup.to_str().unwrap());
            receipt.set("backup_files", json!(["rustyshine.exe"]));
            receipt.set("status", "installed");
            receipt.save()?;
        }
        fs::write(layout.install.join("rollback-2/user-note"), b"keep")?;
        prune_rollbacks(&layout, "3")?;
        assert!(!layout.install.join("rollback-1").exists());
        assert!(layout.install.join("rollback-2/rustyshine.exe").is_file());
        assert!(layout.install.join("rollback-3/rustyshine.exe").is_file());
        Ok(())
    }

    #[test]
    fn listen_address_prefers_service_arguments_then_saved_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(
            listen_addresses(dir.path(), "x --network-service", false)?[0],
            "127.0.0.1:47989".parse()?
        );
        fs::write(
            dir.path().join("network.json"),
            br#"{"confirmed":{"bind":"127.0.0.2","base":48000}}"#,
        )?;
        assert_eq!(
            listen_addresses(dir.path(), "x --network-service --data-dir y", false)?[0],
            "127.0.0.2:48000".parse()?
        );
        assert_eq!(
            listen_addresses(
                dir.path(),
                "x --network-service --bind 0.0.0.0 --port 50000",
                false
            )?[0],
            "127.0.0.1:50000".parse()?
        );
        assert_eq!(
            listen_addresses(
                dir.path(),
                "x --network-service --bind :: --port 50000",
                false
            )?[0],
            "[::1]:50000".parse()?
        );
        Ok(())
    }

    #[test]
    fn listening_process_is_verified_on_ipv4_and_ipv6() -> Result<()> {
        use std::net::TcpListener;
        for interface in ["127.0.0.1", "::1"] {
            let listener = TcpListener::bind((interface, 0))?;
            let address = listener.local_addr()?;
            let client = TcpStream::connect(address)?;
            let (_server, client_address) = listener.accept()?;
            let pid = std::process::id();
            win::verify_tcp_peer(address, client_address, pid)?;
            assert!(win::verify_tcp_peer(address, client_address, pid.wrapping_add(1)).is_err());
            drop(client);
        }
        Ok(())
    }

    #[test]
    fn server_info_query_has_one_deadline() -> Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || -> Result<()> {
                let (mut stream, _) = listener.accept()?;
                // Reply framing is incomplete even though the socket has readable bytes.
                let mut request = [0; 128];
                stream.read_exact(&mut request[..4])?;
                stream.write_all(b"HTTP/1.1 200 OK\r\n")?;
                // A read returns when the client deadline closes its socket.
                stream.set_read_timeout(Some(Duration::from_secs(1)))?;
                while stream.read(&mut request)? != 0 {}
                Ok(())
            });
            let result = server_info(
                address,
                std::process::id(),
                Instant::now() + Duration::from_millis(150),
            );
            assert!(result.is_err());
            worker.join().expect("test GameStream listener")?;
            Ok(())
        })
    }

    #[test]
    #[ignore = "requires a disposable Windows lab with an installed Rustyshine network service"]
    fn installed_lab_readiness_uses_the_scm_process() -> Result<()> {
        let path = PathBuf::from(
            std::env::var_os("RUSTYSHINE_LAB_PROFILE")
                .context("RUSTYSHINE_LAB_PROFILE is required")?,
        );
        let expected = host_uuid(&path)?;
        let command = win::service_command(NETWORK)?.context("No test network service")?;
        let addresses = listen_addresses(&path, &command, false)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        require_idle(probe(&addresses, Some(&expected), deadline))
    }

    #[test]
    fn server_info_requires_a_rustyshine_reply() {
        let ok = "HTTP/1.1 200 OK\r\n\r\n<root><uniqueid>abc</uniqueid><state>RUSTYSHINE_SERVER_FREE</state></root>";
        let loopback = Ipv4Addr::LOCALHOST.into();
        assert_eq!(
            parse_server_info(ok, loopback).unwrap(),
            ServerInfo {
                uniqueid: "abc".into(),
                state: "RUSTYSHINE_SERVER_FREE".into(),
                suspended: None,
            }
        );
        assert!(
            parse_server_info(
                "HTTP/1.1 200 OK\r\n\r\n<state>SUNSHINE_SERVER_FREE</state>",
                loopback
            )
            .is_err()
        );
        assert!(parse_server_info("HTTP/1.1 404 Not Found\r\n\r\n", loopback).is_err());
        let public = "192.0.2.111".parse().unwrap();
        assert!(
            parse_server_info(ok, public).is_err(),
            "the old service hides public state"
        );
        let busy = ok.replace(
            "</root>",
            "<RustyshineLocalBusy>1</RustyshineLocalBusy></root>",
        );
        assert_eq!(
            parse_server_info(&busy, public).unwrap().state,
            "RUSTYSHINE_SERVER_BUSY"
        );
        assert!(require_idle(parse_server_info(&busy, public)).is_err());
        assert_eq!(parse_server_info(&busy, public).unwrap().suspended, None);
        let leaving = busy.replace(
            "</root>",
            "<RustyshineLocalSuspended>1</RustyshineLocalSuspended></root>",
        );
        assert_eq!(
            parse_server_info(&leaving, public).unwrap().suspended,
            Some(true)
        );
    }

    #[test]
    fn protected_dacl_lists_each_grant_with_inheritance() {
        assert_eq!(
            dacl(Some("BA"), &[("SY", FULL), ("S-1-5-80-1", MODIFY)]),
            "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;0x1301bf;;;S-1-5-80-1)"
        );
    }

    #[test]
    fn options_accept_the_startup_script_parameters() -> Result<()> {
        let o = Options::parse(&[
            "--gui".into(),
            "--bind".into(),
            "192.0.2.1".into(),
            "--port".into(),
            "48000".into(),
            "--no-virtual-display".into(),
        ])?;
        assert_eq!(o.network_args(), " --bind 192.0.2.1 --port 48000");
        assert!(!o.virtual_display);
        assert!(Options::parse(&["--port".into(), "80".into()]).is_err());
        Ok(())
    }
}
