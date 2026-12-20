//! The profiles of paired devices, and the end of a pairing.
use super::{
    Panel,
    validation::{
        check_previous, decode_profile, validate_profile_capabilities, validate_selection,
        validate_virtual_monitor,
    },
};
use crate::{
    host::tuning::{self, Scope},
    platform::Capabilities,
    settings::{DeviceProfile, Profiles, save_json},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

impl Panel {
    /// The fingerprint a request names, which must belong to a paired device.
    fn paired_device<'a>(&self, body: &'a Value) -> Result<&'a str> {
        let fingerprint = body["fingerprint"].as_str().context("fingerprint")?;
        ensure!(
            self.engine.clients().iter().any(|x| x == fingerprint),
            "Device is not paired"
        );
        Ok(fingerprint)
    }

    /// Replace the saved profile of a device. `edit` gets the profile as saved and
    /// returns the new one, checked against what the host can do. The request may
    /// carry the profile its author started from: if another tab saved in between,
    /// the change is a conflict. The new profile is saved before it becomes current.
    fn change_profile(
        &self,
        fingerprint: &str,
        body: &Value,
        edit: impl FnOnce(&DeviceProfile) -> Result<DeviceProfile>,
    ) -> Result<()> {
        self.edit_profiles(|profiles| {
            check_previous(
                body.get("previous").cloned(),
                profiles.devices.get(fingerprint).cloned(),
            )?;
            let old = profiles
                .devices
                .get(fingerprint)
                .cloned()
                .unwrap_or_default();
            let profile = edit(&old)?;
            let mut next = profiles.clone();
            next.insert(fingerprint.to_string(), profile)?;
            save_json(&self.profiles_path, &next)?;
            *profiles = next;
            Ok(())
        })
    }

    /// Run `edit` on a copy of the profiles, which it saves before it changes it, and
    /// make the copy current. The profiles stay unlocked while the file is written.
    fn edit_profiles<T>(&self, edit: impl FnOnce(&mut Profiles) -> Result<T>) -> Result<T> {
        let _saving = self.saving.lock().unwrap();
        let mut profiles = self.profiles.lock().unwrap().clone();
        let result = edit(&mut profiles);
        *self.profiles.lock().unwrap() = profiles;
        result
    }

    /// `/profile`: the owner edited the profile of a device.
    pub(super) fn save_profile(
        &self,
        body: &Value,
        capabilities: impl FnOnce() -> Capabilities,
    ) -> Result<()> {
        let fingerprint = self.paired_device(body)?;
        let mut profile = decode_profile(body["profile"].clone())?;
        profile.name = profile.name.trim().to_owned();
        let capabilities = capabilities();
        self.change_profile(fingerprint, body, |old| {
            validate_profile_capabilities(&profile, old, &capabilities)?;
            validate_selection(
                profile.audio_output.as_deref().unwrap_or(""),
                old.audio_output.as_deref().unwrap_or(""),
                &capabilities.audio_outputs,
                "Источник звука недоступен",
            )?;
            validate_selection(
                &profile.display,
                &old.display,
                &capabilities.displays,
                "Выбранный экран недоступен",
            )?;
            validate_virtual_monitor(&profile, old, &capabilities)?;
            ensure!(
                !profile.match_mode || old.match_mode || capabilities.match_mode,
                "This host cannot change the display mode"
            );
            // Only a host that streams the lock screen may lock behind a device: on any
            // other the device would lock itself out of the computer.
            ensure!(
                !profile.lock_after_stream
                    || old.lock_after_stream
                    || capabilities.lock_after_stream,
                "This host cannot lock the computer after a stream"
            );
            Ok(profile)
        })
    }

    /// `/profile/preset`: a preset for one device, or back to following the host.
    pub(super) fn apply_device_preset(
        &self,
        body: &Value,
        capabilities: impl FnOnce() -> Capabilities,
    ) -> Result<()> {
        let fingerprint = self.paired_device(body)?;
        let capabilities = capabilities();
        let settings = self.settings.lock().unwrap().clone();
        let inputs = self.tuning_inputs(&capabilities, &settings);
        let catalog = tuning::catalog(&inputs, Scope::Device);
        let preset = match body["id"].as_str() {
            Some("inherit") => None,
            _ => Some(tuning::find(
                &catalog,
                serde_json::from_value(body["id"].clone()).context("Unknown preset")?,
            )?),
        };
        self.change_profile(fingerprint, body, |old| {
            let profile = tuning::apply_device(old, preset);
            validate_profile_capabilities(&profile, old, &capabilities)?;
            Ok(profile)
        })
    }

    /// `/unpair` and `/revoke`: end the trust in a device and drop its profile.
    pub(super) fn unpair(&self, body: &Value) -> Result<()> {
        let fingerprint = body["fingerprint"].as_str().context("fingerprint")?;
        let revoked = self.engine.revoke(fingerprint);
        let still_paired = self
            .engine
            .clients()
            .iter()
            .any(|client| client == fingerprint);
        self.edit_profiles(|profiles| {
            finish_unpair(
                profiles,
                &self.profiles_path,
                fingerprint,
                revoked,
                still_paired,
            )
        })
    }

    /// `/profile/remove-unpaired`: drop the profile a device left behind.
    pub(super) fn remove_unpaired_profile(&self, body: &Value) -> Result<()> {
        let fingerprint = body["fingerprint"].as_str().context("fingerprint")?;
        ensure!(
            !self
                .engine
                .clients()
                .iter()
                .any(|client| client == fingerprint),
            "The device was paired again. Refresh the device list."
        );
        self.edit_profiles(|profiles| {
            remove_saved_profile(profiles, &self.profiles_path, fingerprint)?;
            Ok(())
        })
    }
}

fn finish_unpair(
    profiles: &mut Profiles,
    path: &std::path::Path,
    fingerprint: &str,
    revoked: Result<bool>,
    still_paired: bool,
) -> Result<()> {
    if still_paired {
        revoked.context("Could not revoke trust in the device")?;
        anyhow::bail!("The device is still paired");
    }
    let removed = remove_saved_profile(profiles, path, fingerprint)
        .context("Trust was revoked, but the device profile was not removed")?;
    ensure!(removed || !matches!(revoked, Ok(false)), "Device not found");
    revoked
        .map(|_| ())
        .context("Trust was revoked, but the end of the session was not confirmed")
}

fn remove_saved_profile(
    profiles: &mut Profiles,
    path: &std::path::Path,
    fingerprint: &str,
) -> Result<bool> {
    if !profiles.devices.contains_key(fingerprint) && !profiles.errors.contains_key(fingerprint) {
        return Ok(false);
    }
    let mut next = profiles.clone();
    next.remove(fingerprint);
    save_json(path, &next)?;
    *profiles = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::tests::loopback_panel;
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_cleanup_can_retry_after_trust_was_revoked() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profiles.json");
        let mut profiles = Profiles::default();
        profiles.insert("client".into(), DeviceProfile::default())?;
        assert!(finish_unpair(&mut profiles, dir.path(), "client", Ok(true), false).is_err());
        assert!(profiles.devices.contains_key("client"));
        finish_unpair(&mut profiles, &path, "client", Ok(false), false)?;
        assert!(
            !crate::settings::load_profiles(&path)?
                .devices
                .contains_key("client")
        );
        assert!(!profiles.devices.contains_key("client"));
        Ok(())
    }

    #[test]
    fn profile_is_preserved_if_the_device_is_still_trusted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profiles.json");
        let mut profiles = Profiles::default();
        profiles.insert("client".into(), DeviceProfile::default())?;
        let error = finish_unpair(
            &mut profiles,
            &path,
            "client",
            Err(anyhow::anyhow!("storage")),
            true,
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("storage"));
        assert!(profiles.devices.contains_key("client"));
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn only_a_paired_device_gets_a_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let no_inventory = || -> Capabilities { panic!("refused before the inventory is read") };
        let body = json!({"fingerprint": "stranger", "profile": {"name": "TV"}});
        let error = panel.save_profile(&body, no_inventory).unwrap_err();
        assert_eq!(error.to_string(), "Device is not paired");
        let error = panel
            .apply_device_preset(
                &json!({"fingerprint": "stranger", "id": "inherit"}),
                no_inventory,
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "Device is not paired");
        assert!(panel.save_profile(&json!({}), no_inventory).is_err());
        assert!(!panel.profiles_path.exists());
        Ok(())
    }
}
