//! `/notices`: what the tray tells the owner about, cheap enough to poll every couple
//! of seconds. `/state` also enumerates displays, encoders and presets.
use super::Panel;
use crate::settings::Profiles;
use serde_json::{Value, json};

impl Panel {
    pub(super) fn notices(&self) -> Value {
        let session = self.session.lock().unwrap();
        let named = self.engine.client_names().remove(&session.client);
        let device = device_label(&self.profiles.lock().unwrap(), &session.client, named);
        json!({
            "session": {
                "active": session.active,
                "device": device,
                "application": session.application,
            },
            "pairing": self.engine.pending_pairing().map(|(_, label)| label),
        })
    }
}

/// The name the owner gave the device, the one it gave itself (`named`), or the start of its
/// certificate fingerprint.
fn device_label(profiles: &Profiles, fingerprint: &str, named: Option<String>) -> String {
    profiles
        .devices
        .get(fingerprint)
        .map(|profile| profile.name.trim())
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .or(named)
        .unwrap_or_else(|| fingerprint.chars().take(8).collect())
}

#[cfg(test)]
mod tests {
    use super::super::tests::loopback_panel;
    use crate::platform;

    #[test]
    fn notices_name_the_device_and_the_pairing_request() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let fingerprint = "ab12cd34ef56".repeat(4);
        {
            let mut session = panel.session.lock().unwrap();
            session.active = true;
            session.client = fingerprint.clone();
            session.application = "World of Warcraft".into();
        }
        let notices = panel.api("/notices", None, platform::Capabilities::default)?;
        assert_eq!(notices["session"]["active"], true);
        assert_eq!(notices["session"]["device"], "ab12cd34");
        assert_eq!(notices["session"]["application"], "World of Warcraft");
        assert!(notices["pairing"].is_null());

        let profile = crate::settings::DeviceProfile {
            name: "MacBook".into(),
            ..Default::default()
        };
        panel
            .profiles
            .lock()
            .unwrap()
            .devices
            .insert(fingerprint, profile);
        let notices = panel.api("/notices", None, platform::Capabilities::default)?;
        assert_eq!(notices["session"]["device"], "MacBook");
        Ok(())
    }
}
