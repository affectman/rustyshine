//! Where the log goes: always to stderr, and on Windows to a rotating file for every
//! process that outlives a command: the service roles, the host started by its owner
//! and the capture processes it starts.
//!
//! The file takes debug messages of Rustyshine's own code as well. They are few and
//! none is written per frame, and a service has no console or environment through
//! which someone could ask for them after the fact.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, SystemTime},
};
use tracing_subscriber::{EnvFilter, Layer, fmt::MakeWriter, prelude::*};

/// A log file is rotated at this size.
const LIMIT: u64 = 4 * 1024 * 1024;
/// How many rotated files a process keeps: `name.log.1` is the newest.
const BACKUPS: u32 = 3;
const RETAIN: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// The owner's log folder inside `%LOCALAPPDATA%\Rustyshine`.
pub(crate) const OWNER_LOGS: &str = "logs";

#[cfg(windows)]
pub(crate) const SERVICE_LOGS: &str = "service-logs";
#[cfg(windows)]
pub(crate) const SYSTEM_LOGS: &str = "system";
#[cfg(windows)]
pub(crate) const NETWORK_LOGS: &str = "network";

/// The folder this process writes its log file to, once it does.
static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

/// The folder of this process's log file. None while the log goes to the console only.
pub(crate) fn directory() -> Option<&'static Path> {
    DIRECTORY.get().map(PathBuf::as_path)
}

/// The owner's log folder: the host started by its owner and every process of the
/// owner's session write here.
pub(crate) fn owner_directory() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("Rustyshine").join(OWNER_LOGS))
}

pub fn service_writer() -> Option<SharedRolling> {
    let (role, account) = service_role()?;
    let (dir, directories) = match account {
        Account::System | Account::Network => service_directory(account)?,
        Account::Owner => {
            let dir = owner_directory()?;
            fs::create_dir_all(&dir).ok()?;
            (dir, Vec::new())
        }
    };
    let _ = prune(&dir);
    let path = dir.join(format!("{role}-{}.log", std::process::id()));
    let log = RollingFile::open(path, LIMIT).ok()?;
    let _ = DIRECTORY.set(dir);
    Some(SharedRolling {
        log: Arc::new(Mutex::new(log)),
        _directories: directories,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Account {
    /// SYSTEM, including the locked desktop capture worker.
    System,
    /// The restricted network service token.
    Network,
    /// The owner's own token, limited or elevated.
    Owner,
}

fn service_role() -> Option<(&'static str, Account)> {
    // The file exists on Windows only: there the host has no terminal of its own.
    if !cfg!(windows) {
        return None;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    role_of(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The role a command line starts, with the account whose log folder it writes to.
/// None for one-shot commands such as `probe` or `setup`: their output is the console.
fn role_of(args: &[&str]) -> Option<(&'static str, Account)> {
    // A host with a profile folder of its own is a test or a second instance: its
    // log stays on the console, out of the owner's folder.
    let own_profile = args.contains(&"--data-dir");
    Some(match args.first().copied() {
        Some("--network-service") => ("network", Account::Network),
        Some("--console-service") => ("console", Account::System),
        Some("--owner-panel") => ("panel", Account::Owner),
        Some("--session-input") => ("input", Account::Owner),
        Some("--set-session-access") => ("session-access", Account::Owner),
        Some("--approve-elevated-game") => ("elevated-game", Account::Owner),
        // Elevated, but run by the owner: the log goes where the owner reads it.
        Some("--install-virtual-microphone") => ("virtual-microphone", Account::Owner),
        Some("--console-worker") => match args.get(1).copied() {
            Some("owner") => ("worker-owner", Account::Owner),
            Some("locked") => ("worker-locked", Account::System),
            _ => ("worker", Account::System),
        },
        // The processes a host started by its owner runs capture and tests in.
        Some("--portable-capture") => ("capture", Account::Owner),
        Some("--encoder-test") => ("encoder-test", Account::Owner),
        // The host itself: no arguments, its network options, or the console task.
        None | Some("--bind" | "--port" | "--console-host") if !own_profile => {
            ("host", Account::Owner)
        }
        _ => return None,
    })
}

#[cfg(windows)]
fn service_directory(account: Account) -> Option<(PathBuf, Vec<File>)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let component = match account {
        Account::System => SYSTEM_LOGS,
        Account::Network => NETWORK_LOGS,
        Account::Owner => return None,
    };
    // Pin the protected path to the SYSTEM logs before creating or rotating files.
    let root = crate::platform::service_log_root().ok()?;
    let logs = root.join(SERVICE_LOGS);
    let dir = logs.join(component);
    let paths = [root.as_path(), logs.as_path(), dir.as_path()];
    // The restricted token can traverse the administrator-owned parents, but
    // cannot open them to read their attributes directly.
    let paths = if account == Account::Network {
        &paths[2..]
    } else {
        &paths[..]
    };
    let mut directories = Vec::with_capacity(paths.len());
    for path in paths {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        let info = file.metadata().ok()?;
        if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        directories.push(file);
    }
    Some((dir, directories))
}

#[cfg(not(windows))]
fn service_directory(_: Account) -> Option<(PathBuf, Vec<File>)> {
    None
}

fn prune(dir: &Path) -> io::Result<()> {
    let now = SystemTime::now();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !is_log(&name) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if now.duration_since(modified).unwrap_or_default() > RETAIN {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Whether a file name is a log this module writes: `role-pid.log` or one of its
/// rotated copies.
pub(crate) fn is_log(name: &str) -> bool {
    match name.rsplit_once(".log") {
        Some((stem, "")) => !stem.is_empty(),
        Some((stem, suffix)) => {
            !stem.is_empty()
                && suffix
                    .strip_prefix('.')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }
        None => false,
    }
}

pub struct SharedRolling {
    log: Arc<Mutex<RollingFile>>,
    _directories: Vec<File>,
}

impl<'a> MakeWriter<'a> for SharedRolling {
    type Writer = RollingGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        RollingGuard(self.log.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub struct RollingGuard<'a>(MutexGuard<'a, RollingFile>);

impl Write for RollingGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = self.0.write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = self.0.flush();
        Ok(())
    }
}

struct RollingFile {
    file: Option<File>,
    path: PathBuf,
    limit: u64,
    len: u64,
}

impl RollingFile {
    fn open(path: PathBuf, limit: u64) -> io::Result<Self> {
        let file = append(&path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file: Some(file),
            path,
            limit,
            len,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.take() {
            let _ = file.sync_all();
        }
        // The oldest copy goes, the others move up by one, the open file becomes `.1`.
        let _ = fs::remove_file(backup_path(&self.path, BACKUPS));
        for n in (1..BACKUPS).rev() {
            let _ = fs::rename(backup_path(&self.path, n), backup_path(&self.path, n + 1));
        }
        let renamed = if self.path.exists() {
            fs::rename(&self.path, backup_path(&self.path, 1))
        } else {
            Ok(())
        };
        self.file = Some(append(&self.path)?);
        self.len = 0;
        renamed
    }
}

impl Write for RollingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.len > 0 && self.len.saturating_add(buf.len() as u64) > self.limit {
            self.rotate()?;
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("log file is closed"));
        };
        file.write_all(buf)?;
        self.len = self.len.saturating_add(buf.len() as u64);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file is closed"))?
            .flush()
    }
}

fn append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let info = file.metadata()?;
        if !info.is_file() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("unexpected log file type"));
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    options.open(path)
}

fn backup_path(path: &Path, n: u32) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{n}"));
    path.with_file_name(name)
}

/// What a writer takes: `RUST_LOG` when it is set, otherwise `default`.
fn filter(default: &str) -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default))
}

pub fn init() {
    let console = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_filter(filter("info"));
    // The libraries' own debug output would bury the host's: the panel alone answers
    // a request every few seconds.
    let file = service_writer().map(|file| {
        tracing_subscriber::fmt::layer()
            .with_target(false)
            .with_ansi(false)
            .with_writer(file)
            .with_filter(filter("info,rustyshine=debug,rustyshine_protocol=debug"))
    });
    tracing_subscriber::registry()
        .with(console)
        .with(file)
        .init();
    let service = service_role().is_some_and(|(_, account)| account != Account::Owner);
    report_panics(service);
}

/// A panic ends the process at once (`panic = "abort"`), and a service has no console
/// for the words Rust prints about it. The reason was lost: the diagnostics archive
/// showed only that a process had died. The hook writes it as the last line of the
/// log, and a process of the services tells the system's own log as well.
fn report_panics(service: bool) {
    use crate::platform::{Os, Platform};
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let line = panic_line(std::thread::current().name(), &info.to_string());
        if service {
            Os::report_crash(&line);
        } else {
            tracing::error!("{line}");
        }
        default(info);
    }));
}

/// One line for the log: Rust prints the place and the message on lines of their own.
fn panic_line(thread: Option<&str>, info: &str) -> String {
    let words: Vec<_> = info.split_whitespace().collect();
    format!(
        "Thread {} {}",
        thread.unwrap_or("without a name"),
        words.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_system_network_and_owner_logs() {
        assert_eq!(
            role_of(&["--console-service"]),
            Some(("console", Account::System))
        );
        assert_eq!(
            role_of(&["--console-worker", "locked"]),
            Some(("worker-locked", Account::System))
        );
        assert_eq!(
            role_of(&["--console-worker", "owner"]),
            Some(("worker-owner", Account::Owner))
        );
        assert_eq!(
            role_of(&["--network-service"]),
            Some(("network", Account::Network))
        );
        assert_eq!(role_of(&["--owner-panel"]), Some(("panel", Account::Owner)));
        assert_eq!(
            role_of(&["--install-virtual-microphone", "--caller-pid", "42"]),
            Some(("virtual-microphone", Account::Owner))
        );
    }

    #[test]
    fn a_host_started_by_its_owner_keeps_a_log_and_one_shot_commands_do_not() {
        let host = Some(("host", Account::Owner));
        assert_eq!(role_of(&[]), host);
        assert_eq!(role_of(&["--port", "48989"]), host);
        assert_eq!(role_of(&["--bind", "192.168.1.120"]), host);
        assert_eq!(role_of(&["--console-host"]), host);
        assert_eq!(
            role_of(&["--portable-capture"]),
            Some(("capture", Account::Owner))
        );
        assert_eq!(
            role_of(&["--encoder-test"]),
            Some(("encoder-test", Account::Owner))
        );
        // A profile folder of its own: a test run or a second instance.
        assert_eq!(role_of(&["--data-dir", "D:/tmp/profile"]), None);
        assert_eq!(role_of(&["--port", "48989", "--data-dir", "x"]), None);
        assert_eq!(role_of(&["--console-host", "--data-dir", "x"]), None);
        for command in [
            "probe",
            "setup",
            "displays",
            "restore-displays",
            "diagnostics",
            "--help",
        ] {
            assert_eq!(role_of(&[command]), None, "{command}");
        }
    }

    /// Collects what a subscriber writes.
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl Write for Lines {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_panic_is_the_last_line_of_the_log() {
        assert_eq!(
            panic_line(Some("video-send"), "panicked at src/a.rs:3:5:\nno frame"),
            "Thread video-send panicked at src/a.rs:3:5: no frame"
        );
        assert!(panic_line(None, "panicked").starts_with("Thread without a name "));

        let lines = Lines::default();
        let writer = lines.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let before = std::panic::take_hook();
        report_panics(false);
        // The subscriber belongs to this thread, so the panic is caught on it too.
        let caught = tracing::subscriber::with_default(subscriber, || {
            std::panic::catch_unwind(|| panic!("the reason of this test"))
        });
        // The other tests of this process get their hook back.
        drop(std::panic::take_hook());
        std::panic::set_hook(before);
        assert!(caught.is_err());
        let written = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        assert!(written.contains("ERROR"), "{written}");
        assert!(written.contains("a_panic_is_the_last_line_of_the_log panicked at"));
        assert!(written.trim_end().ends_with("the reason of this test"));
        assert_eq!(written.trim_end().lines().count(), 1, "{written}");
    }

    #[test]
    fn rotates_once_the_open_file_passes_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker-7.log");
        let mut rolling = RollingFile::open(path.clone(), 32).unwrap();
        rolling.write_all(&[b'a'; 20]).unwrap();
        rolling.write_all(&[b'b'; 20]).unwrap();
        rolling.flush().unwrap();
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), vec![b'a'; 20]);
        assert_eq!(fs::read(&path).unwrap(), vec![b'b'; 20]);
    }

    #[test]
    fn keeps_a_few_rotated_copies_and_drops_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host-9.log");
        let mut rolling = RollingFile::open(path.clone(), 32).unwrap();
        // Six writes of twenty bytes: five rotations.
        for letter in b'a'..=b'f' {
            rolling.write_all(&[letter; 20]).unwrap();
        }
        rolling.flush().unwrap();
        assert_eq!(fs::read(&path).unwrap(), vec![b'f'; 20]);
        for (n, letter) in [(1, b'e'), (2, b'd'), (3, b'c')] {
            assert_eq!(fs::read(backup_path(&path, n)).unwrap(), vec![letter; 20]);
        }
        assert!(!backup_path(&path, BACKUPS + 1).exists());
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), 1 + BACKUPS as usize);
        assert!(names.iter().all(|name| is_log(name)), "{names:?}");
    }

    #[test]
    fn only_this_module_s_files_count_as_logs() {
        for name in ["host-1.log", "worker-owner-28824.log.1", "network-7.log.3"] {
            assert!(is_log(name), "{name}");
        }
        for name in [
            ".log",
            "settings.json",
            "host.log.bak",
            "trust.toml",
            "x.log.",
            "x.logs",
        ] {
            assert!(!is_log(name), "{name}");
        }
    }

    #[test]
    fn drops_logs_older_than_the_retention_window() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("network-1.log");
        fs::write(&stale, b"old").unwrap();
        let old = SystemTime::now() - RETAIN - Duration::from_secs(60);
        let file = File::options().write(true).open(&stale).unwrap();
        file.set_modified(old).unwrap();
        prune(dir.path()).unwrap();
        assert!(!stale.exists());
    }
}
