use super::native;
use super::{
    PipeKind, Role, accept_pipe, connect_pipe,
    desktop_input::{Held, Hello, owner_logon, serve_events, verify_owner_session},
    receive, source,
};
use crate::platform::windows::{check_session, input::Input};
use anyhow::{Context, Result, bail, ensure};
use rustyshine_protocol::seam::InputEvent;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::RECT;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SessionAccess {
    Standard,
    Administrator,
}

pub(super) fn approved() -> bool {
    native::admin_input_approved()
}
pub fn session_access() -> SessionAccess {
    if approved() {
        SessionAccess::Administrator
    } else {
        SessionAccess::Standard
    }
}
pub fn request_session_access(body: serde_json::Value) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        mode: SessionAccess,
    }
    let request: Request = serde_json::from_value(body)?;
    match native::request_session_access(request.mode == SessionAccess::Administrator) {
        0 => Ok(()),
        1223 => bail!("The Windows prompt was canceled. Session permissions are unchanged."),
        5 => {
            bail!("Approve the request using the administrator account that owns this host.")
        }
        code => bail!(
            "Could not change session permissions: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ),
    }
}
/// Ask the owner, through the UAC prompt, to let this command run as administrator.
pub(super) fn request_elevated_game(app: i32, command: &str) -> Result<()> {
    match native::request_elevated_game(app, command) {
        0 => Ok(()),
        1223 => bail!("The Windows prompt was canceled. The game is not approved"),
        5 => {
            bail!("Approve the request using the administrator account that owns this host.")
        }
        code => bail!(
            "Could not approve the game: {}",
            std::io::Error::from_raw_os_error(code as i32)
        ),
    }
}
/// The elevated half of `request_elevated_game`.
pub fn approve_elevated_game(args: &[String]) -> Result<()> {
    let [app, command] = args else {
        bail!("Expected an application ID and a command digest")
    };
    let app: i32 = app.parse().context("Invalid application ID")?;
    // Propagate Windows error codes to the panel after the UAC dialog closes.
    std::process::exit(native::write_elevated_game(app, command) as i32);
}
pub fn set_session_access(args: &[String]) -> Result<()> {
    let [mode] = args else {
        bail!("Expected session access mode")
    };
    let mode: SessionAccess = serde_json::from_value(serde_json::Value::String(mode.clone()))?;
    // Propagate Windows error codes to the panel after the UAC dialog closes.
    std::process::exit(native::write_session_access(mode == SessionAccess::Administrator) as i32);
}

pub(super) fn keyboard_or_mouse(event: &InputEvent) -> bool {
    matches!(
        event,
        InputEvent::KeyDown { .. }
            | InputEvent::KeyUp { .. }
            | InputEvent::Text { .. }
            | InputEvent::MouseButtonDown { .. }
            | InputEvent::MouseButtonUp { .. }
            | InputEvent::MouseMoveRelative { .. }
            | InputEvent::MouseMoveAbsolute { .. }
            | InputEvent::ScrollHorizontal { .. }
            | InputEvent::ScrollVertical { .. }
    )
}

pub(super) fn connect() -> Result<(File, u32)> {
    let pid = native::input_pid();
    ensure!(pid != 0, "The administrator input process is unavailable");
    let file = connect_pipe(pid, PipeKind::Input)
        .context("Connecting to the administrator input process")?;
    Ok((file, pid))
}

fn input_bounds([left, top, right, bottom]: [i32; 4]) -> Result<RECT> {
    ensure!(
        left < right
            && top < bottom
            && [left, top, right, bottom]
                .iter()
                .all(|v| (-32768..=32767).contains(v)),
        "Invalid input display bounds"
    );
    Ok(RECT {
        left,
        top,
        right,
        bottom,
    })
}

fn input_session(file: &mut File, pending: &mut Held) -> Result<()> {
    let hello: Hello = receive(file)?;
    // Registry, SCM and WTS calls per event. Revoking approval still takes effect
    // within 100 ms.
    let recent = super::super::recent::RecentOk::new();
    let validate = move || {
        recent.check(|| {
            ensure!(
                Role::from_code(hello.role) == Role::Owner
                    && source() == (hello.pid, Role::Owner)
                    && approved()
                    && native::input_pid() == std::process::id(),
                "Session rights were revoked"
            );
            check_session()
        })
    };
    validate()?;
    if let Some(expected) = hello.owner_session {
        verify_owner_session(expected)?;
    }
    let logon = owner_logon();
    let rect = input_bounds(hello.bounds)?;
    let mut input = Input::new(rect, Default::default(), Default::default(), false);
    let mut held = std::mem::take(pending);
    if hello.owner_session.is_some() && hello.orphaned.belongs_to(logon) {
        held.merge(hello.orphaned);
    }
    held.release(&mut input);
    serve_events(
        file,
        Some(Held::snapshot(&input).for_logon(logon)),
        keyboard_or_mouse,
        |message| {
            if let Some(message) = message {
                validate()?;
                let report = Held::tracks(&message.event) || input.has_pending_release();
                input.deliver(message);
                return Ok(report.then(|| Held::snapshot(&input)));
            }
            *pending = Held::finish(&mut input);
            Ok(hello.release_ack.then(|| pending.clone()))
        },
    )
}

pub fn session_input() -> Result<()> {
    // The IPC server accepts only the running network service. This process
    // never opens a game, interprets a command or handles a panel request.
    let start = Instant::now();
    while native::input_pid() != std::process::id() {
        ensure!(
            approved() && start.elapsed() < Duration::from_secs(3),
            "The input process is not registered with the Rustyshine service"
        );
        thread::sleep(Duration::from_millis(40));
    }
    let mut pending = Held::default();
    while native::input_pid() == std::process::id() {
        if let Ok(mut file) = accept_pipe(PipeKind::Input) {
            if let Err(error) = input_session(&mut file, &mut pending) {
                tracing::debug!("Elevated input session ended: {error:#}");
            }
        } else {
            thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn administrator_input_rejects_invalid_requests() {
        assert!(request_session_access(serde_json::json!({"mode":"system"})).is_err());
        assert!(
            request_session_access(serde_json::json!({"mode":"standard","command":"x"})).is_err()
        );
        assert!(input_bounds([-1920, 0, 0, 1080]).is_ok());
        assert!(input_bounds([0, 0, i32::MAX, 1080]).is_err());
        assert!(input_bounds([0, 1080, 1920, 0]).is_err());
        assert!(keyboard_or_mouse(&InputEvent::KeyUp { keycode: 0x5b }));
        assert!(!keyboard_or_mouse(&InputEvent::GamepadDisconnected {
            index: 0
        }));
        assert!(!keyboard_or_mouse(&InputEvent::Pen {
            action: rustyshine_protocol::seam::PointerAction::Down,
            tool: 1,
            buttons: 0,
            tilt: None,
            sample: Default::default(),
        }));
        assert!(!keyboard_or_mouse(&InputEvent::RefreshPointers));
    }

    #[test]
    fn only_the_registered_owner_panel_can_request_a_valid_mode() {
        for mode in ["standard", "administrator"] {
            let result = request_session_access(serde_json::json!({ "mode": mode }));
            assert!(result.is_err());
        }
    }
}
