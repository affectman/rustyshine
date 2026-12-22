//! Restart and sleep of the computer for a paired device. The network service has no right
//! to do either, so it asks the broker, which runs as SYSTEM.
//!
//! The restart is for a desktop that cannot be reached any more: a session without a
//! display, an RDP that no longer connects. Rustyshine's services still run then, and
//! a restart from the client saves a walk to the power button. The sleep is for the end of
//! the evening: the device that woke the computer over the network puts it back.
use super::{PipeKind, broker, broker_pid, connect_pipe, event, ipc, wide};
use crate::platform::windows::service::{CapturePipe, read_blob, send};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    os::windows::io::AsHandle,
    ptr::null,
    sync::{
        Arc, Once,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::GetLastError,
        System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES, SetSuspendState},
    },
    w,
};

/// The broker answers before Windows goes down, but the call that starts the restart
/// can take a few seconds itself.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
/// Windows waits this long before it begins: the answer still has to reach the client
/// through the network service, which a restart stops.
const RESTART_DELAY_SECONDS: u32 = 3;
const MAX_MESSAGE: usize = 1024;
/// How long Windows gets to restart in the ordinary way. A session that hangs can
/// hold an ordinary restart forever, and then nobody reaches the computer at all.
const HARD_AFTER: Duration = Duration::from_secs(120);
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_SHUTDOWN_IN_PROGRESS: u32 = 1115;
/// The same for the sleep: the client has its answer and the displays are back by then.
const SLEEP_DELAY: Duration = Duration::from_secs(3);
/// SHTDN_REASON_MAJOR_OTHER, SHTDN_REASON_MINOR_OTHER, SHTDN_REASON_FLAG_PLANNED.
const REASON: u32 = 0x8000_0000;
/// ShutdownReboot of SHUTDOWN_ACTION.
const SHUTDOWN_REBOOT: i32 = 1;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn InitiateSystemShutdownExW(
        machine: *const u16,
        message: *const u16,
        timeout: u32,
        force_apps_closed: i32,
        reboot_after_shutdown: i32,
        reason: u32,
    ) -> i32;
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtShutdownSystem(action: i32) -> i32;
}

/// What a paired device asks of the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::platform::windows) enum PowerAction {
    Restart,
    Sleep,
}

#[derive(Serialize, Deserialize)]
struct Request {
    action: PowerAction,
    /// The certificate fingerprint of the paired device, for the event log.
    device: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Reply {
    Started,
    Failed(String),
}

/// Ask the broker to restart the computer or put it to sleep. For the network service.
pub(in crate::platform::windows) fn request_power(action: PowerAction, device: &str) -> Result<()> {
    let pid = broker_pid();
    ensure!(pid != 0, "The RustyshineConsole service is unavailable");
    let connect_until = Instant::now() + RESPONSE_TIMEOUT;
    let file = loop {
        match connect_pipe(pid, PipeKind::Power) {
            Ok(file) => break file,
            Err(error)
                if Instant::now() < connect_until
                    && [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY]
                        .into_iter()
                        .any(|code| error.raw_os_error() == Some(code)) =>
            {
                thread::sleep(Duration::from_millis(40));
            }
            Err(error) => return Err(error).context("RustyshineConsole power pipe"),
        }
    };
    let mut pipe = CapturePipe::owned(file, Instant::now() + RESPONSE_TIMEOUT, Arc::new(|| false))?;
    let request = Request {
        action,
        device: device.to_owned(),
    };
    send(&mut pipe, &request).context("Sending the power request to the broker")?;
    let reply = read_blob(&mut pipe, MAX_MESSAGE).context("Broker reply to the power request")?;
    match serde_json::from_slice(&reply)? {
        Reply::Started => Ok(()),
        Reply::Failed(error) => bail!("{error}"),
    }
}

/// Do what the device asks with the rights of this process.
pub(in crate::platform::windows) fn power_now(action: PowerAction, device: &str) -> Result<()> {
    match action {
        PowerAction::Restart => restart_now(device),
        PowerAction::Sleep => sleep_now(device),
    }
}

/// Whether Windows has a sleep that a program can ask for. A computer with Modern Standby
/// has none: it sleeps when its screen goes off, and refuses the call.
pub fn can_sleep() -> bool {
    // SAFETY: the structure is plain data that Windows fills.
    unsafe {
        let mut power = std::mem::zeroed::<SYSTEM_POWER_CAPABILITIES>();
        GetPwrCapabilities(&mut power) && (power.SystemS1 || power.SystemS2 || power.SystemS3)
    }
}

/// Put Windows to sleep in a few seconds. Open programs stay as they are; a network card
/// that may wake the computer still does.
fn sleep_now(device: &str) -> Result<()> {
    ensure!(
        can_sleep(),
        "This computer has no sleep a program can ask for"
    );
    broker::privilege(w!("SeShutdownPrivilege"))
        .map_err(|code| std::io::Error::from_raw_os_error(code as i32))
        .context("No right to put Windows to sleep")?;
    event(
        tracing::Level::WARN,
        &format!("Putting the computer to sleep at the request of paired device {device}"),
    );
    // A second request on the way to sleep is the same request.
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    crate::platform::spawn_named("sleep", || {
        thread::sleep(SLEEP_DELAY);
        // The call returns after the computer has woken up. SAFETY: plain values.
        let slept = unsafe { SetSuspendState(false, false, false) };
        // SAFETY: reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        PENDING.store(false, Ordering::Release);
        if !slept {
            let error = std::io::Error::from_raw_os_error(code as i32);
            event(
                tracing::Level::ERROR,
                &format!("Windows did not go to sleep: {error}"),
            );
        }
    });
    Ok(())
}

/// Restart Windows now and close what is open. If Windows still runs after
/// `HARD_AFTER`, it is restarted without asking the sessions: what a hung session
/// would otherwise leave to the power button.
fn restart_now(device: &str) -> Result<()> {
    event(
        tracing::Level::WARN,
        &format!("Restarting the computer at the request of paired device {device}"),
    );
    let win = |code: u32| std::io::Error::from_raw_os_error(code as i32);
    broker::privilege(w!("SeShutdownPrivilege"))
        .map_err(win)
        .context("No right to shut down Windows")?;
    let message = wide("Rustyshine: перезагрузка по запросу сопряжённого устройства");
    // SAFETY: the message is NUL-terminated and outlives the call; the machine is local.
    let started = unsafe {
        InitiateSystemShutdownExW(
            null(),
            message.as_ptr(),
            RESTART_DELAY_SECONDS,
            1,
            1,
            REASON,
        )
    } != 0;
    if !started {
        // SAFETY: reads the calling thread's last error.
        let code = unsafe { GetLastError() };
        // A second request while Windows already restarts is the same request.
        if code != ERROR_SHUTDOWN_IN_PROGRESS {
            return Err(win(code)).context("Windows did not start the restart");
        }
    }
    static HARD: Once = Once::new();
    HARD.call_once(|| {
        crate::platform::spawn_named("forced-restart", || {
            thread::sleep(HARD_AFTER);
            event(
                tracing::Level::ERROR,
                "Windows did not restart in the allotted time; restarting without ending sessions",
            );
            // SAFETY: the action is a plain value. The privilege is enabled above.
            unsafe { NtShutdownSystem(SHUTDOWN_REBOOT) };
        });
    });
    Ok(())
}

fn handle(pipe: &mut CapturePipe<'_>) -> Result<()> {
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    let Request { action, device } = serde_json::from_slice(&read_blob(pipe, MAX_MESSAGE)?)?;
    let result = power_now(action, &device);
    let reply = match &result {
        Ok(()) => Reply::Started,
        Err(error) => Reply::Failed(format!("{error:#}")),
    };
    pipe.deadline = Instant::now() + RESPONSE_TIMEOUT;
    send(pipe, &reply)?;
    // The service closes its end once it has the answer. Disconnecting the pipe before
    // that would drop the answer, so wait for the close: this read ends with it.
    let _ = read_blob(pipe, MAX_MESSAGE);
    result
}

fn serve_listener(mut pipe: CapturePipe<'_>) -> Result<()> {
    while !broker::stopping() {
        let result = ipc::accept_listener(&mut pipe).and_then(|()| handle(&mut pipe));
        if let Err(error) = result
            && !broker::stopping()
        {
            tracing::warn!("Power pipe: {error:#}");
        }
        ipc::disconnect_listener(pipe.as_handle())?;
    }
    Ok(())
}

/// Serve the power requests of the network service until the broker stops.
pub(super) fn serve() {
    while !broker::stopping() {
        let Err(error) = ipc::power_listener().and_then(serve_listener) else {
            return;
        };
        if !broker::stopping() {
            tracing::debug!("Power listener: {error:#}");
            broker::wait_for_stop(250);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_broker_answers_a_power_request_with_its_outcome() -> Result<()> {
        for asked in [PowerAction::Restart, PowerAction::Sleep] {
            let mut wire = Vec::new();
            send(
                &mut wire,
                &Request {
                    action: asked,
                    device: "0123abcd".into(),
                },
            )?;
            let Request { action, device } =
                serde_json::from_slice(&read_blob(&mut wire.as_slice(), MAX_MESSAGE)?)?;
            assert_eq!((action, device.as_str()), (asked, "0123abcd"));
        }
        for reply in [Reply::Started, Reply::Failed("Отказано в доступе".into())] {
            let mut wire = Vec::new();
            send(&mut wire, &reply)?;
            let decoded: Reply =
                serde_json::from_slice(&read_blob(&mut wire.as_slice(), MAX_MESSAGE)?)?;
            assert_eq!(decoded, reply);
        }
        Ok(())
    }
}
