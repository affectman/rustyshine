//! Updating an installation in place: stop the services, replace the files, start
//! the services, and roll everything back if the new host does not answer.
use super::*;

/// Stop both services, and once more what was started again meanwhile: the startup entry
/// starts them at sign-in, which may be in the middle of an update.
pub(super) fn stop_services() -> Result<()> {
    const TIMEOUT: Duration = Duration::from_secs(25);
    let start = Instant::now();
    loop {
        let stopped = [NETWORK, CONSOLE]
            .into_iter()
            .try_for_each(|name| win::stop_service(name, TIMEOUT))
            .and_then(|()| {
                for name in [NETWORK, CONSOLE] {
                    let state = win::service_state(name)?.map(|(state, _)| state);
                    ensure!(
                        state.is_none_or(|state| state == win::SERVICE_STOPPED),
                        "Service {name} was started again"
                    );
                }
                Ok(())
            });
        match stopped {
            Err(_) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(200)),
            stopped => return stopped,
        }
    }
}
/// What an update does about a file of the old version that is in use. The startup entry waits
/// half a minute for the services this update keeps stopped, and holds its own executable
/// meanwhile. The processes of the services put the displays back before they end, so all of
/// them get a few seconds to leave by themselves.
fn release_files(layout: &Layout) -> impl Fn() -> Result<()> {
    const LEAVE: Duration = Duration::from_secs(4);
    let start = Instant::now();
    let exe = layout.exe();
    move || {
        stop_services()?;
        if start.elapsed() >= LEAVE {
            let ended = win::end_processes(&exe);
            if ended > 0 {
                log(&format!(
                    "Ended {ended} running copies of {}",
                    exe.display()
                ));
            }
        }
        Ok(())
    }
}
pub(super) fn start_services() -> Result<()> {
    for name in [CONSOLE, NETWORK] {
        win::start_service(name, Duration::from_secs(25))?;
    }
    Ok(())
}
pub(super) fn service_states() -> Result<[bool; 2]> {
    let running = |name: &str| -> Result<bool> {
        match win::service_state(name)?
            .with_context(|| format!("Missing service {name}"))?
            .0
        {
            SERVICE_RUNNING => Ok(true),
            win::SERVICE_STOPPED => Ok(false),
            state => bail!("Service {name} is changing state ({state})"),
        }
    };
    Ok([running(CONSOLE)?, running(NETWORK)?])
}
pub(super) fn restore_service_states(previous: [bool; 2]) -> Result<()> {
    for (name, running) in [(NETWORK, previous[1]), (CONSOLE, previous[0])] {
        if !running {
            win::stop_service(name, Duration::from_secs(25))?;
        }
    }
    for (name, running) in [(CONSOLE, previous[0]), (NETWORK, previous[1])] {
        if running {
            win::start_service(name, Duration::from_secs(25))?;
        }
    }
    ensure!(
        service_states()? == previous,
        "Previous service state was not restored"
    );
    Ok(())
}
pub(super) fn host_uuid(store: &Path) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Trust {
        unique_id: uuid::Uuid,
    }
    let bytes = profile::read_config(store, "trust.toml")?.context("Missing host trust state")?;
    let value = std::str::from_utf8(&bytes)?;
    let trust =
        toml::from_str::<Trust>(value).map_err(|_| anyhow::anyhow!("Invalid host trust state"))?;
    Ok(trust.unique_id.to_string())
}
/// What the host says about its session before an update.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Session {
    Free,
    /// A device left without ending its game: the host keeps the session for a minute.
    Leaving,
    Streaming,
}
pub(super) fn session(info: Result<ServerInfo>) -> Result<Session> {
    let info = info.context("Cannot establish whether a Moonlight session is active")?;
    Ok(match (info.state.as_str(), info.suspended) {
        ("RUSTYSHINE_SERVER_FREE", _) => Session::Free,
        // A host that does not say gets the wait too: a refusal sent the owner away
        // for a session that would have been gone within the minute.
        (_, Some(true) | None) => Session::Leaving,
        (_, Some(false)) => Session::Streaming,
    })
}
const STREAMING: &str = "A device is streaming. End the stream and run the update again";
/// What the lab asks of a host before it replaces it: no session of any kind.
#[cfg(test)]
pub(super) fn require_idle(info: Result<ServerInfo>) -> Result<()> {
    ensure!(session(info)? == Session::Free, STREAMING);
    Ok(())
}
/// The session of a device that has just left ends by itself: the update waits for
/// that, a little longer than the host keeps it. A stream that runs is the owner's to
/// end, and the update says so at once.
const LEAVING: Duration = Duration::from_secs(75);
pub(super) fn wait_idle(
    ask: impl Fn() -> Result<Session>,
    patience: Duration,
    pause: Duration,
) -> Result<()> {
    let deadline = Instant::now() + patience;
    let mut told = false;
    loop {
        match ask()? {
            Session::Free => return Ok(()),
            Session::Leaving if Instant::now() < deadline => {
                if !std::mem::replace(&mut told, true) {
                    log(
                        "A device left its session a moment ago: waiting up to a minute for the host to let it go",
                    );
                }
                std::thread::sleep(pause);
            }
            _ => bail!(STREAMING),
        }
    }
}
pub(super) fn update_in_place(
    layout: &Layout,
    owner: &str,
    entries: &[payload::Entry],
    backup: &Path,
    receipt: &mut Receipt,
    finalize: impl FnOnce(&mut Receipt) -> Result<()>,
) -> Result<()> {
    let command = win::service_command(NETWORK)?.context("No RustyshineNetwork service")?;
    let previous = service_states()?;
    let uuid = host_uuid(&layout.store)?;
    receipt.set(
        "previous_sha256",
        hex::encode_upper(payload::sha256(&fs::read(layout.exe())?)),
    );
    let ask = || -> Result<Session> {
        if !previous[1] {
            return Ok(Session::Free);
        }
        // A partial CLI override can retain the pending profile while using its port.
        // Only the SCM process can satisfy the probe at either address.
        let addresses = listen_addresses(&layout.store, &command, true)?;
        session(probe(
            &addresses,
            Some(&uuid),
            Instant::now() + Duration::from_secs(3),
        ))
    };
    let check_idle = || -> Result<()> {
        ensure!(ask()? == Session::Free, STREAMING);
        Ok(())
    };
    wait_idle(ask, LEAVING, Duration::from_secs(1))?;
    log("Saving the previous version");
    fs::create_dir(backup)?;
    let mut saved = Vec::new();
    for entry in entries {
        let dest = layout.install.join(&entry.path);
        if dest.try_exists()? {
            let copy = backup.join(&entry.path);
            fs::create_dir_all(copy.parent().context("Backup destination")?)?;
            fs::copy(&dest, &copy)?;
            saved.push(entry.path.clone());
        }
    }
    receipt.set("backup_dir", backup.display().to_string());
    receipt.set("backup_files", json!(saved));
    // Recheck immediately before the first SCM action, after the potentially slow backup.
    check_idle()?;
    transaction(
        receipt,
        |restart_state, receipt| {
            log("Stopping services");
            stop_services()?;
            let (_, replaced) =
                restart_state.insert((profile::RestartState::read(&layout.store)?, Vec::new()));
            log("Replacing files");
            write_files(
                layout,
                entries,
                replaced,
                REPLACE_TIMEOUT,
                release_files(layout),
            )?;
            configure(layout, owner)?;
            log("Starting services");
            start_services()?;
            let info = wait_ready(
                &listen_addresses(&layout.store, &command, true)?,
                Some(&uuid),
            )?;
            ensure!(
                service_states()? == [true, true],
                "Services did not stay running after update"
            );
            receipt.set(
                "gamestream",
                json!({"uuid": info.uniqueid, "state": info.state}),
            );
            finalize(receipt)
        },
        |restart_state| {
            let mut errors = Vec::new();
            if let Some((snapshot, replaced)) = restart_state {
                match stop_services() {
                    Ok(()) => {
                        if let Err(error) = restore_files(
                            layout,
                            backup,
                            &replaced,
                            &saved,
                            REPLACE_TIMEOUT,
                            release_files(layout),
                        ) {
                            errors.push(format!("Rollback files: {error:#}"));
                        }
                        if let Err(error) = snapshot.restore(&layout.store) {
                            errors.push(format!("Rollback profile: {error:#}"));
                        }
                    }
                    Err(error) => errors.push(format!("Stopping services for rollback: {error:#}")),
                }
            }
            if let Err(error) = restore_service_states(previous) {
                errors.push(format!("Restoring service state: {error:#}"));
            }
            let verified = (|| -> Result<()> {
                ensure!(
                    host_uuid(&layout.store)? == uuid,
                    "Rollback changed host UUID"
                );
                if previous[1] {
                    wait_ready(
                        &listen_addresses(&layout.store, &command, true)?,
                        Some(&uuid),
                    )?;
                }
                Ok(())
            })();
            if let Err(error) = verified {
                errors.push(format!("Verifying restored host: {error:#}"));
            }
            ensure!(errors.is_empty(), "{}", errors.join(" | "));
            Ok(())
        },
    )
}
