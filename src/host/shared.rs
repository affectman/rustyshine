//! What the host loop, the engine callbacks and the panel read and write together.
use super::{
    HostStatus, SessionSummary,
    settings::{DeviceProfile, Profiles, Settings},
};
use crate::platform::AudioSelection;
use anyhow::Result;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct Shared {
    pub settings: Arc<Mutex<Settings>>,
    pub profiles: Arc<Mutex<Profiles>>,
    pub status: Arc<Mutex<HostStatus>>,
    /// The label of the screen being streamed. Empty between sessions.
    pub screen: Arc<Mutex<String>>,
    pub session: Arc<Mutex<SessionSummary>>,
}

impl Shared {
    /// The saved profile of a device. A device without a readable profile gets the
    /// host settings: this serves the queries a client makes before it streams.
    pub fn device(&self, owner: &str) -> DeviceProfile {
        self.profiles
            .lock()
            .unwrap()
            .devices
            .get(owner)
            .cloned()
            .unwrap_or_default()
    }

    /// The profile a session of this device runs with. A profile that failed
    /// validation refuses the session instead of silently streaming without it.
    pub fn session_profile(&self, owner: &str) -> Result<DeviceProfile> {
        self.profiles.lock().unwrap().for_session(owner)
    }

    /// The host settings with a device profile applied.
    pub fn settings_for(&self, profile: &DeviceProfile) -> Settings {
        self.settings.lock().unwrap().for_device(profile)
    }

    /// The audio endpoint of a device, followed while its stream runs.
    pub fn audio_selection(&self, owner: &str) -> AudioSelection {
        AudioSelection {
            settings: self.settings.clone(),
            profiles: self.profiles.clone(),
            owner: owner.to_owned(),
        }
    }
}
