//! Changes to the host settings and to the game catalog, which lives in them.
use super::{
    Panel,
    validation::{EncoderSupport, check_previous, update_stream_settings, validate_selection},
};
use crate::{
    host::tuning::{self, Scope, TuningFields},
    platform::{Capabilities, DeviceOption, find_display},
    settings::{Game, Profiles, Settings, save_json},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

/// One way to change the host settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsEdit {
    /// Apply a preset of the catalog.
    Preset,
    /// The screen, the audio source and the whole game catalog at once.
    Catalog,
    Stream,
    Extensions,
    Experiments,
    Display,
    Audio,
    /// Back to the default screen and audio source.
    ResetOutputs,
    SaveGame,
    RemoveGame,
    /// The daily look for a newer release, on or off.
    Updates,
}

const DESKTOP_ONLY: &str = "На этом хосте доступен рабочий стол";

impl Panel {
    /// Write a chosen display down by the id it has now, when the settings still know it by
    /// an older one: the number that 1.11 and earlier kept, or the id from before the GPU
    /// driver was installed again. A display that is off keeps the id it was chosen by.
    pub(super) fn keep_display_ids(&self, displays: &[DeviceOption]) {
        let renamed = |saved: &str| {
            find_display(displays, saved)
                .filter(|display| display.id != saved)
                .map(|display| display.id.clone())
        };
        // Asked with every look at the panel: only a change waits for the files.
        let host = renamed(&self.settings.lock().unwrap().display).is_some();
        let devices = |profiles: &Profiles| {
            let mut displays = profiles.devices.values().map(|p| &p.display);
            displays.any(|display| renamed(display).is_some())
        };
        if !host && !devices(&self.profiles.lock().unwrap()) {
            return;
        }
        let _saving = self.saving.lock().unwrap();
        let settings = {
            let mut settings = self.settings.lock().unwrap();
            renamed(&settings.display).map(|id| {
                settings.display = id;
                settings.clone()
            })
        };
        let profiles = {
            let mut profiles = self.profiles.lock().unwrap();
            let mut changed = false;
            for profile in profiles.devices.values_mut() {
                if let Some(id) = renamed(&profile.display) {
                    profile.display = id;
                    changed = true;
                }
            }
            changed.then(|| profiles.clone())
        };
        // The change is in memory either way, so a file that cannot be written is told once.
        let saved = settings
            .map_or(Ok(()), |settings| settings.save(&self.path))
            .and_then(|()| {
                profiles.map_or(Ok(()), |profiles| save_json(&self.profiles_path, &profiles))
            });
        if let Err(e) = saved {
            tracing::warn!("Saving the ids of the chosen displays: {e:#}");
        }
    }

    /// Change the host settings. The edit works on a copy, which is validated and
    /// saved before it replaces the current settings: a refused or unsaved change
    /// leaves no trace. Readers of the settings do not wait for the file (`saving`).
    pub(super) fn change_settings(
        &self,
        edit: SettingsEdit,
        body: Value,
        capabilities: &Capabilities,
    ) -> Result<()> {
        let saving = self.saving.lock().unwrap();
        let settings = self.settings.lock().unwrap().clone();
        let mut next = settings.clone();
        match edit {
            SettingsEdit::Preset => {
                self.apply_host_preset(&mut next, &settings, capabilities, &body)?
            }
            SettingsEdit::Catalog => replace_catalog(&mut next, capabilities, body)?,
            SettingsEdit::Stream => edit_stream(&mut next, &settings, capabilities, body)?,
            SettingsEdit::Extensions => edit_extensions(&mut next, &settings, capabilities, &body)?,
            SettingsEdit::Experiments => {
                edit_experiments(&mut next, &settings, capabilities, &body)?
            }
            SettingsEdit::Display => {
                next.display = body["display"]
                    .as_str()
                    .context("Select a display")?
                    .to_owned();
            }
            SettingsEdit::Audio => {
                next.audio_output = body["audio_output"]
                    .as_str()
                    .context("Select an audio source")?
                    .to_owned();
            }
            SettingsEdit::ResetOutputs => {
                next.display.clear();
                next.audio_output.clear();
            }
            SettingsEdit::SaveGame => save_game(&mut next, capabilities, body)?,
            SettingsEdit::RemoveGame => remove_game(&mut next, capabilities, &body)?,
            SettingsEdit::Updates => {
                next.no_update_check = !body["check"].as_bool().context("Expected check")?;
            }
        }
        validate_selection(
            &next.display,
            &settings.display,
            &capabilities.displays,
            "Экран недоступен",
        )?;
        validate_selection(
            &next.audio_output,
            &settings.audio_output,
            &capabilities.audio_outputs,
            "Источник звука недоступен",
        )?;
        next.save(&self.path)?;
        if settings.games != next.games {
            self.engine.set_applications(next.apps());
        }
        let restrict_clipboard = settings.extensions.clipboard && !next.extensions.clipboard;
        let mask = next.extensions.mask();
        self.engine
            .set_session_takeover(next.extensions.session_takeover);
        self.engine
            .set_stream_experiments(next.experiments.stream());
        let added: Vec<_> = next
            .apps()
            .into_iter()
            .filter_map(|app| {
                let game = next.games.iter().find(|game| game.name == app.title)?;
                (!settings.games.contains(game)).then(|| (game.clone(), app.id()))
            })
            .collect();
        *self.settings.lock().unwrap() = next;
        drop(saving);
        for (game, app) in added {
            self.add_cover(&game, app);
        }
        if restrict_clipboard {
            // Profile changes apply at the next negotiation. Keep the old global
            // PNG restriction for the running generation if it inherited clipboard.
            let generation = self.session.lock().unwrap().inherited_clipboard_generation;
            if let Some(generation) = generation {
                self.engine.refresh_clipboard_policy(generation, mask);
            }
        }
        Ok(())
    }

    fn apply_host_preset(
        &self,
        next: &mut Settings,
        current: &Settings,
        capabilities: &Capabilities,
        body: &Value,
    ) -> Result<()> {
        let inputs = self.tuning_inputs(capabilities, next);
        let catalog = tuning::catalog(&inputs, Scope::Host);
        let id = serde_json::from_value(body["id"].clone()).context("Unknown preset")?;
        check_previous(body.get("previous").cloned(), TuningFields::of(next))?;
        tuning::apply_host(next, tuning::find(&catalog, id)?);
        next.stream.validate()?;
        ensure!(
            EncoderSupport::of(capabilities).input(&next.nvenc_input, &current.nvenc_input),
            "NVENC BGRA is unavailable"
        );
        Ok(())
    }
}

fn replace_catalog(next: &mut Settings, capabilities: &Capabilities, body: Value) -> Result<()> {
    let has_audio = body.get("audio_output").is_some();
    let requested: Settings = serde_json::from_value(body)?;
    if requested.games != next.games {
        ensure!(capabilities.games, DESKTOP_ONLY);
        next.replace_games(requested.games)?;
    }
    next.display = requested.display;
    if has_audio {
        next.audio_output = requested.audio_output;
    }
    Ok(())
}

fn edit_stream(
    next: &mut Settings,
    current: &Settings,
    capabilities: &Capabilities,
    body: Value,
) -> Result<()> {
    update_stream_settings(next, body)?;
    let encoders = EncoderSupport::of(capabilities);
    let stream = &next.stream;
    ensure!(
        encoders.input(&next.nvenc_input, &current.nvenc_input),
        "NVENC BGRA is unavailable"
    );
    ensure!(
        next.nvenc_nv12 == current.nvenc_nv12 || next.nvenc_nv12.is_default() || encoders.nvenc(),
        crate::settings::SettingFieldError::new("nvenc_nv12", "NVENC unavailable")
    );
    ensure!(
        stream.nvenc == current.stream.nvenc
            || stream.nvenc == Default::default()
            || encoders.nvenc(),
        crate::settings::SettingFieldError::new("nvenc", "NVENC unavailable")
    );
    ensure!(
        next.amf == current.amf || next.amf.is_default() || encoders.amf(),
        crate::settings::SettingFieldError::new("amf", "AMD AMF is unavailable")
    );
    ensure!(
        next.amf_av1 == current.amf_av1 || !next.amf_av1 || encoders.amf(),
        crate::settings::SettingFieldError::new("amf_av1", "AMD AMF is unavailable")
    );
    ensure!(
        stream.linux_encoder == current.stream.linux_encoder
            || encoders.named(&stream.linux_encoder),
        crate::settings::SettingFieldError::new("linux_encoder", "Linux encoder unavailable")
    );
    ensure!(
        stream.windows_encoder == current.stream.windows_encoder
            || encoders.named(&stream.windows_encoder),
        crate::settings::SettingFieldError::new("windows_encoder", "Windows encoder unavailable")
    );
    Ok(())
}

fn edit_extensions(
    next: &mut Settings,
    current: &Settings,
    capabilities: &Capabilities,
    body: &Value,
) -> Result<()> {
    let mut merged = serde_json::to_value(&next.extensions)?;
    merged
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().context("Expected settings")?.clone());
    next.extensions = serde_json::from_value(merged)?;
    let output = &next.extensions.microphone_output;
    ensure!(
        output.is_empty()
            || *output == current.extensions.microphone_output
            || capabilities.audio_outputs.iter().any(|o| o.id == *output),
        "Microphone device unavailable"
    );
    Ok(())
}

fn edit_experiments(
    next: &mut Settings,
    current: &Settings,
    capabilities: &Capabilities,
    body: &Value,
) -> Result<()> {
    let mut merged = serde_json::to_value(&next.experiments)?;
    merged
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().context("Expected settings")?.clone());
    next.experiments = serde_json::from_value(merged)?;
    next.experiments.validate()?;
    // Pacing is part of the protocol on every OS; the rest belongs to NVENC.
    let nvenc_only = |e: &crate::settings::ExperimentSettings| {
        (e.reference_invalidation, e.fused_cursor, e.gpu_priority)
    };
    ensure!(
        nvenc_only(&next.experiments) == nvenc_only(&current.experiments)
            || nvenc_only(&next.experiments) == (false, false, None)
            || EncoderSupport::of(capabilities).nvenc(),
        "NVENC unavailable"
    );
    Ok(())
}

impl Panel {
    /// `/games/found`: what the launchers installed and the catalog does not hold yet.
    pub(super) fn found_games(&self) -> Value {
        #[cfg(windows)]
        {
            let catalog = self.settings.lock().unwrap().games.clone();
            let found: Vec<_> = crate::host::library::discover(&crate::platform::game_sources())
                .into_iter()
                .filter(|found| {
                    !catalog.iter().any(|game| {
                        game.name.eq_ignore_ascii_case(&found.game.name)
                            || (game.executable == found.game.executable
                                && game.args == found.game.args)
                    })
                })
                .collect();
            serde_json::json!({ "games": found })
        }
        #[cfg(not(windows))]
        serde_json::json!({ "games": [] })
    }

    /// A game of Steam added to the catalog gets the cover Steam keeps for it, unless the
    /// owner already put one there. A cover that cannot be written costs nothing else.
    fn add_cover(&self, game: &Game, app: i32) {
        #[cfg(windows)]
        {
            let Some(source) =
                crate::host::library::cover_for(game, &crate::platform::game_sources())
            else {
                return;
            };
            let Some(profile) = self.path.parent() else {
                return;
            };
            let destination = profile.join("covers").join(format!("{app}.png"));
            if destination.exists() {
                return;
            }
            if let Err(error) = crate::host::library::write_cover(&source, &destination) {
                tracing::warn!("The cover of a game was not saved: {error:#}");
            }
        }
        #[cfg(not(windows))]
        let _ = (game, app);
    }
}

fn save_game(next: &mut Settings, capabilities: &Capabilities, body: Value) -> Result<()> {
    #[derive(Deserialize)]
    struct Edit {
        original: Option<Game>,
        game: Game,
    }
    ensure!(capabilities.games, DESKTOP_ONLY);
    let edit: Edit = serde_json::from_value(body)?;
    next.edit_game(edit.original.as_ref(), edit.game)
}

fn remove_game(next: &mut Settings, capabilities: &Capabilities, body: &Value) -> Result<()> {
    ensure!(capabilities.games, DESKTOP_ONLY);
    next.remove_game(&serde_json::from_value(body["game"].clone())?)
}

#[cfg(test)]
mod tests {
    use super::super::tests::loopback_panel;
    use super::*;
    use crate::settings::{DeviceProfile, load_profiles};
    use serde_json::json;

    #[test]
    fn experiments_are_validated_and_reach_the_saved_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let none = Capabilities::default();
        let nvenc = Capabilities {
            encoders: vec!["NVENC".into()],
            ..Capabilities::default()
        };
        let change = |body, capabilities: &Capabilities| {
            panel.change_settings(SettingsEdit::Experiments, body, capabilities)
        };
        // Pacing belongs to the protocol and works with any encoder.
        change(json!({"video_pacing": true}), &none)?;
        // The NVENC experiments need NVENC, and the priority stays in range.
        assert!(change(json!({"reference_invalidation": false}), &none).is_err());
        assert!(change(json!({"gpu_priority": 7}), &none).is_err());
        assert!(change(json!({"gpu_priority": 8}), &nvenc).is_err());
        assert!(change(json!({"unknown": true}), &nvenc).is_err());
        change(
            json!({"reference_invalidation": false, "gpu_priority": 7}),
            &nvenc,
        )?;
        let saved = Settings::load(&panel.path)?.experiments;
        assert!(!saved.stream().reference_invalidation);
        assert_eq!(saved.gpu_priority, Some(7));
        assert_eq!(saved.encoder().gpu_priority, Some(7));
        assert!(saved.video_pacing && saved.stream().video_pacing);
        // Defaults stay out of the file, so older hosts can read it.
        change(
            json!({"video_pacing": false, "reference_invalidation": true, "gpu_priority": null}),
            &nvenc,
        )?;
        let file: Value = serde_json::from_slice(&std::fs::read(&panel.path)?)?;
        assert!(file.get("experiments").is_none());
        Ok(())
    }

    #[test]
    fn changes_made_at_the_same_time_keep_each_other() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let option = |id: String| DeviceOption {
            name: id.clone(),
            id,
            ..Default::default()
        };
        let capabilities = Capabilities {
            displays: (0..2).map(|i| option(format!("screen{i}"))).collect(),
            audio_outputs: (0..2).map(|i| option(format!("speakers{i}"))).collect(),
            ..Default::default()
        };
        // Each change copies the settings, saves the copy and swaps it in. Two tabs
        // saving at once must not swap in a copy that misses the other's change.
        std::thread::scope(|scope| {
            for (edit, field, prefix) in [
                (SettingsEdit::Display, "display", "screen"),
                (SettingsEdit::Audio, "audio_output", "speakers"),
            ] {
                let (panel, capabilities) = (&panel, &capabilities);
                scope.spawn(move || {
                    for round in 0..20 {
                        let body = json!({ field: format!("{prefix}{}", round % 2) });
                        panel.change_settings(edit, body, capabilities).unwrap();
                    }
                });
            }
        });
        let current = panel.settings.lock().unwrap().clone();
        let saved = Settings::load(&panel.path)?;
        for settings in [current, saved] {
            assert_eq!(settings.display, "screen1");
            assert_eq!(settings.audio_output, "speakers1");
        }
        Ok(())
    }

    #[test]
    fn a_display_kept_by_its_number_is_written_down_by_its_monitor() -> Result<()> {
        const DELL: &str = r"\\?\DISPLAY#DELA0B1#5&1a2b3c&0&UID4352#{e6f07b5f}";
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let monitor = DeviceOption {
            id: DELL.into(),
            name: r"DELL S2721DGF (\\.\DISPLAY2)".into(),
            output: r"\\.\DISPLAY2".into(),
        };
        let read = |displays: Vec<DeviceOption>| {
            panel.api("/state", None, || Capabilities {
                displays,
                ..Default::default()
            })
        };
        panel.settings.lock().unwrap().display = r"\\.\DISPLAY2".into();
        for (id, display) in [("mac", r"\\.\DISPLAY2"), ("tv", "")] {
            let profile = DeviceProfile {
                display: display.into(),
                ..Default::default()
            };
            panel.profiles.lock().unwrap().insert(id.into(), profile)?;
        }

        // The monitor is off, or nobody has signed in yet: nothing to go by.
        read(Vec::new())?;
        assert_eq!(panel.settings.lock().unwrap().display, r"\\.\DISPLAY2");
        assert!(!panel.path.exists());

        let state = read(vec![monitor])?;
        assert_eq!(state["settings"]["display"], DELL);
        assert_eq!(state["profiles"]["mac"]["display"], DELL);
        assert_eq!(Settings::load(&panel.path)?.display, DELL);
        let saved = load_profiles(&panel.profiles_path)?.devices;
        assert_eq!(saved["mac"].display, DELL);
        assert!(saved["tv"].display.is_empty());
        Ok(())
    }

    #[test]
    fn a_refused_change_leaves_the_settings_and_the_file_alone() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let mut capabilities = Capabilities::default();
        let change = |edit, body, capabilities: &Capabilities| {
            panel.change_settings(edit, body, capabilities)
        };

        // A screen the host does not have is refused before anything is written.
        assert!(
            change(
                SettingsEdit::Display,
                json!({"display": "missing"}),
                &capabilities
            )
            .is_err()
        );
        assert!(panel.settings.lock().unwrap().display.is_empty());
        assert!(!panel.path.exists());

        capabilities.displays.push(DeviceOption {
            id: "screen".into(),
            name: "Screen".into(),
            ..Default::default()
        });
        change(
            SettingsEdit::Display,
            json!({"display": "screen"}),
            &capabilities,
        )?;
        assert_eq!(panel.settings.lock().unwrap().display, "screen");
        assert_eq!(Settings::load(&panel.path)?.display, "screen");

        // An unplugged screen that was saved survives an unrelated change.
        change(
            SettingsEdit::Extensions,
            json!({"clipboard": true}),
            &Capabilities::default(),
        )?;
        let saved = Settings::load(&panel.path)?;
        assert_eq!(saved.display, "screen");
        assert!(saved.extensions.clipboard);

        change(
            SettingsEdit::ResetOutputs,
            json!({}),
            &Capabilities::default(),
        )?;
        assert!(Settings::load(&panel.path)?.display.is_empty());
        Ok(())
    }

    #[test]
    fn an_encoder_the_host_lacks_cannot_be_selected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let none = Capabilities::default();
        let nvidia = Capabilities {
            encoders: vec!["NVENC".into()],
            nvenc_bgra: true,
            ..Default::default()
        };
        let stream = |body, capabilities: &Capabilities| {
            panel.change_settings(SettingsEdit::Stream, body, capabilities)
        };
        assert!(stream(json!({"windows_encoder": "NVENC"}), &none).is_err());
        assert!(stream(json!({"nvenc_input": "bgra"}), &none).is_err());
        assert!(stream(json!({"nvenc": {"preset": 5}}), &none).is_err());
        assert!(stream(json!({"nvenc_nv12": "shader"}), &none).is_err());
        assert_eq!(
            panel.settings.lock().unwrap().stream.windows_encoder,
            "auto"
        );

        stream(json!({"windows_encoder": "NVENC"}), &nvidia)?;
        stream(json!({"nvenc_input": "bgra"}), &nvidia)?;
        // What is saved stays valid after the encoder goes away; other fields still change.
        stream(json!({"fec_percent": 30}), &none)?;
        let saved = Settings::load(&panel.path)?;
        assert_eq!(saved.stream.windows_encoder, "NVENC");
        assert_eq!(saved.stream.fec_percent, 30);
        // The default is always available.
        stream(
            json!({"windows_encoder": "auto", "nvenc_input": "nv12"}),
            &none,
        )?;
        Ok(())
    }

    #[test]
    fn amd_choices_are_saved_field_by_field_and_leave_the_file_when_unset() -> Result<()> {
        use rustyshine_protocol::seam::{AmfOptions, AmfQuality};
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let none = Capabilities::default();
        let amd = Capabilities {
            encoders: vec!["AMF".into()],
            ..Default::default()
        };
        let stream = |body, capabilities: &Capabilities| {
            panel.change_settings(SettingsEdit::Stream, body, capabilities)
        };
        // The choice needs the encoder, a field the host knows and a value it knows.
        assert!(stream(json!({"amf": {"quality": "speed"}}), &none).is_err());
        assert!(stream(json!({"amf": {"turbo": true}}), &amd).is_err());
        assert!(stream(json!({"amf": {"quality": "ludicrous"}}), &amd).is_err());
        assert!(panel.settings.lock().unwrap().amf.is_default());

        stream(
            json!({"amf": {"quality": "quality"}, "previous": {"amf": {"quality": null}}}),
            &amd,
        )?;
        // Another tab changes the other field from the values it started with.
        stream(
            json!({"amf": {"vbaq": true}, "previous": {"amf": {"vbaq": null}}}),
            &amd,
        )?;
        assert_eq!(
            Settings::load(&panel.path)?.amf,
            AmfOptions {
                quality: Some(AmfQuality::Quality),
                vbaq: Some(true),
            }
        );
        // A draft older than the first change conflicts on the field it edits.
        assert!(
            stream(
                json!({"amf": {"quality": "speed"}, "previous": {"amf": {"quality": null}}}),
                &amd,
            )
            .is_err()
        );
        // What is saved stays valid after the card goes away; other fields still change.
        stream(json!({"fec_percent": 25}), &none)?;
        assert_eq!(
            Settings::load(&panel.path)?.amf.quality,
            Some(AmfQuality::Quality)
        );
        // Back to the driver's choice: the object leaves the file, so an older host reads it.
        stream(json!({"amf": {"quality": null, "vbaq": null}}), &none)?;
        let file: Value = serde_json::from_slice(&std::fs::read(&panel.path)?)?;
        assert!(file.get("amf").is_none());
        Ok(())
    }

    #[test]
    fn the_amd_av1_experiment_needs_amf_survives_presets_and_leaves_the_file_when_off() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let none = Capabilities::default();
        let amd = Capabilities {
            encoders: vec!["AMF".into()],
            ..Default::default()
        };
        let stream = |body, capabilities: &Capabilities| {
            panel.change_settings(SettingsEdit::Stream, body, capabilities)
        };
        assert!(stream(json!({"amf_av1": true}), &none).is_err());
        assert!(stream(json!({"amf_av1": "yes"}), &amd).is_err());
        stream(
            json!({"amf_av1": true, "previous": {"amf_av1": false}}),
            &amd,
        )?;
        let file: Value = serde_json::from_slice(&std::fs::read(&panel.path)?)?;
        assert_eq!(file["amf_av1"], true);
        // A draft opened before another tab turned it on conflicts.
        assert!(
            stream(
                json!({"amf_av1": false, "previous": {"amf_av1": false}}),
                &amd
            )
            .is_err()
        );
        // A device with AMF choices of its own still gets the host's experiment.
        let device = crate::settings::DeviceProfile {
            amf: Some(Default::default()),
            ..Default::default()
        };
        assert!(panel.settings.lock().unwrap().for_device(&device).amf_av1);
        stream(json!({"amf_av1": false}), &amd)?;
        let file: Value = serde_json::from_slice(&std::fs::read(&panel.path)?)?;
        assert!(file.get("amf_av1").is_none());
        Ok(())
    }
}
