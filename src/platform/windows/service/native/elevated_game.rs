//! Games that run with the owner's administrator rights.
//!
//! The capture worker runs with the owner's limited token and cannot start a program
//! that asks for more: Windows answers ERROR_ELEVATION_REQUIRED. Such a game is marked
//! in the catalog, and the owner approves its exact command through the UAC prompt.
//! The approval lives in HKLM, where only an administrator writes, and not in the
//! owner's profile, where any program of the owner could: else the catalog would be a
//! way past UAC. The broker, which runs as SYSTEM, then starts the game with the
//! owner's full token in the console session, as asked by the network service.
use super::{
    PipeKind, REGISTRY, Role, access, broker, broker_pid, connect_pipe, current_owner_panel,
    elevated, event, handle, ipc, ok, registered, registry_sid, token_info, user_sid, wide,
};
use crate::platform::windows::service::{CapturePipe, read_blob, send};
use crate::settings::Game;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    os::windows::io::{AsHandle, AsRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, HANDLE, WAIT_TIMEOUT,
        },
        Security::{
            TOKEN_ELEVATION_TYPE, TOKEN_LINKED_TOKEN, TokenElevationType,
            TokenElevationTypeLimited, TokenLinkedToken,
        },
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Registry::{HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW},
            RemoteDesktop::WTSGetActiveConsoleSessionId,
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, PROCESS_INFORMATION,
                STARTUPINFOW, WaitForSingleObject,
            },
        },
    },
    core::w,
};

/// What the network service and the panel say when the approval is missing.
pub(in crate::platform::windows) const APPROVE: &str =
    "Approve running the game as administrator in the local Rustyshine panel";
/// The registry value of the approvals, under the broker's key.
const VALUE: windows_sys::core::PCWSTR = w!("ElevatedGames");
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGE: usize = 64 * 1024;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;

/// The commands the owner approved, by application id. They belong to one owner: a
/// new owner of the host approves again.
#[derive(Default, Serialize, Deserialize)]
struct Approvals {
    owner: String,
    games: BTreeMap<i32, String>,
}

fn read_approvals() -> Option<Approvals> {
    let mut size = 0u32;
    // SAFETY: the first call only asks for the size.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            VALUE,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS || size == 0 || size > 1 << 20 {
        return None;
    }
    let mut data = vec![0u16; size as usize / 2 + 1];
    let mut bytes = (data.len() * 2) as u32;
    // SAFETY: `bytes` is the byte size of `data`.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            VALUE,
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = data.iter().position(|c| *c == 0).unwrap_or(data.len());
    serde_json::from_str(&String::from_utf16_lossy(&data[..end])).ok()
}

/// The owner approved this exact command, the digest of the game's catalog entry, to
/// run as administrator.
pub(in crate::platform::windows) fn elevated_game_approved(app: i32, command: &str) -> bool {
    let Some(owner) = registry_sid(w!("SessionOwner")) else {
        return false;
    };
    read_approvals().is_some_and(|approvals| {
        approvals.owner == owner && approvals.games.get(&app).is_some_and(|c| c == command)
    })
}

/// A command digest as the panel computes it: SHA-256 in lowercase hex.
fn digest(command: &str) -> bool {
    command.len() == 64
        && command
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Ask the owner, through the UAC prompt, to approve the command. For the owner's
/// panel. The Windows code: 1223 when the owner closed the prompt.
pub(in crate::platform::windows) fn request_elevated_game(app: i32, command: &str) -> u32 {
    if !current_owner_panel() {
        return ERROR_ACCESS_DENIED;
    }
    if !digest(command) {
        return ERROR_INVALID_PARAMETER;
    }
    if elevated_game_approved(app, command) {
        return ERROR_SUCCESS;
    }
    access::run_elevated(&format!("--approve-elevated-game {app} {command}"))
}

/// Record the approval. Runs elevated, started by `request_elevated_game`.
pub(in crate::platform::windows) fn write_elevated_game(app: i32, command: &str) -> u32 {
    let Some(owner) = access::elevated_owner() else {
        return ERROR_ACCESS_DENIED;
    };
    if !digest(command) {
        return ERROR_INVALID_PARAMETER;
    }
    // Another owner's approvals go: they were made for someone else's catalog.
    let mut approvals = read_approvals()
        .filter(|approvals| approvals.owner == owner)
        .unwrap_or_default();
    approvals.owner = owner;
    approvals.games.insert(app, command.to_owned());
    let Ok(json) = serde_json::to_string(&approvals) else {
        return ERROR_INVALID_PARAMETER;
    };
    let data = wide(&json);
    // SAFETY: the data is NUL-terminated UTF-16 of the stated byte size.
    unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            REGISTRY,
            VALUE,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    app: i32,
    game: Game,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Reply {
    Started,
    /// The game the broker started for an earlier stream still runs.
    Running,
    Failed(String),
}

/// Ask the broker to start the game as administrator. For the network service, once
/// the stream's capture runs, so that the game opens on the stream's screen.
pub(in crate::platform::windows) fn request_elevated_launch(app: i32, game: &Game) -> Result<()> {
    let pid = broker_pid();
    ensure!(pid != 0, "The RustyshineConsole service is unavailable");
    let connect_until = Instant::now() + RESPONSE_TIMEOUT;
    let file = loop {
        match connect_pipe(pid, PipeKind::GameLaunch) {
            Ok(file) => break file,
            Err(error)
                if Instant::now() < connect_until
                    && [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY]
                        .into_iter()
                        .any(|code| error.raw_os_error() == Some(code)) =>
            {
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(error) => return Err(error).context("RustyshineConsole game pipe"),
        }
    };
    let mut pipe = CapturePipe::owned(file, Instant::now() + RESPONSE_TIMEOUT, Arc::new(|| false))?;
    let request = Request {
        app,
        game: game.clone(),
    };
    send(&mut pipe, &request).context("Sending the game to the broker")?;
    let reply = read_blob(&mut pipe, MAX_MESSAGE).context("Broker reply to the game launch")?;
    match serde_json::from_slice(&reply)? {
        Reply::Started | Reply::Running => Ok(()),
        Reply::Failed(error) => bail!("{error}"),
    }
}

/// The games the broker started, by application id. A game outlives its stream: a
/// reconnect streams the same process instead of starting another.
static RUNNING: Mutex<Option<HashMap<i32, OwnedHandle>>> = Mutex::new(None);

fn running(process: &OwnedHandle) -> bool {
    // SAFETY: the handle is a live process handle owned by the map.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_TIMEOUT }
}

fn launch(app: i32, game: &Game, owner: &str) -> Result<Reply> {
    ensure!(game.elevated, "The game does not run as administrator");
    let command = crate::panel::approved::fingerprint(game)?;
    ensure!(elevated_game_approved(app, &command), APPROVE);
    let mut games = RUNNING.lock().unwrap();
    let games = games.get_or_insert_with(HashMap::new);
    games.retain(|_, process| running(process));
    if games.contains_key(&app) {
        return Ok(Reply::Running);
    }
    // The owner's session that the stream captures: the console, unlocked.
    // SAFETY: no arguments.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    ensure!(
        registered(w!("Source")).is_some_and(|s| s.session == console && s.role() == Role::Owner),
        "Launching a game requires the owner to be signed in"
    );
    let (role, user) = broker::role(console, owner);
    let user = user
        .filter(|_| role == Role::Owner)
        .context("Launching a game requires the owner to be signed in")?;
    let win = |code: u32| std::io::Error::from_raw_os_error(code as i32);
    let linked = full_token(user.as_raw_handle()).map_err(win)?;
    let token = linked.as_ref().unwrap_or(&user).as_raw_handle();
    ensure!(
        elevated(token) && user_sid(token).map_err(win)? == owner,
        "The owner's Windows account is not an administrator"
    );
    let process = spawn(token, game)
        .map_err(win)
        .context("Game launch failed")?;
    event(
        tracing::Level::INFO,
        &format!("Started {} as administrator for a stream", game.name),
    );
    games.insert(app, process);
    Ok(Reply::Started)
}

/// The owner's full token, when Windows split it: None when the token from the session
/// is the full one already, as with UAC turned off.
fn full_token(user: HANDLE) -> Result<Option<OwnedHandle>, u32> {
    // SAFETY: the classes match the types.
    unsafe {
        if token_info::<TOKEN_ELEVATION_TYPE>(user, TokenElevationType)?
            != TokenElevationTypeLimited
        {
            return Ok(None);
        }
        // SYSTEM holds SeTcbPrivilege, so the linked token is a primary one.
        let linked = token_info::<TOKEN_LINKED_TOKEN>(user, TokenLinkedToken)?.LinkedToken;
        handle(linked).map(Some)
    }
}

/// Start the game with `token` on the owner's desktop.
fn spawn(token: HANDLE, game: &Game) -> Result<OwnedHandle, u32> {
    let exe = path_wide(&game.executable);
    let dir = game
        .working_directory
        .as_deref()
        .or_else(|| game.executable.parent())
        .map(path_wide);
    let mut line = wide(&command_line(&game.executable, &game.args));
    let mut desktop = wide(r"winsta0\default");
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let mut env = null_mut();
    // SAFETY: every string is NUL-terminated and outlives the calls; the environment
    // block is destroyed after the process has copied it.
    unsafe {
        ok(CreateEnvironmentBlock(&mut env, token, 0))?;
        let result = ok(CreateProcessAsUserW(
            token,
            exe.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            env,
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            &si,
            &mut pi,
        ));
        DestroyEnvironmentBlock(env);
        result?;
        drop(handle(pi.hThread));
        handle(pi.hProcess)
    }
}

fn path_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// A command line that the C runtime of the game splits back into its arguments.
fn command_line(exe: &Path, args: &[String]) -> String {
    let mut line = format!("\"{}\"", exe.display());
    for arg in args {
        line.push(' ');
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
            line.push_str(arg);
            continue;
        }
        line.push('"');
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    // Backslashes before a quote are doubled, and the quote escaped.
                    line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                    line.push('"');
                    backslashes = 0;
                }
                _ => {
                    line.extend(std::iter::repeat_n('\\', backslashes));
                    line.push(c);
                    backslashes = 0;
                }
            }
        }
        // Before the closing quote, too.
        line.extend(std::iter::repeat_n('\\', backslashes * 2));
        line.push('"');
    }
    line
}

fn handle_request(pipe: &mut CapturePipe<'_>, owner: &str) -> Result<()> {
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    let Request { app, game } = serde_json::from_slice(&read_blob(pipe, MAX_MESSAGE)?)?;
    let reply = launch(app, &game, owner).unwrap_or_else(|error| {
        let message = format!("{error:#}");
        tracing::warn!("Game launch as administrator: {message}");
        Reply::Failed(message)
    });
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    send(pipe, &reply)?;
    // Disconnecting before the service has read the answer would drop it.
    let _ = read_blob(pipe, MAX_MESSAGE);
    Ok(())
}

/// Serve the network service's game launches until the broker stops.
pub(super) fn serve(owner: String) {
    while !broker::stopping() {
        let result = ipc::game_launch_listener().and_then(|mut pipe| {
            while !broker::stopping() {
                let result = ipc::accept_listener(&mut pipe)
                    .and_then(|()| handle_request(&mut pipe, &owner));
                if let Err(error) = result
                    && !broker::stopping()
                {
                    tracing::warn!("Game launch pipe: {error:#}");
                }
                ipc::disconnect_listener(pipe.as_handle())?;
            }
            Ok(())
        });
        if let Err(error) = result
            && !broker::stopping()
        {
            tracing::debug!("Game launch listener: {error:#}");
            broker::wait_for_stop(250);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_reach_the_game_as_the_catalog_lists_them() {
        let exe = Path::new(r"D:\Games\Some Game\game.exe");
        assert_eq!(
            command_line(
                exe,
                &["-windowed".into(), "two words".into(), String::new()]
            ),
            r#""D:\Games\Some Game\game.exe" -windowed "two words" """#
        );
        assert_eq!(
            command_line(exe, &[r#"say "hi""#.into(), r"C:\path with space\".into()]),
            r#""D:\Games\Some Game\game.exe" "say \"hi\"" "C:\path with space\\""#
        );
        assert_eq!(
            command_line(exe, &[r#"a\"b"#.into(), r"x\y".into()]),
            r#""D:\Games\Some Game\game.exe" "a\\\"b" x\y"#
        );
    }

    #[test]
    fn only_a_command_digest_is_approved() {
        assert!(digest(&"0a".repeat(32)));
        assert!(!digest(&"0A".repeat(32)));
        assert!(!digest("--set-session-access"));
        assert!(!digest(&"0".repeat(63)));
    }

    #[test]
    fn the_broker_answers_a_launch_with_its_outcome() -> Result<()> {
        for reply in [
            Reply::Started,
            Reply::Running,
            Reply::Failed(APPROVE.into()),
        ] {
            let mut wire = Vec::new();
            send(&mut wire, &reply)?;
            let decoded: Reply =
                serde_json::from_slice(&read_blob(&mut wire.as_slice(), MAX_MESSAGE)?)?;
            assert_eq!(decoded, reply);
        }
        let approvals: Approvals =
            serde_json::from_str(r#"{"owner":"S-1-5-21-1","games":{"613406875":"ab"}}"#)?;
        assert_eq!(
            approvals.games.get(&613406875).map(String::as_str),
            Some("ab")
        );
        Ok(())
    }
}
