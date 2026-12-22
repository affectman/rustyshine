//! Installing: the checks of the package, a fresh installation, and what both an
//! installation and an update finish with.
use super::*;
/// Install, or update an installation that belongs to the same owner.
pub(super) fn install(options: &Options, initiator: &win::Initiator) -> Result<Outcome> {
    let layout = Layout::new()?;
    let _lock = update::lifecycle_lock(&layout.install)?;
    install_as(&layout, options, &initiator.sid, stamp(), Some(initiator))
}
/// `setup apply --id N`, started by the broker from the staging directory as SYSTEM.
pub(super) fn apply(args: &[String]) -> Result<Outcome> {
    let (args, inherited) = match args {
        [rest @ .., flag] if flag == "--inherited-lock" => (rest, true),
        _ => (args, false),
    };
    let [flag, id] = args else {
        bail!("setup apply --id <N>")
    };
    ensure!(
        flag == "--id" && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()),
        "setup apply --id <N>"
    );
    let (me, _) = current_user()?;
    ensure!(
        me == "S-1-5-18",
        "Only the Rustyshine service applies an update"
    );
    let layout = Layout::new()?;
    let staging = update::staging(&layout.install);
    let exe = std::env::current_exe()?;
    ensure!(
        exe.parent().and_then(Path::parent) == Some(staging.as_path()),
        "An update runs only from the staging directory"
    );
    ensure!(
        exe.parent() == Some(staging.join(id).as_path()),
        "Staging transaction mismatch"
    );
    let result = (|| {
        let _lock = if inherited {
            update::inherited_lock(&layout.install)?
        } else {
            update::lifecycle_lock(&layout.install)?
        };
        let owner = fs::read_to_string(layout.install.join("owner.sid"))?;
        ensure!(
            win::service_exists(CONSOLE)? && win::service_exists(NETWORK)?,
            "The Rustyshine services are not installed"
        );
        let options = Options {
            bind: None,
            port: None,
            virtual_display: true,
        };
        install_as(&layout, &options, owner.trim(), id.clone(), None)
    })();
    if let Err(error) = &result {
        let path = layout.install.join(format!("release-{id}.json"));
        if !path.try_exists()? {
            let mut receipt = Receipt {
                path,
                data: serde_json::Map::new(),
            };
            receipt.set("id", id.as_str());
            receipt.set("status", "failed");
            receipt.set("error", format!("{error:#}"));
            receipt
                .save()
                .with_context(|| format!("{error:#}; writing failure receipt"))?;
        }
    }
    result
}
/// `setup pack`: build Rustyshine-Setup.exe from this plain executable and a payload.
pub(super) fn pack(args: &[String]) -> Result<String> {
    let (mut payload_path, mut out, mut key) = (None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--payload" => payload_path = it.next().map(PathBuf::from),
            "--out" => out = it.next().map(PathBuf::from),
            "--key" => key = it.next().map(PathBuf::from),
            other => bail!("Unknown parameter: {other}"),
        }
    }
    let payload_path = payload_path.context("--payload")?;
    let out = out.context("--out")?;
    let exe = std::env::current_exe()?;
    ensure!(
        !payload::present(&exe),
        "Build the installer from a plain rustyshine.exe"
    );
    let payload_bytes = fs::read(&payload_path)?;
    let manifest = payload::Manifest {
        version: VERSION.to_owned(),
        serial: update::SERIAL,
        payload_sha256: hex::encode(payload::sha256(&payload_bytes)),
    };
    let key = key.map(|k| update::load_key(&k)).transpose()?;
    let image = fs::read(&exe)?;
    fs::write(
        &out,
        payload::pack(&image, &payload_bytes, &manifest, key.as_ref())?,
    )?;
    Ok(match &key {
        Some(k) => format!(
            "{} подписан ключом {}",
            out.display(),
            update::public_key(k)
        ),
        None => format!("{} без подписи", out.display()),
    })
}
/// Claim the empty, protected Program Files destination before a recoverable
/// portable-profile or payload failure can leave behind directories and receipts.
pub(super) fn reserve_owner(install: &Path, owner: &str, existing_service: bool) -> Result<()> {
    let sentinel = install.join("owner.sid");
    if sentinel.try_exists()? {
        ensure!(
            fs::read_to_string(sentinel)?.trim() == owner,
            "Rustyshine on this PC was installed by another account. Run the setup from that account"
        );
        return Ok(());
    }
    ensure!(!existing_service, "Existing service lacks an owner record");
    for child in fs::read_dir(install)? {
        ensure!(
            leftover_of_uninstall(&child?.file_name().to_string_lossy()),
            "Existing installation lacks an owner record"
        );
    }
    let mut tmp = tempfile::NamedTempFile::new_in(install)?;
    tmp.write_all(owner.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(sentinel)?;
    Ok(())
}
/// What may stand in an empty installation directory: the staging of an update, and
/// the executable an uninstall left for Windows to delete at the next restart.
pub(super) fn leftover_of_uninstall(name: &str) -> bool {
    name == "staging"
        || name
            .strip_prefix("uninstalled-")
            .and_then(|rest| rest.strip_suffix(".exe"))
            .is_some_and(|stamp| !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit()))
}
pub(super) fn install_as(
    layout: &Layout,
    options: &Options,
    owner: &str,
    id: String,
    initiator: Option<&win::Initiator>,
) -> Result<Outcome> {
    log(&format!("Rustyshine {VERSION}"));
    win::check_reboot_queue(&layout.exe())?;
    let entries = package_entries(layout)?;
    let update = win::service_exists(CONSOLE)? || win::service_exists(NETWORK)?;
    let sentinel = layout.install.join("owner.sid");
    if sentinel.try_exists()? {
        win::verify_entry(&sentinel)?;
    }
    reserve_owner(&layout.install, owner, update)?;
    for dir in [&layout.store, &layout.owner] {
        ensure_dir(dir)?;
    }
    let backup = layout.install.join(format!("rollback-{id}"));
    let mut receipt = open_receipt(layout, &id, update, initiator.is_none());
    let preference = layout.install.join("virtual-display.json");
    let saved: Option<bool> = if preference.try_exists()? {
        Some(serde_json::from_slice(&fs::read(&preference)?)?)
    } else {
        None
    };
    let display_enabled = display_enabled(options.virtual_display, saved, &layout.install, update)?;
    let finalize = |receipt: &mut Receipt| -> Result<()> {
        finalize_installation(layout, receipt, &preference, saved, display_enabled)
    };
    let result = if update {
        update_in_place(layout, owner, &entries, &backup, &mut receipt, finalize)
    } else {
        fresh(
            layout,
            options,
            initiator.context("Fresh installation requires an interactive owner")?,
            &entries,
            &mut receipt,
            finalize,
        )
    };
    if let Err(error) = result {
        return record_failure(&mut receipt, error);
    }
    if update && let Err(error) = prune_rollbacks(layout, &id) {
        log(&format!("Cleaning up old backups: {error:#}"));
    }
    // The startup entry of the owner, after the services are in place: for Task
    // Manager and Settings it is the switch of Rustyshine.
    match startup::register(layout, owner, !update) {
        Ok(true) => receipt.set("autostart", "registered"),
        Ok(false) => receipt.set("autostart", "owner signed out"),
        Err(error) => receipt.set("autostart_error", format!("{error:#}")),
    }
    // The firewall rule, on an installation and on every update: Windows asks a service
    // no "allow access?" question, and a host an earlier version installed has no rule.
    match crate::platform::windows::firewall::ensure(&layout.exe()) {
        Ok(outcome) => receipt.set("firewall", outcome.as_str()),
        Err(error) => {
            log(&format!("The firewall rule was not added: {error:#}"));
            receipt.set("firewall_error", format!("{error:#}"));
        }
    }
    if let Err(error) = receipt.save() {
        log(&format!("Amending the receipt: {error:#}"));
    }
    Ok(success_message(&receipt, update))
}

/// The files of the package this executable carries, checked against what an
/// installation reserves for itself and against what already stands in their place.
fn package_entries(layout: &Layout) -> Result<Vec<payload::Entry>> {
    let entries: Vec<_> = payload::read(&std::env::current_exe()?)?
        .entries
        .into_iter()
        .filter(|e| !NOT_INSTALLED.contains(&e.path.as_str()))
        .collect();
    ensure!(
        entries.iter().any(|e| e.path == "rustyshine.exe"),
        "The package has no rustyshine.exe"
    );
    for entry in &entries {
        let top = entry
            .path
            .split('/')
            .next()
            .context("Empty package path")?
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                top.as_str(),
                "profile" | "staging" | "owner" | "owner.sid" | "virtual-display.json"
            ) && !top.starts_with("release-")
                && !top.starts_with("rollback-"),
            "Reserved setup path: {}",
            entry.path
        );
        let mut path = layout.install.clone();
        for part in entry.path.split('/') {
            path.push(part);
            if !path.try_exists()? {
                break;
            }
            win::verify_entry(&path)?;
        }
    }
    Ok(entries)
}

/// The receipt of this run, as it stands before anything is changed.
fn open_receipt(layout: &Layout, id: &str, update: bool, without_uac: bool) -> Receipt {
    let mut receipt = Receipt {
        path: layout.install.join(format!("release-{id}.json")),
        data: serde_json::Map::new(),
    };
    receipt.set("host", std::env::var("COMPUTERNAME").unwrap_or_default());
    receipt.set("version", VERSION);
    receipt.set("id", id);
    receipt.set(
        "mode",
        match (update, without_uac) {
            (true, true) => "update-without-uac",
            (true, false) => "update",
            _ => "install",
        },
    );
    receipt.set("started", now());
    receipt.set("status", "preflight");
    receipt
}

/// The last step of an installation and of an update: the virtual display preference,
/// the entry in the list of installed programs and the display driver. A failure puts
/// the registration and the preference back.
fn finalize_installation(
    layout: &Layout,
    receipt: &mut Receipt,
    preference: &Path,
    saved: Option<bool>,
    display_enabled: bool,
) -> Result<()> {
    let registration = win::RegistrySnapshot::read(
        UNINSTALL_KEY,
        &[
            "DisplayName",
            "DisplayVersion",
            "Publisher",
            "InstallLocation",
            "DisplayIcon",
            "UninstallString",
            "QuietUninstallString",
            "EstimatedSize",
            "NoModify",
            "NoRepair",
        ],
    )?;
    let result = (|| {
        if saved != Some(display_enabled) {
            crate::host::settings::save_json(preference, &display_enabled)?;
        }
        if !display_enabled {
            receipt.set("vdisplay", "disabled");
        }
        register_uninstall(layout)?;
        match startup::create_shortcut(layout) {
            Ok(link) => receipt.set("start_menu", link.display().to_string()),
            Err(error) => receipt.set("start_menu_error", format!("{error:#}")),
        }
        if display_enabled {
            install_display_driver(layout, receipt);
        }
        install_gamepad_driver(layout, receipt);
        receipt.set("status", "installed");
        receipt.save()
    })();
    if let Err(error) = result {
        registration
            .restore()
            .with_context(|| format!("{error:#}; restoring uninstall registration"))?;
        if saved != Some(display_enabled) {
            match saved {
                Some(previous) => crate::host::settings::save_json(preference, &previous)?,
                None if preference.try_exists()? => fs::remove_file(preference)?,
                None => {}
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Write down why the run failed, unless the receipt already says how it ended, and
/// hand the error on.
fn record_failure<T>(receipt: &mut Receipt, error: anyhow::Error) -> Result<T> {
    if receipt
        .data
        .get("status")
        .is_some_and(|value| value == "installed")
    {
        return Err(error);
    }
    if !receipt.data.contains_key("rollback") && !receipt.data.contains_key("rollback_error") {
        receipt.set("status", "failed");
    }
    receipt.set("error", format!("{error:#}"));
    receipt
        .save()
        .with_context(|| format!("{error:#}; failed to write the terminal receipt"))?;
    Err(error)
}

/// What the owner reads when the run is over.
fn success_message(receipt: &Receipt, update: bool) -> Outcome {
    let mut notes =
        vec![ui::pick(
        "Rustyshine запускается вместе с Windows. Панель открывается из значка в трее \
         и из меню «Пуск».",
        "Rustyshine starts with Windows. Open the panel from the tray icon or the Start menu.",
    )
    .to_owned()];
    if let Some(error) = receipt
        .data
        .get("startup_cleanup_error")
        .and_then(Value::as_str)
    {
        notes.push(say!(
            "Не удалось полностью удалить прежний автозапуск: {error}",
            "The previous startup entry was not removed completely: {error}"
        ));
    }
    if receipt.data.contains_key("vdisplay_error") {
        notes.push(say!(
            "Виртуальный монитор Rustyshine не установлен, подробности в квитанции.",
            "The Rustyshine virtual display was not installed; the receipt has the details."
        ));
    } else if receipt.data.get("vdisplay_reboot") == Some(&Value::Bool(true)) {
        notes.push(say!(
            "Windows завершит установку виртуального монитора после перезагрузки.",
            "Windows finishes installing the virtual display after a restart."
        ));
    }
    if receipt.data.contains_key("start_menu_error") {
        notes.push(say!(
            "Ярлык в меню «Пуск» не создан, подробности в квитанции.",
            "The Start menu shortcut was not created; the receipt has the details."
        ));
    }
    if receipt.data.contains_key("autostart_error") {
        notes.push(say!(
            "Rustyshine не добавлен в список автозагрузки Windows, подробности в квитанции.",
            "Rustyshine was not added to the Windows startup apps; the receipt has the details."
        ));
    }
    Outcome {
        headline: if update {
            say!(
                "Rustyshine {VERSION} обновлён",
                "Rustyshine updated to {VERSION}"
            )
        } else {
            say!(
                "Rustyshine {VERSION} установлен",
                "Rustyshine {VERSION} installed"
            )
        },
        message: notes.join("\n\n"),
        details: say!("Квитанция: {}", "Receipt: {}", receipt.path.display()),
    }
}
pub(super) fn display_enabled(
    requested: bool,
    saved: Option<bool>,
    install: &Path,
    update: bool,
) -> Result<bool> {
    if !requested {
        return Ok(false);
    }
    if let Some(enabled) = saved {
        return Ok(enabled);
    }
    Ok(legacy_display_preference(install)?.unwrap_or(!update))
}
/// Before the preference marker, a successful run with --no-virtual-display was
/// the only one that recorded neither a driver result nor a driver error.
pub(super) fn legacy_display_preference(install: &Path) -> Result<Option<bool>> {
    let mut last = None;
    for entry in fs::read_dir(install)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("release-"))
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        let Ok(serial) = id.parse::<u64>() else {
            continue;
        };
        if !entry.file_type()?.is_file()
            || win::is_reparse_point(&entry.path())
            || last.is_some_and(|(time, _)| time >= serial)
        {
            continue;
        }
        let Ok(data) = serde_json::from_slice::<Value>(&fs::read(entry.path())?) else {
            continue;
        };
        if data["status"] == "installed"
            && data["id"] == id
            && data["finished"].is_string()
            && matches!(data["mode"].as_str(), Some("install" | "update"))
        {
            let recorded = |key: &str| data.get(key).is_some();
            last = Some((
                serial,
                recorded("virtual_display")
                    || recorded("virtual_display_error")
                    || (recorded("vdisplay") && data["vdisplay"] != "disabled")
                    || recorded("vdisplay_error"),
            ));
        }
    }
    Ok(last.map(|(_, enabled)| enabled))
}
/// Install or update Rustyshine Virtual Display, then retire the SudoVDA an earlier
/// version installed. A driver failure does not fail the installation: the receipt
/// and the final message report it.
fn install_display_driver(layout: &Layout, receipt: &mut Receipt) {
    let spec = &driver::DISPLAY;
    match driver::ensure(spec, &layout.install.join(spec.package_dir), &mut |l| {
        log(l)
    }) {
        Ok(outcome) => {
            receipt.set("vdisplay", outcome.state);
            receipt.set("vdisplay_version", outcome.version);
            if outcome.certificate_added {
                receipt.set("vdisplay_certificate", "added");
            }
            if outcome.reboot {
                receipt.set("vdisplay_reboot", true);
            }
            match driver::retire_sudovda(&layout.install, &mut |l| log(l)) {
                Ok(state) => receipt.set("sudovda", state),
                Err(e) => receipt.set("sudovda_error", format!("{e:#}")),
            }
        }
        Err(e) => {
            log(&format!("Virtual monitor: {e:#}"));
            receipt.set("vdisplay_error", format!("{e:#}"));
        }
    }
}
/// Install or update the gamepad driver that replaced ViGEmBus. A failure leaves
/// the installation in place without gamepads; the receipt reports it.
fn install_gamepad_driver(layout: &Layout, receipt: &mut Receipt) {
    let spec = &driver::GAMEPAD;
    match driver::ensure(spec, &layout.install.join(spec.package_dir), &mut |l| {
        log(l)
    }) {
        Ok(outcome) => {
            receipt.set("vgamepad", outcome.state);
            receipt.set("vgamepad_version", outcome.version);
            if outcome.certificate_added {
                receipt.set("vgamepad_certificate", "added");
            }
            if outcome.reboot {
                receipt.set("vgamepad_reboot", true);
            }
        }
        Err(e) => {
            log(&format!("Virtual gamepads: {e:#}"));
            receipt.set("vgamepad_error", format!("{e:#}"));
        }
    }
}
/// Service options that both a fresh install and an update apply.
pub(super) fn configure(layout: &Layout, owner: &str) -> Result<String> {
    win::set_privileges(NETWORK, &["SeChangeNotifyPrivilege"])?;
    for name in [CONSOLE, NETWORK] {
        win::set_recovery(name)?;
        // The Start menu starts the services, and «Выход» in the tray stops them.
        win::let_owner_control(name, owner)?;
    }
    let service = win::account_sid(ACCOUNT)?;
    win::set_security(
        &layout.owner,
        &dacl(None, &[("SY", FULL), ("BA", FULL), (owner, READ_EXECUTE)]),
    )?;
    // The script installer left this file inheriting the owner directory ACL.
    // Grant the network service access to the port without opening the whole directory.
    let panel_port = layout.owner.join("panel-port");
    if panel_port.try_exists()? {
        protect_panel_port(&panel_port, owner, &service)?;
    }
    protect_profile(&layout.store, &service)?;
    register_logs(layout, &service)?;
    Ok(service)
}
/// Provision separate service log directories before either service starts.
pub(super) fn register_logs(layout: &Layout, service: &str) -> Result<()> {
    use crate::trace_log::{NETWORK_LOGS, SERVICE_LOGS, SYSTEM_LOGS};
    let logs = layout.logs_root.join(SERVICE_LOGS);
    // Keep the old shared "logs" directory for diagnostics and rollback.
    // No updated process opens or prunes files there.
    win::protect_directory(&layout.logs_root, false)?;
    win::protect_directory(&logs, false)?;
    win::protect_directory(&logs.join(SYSTEM_LOGS), false)?;
    win::protect_network_log_directory(&logs.join(NETWORK_LOGS), service)?;
    let event_create = win::system_file("EventCreate.exe")?;
    win::set_machine_value(
        EVENT_SOURCE,
        "EventMessageFile",
        win::Value::String(&event_create.to_string_lossy()),
    )?;
    win::set_machine_value(EVENT_SOURCE, "TypesSupported", win::Value::Dword(7))
}
pub(super) fn portable_lock(local: &Path) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(local.join("host.lock"))?;
    lock.try_lock()
        .context("Quit the running Rustyshine from the tray and run the setup again")?;
    Ok(lock)
}
pub(super) fn portable_snapshot(
    initiator: &win::Initiator,
    retirement: Option<&Vec<u8>>,
) -> Result<(fs::File, Option<profile::Snapshot>)> {
    initiator.with_profile(|local| {
        fs::create_dir_all(local)?;
        let lock = portable_lock(local)?;
        let imported = local.join("imported-service");
        let needs_import = match retirement {
            None => true,
            Some(marker) => imported.try_exists()? && fs::read(imported)? == *marker,
        };
        Ok((
            lock,
            needs_import
                .then(|| profile::Snapshot::read(local))
                .transpose()?,
        ))
    })
}
pub(super) fn legacy_import() -> Result<String> {
    ensure!(current_user()?.1, "Administrator required");
    let initiator = win::Initiator::resolve(None)?;
    let layout = Layout::new()?;
    ensure!(
        fs::read_to_string(layout.install.join("owner.sid"))?.trim() == initiator.sid,
        "Wrong service owner"
    );
    ensure!(
        win::service_state(NETWORK)?.is_some_and(|(state, _)| state == win::SERVICE_STOPPED),
        "Network service is running"
    );
    let retired = layout.owner.join("retired");
    let marker = if retired.try_exists()? {
        Some(fs::read(retired)?)
    } else {
        None
    };
    let (_lock, snapshot) = portable_snapshot(&initiator, marker.as_ref())?;
    if let Some(snapshot) = snapshot {
        snapshot.restore(&layout.store)?;
    }
    Ok(String::new())
}
pub(super) fn fresh(
    layout: &Layout,
    options: &Options,
    initiator: &win::Initiator,
    entries: &[payload::Entry],
    receipt: &mut Receipt,
    finalize: impl FnOnce(&mut Receipt) -> Result<()>,
) -> Result<()> {
    let owner = &initiator.sid;
    let retired = layout.owner.join("retired");
    let retirement = if retired.try_exists()? {
        Some(fs::read(&retired)?)
    } else {
        None
    };
    let (_portable_lock, snapshot) = portable_snapshot(initiator, retirement.as_ref())?;
    log("Copying files");
    write_files(layout, entries, &mut Vec::new(), REPLACE_TIMEOUT, || Ok(()))?;
    let exe = layout.exe();
    let network_command = format!(
        "\"{}\" --network-service{} --data-dir \"{}\"",
        exe.display(),
        options.network_args(),
        layout.store.display()
    );
    log("Registering services");
    win::create_service(&ServiceSpec {
        name: CONSOLE,
        display: CONSOLE,
        command: &format!("\"{}\" --console-service {owner}", exe.display()),
        account: None,
        depends_on: None,
    })?;
    let registered = (|| -> Result<()> {
        win::create_service(&ServiceSpec {
            name: NETWORK,
            display: "Rustyshine Network",
            command: &network_command,
            account: Some(ACCOUNT),
            depends_on: Some(CONSOLE),
        })?;
        let service = configure(layout, owner)?;
        // Import the owner's existing profile unless an uninstall handed it back
        // and the ordinary host has not taken it since.
        if let Some(snapshot) = snapshot {
            snapshot.restore(&layout.store)?;
        }
        let panel_port = layout.owner.join("panel-port");
        fs::write(&panel_port, (options.port.unwrap_or(47989) + 1).to_string())?;
        protect_panel_port(&panel_port, owner, &service)?;
        log("Starting services");
        start_services()?;
        let addresses = listen_addresses(&layout.store, &network_command, true)?;
        let initial = wait_ready(&addresses, None)?;
        let expected = host_uuid(&layout.store)?;
        let info = if initial.uniqueid == expected {
            initial
        } else {
            wait_ready(&addresses, Some(&expected))?
        };
        ensure!(
            service_states()? == [true, true],
            "Services did not stay running after installation"
        );
        receipt.set(
            "gamestream",
            json!({"uuid": info.uniqueid, "state": info.state}),
        );

        receipt.set("startup_cleanup", "pending");
        finalize(receipt)?;
        Ok(())
    })();
    if let Err(error) = registered {
        receipt.set("status", "failed");
        win::delete_service(NETWORK)
            .with_context(|| format!("{error:#}; removing network service"))?;
        win::delete_service(CONSOLE)
            .with_context(|| format!("{error:#}; removing console service"))?;
        return Err(error);
    }
    // The core install is committed. A cleanup failure leaves the verified services
    // running and the first terminal receipt available even if its amendment fails.
    // The startup entry of the host without installation has the name of the one
    // `install_as` writes next, which replaces it.
    let mut cleanup_errors = Vec::new();
    for result in [
        win::remove_startup_task(owner),
        if retirement.is_some() {
            fs::remove_file(&retired).map_err(anyhow::Error::from)
        } else {
            Ok(())
        },
    ] {
        if let Err(error) = result {
            cleanup_errors.push(format!("{error:#}"));
        }
    }
    if cleanup_errors.is_empty() {
        receipt.set("startup_cleanup", "complete");
    } else {
        receipt.set("startup_cleanup", "incomplete");
        receipt.set("startup_cleanup_error", cleanup_errors.join("; "));
    }
    receipt
        .save()
        .context("Services installed; cannot amend the startup cleanup receipt")?;
    Ok(())
}
