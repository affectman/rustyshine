//! `rustyshine diagnostics`: one ZIP with what a developer needs to see a problem on
//! someone else's computer. It holds the logs of every Rustyshine process, the
//! settings, the hardware passport, the state of the running host and what Windows
//! recorded about the display driver.
//!
//! The archive is built from the lists in `sources`: a file that is not named there
//! is not opened. `MANIFEST.txt` inside tells the person who sends the archive what
//! it holds.
//!
//! An installed service keeps its logs and its profile away from its owner, so the
//! command asks for administrator rights the way Setup does. The elevated process
//! reads the owner's folder and writes the archive with the owner's access, not with
//! its own: both are places the owner controls.
// The reader of the VB-CABLE package tests itself against this writer.
pub(in crate::platform::windows) mod archive;
mod events;
mod manifest;
mod sources;
mod streams;

use super::{
    local_panel, pick, russian_interface, say,
    service::native::current_user,
    setup::{self, Elevation, Initiator, Layout},
};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use sources::Item;
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_LocalAppData};

/// The most the running host may answer one request with.
const ANSWER: u64 = 8 * 1024 * 1024;

/// The title of every window of the command.
fn title() -> &'static str {
    pick("Диагностика Rustyshine", "Rustyshine diagnostics")
}

/// The arguments of the command, shared with the host's `--help`.
macro_rules! usage {
    () => {
        "diagnostics [--output FOLDER] [--gui]"
    };
}
pub(in crate::platform::windows) use usage;

struct Request {
    /// Where the archive goes. The desktop of the person who asked, if not given.
    output: Option<PathBuf>,
    /// Started from the tray: ask for administrator rights and answer in windows.
    gui: bool,
    /// The process that asked for administrator rights, when this one has them.
    caller: Option<u32>,
}

impl Request {
    fn parse(args: &[String]) -> Result<Self> {
        let (args, caller) = match args {
            [rest @ .., flag, pid] if flag == "--caller-pid" => (rest, Some(pid.parse()?)),
            _ => (args, None),
        };
        let mut request = Self {
            output: None,
            gui: false,
            caller,
        };
        let mut options = args.iter();
        while let Some(option) = options.next() {
            match option.as_str() {
                "--gui" if !request.gui => request.gui = true,
                "--output" if request.output.is_none() => {
                    let folder = options.next().context("--output requires a folder")?;
                    // The elevated process starts in another folder.
                    request.output = Some(std::path::absolute(folder)?);
                }
                _ => bail!("rustyshine {}", usage!()),
            }
        }
        Ok(request)
    }

    /// The same request as a command line for the elevated process.
    fn command_line(&self) -> String {
        let mut line = String::from("diagnostics");
        if self.gui {
            line.push_str(" --gui");
        }
        if let Some(folder) = &self.output {
            line.push_str(" --output ");
            line.push_str(&quoted(folder));
        }
        line
    }
}

/// A path as one argument of a Windows command line. A backslash before the closing
/// quote would escape it, so the ones at the end are doubled.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trailing = text.chars().rev().take_while(|c| *c == '\\').count();
    format!("\"{text}{}\"", "\\".repeat(trailing))
}

/// The folders of the person who asked.
struct Folders {
    /// `%LOCALAPPDATA%\Rustyshine`.
    local: PathBuf,
    desktop: PathBuf,
}

/// The person who asked for the archive. An elevated collector may be another
/// account, and it reaches the folders of that person with their access.
struct Owner(Option<Initiator>);

impl Owner {
    fn resolve(elevated: bool, caller: Option<u32>, notes: &mut Vec<String>) -> Self {
        if !elevated {
            return Self(None);
        }
        // With UAC switched off there is no unelevated person to find: the
        // administrator asked for the archive themselves.
        Self(
            Initiator::resolve(caller)
                .inspect_err(|error| {
                    notes.push(say!(
                        "Папки владельца прочитаны от имени администратора: {error:#}.",
                        "The owner's folders were read as the administrator: {error:#}."
                    ));
                })
                .ok(),
        )
    }

    fn act<T>(&self, work: impl FnOnce(&Folders) -> Result<T>) -> Result<T> {
        match &self.0 {
            Some(initiator) => initiator.impersonate(|| {
                work(&Folders {
                    local: initiator.folder(&FOLDERID_LocalAppData)?.join("Rustyshine"),
                    desktop: initiator.folder(&FOLDERID_Desktop)?,
                })
            }),
            None => work(&Folders {
                local: dirs::data_local_dir()
                    .context("LocalAppData")?
                    .join("Rustyshine"),
                desktop: dirs::desktop_dir().context("Desktop")?,
            }),
        }
    }
}

/// A finished archive.
struct Saved {
    path: PathBuf,
    notes: Vec<String>,
    /// An installed service was not read: the command had no administrator rights.
    partial: bool,
}

impl Saved {
    fn message(&self) -> String {
        let mut text = say!(
            "Архив диагностики сохранён:\n{}\n\n\
             Отправьте этот файл разработчику вместе с описанием: что случилось, \
             во сколько и как это повторить.\n\n\
             Что в архиве и чего в нём нет, написано в файле MANIFEST.txt внутри.",
            "The diagnostics archive is saved:\n{}\n\n\
             Send this file to the developer with a description: what happened, \
             at what time and how to make it happen again.\n\n\
             MANIFEST.txt inside says what the archive holds and what it leaves out.",
            self.path.display()
        );
        if self.partial {
            text.push_str(pick(
                "\n\nПрава администратора не получены: журналы служб и настройки \
                 установленного хоста в архив не попали.",
                "\n\nAdministrator rights were not granted: the service logs and the \
                 settings of the installed host are not in the archive.",
            ));
        }
        text
    }
}

/// `rustyshine diagnostics [--output FOLDER] [--gui]`
pub fn run(args: &[String]) -> Result<()> {
    let request = Request::parse(args)?;
    let result = produce(&request);
    match &result {
        Ok(saved) => {
            for note in &saved.notes {
                eprintln!("- {note}");
            }
            println!("{}", saved.path.display());
            if request.gui {
                setup::tell(title(), &saved.message(), false);
                reveal(&saved.path);
            }
        }
        Err(error) if request.gui => setup::tell(
            title(),
            &say!(
                "Архив диагностики не собран.\n\n{error:#}",
                "The diagnostics archive was not collected.\n\n{error:#}"
            ),
            true,
        ),
        Err(_) => {}
    }
    result.map(|_| ())
}

/// Show the archive selected in its folder.
fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    // Explorer reads its own syntax here, not the quoting of an argument list.
    let shown = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
    if let Err(error) = shown {
        eprintln!("Explorer did not start: {error}");
    }
}

fn produce(request: &Request) -> Result<Saved> {
    let elevated = current_user()
        .map_err(|code| std::io::Error::from_raw_os_error(code as i32))
        .context("Process token")?
        .1;
    let layout = Layout::new()?;
    let installed = layout.exe().is_file();
    let mut notes = Vec::new();
    if installed && !elevated {
        // The elevated process does the whole job and answers the person itself.
        // Without it the archive still holds what the owner can read.
        if request.gui {
            match setup::elevate(&request.command_line()) {
                Ok(Elevation::Finished(code)) => std::process::exit(code as i32),
                Ok(Elevation::Declined) => {}
                Err(error) => notes.push(format!("{error:#}.")),
            }
        }
        notes.push(
            pick(
                "Без прав администратора журналы служб Rustyshine и настройки установленного \
                 хоста не читаются. Полный архив собирает пункт «Собрать диагностику…» в меню \
                 значка Rustyshine или эта команда в консоли администратора.",
                "Without administrator rights the logs of the Rustyshine services and the \
                 settings of the installed host cannot be read. The full archive comes from \
                 Collect diagnostics… in the menu of the Rustyshine icon, or from this command \
                 in an administrator console.",
            )
            .to_owned(),
        );
    }
    println!(
        "{}",
        say!(
            "Rustyshine {}: собираю диагностику…",
            "Rustyshine {}: collecting diagnostics…",
            setup::VERSION
        )
    );
    let owner = Owner::resolve(elevated, request.caller, &mut notes);
    let clock = manifest::Clock::now();
    let mut items = Vec::new();
    let links = owner
        .act(|folders| {
            let files = sources::owner_files(&folders.local, &mut notes);
            items.extend(files.items);
            Ok(files.links)
        })
        .unwrap_or_else(|error| {
            notes.push(say!(
                "Папка владельца не прочитана: {error:#}.",
                "The owner's folder was not read: {error:#}."
            ));
            Vec::new()
        });
    if installed {
        items.extend(sources::service_files(
            &layout.install,
            &layout.store,
            &layout.logs_root,
            elevated,
            &mut notes,
        ));
    }
    let host = ask_host(&links, &mut items);
    let mut system = host.system.clone();
    if host.streaming {
        // Reading the hardware opens encoder sessions; the host has answered for it.
        notes.push(
            pick(
                "Идёт трансляция: кодировщики заново не опрашивались, паспорт компьютера — \
                 в host/hardware.json.",
                "A stream is running: the encoders were not probed again, the hardware \
                 passport is in host/hardware.json.",
            )
            .to_owned(),
        );
    } else {
        system = read_computer(&mut items).or(system);
    }
    for excerpt in &events::EXCERPTS {
        match excerpt.read() {
            Ok(text) => items.push(Item::made(excerpt.file, text.into_bytes())),
            Err(error) => notes.push(format!("{}: {error:#}.", excerpt.file)),
        }
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    // What the timelines say at a glance, for whoever opens the archive.
    notes.extend(manifest::stream_notes(
        &streams::short_streams(&items),
        russian_interface(),
    ));
    notes.extend(manifest::uneven_notes(
        &streams::uneven_streams(&items),
        russian_interface(),
    ));
    let facts = manifest::Facts {
        version: setup::VERSION,
        executable: std::env::current_exe()
            .map(|exe| exe.display().to_string())
            .unwrap_or_default(),
        computer: std::env::var("COMPUTERNAME").unwrap_or_default(),
        system,
        installation: if installed {
            say!(
                "служба Windows, {}",
                "Windows service, {}",
                layout.install.display()
            )
        } else {
            pick(
                "обычный запуск, без установки службы",
                "a plain program, no service installed",
            )
            .to_owned()
        },
        rights: if elevated {
            pick("администратор", "administrator")
        } else {
            pick("без прав администратора", "no administrator rights")
        },
        services: if installed { services() } else { Vec::new() },
        host: host.answer,
    };
    let manifest = manifest::text(&facts, &clock, &items, &notes, russian_interface());
    let mut archive = archive::Archive::new(clock.stamp());
    archive.add("MANIFEST.txt", manifest.as_bytes())?;
    for item in &items {
        archive.add(&item.name, &item.data)?;
    }
    let bytes = archive.finish()?;
    let name = format!("Rustyshine-diagnostics-{}.zip", clock.file_stamp());
    let path = owner.act(|folders| {
        save(
            request.output.as_deref().unwrap_or(&folders.desktop),
            &name,
            &bytes,
        )
    })?;
    Ok(Saved {
        path,
        notes,
        partial: installed && !elevated,
    })
}

/// What the running host said about itself.
struct HostAnswer {
    /// A line for the manifest.
    answer: String,
    streaming: bool,
    /// The system line of its hardware passport.
    system: Option<String>,
}

/// Ask the running host for its state and its hardware passport, the way the panel
/// does. The first owner link that is answered wins: one of a host that has gone
/// refuses the connection.
fn ask_host(links: &[String], items: &mut Vec<Item>) -> HostAnswer {
    let mut asked = None;
    for link in links {
        let Some((port, key)) = local_panel::endpoint(link) else {
            continue;
        };
        asked = Some(port);
        let read = |path, wait| {
            let body = local_panel::get(port, &key, path, ANSWER, Duration::from_secs(wait))?;
            serde_json::from_str::<Value>(&body).ok()
        };
        let Some(mut state) = read("/state", 10) else {
            continue;
        };
        if let Some(settings) = state.get_mut("settings") {
            sources::hide_game_arguments(settings);
        }
        // The token the panel sends its changes with: a reader has no use for it.
        if let Some(fields) = state.as_object_mut() {
            fields.remove("token");
        }
        let status = host_status(&state, russian_interface());
        let answer = say!(
            "отвечает на 127.0.0.1:{port}, состояние «{status}»",
            "answers on 127.0.0.1:{port}, state \"{status}\""
        );
        let streaming = state["session"]["active"] == true;
        items.push(Item::made("host/state.json", pretty(&state)));
        // The passport goes through the capture process of a service and may take longer.
        let hardware = read("/hardware", 20);
        let system = hardware
            .as_ref()
            .and_then(|hardware| system_line(&hardware["report"]["system"]));
        if let Some(hardware) = hardware {
            items.push(Item::made("host/hardware.json", pretty(&hardware)));
        }
        return HostAnswer {
            answer,
            streaming,
            system,
        };
    }
    HostAnswer {
        answer: match asked {
            // The panel of a service runs in the session of its owner at the computer.
            Some(port) => say!(
                "панель владельца на 127.0.0.1:{port} не отвечает: хост не запущен \
                 или его владелец не вошёл в Windows за этим компьютером",
                "the owner's panel on 127.0.0.1:{port} does not answer: the host is not \
                 running, or its owner has not signed in to Windows at this computer"
            ),
            None => pick(
                "не спрошен: в папке владельца нет ссылки на панель",
                "not asked: the owner's folder holds no link to the panel",
            )
            .to_owned(),
        },
        streaming: false,
        system: None,
    }
}

/// The state of the host in the language of the windows. The host sends it as Russian
/// text (`status`) and as data (`host_status`): an English manifest reads the data the
/// way the panel shows it.
fn host_status(state: &Value, russian: bool) -> String {
    if !russian
        && let Ok(status) =
            serde_json::from_value::<crate::host::HostStatus>(state["host_status"].clone())
    {
        return status.english();
    }
    match state["status"].as_str() {
        Some(status) => status.to_owned(),
        None if russian => "состояние неизвестно".to_owned(),
        None => "state unknown".to_owned(),
    }
}

fn pretty(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap_or_default()
}

/// "Windows 11 24H2, build 26100.2314" from the system part of a hardware passport.
fn system_line(system: &Value) -> Option<String> {
    let os = system["os"].as_str().filter(|os| !os.is_empty())?;
    Some(match system["build"].as_str() {
        Some(build) if !build.is_empty() => say!("{os}, сборка {build}", "{os}, build {build}"),
        _ => os.to_owned(),
    })
}

/// The hardware passport and the capabilities as this command reads them itself,
/// whether a host is running or not. Returns the system line of the passport.
fn read_computer(items: &mut Vec<Item>) -> Option<String> {
    let report = super::hardware::read_hardware();
    let system = serde_json::to_value(&report.system)
        .ok()
        .and_then(|system| system_line(&system));
    items.push(Item::made("local/hardware.json", pretty(&report)));
    items.push(Item::made(
        "local/capabilities.json",
        pretty(&super::read_capabilities()),
    ));
    system
}

/// The two services of an installation and what the service manager says of them.
fn services() -> Vec<String> {
    [setup::CONSOLE, setup::NETWORK]
        .iter()
        .map(|name| match setup::service_state(name) {
            Ok(Some((state, process))) => format!("{name} — {}", state_name(state, process)),
            Ok(None) => say!("{name} — не установлена", "{name} — not installed"),
            Err(error) => format!("{name} — {error:#}"),
        })
        .collect()
}

fn state_name(state: u32, process: u32) -> String {
    use windows_sys::Win32::System::Services::{
        SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    };
    match state {
        SERVICE_RUNNING => say!("работает (PID {process})", "running (PID {process})"),
        SERVICE_STOPPED => pick("остановлена", "stopped").to_owned(),
        SERVICE_START_PENDING => pick("запускается", "starting").to_owned(),
        SERVICE_STOP_PENDING => pick("останавливается", "stopping").to_owned(),
        other => say!("состояние {other}", "state {other}"),
    }
}

/// Write the archive as a new file. A second archive of the same second gets a number.
fn save(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(folder)
        .with_context(|| format!("Folder {} is not accessible", folder.display()))?;
    let stem = name.strip_suffix(".zip").unwrap_or(name);
    for attempt in 0..10 {
        let path = folder.join(if attempt == 0 {
            name.to_owned()
        } else {
            format!("{stem}-{attempt}.zip")
        });
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .with_context(|| format!("Archive {} was not written", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Archive {} was not created", path.display()));
            }
        }
    }
    bail!(
        "Folder {} already has archives from this second",
        folder.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(line: &[&str]) -> Vec<String> {
        line.iter().map(|&argument| argument.to_owned()).collect()
    }

    #[test]
    fn the_request_survives_the_trip_to_the_elevated_process() -> Result<()> {
        let plain = Request::parse(&[])?;
        assert!(!plain.gui && plain.output.is_none() && plain.caller.is_none());
        assert_eq!(plain.command_line(), "diagnostics");

        let tray = Request::parse(&arguments(&["--gui"]))?;
        assert_eq!(tray.command_line(), "diagnostics --gui");
        // What the elevated process is started with: the caller comes last.
        let elevated = Request::parse(&arguments(&["--gui", "--caller-pid", "4242"]))?;
        assert!(elevated.gui);
        assert_eq!(elevated.caller, Some(4242));

        let folder = Request::parse(&arguments(&["--output", r"D:\Reports\My reports\"]))?;
        assert_eq!(
            folder.command_line(),
            r#"diagnostics --output "D:\Reports\My reports\\""#
        );
        for wrong in [
            &["--verbose"][..],
            &["--gui", "--gui"],
            &["--output"],
            &["--caller-pid", "me"],
        ] {
            assert!(Request::parse(&arguments(wrong)).is_err(), "{wrong:?}");
        }
        Ok(())
    }

    #[test]
    fn a_relative_folder_is_made_absolute_before_elevation() -> Result<()> {
        let request = Request::parse(&arguments(&["--output", "reports"]))?;
        assert_eq!(
            request.output.as_deref(),
            Some(std::env::current_dir()?.join("reports").as_path())
        );
        Ok(())
    }

    #[test]
    fn archives_of_the_same_second_do_not_replace_each_other() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("new folder");
        let name = "Rustyshine-diagnostics-20261205-143012.zip";
        let first = save(&folder, name, b"first")?;
        let second = save(&folder, name, b"second")?;
        assert_eq!(first, folder.join(name));
        assert_eq!(
            second,
            folder.join("Rustyshine-diagnostics-20261205-143012-1.zip")
        );
        assert_eq!(std::fs::read(first)?, b"first");
        assert_eq!(std::fs::read(second)?, b"second");
        Ok(())
    }

    #[test]
    fn the_system_line_comes_from_a_passport() {
        let system = serde_json::json!({"os": "Windows 11 24H2", "build": "26100.2314"});
        assert_eq!(
            system_line(&system),
            Some(say!(
                "Windows 11 24H2, сборка 26100.2314",
                "Windows 11 24H2, build 26100.2314"
            ))
        );
        assert_eq!(
            system_line(&serde_json::json!({"os": "Windows 11", "build": ""})).as_deref(),
            Some("Windows 11")
        );
        assert_eq!(system_line(&serde_json::json!({"os": ""})), None);
        assert_eq!(system_line(&Value::Null), None);
    }

    #[test]
    fn the_state_of_the_host_reads_in_the_language_of_the_windows() {
        let state = serde_json::json!({
            "status": "Соединение прервано. Ожидание клиента до 60 секунд",
            "host_status": {"kind": "reconnecting"},
        });
        assert_eq!(
            host_status(&state, true),
            "Соединение прервано. Ожидание клиента до 60 секунд"
        );
        assert_eq!(
            host_status(&state, false),
            "Disconnected. Waiting up to 60 seconds for the client"
        );
        // A host older than the structured status, or one this build does not know,
        // is quoted as it said it.
        let older = serde_json::json!({"status": "Ожидание подключения"});
        assert_eq!(host_status(&older, false), "Ожидание подключения");
        let newer = serde_json::json!({"status": "x", "host_status": {"kind": "sleeping"}});
        assert_eq!(host_status(&newer, false), "x");
        assert_eq!(host_status(&Value::Null, false), "state unknown");
        assert_eq!(host_status(&Value::Null, true), "состояние неизвестно");
    }

    #[test]
    fn a_host_that_is_not_running_is_reported_and_not_waited_for() {
        let mut items = Vec::new();
        // A link of a host that has gone, and text that is no link at all.
        let links = [
            "http://127.0.0.1:1/#access=stale".to_owned(),
            "not a link".to_owned(),
        ];
        let host = ask_host(&links, &mut items);
        assert!(
            host.answer.starts_with(pick(
                "панель владельца на 127.0.0.1:1 не отвечает",
                "the owner's panel on 127.0.0.1:1 does not answer"
            )),
            "{}",
            host.answer
        );
        assert!(!host.streaming && host.system.is_none() && items.is_empty());
        // No link: nobody to ask.
        let host = ask_host(&[], &mut items);
        assert!(
            host.answer.starts_with(pick("не спрошен", "not asked")),
            "{}",
            host.answer
        );
    }

    /// A panel that answers like a host, behind a link of a host that has gone.
    #[test]
    fn the_host_is_asked_like_the_panel_asks() -> Result<()> {
        use std::net::Ipv4Addr;
        use std::sync::{Arc, atomic::AtomicBool};
        let dir = tempfile::tempdir()?;
        let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let listener = crate::panel::PanelListener::bind(Ipv4Addr::LOCALHOST, port, None)?;
        let stop = Arc::new(AtomicBool::new(false));
        let server = std::thread::spawn({
            let stop = stop.clone();
            let dir = dir.path().to_owned();
            move || {
                crate::panel::PanelHttp::for_test(&dir, port).run(
                    listener,
                    stop,
                    |path, _| match path {
                        "/state" => Ok(serde_json::json!({
                            "status": "Трансляция 2560×1440 · 120 FPS · Hevc",
                            "host_status": {
                                "kind": "streaming", "width": 2560, "height": 1440,
                                "fps": 120, "codec": "Hevc",
                            },
                            "session": {"active": true},
                            "settings": {"games": [{"name": "Game", "args": ["-token", "abc"]}]},
                        })),
                        "/hardware" => Ok(serde_json::json!({
                            "report": {"system": {"os": "Windows 11 24H2", "build": "26100.1"}},
                        })),
                        _ => anyhow::bail!("unexpected {path}"),
                    },
                    |_| {},
                )
            }
        });
        let mut items = Vec::new();
        let links = [
            "http://127.0.0.1:1/#access=stale".to_owned(),
            format!("http://127.0.0.1:{port}/#access=owner"),
        ];
        let host = ask_host(&links, &mut items);
        stop.store(true, std::sync::atomic::Ordering::Release);
        server.join().unwrap();
        // The state in the language of the windows, as the panel shows it.
        assert_eq!(
            host.answer,
            say!(
                "отвечает на 127.0.0.1:{port}, состояние «Трансляция 2560×1440 · 120 FPS · Hevc»",
                "answers on 127.0.0.1:{port}, state \"Streaming 2560×1440 · 120 FPS · Hevc\""
            )
        );
        assert!(host.streaming);
        assert_eq!(
            host.system,
            Some(say!(
                "Windows 11 24H2, сборка 26100.1",
                "Windows 11 24H2, build 26100.1"
            ))
        );
        let names: Vec<_> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["host/state.json", "host/hardware.json"]);
        let state = String::from_utf8(items[0].data.clone())?;
        assert!(
            state.contains("<hidden>") && !state.contains("abc"),
            "{state}"
        );
        // The test panel sends its change token `csrf` with the state, as the real one does.
        assert!(
            !state.contains("token") && !state.contains("csrf"),
            "{state}"
        );
        Ok(())
    }
}
