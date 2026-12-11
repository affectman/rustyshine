//! What a diagnostics archive may hold. Every file is named here: one that is not on
//! these lists is never opened, so the host key, the trusted devices and the keys of
//! the panel cannot reach an archive by accident.
use super::archive::is_entry_name;
use crate::{
    host::{client_reports, stream_timeline},
    trace_log,
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

/// The settings of a profile folder, by exact name. `host-key.pem`, `trust.toml`,
/// `panel-access.json` and the owner links live next to them and are not here.
const PROFILE_FILES: [&str; 4] = [
    "settings.json",
    "devices.json",
    "network.json",
    "hardware-test.json",
];
/// The owner links of a profile folder: the host of a service and the host started by
/// its owner. They are read to ask the running host for its state, and never stored.
const OWNER_LINKS: [&str; 2] = ["service-panel-url", "panel-url"];
/// The journals of what a stream changed: the displays and the audio outputs.
const JOURNALS: [(&str, &str); 2] = [
    ("display-state", "state/display"),
    ("audio-state", "state/audio"),
];

/// The most that is read of one settings file or journal.
const JSON_LIMIT: u64 = 4 * 1024 * 1024;
/// The most that is read of one log: its end. A log is rotated at half of this.
const LOG_LIMIT: u64 = 8 * 1024 * 1024;
/// The most log text one folder gives, newest files first.
const LOG_BUDGET: u64 = 48 * 1024 * 1024;
const LOG_FILES: usize = 400;
const JOURNAL_FILES: usize = 16;
const RECEIPTS: usize = 5;

/// One file of the archive.
pub(super) struct Item {
    pub name: String,
    pub data: Vec<u8>,
    pub modified: Option<SystemTime>,
}

impl Item {
    /// A file this command produced itself.
    pub(super) fn made(name: &str, data: Vec<u8>) -> Self {
        Self {
            name: name.to_owned(),
            data,
            modified: Some(SystemTime::now()),
        }
    }
}

/// What is read from the folder of the person who asked, `%LOCALAPPDATA%\Rustyshine`.
pub(super) struct OwnerFiles {
    pub items: Vec<Item>,
    /// Owner links to ask the running host with.
    pub links: Vec<String>,
}

pub(super) fn owner_files(local: &Path, notes: &mut Vec<String>) -> OwnerFiles {
    let owner_logs = local.join(trace_log::OWNER_LOGS);
    let mut items = logs(&owner_logs, "logs/owner", notes);
    items.extend(reports(&owner_logs, "client-reports/owner"));
    items.extend(timelines(&owner_logs, "timelines/owner"));
    items.extend(profile(local, "profile-owner", notes));
    for (folder, prefix) in JOURNALS {
        items.extend(journals(&local.join(folder), prefix, notes));
    }
    let links = OWNER_LINKS
        .iter()
        .filter_map(|name| read_plain(&local.join(name), 1024).ok())
        .filter_map(|file| String::from_utf8(file.data).ok())
        .collect();
    OwnerFiles { items, links }
}

/// What an installed service keeps: the receipts of Setup anyone may read, and the
/// logs and the profile only an administrator may.
pub(super) fn service_files(
    install: &Path,
    store: &Path,
    logs_root: &Path,
    administrator: bool,
    notes: &mut Vec<String>,
) -> Vec<Item> {
    let mut items = receipts(install, notes);
    if administrator {
        let logs_root = logs_root.join(trace_log::SERVICE_LOGS);
        for (folder, prefix) in [
            (trace_log::SYSTEM_LOGS, "logs/system"),
            (trace_log::NETWORK_LOGS, "logs/network"),
        ] {
            items.extend(logs(&logs_root.join(folder), prefix, notes));
        }
        // The network service takes the reports of the devices.
        items.extend(reports(
            &logs_root.join(trace_log::NETWORK_LOGS),
            "client-reports/network",
        ));
        // And it keeps the timeline of every stream.
        items.extend(timelines(
            &logs_root.join(trace_log::NETWORK_LOGS),
            "timelines/network",
        ));
        items.extend(profile(store, "profile-service", notes));
    }
    items
}

struct Plain {
    data: Vec<u8>,
    modified: Option<SystemTime>,
    /// The file was longer than the limit: `data` is its end.
    cut: bool,
}

/// Read a regular file, or its last `limit` bytes. A link is refused: what it points
/// to is not on the lists of this module.
fn read_plain(path: &Path, limit: u64) -> io::Result<Plain> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("not a regular file"));
    }
    let cut = info.len() > limit;
    if cut {
        file.seek(SeekFrom::Start(info.len() - limit))?;
    }
    let mut data = Vec::with_capacity(info.len().min(limit) as usize);
    file.take(limit).read_to_end(&mut data)?;
    Ok(Plain {
        data,
        modified: info.modified().ok(),
        cut,
    })
}

/// The entries of a real folder. A link in its place is refused: it leads anywhere.
fn entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    use std::os::windows::fs::MetadataExt;
    let info = fs::symlink_metadata(dir)?;
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("not a regular folder"));
    }
    fs::read_dir(dir)?.collect()
}

/// A missing file is not news: a host started by its owner has no service logs, and
/// an installed one has no profile next to its owner. Anything else is.
fn note(notes: &mut Vec<String>, what: &str, error: &io::Error) {
    if error.kind() != io::ErrorKind::NotFound {
        notes.push(format!("{what}: {error}"));
    }
}

struct Found {
    name: String,
    path: PathBuf,
    modified: Option<SystemTime>,
    length: u64,
}

/// The regular files of a folder whose names pass `wanted`, newest first.
fn newest(
    dir: &Path,
    what: &str,
    wanted: impl Fn(&str) -> bool,
    notes: &mut Vec<String>,
) -> Vec<Found> {
    let entries = match entries(dir) {
        Ok(entries) => entries,
        Err(error) => {
            note(notes, what, &error);
            return Vec::new();
        }
    };
    let mut found: Vec<Found> = entries
        .into_iter()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let info = entry.metadata().ok()?;
            (info.is_file() && is_entry_name(&name) && wanted(&name)).then(|| Found {
                name,
                path: entry.path(),
                modified: info.modified().ok(),
                length: info.len(),
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    found
}

/// The logs of one folder. When a folder outgrew the archive, its oldest files stay
/// behind and a note says so.
fn logs(dir: &Path, prefix: &str, notes: &mut Vec<String>) -> Vec<Item> {
    logs_matching(dir, prefix, trace_log::is_log, notes)
}

/// The session reports devices sent, kept in a log folder. A folder that cannot be read
/// was already noted for its logs.
fn reports(dir: &Path, prefix: &str) -> Vec<Item> {
    logs_matching(dir, prefix, client_reports::is_report, &mut Vec::new())
}

/// The timelines of the streams that ended, kept beside the session reports.
fn timelines(dir: &Path, prefix: &str) -> Vec<Item> {
    logs_matching(dir, prefix, stream_timeline::is_timeline, &mut Vec::new())
}

fn logs_matching(
    dir: &Path,
    prefix: &str,
    wanted: fn(&str) -> bool,
    notes: &mut Vec<String>,
) -> Vec<Item> {
    let found = newest(dir, prefix, wanted, notes);
    let total = found.len();
    let mut budget = LOG_BUDGET;
    let mut items = Vec::new();
    for file in found.into_iter().take(LOG_FILES) {
        if file.length.min(LOG_LIMIT) > budget {
            break;
        }
        match read_plain(&file.path, LOG_LIMIT) {
            Ok(plain) => {
                budget = budget.saturating_sub(plain.data.len() as u64);
                items.push(Item {
                    name: format!("{prefix}/{}", file.name),
                    data: scrub(whole_lines(plain.data, plain.cut)),
                    modified: plain.modified,
                });
            }
            Err(error) => note(notes, &format!("{prefix}/{}", file.name), &error),
        }
    }
    if items.len() < total {
        notes.push(crate::platform::windows::say!(
            "{prefix}: в архиве {} из {total} файлов журнала, самые новые.",
            "{prefix}: the archive holds the newest {} of {total} log files.",
            items.len()
        ));
    }
    items
}

/// The end of a long log starts in the middle of a line: drop that line.
fn whole_lines(mut data: Vec<u8>, cut: bool) -> Vec<u8> {
    if cut && let Some(end) = data.iter().position(|&byte| byte == b'\n') {
        data.drain(..=end);
    }
    data
}

/// Blank what follows `access=`: the key of an owner link, should one ever be logged.
/// The length of the text stays, so this never moves the end of a log.
pub(super) fn scrub(mut text: Vec<u8>) -> Vec<u8> {
    const MARK: &[u8] = b"access=";
    let mut at = 0;
    while let Some(found) = text[at..]
        .windows(MARK.len())
        .position(|window| window == MARK)
    {
        let start = at + found + MARK.len();
        let length = text[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'-')
            .count();
        text[start..start + length].fill(b'*');
        at = start + length;
    }
    text
}

fn profile(dir: &Path, prefix: &str, notes: &mut Vec<String>) -> Vec<Item> {
    let mut items = Vec::new();
    for name in PROFILE_FILES {
        let item = format!("{prefix}/{name}");
        match read_plain(&dir.join(name), JSON_LIMIT) {
            Ok(plain) => items.push(Item {
                data: if name == "settings.json" {
                    without_game_arguments(plain.data)
                } else {
                    plain.data
                },
                name: item,
                modified: plain.modified,
            }),
            Err(error) => note(notes, &item, &error),
        }
    }
    items
}

/// `settings.json` with the launch arguments of games hidden. A file that is not JSON
/// goes in as it is: being unreadable is then what the archive has to show.
fn without_game_arguments(data: Vec<u8>) -> Vec<u8> {
    let Ok(mut settings) = serde_json::from_slice::<Value>(&data) else {
        return data;
    };
    hide_game_arguments(&mut settings);
    serde_json::to_vec_pretty(&settings).unwrap_or(data)
}

/// Launch arguments can carry an account name or a token. The archive keeps how many
/// a game has, not what they say.
pub(super) fn hide_game_arguments(settings: &mut Value) {
    let games = settings.get_mut("games").and_then(Value::as_array_mut);
    for game in games.into_iter().flatten() {
        let arguments = game.get_mut("args").and_then(Value::as_array_mut);
        for argument in arguments.into_iter().flatten() {
            *argument = Value::String("<hidden>".into());
        }
    }
}

fn journals(dir: &Path, prefix: &str, notes: &mut Vec<String>) -> Vec<Item> {
    json_files(
        dir,
        prefix,
        JOURNAL_FILES,
        |name| name.ends_with(".json"),
        notes,
    )
}

/// The newest receipts of Setup, and whether it installed the virtual display.
fn receipts(install: &Path, notes: &mut Vec<String>) -> Vec<Item> {
    let mut items = json_files(
        install,
        "setup",
        RECEIPTS,
        |name| name.starts_with("release-") && name.ends_with(".json"),
        notes,
    );
    items.extend(json_files(
        install,
        "setup",
        1,
        |name| name == "virtual-display.json",
        notes,
    ));
    items
}

fn json_files(
    dir: &Path,
    prefix: &str,
    most: usize,
    wanted: impl Fn(&str) -> bool,
    notes: &mut Vec<String>,
) -> Vec<Item> {
    let mut items = Vec::new();
    for file in newest(dir, prefix, wanted, notes).into_iter().take(most) {
        let name = format!("{prefix}/{}", file.name);
        match read_plain(&file.path, JSON_LIMIT) {
            Ok(plain) => items.push(Item {
                name,
                data: plain.data,
                modified: plain.modified,
            }),
            Err(error) => note(notes, &name, &error),
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn names(items: &[Item]) -> Vec<&str> {
        let mut names: Vec<_> = items.iter().map(|item| item.name.as_str()).collect();
        names.sort_unstable();
        names
    }

    /// A profile folder with everything a host keeps there.
    fn profile_folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, data) in [
            (
                "settings.json",
                r#"{"display":"","games":[{"name":"Game","executable":"C:\\game.exe","args":["-login","secret-token"]}]}"#,
            ),
            ("devices.json", "{}"),
            ("network.json", "{}"),
            ("hardware-test.json", "{}"),
            ("host-key.pem", "-----BEGIN PRIVATE KEY-----"),
            ("host.pem", "-----BEGIN CERTIFICATE-----"),
            ("trust.toml", "[[device]]"),
            ("panel-access.json", r#"{"hash":"secret"}"#),
            ("panel-url", "http://127.0.0.1:47990/#access=portable-key"),
            (
                "service-panel-url",
                "http://127.0.0.1:47990/#access=service-key",
            ),
            ("approved-games.json", "[]"),
            ("logs/host-100.log", "host\n"),
            ("logs/capture-101.log.1", "capture\n"),
            ("logs/notes.txt", "not a log"),
            ("logs/host-100.log.bak", "not a log"),
            ("display-state/recovery.failed.json", "{}"),
            ("display-state/lock", ""),
            ("audio-state/active.json", "{}"),
        ] {
            write(&root.join(name), data.as_bytes());
        }
        dir
    }

    #[test]
    fn only_listed_files_leave_a_profile_folder() {
        let dir = profile_folder();
        let mut notes = Vec::new();
        let owner = owner_files(dir.path(), &mut notes);
        assert_eq!(
            names(&owner.items),
            [
                "logs/owner/capture-101.log.1",
                "logs/owner/host-100.log",
                "profile-owner/devices.json",
                "profile-owner/hardware-test.json",
                "profile-owner/network.json",
                "profile-owner/settings.json",
                "state/audio/active.json",
                "state/display/recovery.failed.json",
            ]
        );
        assert!(notes.is_empty(), "{notes:?}");
        // The links are for asking the host. Nothing of them is in a file.
        assert_eq!(owner.links.len(), 2);
        for item in &owner.items {
            let text = String::from_utf8_lossy(&item.data);
            for secret in [
                "PRIVATE KEY",
                "secret",
                "portable-key",
                "service-key",
                "[[device]]",
            ] {
                assert!(!text.contains(secret), "{} holds {secret}", item.name);
            }
        }
        let settings = owner
            .items
            .iter()
            .find(|item| item.name == "profile-owner/settings.json")
            .unwrap();
        let settings: Value = serde_json::from_slice(&settings.data).unwrap();
        assert_eq!(
            settings["games"][0]["args"],
            serde_json::json!(["<hidden>", "<hidden>"])
        );
        assert_eq!(settings["games"][0]["executable"], r"C:\game.exe");
    }

    #[test]
    fn the_logs_and_profile_of_a_service_need_an_administrator() {
        let dir = tempfile::tempdir().unwrap();
        let (install, logs) = (dir.path().join("install"), dir.path().join("data"));
        let store = install.join("profile");
        write(&store.join("settings.json"), b"{}");
        write(&store.join("host-key.pem"), b"key");
        write(
            &logs.join("service-logs/system/console-4.log"),
            b"console\n",
        );
        write(
            &logs.join("service-logs/network/network-8.log"),
            b"network\n",
        );
        // The folder older versions shared between the accounts is left alone.
        write(&logs.join("logs/network-1.log"), b"old\n");
        write(&install.join("virtual-display.json"), b"true");
        write(&install.join("owner.sid"), b"S-1-5-21");
        for id in 1..=7 {
            let receipt = install.join(format!("release-{id}.json"));
            write(&receipt, b"{}");
            let file = fs::File::options().write(true).open(&receipt).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(3600 * (10 - id)))
                .unwrap();
        }
        let mut notes = Vec::new();
        let owner = service_files(&install, &store, &logs, false, &mut notes);
        assert_eq!(
            names(&owner),
            [
                "setup/release-3.json",
                "setup/release-4.json",
                "setup/release-5.json",
                "setup/release-6.json",
                "setup/release-7.json",
                "setup/virtual-display.json",
            ]
        );
        let administrator = service_files(&install, &store, &logs, true, &mut notes);
        assert_eq!(
            names(&administrator)[..3],
            [
                "logs/network/network-8.log",
                "logs/system/console-4.log",
                "profile-service/settings.json",
            ]
        );
        assert_eq!(administrator.len(), owner.len() + 3);
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_folder_that_outgrew_the_archive_gives_its_newest_logs() {
        let dir = tempfile::tempdir().unwrap();
        let count = LOG_FILES + 3;
        for id in 0..count {
            let path = dir.path().join(format!("panel-{id}.log"));
            write(&path, b"line\n");
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(60 * id as u64))
                .unwrap();
        }
        let mut notes = Vec::new();
        let items = logs(dir.path(), "logs/owner", &mut notes);
        assert_eq!(items.len(), LOG_FILES);
        // The three oldest stayed behind.
        for id in LOG_FILES..count {
            let name = format!("logs/owner/panel-{id}.log");
            assert!(items.iter().all(|item| item.name != name), "{name}");
        }
        assert_eq!(
            notes,
            [crate::platform::windows::say!(
                "logs/owner: в архиве {LOG_FILES} из {count} файлов журнала, самые новые.",
                "logs/owner: the archive holds the newest {LOG_FILES} of {count} log files."
            )]
        );
    }

    #[test]
    fn a_long_log_gives_its_end_from_a_whole_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host-1.log");
        write(&path, "первая строка\nвторая строка\nтретья\n".as_bytes());
        let plain = read_plain(&path, 20).unwrap();
        assert!(plain.cut);
        assert_eq!(
            String::from_utf8(whole_lines(plain.data, plain.cut)).unwrap(),
            "третья\n"
        );
        let whole = read_plain(&path, 4096).unwrap();
        assert!(!whole.cut);
        assert!(whole_lines(whole.data, whole.cut).starts_with("первая".as_bytes()));
    }

    #[test]
    fn a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        write(&outside.join("host-key.log"), b"secret\n");
        let logs_dir = dir.path().join("profile").join("logs");
        fs::create_dir_all(logs_dir.parent().unwrap()).unwrap();
        // A junction needs no privilege, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&logs_dir)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let mut notes = Vec::new();
        assert!(logs(&logs_dir, "logs/owner", &mut notes).is_empty());
        assert_eq!(notes, ["logs/owner: not a regular folder"]);
    }

    #[test]
    fn the_key_of_an_owner_link_is_blanked_in_a_log() {
        let line = b"INFO Panel http://127.0.0.1:47990/#access=0a1b2c3d4e5f next\nINFO access= done access=zz".to_vec();
        assert_eq!(
            String::from_utf8(scrub(line)).unwrap(),
            "INFO Panel http://127.0.0.1:47990/#access=************ next\nINFO access= done access=**"
        );
        assert_eq!(scrub(b"nothing to hide".to_vec()), b"nothing to hide");
    }

    #[test]
    fn game_arguments_are_hidden_in_the_state_of_the_host_too() {
        let mut state = serde_json::json!({"settings": {"games": [
            {"name": "A", "args": ["--user", "me"]},
            {"name": "B"},
        ]}});
        hide_game_arguments(&mut state["settings"]);
        assert_eq!(
            state["settings"]["games"][0]["args"],
            serde_json::json!(["<hidden>", "<hidden>"])
        );
        assert_eq!(
            state["settings"]["games"][1],
            serde_json::json!({"name": "B"})
        );
        // Settings of another shape are left as they are.
        let mut odd = serde_json::json!({"games": "none"});
        hide_game_arguments(&mut odd);
        assert_eq!(odd, serde_json::json!({"games": "none"}));
    }
}
