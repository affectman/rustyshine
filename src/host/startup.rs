//! Brings the host up and runs its loop until something asks it to stop.
use super::{
    HostStatus, SessionSummary, benchmark, cli::Arguments, controller::SessionController, engine,
    network::NetworkState, settings, shared::Shared, upnp,
};
use crate::{
    panel::{Panel, PanelHttp, PanelListener, RestoreRequest},
    platform::{self, ExternalPanel, Guard, Os, Platform},
};
use anyhow::{Context, Result};
use crossbeam_channel::Receiver;
use rustyshine_protocol::{seam::SessionEvent, server::ProtocolServer};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

pub(super) struct Host {
    stop: Arc<AtomicBool>,
    engine: Arc<ProtocolServer>,
    sessions: SessionController,
    events: Receiver<SessionEvent>,
    restore: Receiver<RestoreRequest>,
    panel: thread::JoinHandle<()>,
    // In effect while the host runs. `serve` ends them in reverse order of this list.
    forwarding: Option<upnp::Forwarding>,
    shutdown: Guard,
    owner_link: Option<Guard>,
}

impl Host {
    pub(super) fn start(launch: Arguments) -> Result<Self> {
        Os::init()?;
        let default_dir = dirs::data_local_dir()
            .context("No user data directory")?
            .join("Rustyshine");
        let (dir, default_profile) = launch.profile(&default_dir);
        let dir = Os::open_profile(&dir, default_profile)?;
        let external_panel = Os::external_panel();

        let settings_file = dir.join("settings.json");
        let settings_existed = settings_file.try_exists()?;
        let profiles_path = dir.join("devices.json");
        let shared = Shared {
            settings: Arc::new(Mutex::new(settings::Settings::load(&settings_file)?)),
            profiles: Arc::new(Mutex::new(settings::load_profiles(&profiles_path)?)),
            status: Arc::new(Mutex::new(HostStatus::Waiting)),
            screen: Default::default(),
            session: Arc::new(Mutex::new(SessionSummary::default())),
        };

        // A service stop must not wait behind a bind address that never comes up.
        let keep_waiting = || !Os::stopping();
        let (network, (engine, panel_listener, active)) = NetworkState::open_waiting(
            &dir,
            launch.network,
            Os::fixed_panel_port()?,
            &keep_waiting,
            |active| {
                let listener = if external_panel.is_some() {
                    None
                } else {
                    Some(PanelListener::bind(
                        Ipv4Addr::LOCALHOST,
                        active.base + 1,
                        None,
                    )?)
                };
                let engine = engine::start(&dir, active, &shared)?;
                Ok((Arc::new(engine), listener, active))
            },
        )?;
        network.follow_vpn({
            let engine = engine.clone();
            move |vpn| engine.set_vpn(Some(vpn))
        });
        decide_onboarding(&shared, &engine, &settings_file, settings_existed);
        // Read the hardware passport once in the background, so the first /state
        // already recommends a preset from the real displays and network.
        platform::spawn_named("hardware-passport", || {
            platform::hardware::snapshot(false);
        });
        let forwarding =
            upnp::Forwarding::start(active, network.forwarding.clone(), engine.host_id());
        let port = network.panel_port();
        if let Err(e) = Os::recover() {
            *shared.status.lock().unwrap() = HostStatus::RestoringDisplays {
                detail: format!("{e:#}"),
            };
        }
        let (restore_tx, restore) = crossbeam_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let shutdown = Os::on_shutdown(stop.clone())?;
        let vpn = network.vpn();
        let backend = Os::session_backend(&dir);
        let panel = Panel {
            network: Mutex::new(network),
            engine: engine.clone(),
            settings: shared.settings.clone(),
            path: settings_file,
            saving: Mutex::default(),
            detail: shared.screen.clone(),
            screen_is_labelled: backend.labels_screen(),
            session: shared.session.clone(),
            profiles: shared.profiles.clone(),
            profiles_path,
            restore: restore_tx,
            status: shared.status.clone(),
            test: benchmark::TestStore::new(dir.join("hardware-test.json")),
        };
        let local_panel =
            panel_listener.map(|listener| (listener, uuid::Uuid::new_v4().simple().to_string()));
        let owner_link = match &local_panel {
            Some((_, access_key)) => publish_owner_link(&dir, port, access_key, &stop)?,
            None => None,
        };
        // Tests and second instances keep a profile of their own and ask nobody.
        if !cfg!(test) {
            let settings = shared.settings.clone();
            super::updates::watch(move || !settings.lock().unwrap().no_update_check);
        }
        let mut sessions = SessionController::new(engine.clone(), shared, backend);
        sessions.keep_timelines(super::client_reports::directory(&dir));
        let panel = platform::spawn_named("panel", {
            let stop = stop.clone();
            move || serve_panel(panel, local_panel, external_panel, dir, port, vpn, stop)
        });
        println!(
            "Панель http://127.0.0.1:{port}/   Moonlight {}",
            SocketAddr::new(active.bind, active.base)
        );
        Ok(Self {
            stop,
            events: engine.session_event_receiver(),
            engine,
            sessions,
            restore,
            panel,
            forwarding,
            shutdown,
            owner_link,
        })
    }

    pub(super) fn serve(self) -> Result<()> {
        // Locals are dropped in reverse order: the owner link, the shutdown hook, the
        // port forwarding. The shutdown hook holds a closing console open, so it
        // goes only after the displays are back.
        let Self {
            stop,
            engine,
            mut sessions,
            events,
            restore,
            panel,
            forwarding: _forwarding,
            shutdown: _shutdown,
            owner_link: _owner_link,
        } = self;
        while !stop.load(Ordering::Acquire) {
            if !Os::keep_running() {
                stop.store(true, Ordering::Release);
                break;
            }
            sessions.tick();
            let event = crossbeam_channel::select_biased! {
                recv(restore) -> request => {
                    match request {
                        Ok(request) => sessions.restore(request),
                        Err(_) if stop.load(Ordering::Acquire) => break,
                        Err(error) => return Err(error).context("The control panel channel is closed"),
                    }
                    continue;
                },
                recv(events) -> event => event?,
                recv(sessions.input) -> event => {
                    sessions.deliver_burst(event);
                    continue;
                },
                default(Duration::from_millis(250)) => continue,
            };
            sessions.handle(event);
        }
        // Capture stops and the displays return before the panel and the engine go.
        drop(sessions);
        let _ = panel.join();
        drop(engine);
        Ok(())
    }
}

/// An install that already had settings, a paired device or a device profile was set
/// up without the wizard. Pairings live in the engine's trust store, so this waits
/// for the engine.
fn decide_onboarding(
    shared: &Shared,
    engine: &ProtocolServer,
    settings_file: &Path,
    settings_existed: bool,
) {
    let mut saved = shared.settings.lock().unwrap();
    if saved.onboarding_done.is_some() {
        return;
    }
    saved.onboarding_done = Some(settings::onboarding_default(
        settings_existed,
        !engine.clients().is_empty(),
        !shared.profiles.lock().unwrap().devices.is_empty(),
    ));
    // Persist now: otherwise the first save inside the wizard would create
    // settings.json and the next start would think the host was set up.
    if let Err(e) = settings::save_json(settings_file, &*saved) {
        tracing::warn!("Could not save the setup wizard settings: {e:#}");
    }
}

/// Write the link that opens the local panel and show it to the owner.
fn publish_owner_link(
    dir: &Path,
    port: u16,
    access_key: &str,
    stop: &Arc<AtomicBool>,
) -> Result<Option<Guard>> {
    let url = crate::panel::owner::publish(dir, "panel-url", port, access_key)?;
    println!(
        "Ссылка владельца панели в {}",
        dir.join("panel-url").display()
    );
    Os::show_owner_link(&url, stop)
}

/// The panel thread: the local HTTP panel, or the API for the process that owns it.
fn serve_panel(
    panel: Panel,
    local: Option<(PanelListener, String)>,
    external: Option<ExternalPanel>,
    dir: std::path::PathBuf,
    port: u16,
    vpn: Option<Ipv4Addr>,
    stop: Arc<AtomicBool>,
) {
    if let Some((listener, access_key)) = local {
        PanelHttp::local(dir, port, access_key, vpn).run(
            listener,
            stop,
            |path, body| panel.api(path, body, platform::capabilities),
            |address| {
                panel
                    .engine
                    .set_panel_authority(address.map(|a| a.to_string()))
            },
        );
    } else if let Some(serve) = external {
        serve(panel, &stop);
    }
}
