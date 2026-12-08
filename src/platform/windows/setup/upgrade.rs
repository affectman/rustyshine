//! Updating an installation in place: stop the services, replace the files, start
//! the services, and roll everything back if the new host does not answer.
use super::*;

pub(super) fn stop_services() -> Result<()> {
    for name in [NETWORK, CONSOLE] {
        win::stop_service(name, Duration::from_secs(25))?;
    }
    Ok(())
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
pub(super) fn require_idle(info: Result<ServerInfo>) -> Result<()> {
    ensure!(
        info.context("Cannot establish whether a Moonlight session is active")?
            .state
            == "RUSTYSHINE_SERVER_FREE",
        "A Moonlight stream is running. End it and run the update again"
    );
    Ok(())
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
    let check_idle = || -> Result<()> {
        if previous[1] {
            // A partial CLI override can retain the pending profile while using its port.
            // Only the SCM process can satisfy the probe at either address.
            let addresses = listen_addresses(&layout.store, &command, true)?;
            require_idle(probe(
                &addresses,
                Some(&uuid),
                Instant::now() + Duration::from_secs(3),
            ))?;
        }
        Ok(())
    };
    check_idle()?;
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
            write_files(layout, entries, replaced, REPLACE_TIMEOUT)?;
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
                        if let Err(error) = restore_files(layout, backup, &replaced, &saved) {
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
