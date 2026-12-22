//! What the panel can ask of the host.
//!
//! [`Route`] lists every request. `state` answers the two reads; `settings`,
//! `profiles` and `host` make the changes; `validation` holds the rules a change
//! must pass.
mod host;
mod notices;
mod profiles;
mod settings;
mod state;
mod validation;

pub(crate) use validation::DraftConflict;

use super::Panel;
use crate::platform::{self, Capabilities, Os, Platform};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use settings::SettingsEdit;

/// A request the API serves. The transport adds its own: `/admin/…`,
/// `/settings/session-access`, `/settings/autostart` and `/virtual-microphone/install`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    State,
    Hardware,
    /// What the tray announces: the connected device and a pairing request.
    Notices,
    /// The last minutes of the running or last stream, second by second.
    Timeline,
    /// Games installed through Steam or the Epic Games Launcher, not yet in the catalog.
    FoundGames,
    Settings(SettingsEdit),
    Network,
    ApproveGame,
    RejectPairing,
    Pin,
    Onboarding,
    RefreshHardware,
    StartHardwareTest,
    CancelHardwareTest,
    Profile,
    ProfilePreset,
    RemoveUnpairedProfile,
    Restore,
    Unpair,
    /// Served by the operating system, if it knows the path.
    System(&'static str),
}

const ROUTES: [(&str, Route); 32] = [
    ("/settings/updates", Route::Settings(SettingsEdit::Updates)),
    ("/state", Route::State),
    ("/games/found", Route::FoundGames),
    ("/notices", Route::Notices),
    ("/timeline", Route::Timeline),
    ("/hardware", Route::Hardware),
    ("/settings", Route::Settings(SettingsEdit::Catalog)),
    ("/settings/preset", Route::Settings(SettingsEdit::Preset)),
    (
        "/settings/outputs/reset",
        Route::Settings(SettingsEdit::ResetOutputs),
    ),
    (
        "/settings/extensions",
        Route::Settings(SettingsEdit::Extensions),
    ),
    (
        "/settings/experiments",
        Route::Settings(SettingsEdit::Experiments),
    ),
    ("/settings/stream", Route::Settings(SettingsEdit::Stream)),
    ("/settings/display", Route::Settings(SettingsEdit::Display)),
    ("/settings/audio", Route::Settings(SettingsEdit::Audio)),
    ("/games/save", Route::Settings(SettingsEdit::SaveGame)),
    ("/games/remove", Route::Settings(SettingsEdit::RemoveGame)),
    ("/games/approve", Route::ApproveGame),
    ("/settings/network", Route::Network),
    ("/pair/reject", Route::RejectPairing),
    ("/pin", Route::Pin),
    ("/onboarding", Route::Onboarding),
    ("/hardware/refresh", Route::RefreshHardware),
    ("/hardware/test", Route::StartHardwareTest),
    ("/hardware/test/cancel", Route::CancelHardwareTest),
    ("/profile", Route::Profile),
    ("/profile/preset", Route::ProfilePreset),
    ("/profile/remove-unpaired", Route::RemoveUnpairedProfile),
    ("/restore", Route::Restore),
    ("/revoke", Route::Unpair),
    ("/unpair", Route::Unpair),
    ("/authorize-display", Route::System("/authorize-display")),
    (
        "/discard-display-journal",
        Route::System("/discard-display-journal"),
    ),
];

impl Route {
    pub(crate) fn parse(path: &str) -> Option<Self> {
        ROUTES
            .iter()
            .find(|(known, _)| *known == path)
            .map(|(_, route)| *route)
    }
}

impl Panel {
    /// Serve one request. A read has no body; a change answers `{}`. `capabilities`
    /// is asked only by the requests that need the hardware inventory.
    pub fn api(
        &self,
        path: &str,
        body: Option<Value>,
        capabilities: impl FnOnce() -> Capabilities,
    ) -> Result<Value> {
        let route = Route::parse(path);
        let Some(body) = body else {
            return match route {
                Some(Route::Hardware) => Ok(self.hardware()),
                Some(Route::State) => {
                    let capabilities = capabilities();
                    self.keep_display_ids(&capabilities.displays);
                    Ok(self.state(capabilities))
                }
                Some(Route::Notices) => Ok(self.notices()),
                Some(Route::Timeline) => Ok(self.timeline()),
                Some(Route::FoundGames) => Ok(self.found_games()),
                _ => Err(anyhow!("POST required")),
            };
        };
        match route.context("Unknown panel request")? {
            Route::State
            | Route::Hardware
            | Route::Notices
            | Route::Timeline
            | Route::FoundGames => {
                bail!("Unknown panel request")
            }
            Route::Settings(edit) => self.change_settings(edit, body, &capabilities())?,
            Route::Network => self.stage_network(body)?,
            Route::ApproveGame => {
                // Elsewhere there is nothing to approve: only Windows launches games.
                ensure!(Os::GAMES, "Unknown panel request");
                self.check_game_to_approve(&body)?;
            }
            Route::RejectPairing => self.reject_pairing(body)?,
            Route::Pin => self.register_pin(body)?,
            Route::Onboarding => self.set_onboarding(&body)?,
            Route::RefreshHardware => {
                platform::hardware::snapshot(true);
            }
            Route::StartHardwareTest => self.start_hardware_test(&capabilities())?,
            Route::CancelHardwareTest => self.cancel_hardware_test(),
            Route::Profile => self.save_profile(&body, capabilities)?,
            Route::ProfilePreset => self.apply_device_preset(&body, capabilities)?,
            Route::RemoveUnpairedProfile => self.remove_unpaired_profile(&body)?,
            Route::Restore => self.restore_displays()?,
            Route::Unpair => self.unpair(&body)?,
            Route::System(path) => Os::panel_action(path).context("Unknown panel request")??,
        }
        Ok(json!({}))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::sync::{Arc, Mutex};

    /// A panel on loopback with default settings, for tests that call the API.
    pub(in crate::panel) fn loopback_panel(dir: &std::path::Path) -> Result<Panel> {
        let (network, engine) = crate::host::testing::loopback_engine(dir)?;
        let (restore, _) = crossbeam_channel::bounded(1);
        Ok(Panel {
            network: Mutex::new(network),
            engine,
            settings: Arc::new(Mutex::new(Settings::default())),
            path: dir.join("settings.json"),
            profiles: Default::default(),
            profiles_path: dir.join("devices.json"),
            saving: Mutex::default(),
            detail: Default::default(),
            screen_is_labelled: false,
            session: Default::default(),
            restore,
            status: Arc::new(Mutex::new(crate::host::HostStatus::Waiting)),
            test: crate::host::benchmark::TestStore::new(dir.join("hardware-test.json")),
        })
    }

    /// The paths the React panel posts to, read from its sources.
    fn posted_paths() -> Vec<String> {
        fn collect(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, found);
                    continue;
                }
                if !matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("ts" | "tsx")
                ) {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                let mut rest = source.as_str();
                while let Some(at) = rest.find("post(") {
                    rest = &rest[at + "post(".len()..];
                    // The path is the first argument, on this line or the next.
                    if let Some(argument) = rest.trim_start().strip_prefix('"')
                        && let Some(end) = argument.find('"')
                    {
                        found.push(argument[..end].to_owned());
                    }
                }
            }
        }
        let mut found = Vec::new();
        collect(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/src"),
            &mut found,
        );
        found.sort();
        found.dedup();
        found
    }

    #[test]
    fn every_request_of_the_react_panel_has_a_route() {
        let posted = posted_paths();
        assert!(
            posted.len() >= 20,
            "the sources of the panel were not found"
        );
        // Served by the transport before the API sees them.
        let transport = [
            "/admin/config",
            "/admin/login",
            "/admin/logout",
            "/settings/session-access",
            "/settings/autostart",
            "/virtual-microphone/install",
        ];
        let unknown: Vec<_> = posted
            .iter()
            .filter(|path| !transport.contains(&path.as_str()) && Route::parse(path).is_none())
            .collect();
        assert!(unknown.is_empty(), "no route for {unknown:?}");
    }

    #[test]
    fn a_read_needs_no_body_and_a_change_needs_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let no_inventory = || -> Capabilities { panic!("must not read the hardware") };
        let error = |path, body| panel.api(path, body, no_inventory).unwrap_err().to_string();
        assert_eq!(error("/pin", None), "POST required");
        assert_eq!(error("/nothing", None), "POST required");
        assert_eq!(error("/nothing", Some(json!({}))), "Unknown panel request");
        assert_eq!(error("/state", Some(json!({}))), "Unknown panel request");
        assert_eq!(error("/timeline", Some(json!({}))), "Unknown panel request");
        assert_eq!(
            panel.api("/onboarding", Some(json!({"done": true})), no_inventory)?,
            json!({})
        );
        assert_eq!(panel.settings.lock().unwrap().onboarding_done, Some(true));
        Ok(())
    }
}
