//! The rules a change must pass before it is saved.
//!
//! Two of them recur. A value that is already saved stays valid when the device or
//! the encoder it names goes away, so every availability rule first accepts
//! "unchanged". And a request may carry the values its author started from: if they
//! no longer match what is saved, another tab got there first and the change is a
//! [`DraftConflict`].
use crate::{
    platform::{Capabilities, DeviceOption, hardware::EncoderKind},
    settings::{DeviceProfile, SettingFieldError, Settings},
};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::NvencInput;
use serde_json::Value;

/// What the encoders of this host let a setting select.
pub(super) struct EncoderSupport<'a>(&'a Capabilities);

impl<'a> EncoderSupport<'a> {
    pub(super) fn of(capabilities: &'a Capabilities) -> Self {
        Self(capabilities)
    }
    pub(super) fn nvenc(&self) -> bool {
        self.has(EncoderKind::Nvenc)
    }
    pub(super) fn amf(&self) -> bool {
        self.has(EncoderKind::Amf)
    }
    fn has(&self, kind: EncoderKind) -> bool {
        self.0.encoders.iter().any(|encoder| encoder == kind.name())
    }
    /// NVENC that takes BGRA frames.
    pub(super) fn bgra(&self) -> bool {
        self.0.nvenc_bgra && self.nvenc()
    }
    /// An encoder by its name. `auto` leaves the choice to the host.
    pub(super) fn named(&self, name: &str) -> bool {
        name == "auto" || self.0.encoders.iter().any(|encoder| encoder == name)
    }
    /// The NVENC input of the host settings: NV12 always works, BGRA needs the encoder.
    pub(super) fn input(&self, next: &NvencInput, saved: &NvencInput) -> bool {
        next == saved || next.is_default() || self.bgra()
    }
}

pub(super) fn validate_selection(
    next: &str,
    previous: &str,
    devices: &[DeviceOption],
    error: &str,
) -> Result<()> {
    ensure!(
        next.is_empty() || next == previous || devices.iter().any(|d| d.id == next),
        "{error}"
    );
    Ok(())
}

pub(super) fn decode_profile(value: Value) -> Result<DeviceProfile> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let field = error.path().to_string();
        SettingFieldError::new(&field, "Недопустимое значение профиля").into()
    })
}

pub(super) fn validate_virtual_monitor(
    profile: &DeviceProfile,
    previous: &DeviceProfile,
    caps: &Capabilities,
) -> Result<()> {
    if !profile.virtual_monitor {
        return Ok(());
    }
    // A profile that already used the monitor stays editable while the driver is
    // being reinstalled; a new one needs the driver now.
    ensure!(
        caps.virtual_display == Some(true) || previous.virtual_monitor,
        SettingFieldError::new(
            "virtual_monitor",
            "The Rustyshine virtual display driver is not installed"
        )
    );
    Ok(())
}

pub(super) fn validate_profile_capabilities(
    profile: &DeviceProfile,
    old: &DeviceProfile,
    capabilities: &Capabilities,
) -> Result<()> {
    let encoders = EncoderSupport::of(capabilities);
    ensure!(
        profile.windows_encoder == old.windows_encoder
            || profile
                .windows_encoder
                .as_deref()
                .is_none_or(|name| encoders.named(name)),
        SettingFieldError::new("windows_encoder", "Windows encoder unavailable")
    );
    ensure!(
        profile.nvenc == old.nvenc || profile.nvenc.is_none() || encoders.nvenc(),
        SettingFieldError::new("nvenc", "NVENC unavailable")
    );
    // Unlike the host, a device that names its input needs NVENC even for NV12.
    ensure!(
        profile.nvenc_input == old.nvenc_input
            || profile
                .nvenc_input
                .is_none_or(|input| encoders.nvenc() && (input.is_default() || encoders.bgra())),
        SettingFieldError::new("nvenc_input", "NVENC input is unavailable")
    );
    ensure!(
        profile.nvenc_nv12 == old.nvenc_nv12 || profile.nvenc_nv12.is_none() || encoders.nvenc(),
        SettingFieldError::new("nvenc_nv12", "NVENC unavailable")
    );
    ensure!(
        profile.amf == old.amf || profile.amf.is_none() || encoders.amf(),
        SettingFieldError::new("amf", "AMD AMF is unavailable")
    );
    validate_selection(
        profile.microphone_output.as_deref().unwrap_or(""),
        old.microphone_output.as_deref().unwrap_or(""),
        &capabilities.audio_outputs,
        "Устройство для микрофона недоступно",
    )
    .map_err(|error| SettingFieldError::new("microphone_output", &error.to_string()).into())
}

#[derive(Debug)]
pub(crate) struct DraftConflict;

impl std::fmt::Display for DraftConflict {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Настройки изменились. Загрузите сохранённую версию и повторите правку.")
    }
}

impl std::error::Error for DraftConflict {}

pub(super) fn update_stream_settings(settings: &mut Settings, mut body: Value) -> Result<()> {
    let fields = body.as_object_mut().context("Expected stream settings")?;
    if let Some(previous) = fields.remove("previous") {
        let previous = previous
            .as_object()
            .context("Expected previous stream settings")?;
        let mut current = serde_json::to_value(&settings.stream)?;
        current["nvenc_input"] = serde_json::to_value(settings.nvenc_input)?;
        current["nvenc_nv12"] = serde_json::to_value(settings.nvenc_nv12)?;
        current["amf"] = serde_json::to_value(settings.amf)?;
        current["amf_av1"] = serde_json::to_value(settings.amf_av1)?;
        for (key, next) in fields {
            let before = previous
                .get(key)
                .context("Missing previous stream setting")?;
            let saved = current.get(key).context("Unknown stream setting")?;
            // The encoder groups change field by field: two tabs may each edit one.
            if key == "nvenc" || key == "amf" {
                let mut merged = saved
                    .as_object()
                    .context("Expected saved encoder settings")?
                    .clone();
                let before = before
                    .as_object()
                    .context("Expected previous encoder settings")?;
                for (field, value) in next.as_object().context("Expected encoder settings")? {
                    let old = before
                        .get(field)
                        .context("Missing previous encoder setting")?;
                    // An AMF choice left to the driver is absent from the saved value.
                    let latest = match merged.get(field) {
                        Some(latest) => latest,
                        None if key == "amf" => &Value::Null,
                        None => anyhow::bail!("Unknown NVENC setting"),
                    };
                    ensure!(latest == old || latest == value, DraftConflict);
                    merged.insert(field.clone(), value.clone());
                }
                *next = Value::Object(merged);
            } else {
                ensure!(saved == before || saved == next, DraftConflict);
            }
        }
    }
    settings.apply_stream_patch(body)
}

pub(super) fn check_previous<T: serde::de::DeserializeOwned + PartialEq>(
    previous: Option<Value>,
    current: T,
) -> Result<()> {
    if let Some(previous) = previous {
        ensure!(
            serde_json::from_value::<T>(previous)? == current,
            DraftConflict
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn virtual_monitor_needs_the_driver_unless_the_profile_already_used_it() -> Result<()> {
        let old = DeviceProfile::default();
        let profile = DeviceProfile {
            virtual_monitor: true,
            exclusive: true,
            ..DeviceProfile::default()
        };
        let mut caps = Capabilities {
            virtual_display: Some(true),
            ..Default::default()
        };
        validate_virtual_monitor(&profile, &old, &caps)?;
        caps.virtual_display = Some(false);
        let error = validate_virtual_monitor(&profile, &old, &caps).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SettingFieldError>().unwrap().field,
            "virtual_monitor"
        );
        validate_virtual_monitor(&profile, &profile, &caps)?;
        Ok(())
    }

    #[test]
    fn disconnected_selection_survives_unrelated_changes() {
        assert!(validate_selection("unplugged", "unplugged", &[], "missing").is_ok());
        assert!(validate_selection("", "unplugged", &[], "missing").is_ok());
        assert!(validate_selection("unknown", "unplugged", &[], "missing").is_err());
    }

    #[test]
    fn profile_validation_reports_the_field_and_preserves_unavailable_saved_choices() -> Result<()>
    {
        let invalid = decode_profile(json!({"nvenc": {"preset": "invalid"}})).unwrap_err();
        assert_eq!(
            invalid.downcast_ref::<SettingFieldError>().unwrap().field,
            "nvenc.preset"
        );

        let profile = DeviceProfile {
            windows_encoder: Some("NVENC".into()),
            microphone_output: Some("headphones".into()),
            ..Default::default()
        };
        let mut capabilities = Capabilities::default();
        validate_profile_capabilities(&profile, &profile, &capabilities)?;
        let previous = DeviceProfile::default();
        let missing =
            validate_profile_capabilities(&profile, &previous, &capabilities).unwrap_err();
        assert_eq!(
            missing.downcast_ref::<SettingFieldError>().unwrap().field,
            "windows_encoder"
        );
        capabilities.encoders.push("NVENC".into());
        let missing =
            validate_profile_capabilities(&profile, &previous, &capabilities).unwrap_err();
        assert_eq!(
            missing.downcast_ref::<SettingFieldError>().unwrap().field,
            "microphone_output"
        );
        capabilities.audio_outputs.push(DeviceOption {
            id: "headphones".into(),
            name: "Headphones".into(),
            ..Default::default()
        });
        validate_profile_capabilities(&profile, &previous, &capabilities)?;
        validate_profile_capabilities(&previous, &profile, &capabilities)?;
        Ok(())
    }

    #[test]
    fn stale_settings_are_reported_as_conflicts_and_legacy_writes_still_work() -> Result<()> {
        use crate::host::network::Network;
        let current = Network::default();
        check_previous(None, current)?;
        check_previous(Some(serde_json::to_value(current)?), current)?;
        let stale = Network {
            base: current.base - 1,
            ..current
        };
        let conflict = check_previous(Some(serde_json::to_value(stale)?), current).unwrap_err();
        assert!(conflict.is::<DraftConflict>());

        let current = Some(DeviceProfile {
            name: "Another tab".into(),
            ..Default::default()
        });
        let conflict = check_previous(Some(Value::Null), current).unwrap_err();
        assert!(conflict.is::<DraftConflict>());
        Ok(())
    }

    #[test]
    fn stream_edits_merge_disjoint_fields_and_reject_conflicting_updates() -> Result<()> {
        let mut settings = Settings::default();
        update_stream_settings(
            &mut settings,
            json!({"nvenc":{"vbv_increase":25},"previous":{"nvenc":{"vbv_increase":0}}}),
        )?;
        update_stream_settings(
            &mut settings,
            json!({"nvenc":{"preset":5},"previous":{"nvenc":{"preset":null}}}),
        )?;
        assert_eq!(settings.stream.nvenc.vbv_increase, 25);
        assert_eq!(settings.stream.nvenc.preset, Some(5));

        let conflict = update_stream_settings(
            &mut settings,
            json!({"keyboard":false,"nvenc":{"preset":6},
                "previous":{"keyboard":true,"nvenc":{"preset":null}}}),
        )
        .unwrap_err();
        assert!(conflict.is::<DraftConflict>());
        assert!(settings.stream.keyboard);
        assert_eq!(settings.stream.nvenc.preset, Some(5));

        update_stream_settings(&mut settings, json!({"nvenc":{"preset":2}}))?;
        assert_eq!(settings.stream.nvenc.vbv_increase, 0);
        assert_eq!(settings.stream.nvenc.preset, Some(2));
        Ok(())
    }
}
