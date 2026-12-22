//! Commands an owner attached to a game: some run before it starts, others after the device
//! that played it has left, as `prep-cmd` of Sunshine and Apollo does. They are part of the
//! game's record, so the owner approves them together with the game.
use anyhow::{Context, Result, ensure};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

/// How long a game waits for the commands before it, all of them together. The client gives
/// a stream ten seconds to show its first picture, and the picture waits for the game.
const BEFORE: Duration = Duration::from_secs(5);
/// How long it waits, before that, for the commands after the last session.
const LAST_SESSION: Duration = Duration::from_secs(2);
/// How long one command after a session may hold back the next one.
const AFTER: Duration = Duration::from_secs(30);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Sessions whose commands have not run to their end yet.
static UNFINISHED: Mutex<usize> = Mutex::new(0);
static FINISHED: Condvar = Condvar::new();

/// Run the commands that come before a game. Whatever happens to them, the game starts.
/// Those of the last session go first: they take back what the ones before its game did.
pub(crate) fn before(lines: &[String]) {
    if !finished(Instant::now() + LAST_SESSION) {
        tracing::warn!("The commands after the last session still run while the next game starts");
    }
    let until = Instant::now() + BEFORE;
    report("before the game", lines, || until);
}

/// Run the commands that come after a session, on a thread of their own once `ready` returns.
pub(crate) fn after(lines: Vec<String>, ready: impl FnOnce() + Send + 'static) {
    static IN_TURN: Mutex<()> = Mutex::new(());
    struct Unfinished;
    impl Drop for Unfinished {
        fn drop(&mut self) {
            *UNFINISHED.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            FINISHED.notify_all();
        }
    }
    if lines.is_empty() {
        return;
    }
    *UNFINISHED.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    let unfinished = Unfinished;
    crate::platform::spawn_named("commands-after", move || {
        let _unfinished = unfinished;
        let _turn = IN_TURN.lock().unwrap_or_else(|e| e.into_inner());
        ready();
        report("after the session", &lines, || Instant::now() + AFTER);
    });
}

/// Wait for the commands after every session that is over. Whether they are done by `until`.
pub(crate) fn finished(until: Instant) -> bool {
    let unfinished = UNFINISHED.lock().unwrap_or_else(|e| e.into_inner());
    let limit = until.saturating_duration_since(Instant::now());
    let (left, _) = FINISHED
        .wait_timeout_while(unfinished, limit, |sessions| *sessions > 0)
        .unwrap_or_else(|e| e.into_inner());
    *left == 0
}

fn report(place: &str, lines: &[String], deadline: impl Fn() -> Instant) {
    if lines.is_empty() {
        return;
    }
    let started = Instant::now();
    let problems = run(lines, deadline);
    for problem in &problems {
        tracing::warn!("A command {place}: {problem}");
    }
    tracing::info!(
        "Commands {place}: {} of {} done in {} ms",
        lines.len() - problems.len(),
        lines.len(),
        started.elapsed().as_millis()
    );
}

/// Run commands one after another, each to its end or to its `deadline`. Returns what went
/// wrong. Only the program is named: arguments can hold what does not belong in a log.
fn run(lines: &[String], deadline: impl Fn() -> Instant) -> Vec<String> {
    lines
        .iter()
        .filter_map(|line| {
            let Some((program, arguments)) = split(line) else {
                return Some("its program is not there any more".to_owned());
            };
            let name = program.file_name().unwrap_or_default().to_string_lossy();
            run_one(&program, arguments, deadline())
                .err()
                .map(|error| format!("{name} {error:#}"))
        })
        .collect()
}

fn run_one(program: &Path, arguments: &str, deadline: Instant) -> Result<()> {
    ensure!(Instant::now() < deadline, "did not get its turn in time");
    let mut command = Command::new(program);
    // The line as the owner wrote it: `cmd /c` reads quotes in its own way.
    command
        .raw_arg(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(folder) = program.parent() {
        command.current_dir(folder);
    }
    let mut child = command.spawn().context("did not start")?;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "ended with {status}");
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "still runs and is left alone");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The program of a command line and the rest of the line: a file by its full path, or a
/// program of Windows by its name.
pub(crate) fn split(line: &str) -> Option<(PathBuf, &str)> {
    file_and_rest(line).or_else(|| windows_program(line))
}

/// A quoted path to a program or a script, or the shortest start of the line that is one, as
/// in `C:\Program Files\x.exe -a`.
pub(super) fn file_and_rest(line: &str) -> Option<(PathBuf, &str)> {
    let runs = |path: &str| {
        let path = Path::new(path);
        let kind = path.extension().unwrap_or_default();
        ["exe", "bat", "cmd"]
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known))
            && path.is_absolute()
            && path.is_file()
    };
    let line = line.trim();
    let (file, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => line
            .char_indices()
            .filter(|(_, c)| c.is_whitespace())
            .map(|(at, _)| at)
            .chain([line.len()])
            .map(|end| line.split_at(end))
            .find(|(file, _)| runs(file))?,
    };
    runs(file).then(|| (PathBuf::from(file), rest.trim_start()))
}

/// `powershell -File x.ps1`, `taskkill /im x.exe`. The name is looked up in the folders of
/// Windows and nowhere else, so it cannot come to mean a file somebody put in the way.
fn windows_program(line: &str) -> Option<(PathBuf, &str)> {
    let line = line.trim();
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if name.is_empty() || !name.chars().all(plain) {
        return None;
    }
    let mut file = name.to_ascii_lowercase();
    if !file.ends_with(".exe") {
        file.push_str(".exe");
    }
    let system = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32");
    [system.join("WindowsPowerShell").join("v1.0"), system]
        .into_iter()
        .map(|folder| folder.join(&file))
        .find(|program| program.is_file())
        .map(|program| (program, rest.trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_a_file_by_its_path_or_a_part_of_windows_by_its_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("My Tools");
        std::fs::create_dir_all(&folder)?;
        for name in ["set mode.bat", "tool.exe", "notes.txt"] {
            std::fs::write(folder.join(name), b"")?;
        }
        let path = |name: &str| folder.join(name).display().to_string();
        let program = |line: &str| split(line).map(|(program, rest)| (program, rest.to_owned()));
        assert_eq!(
            program(&format!("{} 1440 \"a b\"", path("set mode.bat"))),
            Some((folder.join("set mode.bat"), "1440 \"a b\"".into()))
        );
        assert_eq!(
            program(&format!("\"{}\"", path("tool.exe"))),
            Some((folder.join("tool.exe"), String::new()))
        );
        let (powershell, rest) = split("powershell -File x.ps1").context("powershell")?;
        assert!(powershell.is_absolute() && rest == "-File x.ps1");
        assert!(split("TaskKill.exe /im x.exe").is_some());
        for line in [
            "",
            "tool.exe",
            r"..\tool.exe",
            "no-such-program",
            r"C:\none.exe -a",
            &path("notes.txt"),
            "\"unfinished",
        ] {
            assert_eq!(split(line), None, "{line}");
        }
        Ok(())
    }

    #[test]
    fn commands_run_in_their_order_with_the_line_as_it_was_written() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("two words");
        std::fs::create_dir_all(&folder)?;
        let script = folder.join("say.bat");
        std::fs::write(&script, "@echo %~2 %~1>>said.txt\r\n")?;
        let lines = [
            format!("{} first \"it was\"", script.display()),
            "cmd /c exit 3".to_owned(),
            format!(
                "cmd /c \"echo and then>>\"{}\"\"",
                folder.join("said.txt").display()
            ),
            format!("\"{}\" second it", script.display()),
        ];
        let until = Instant::now() + Duration::from_secs(20);
        assert_eq!(run(&lines, || until), ["cmd.exe ended with exit code: 3"]);
        assert_eq!(
            std::fs::read_to_string(folder.join("said.txt"))?,
            "it was first\r\nand then\r\nit second\r\n"
        );
        Ok(())
    }

    #[test]
    fn a_command_that_does_not_end_does_not_hold_the_game() {
        let started = Instant::now();
        let lines = ["ping -n 4 127.0.0.1".to_owned(), "cmd /c exit 0".to_owned()];
        let until = started + Duration::from_millis(200);
        assert_eq!(
            run(&lines, || until),
            [
                "ping.exe still runs and is left alone",
                "cmd.exe did not get its turn in time"
            ]
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// The commands after a session wait for the displays, and the next game for them.
    #[test]
    fn the_next_game_comes_after_the_commands_of_the_last_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("order.txt");
        let say = |word: &str| format!("cmd /c \"echo {word}>>\"{}\"\"", file.display());
        let (displays_back, wait) = std::sync::mpsc::channel::<()>();
        after(vec![say("after")], move || {
            let _ = wait.recv();
        });
        assert!(!finished(Instant::now() + Duration::from_millis(50)));
        displays_back.send(())?;
        before(&[say("before")]);
        assert_eq!(std::fs::read_to_string(&file)?, "after\r\nbefore\r\n");
        assert!(finished(Instant::now() + Duration::from_secs(10)));
        Ok(())
    }
}
