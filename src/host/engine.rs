//! Starts the GameStream engine and tells it what this host offers each device.
use super::{client_reports, network::Network, shared::Shared};
use crate::platform::{Os, Platform};
use anyhow::Result;
use rustyshine_protocol::{config::Config, server::ProtocolServer};
use std::{path::Path, time::SystemTime};

pub(super) fn start(dir: &Path, active: Network, shared: &Shared) -> Result<ProtocolServer> {
    let cfg = Config {
        name: "Rustyshine".into(),
        address: active.bind,
        base: active.base,
        dir: dir.to_path_buf(),
        applications: shared.settings.lock().unwrap().apps(),
    };
    let codecs = {
        let shared = shared.clone();
        move |owner: Option<&str>| {
            let profile = owner.map(|id| shared.device(id)).unwrap_or_default();
            Os::session_formats(&shared.settings_for(&profile), &profile)
        }
    };
    // A game is checked against its catalog entry: what would stop it is told to the
    // device as the answer to its launch, before any stream.
    let check_launch = {
        let shared = shared.clone();
        move |app: Option<i32>| {
            let game = app.and_then(|id| {
                let settings = shared.settings.lock().unwrap();
                super::games::Games::from_catalog(id, &settings)
                    .ok()
                    .flatten()
                    .cloned()
            });
            Os::check_launch(app, game.as_ref())
        }
    };
    let engine = ProtocolServer::start_with_network(
        cfg,
        codecs,
        Os::controller_sensors_available,
        check_launch,
        |_| {},
        active.vpn,
        active.direct,
    )?;
    engine.set_unicode_input_supported(Os::EXTENSIONS);
    engine.set_key_repeat(Os::REPEATS_HELD_KEYS);
    {
        let settings = shared.settings.lock().unwrap();
        engine.set_session_takeover(settings.extensions.session_takeover);
        engine.set_stream_experiments(settings.experiments.stream());
    }
    engine.set_extension_policy({
        let shared = shared.clone();
        move |owner| {
            let Ok(profile) = shared.session_profile(owner) else {
                return 0;
            };
            shared.settings_for(&profile).extensions.mask()
        }
    });
    engine.set_restart_handler(Os::restart_computer);
    engine.set_sleep_handler(Os::sleep_computer);
    engine.set_report_handler({
        let folder = client_reports::directory(dir);
        move |owner, report| {
            let name = client_reports::save(&folder, owner, report, SystemTime::now())?;
            tracing::info!(
                device = %client_reports::device_label(owner),
                bytes = report.len(),
                file = %name,
                "Client session report saved"
            );
            Ok(())
        }
    });
    engine.set_pointer_capabilities({
        let shared = shared.clone();
        move |owner| {
            shared.settings_for(&shared.device(owner)).stream.mouse
                && Os::native_pointers_available()
        }
    });
    engine.set_audio_capabilities({
        let shared = shared.clone();
        move |owner| Os::audio_layout(&shared.audio_selection(owner).current())
    });
    Ok(engine)
}
