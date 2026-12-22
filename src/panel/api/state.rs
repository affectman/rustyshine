//! The two reads of the panel: `/state`, polled every 2.5 s, and `/hardware`.
use super::Panel;
use crate::{
    host::{
        HostStatus,
        benchmark::Validity,
        mode_label,
        tuning::{self, TestSummary},
    },
    platform::{
        self, Capabilities, Os, Platform,
        encoder_test::{self, TestCommand, TestState},
        hardware::HardwareReport,
    },
    settings::Settings,
};
use serde_json::{Value, json};

impl Panel {
    /// The stored encoder test against the GPU the passport reports now.
    fn test_validity(&self, report: Option<&HardwareReport>) -> Validity {
        let current = report.and_then(platform::hardware::encoder_identity);
        self.test.validity(current.as_ref())
    }

    fn test_summary(&self, report: Option<&HardwareReport>) -> Option<TestSummary> {
        match self.test_validity(report) {
            Validity::Valid(stored) => Some(encoder_test::summarize(&stored.outcome)),
            _ => None,
        }
    }

    pub(super) fn streaming(&self) -> bool {
        use HostStatus::*;
        self.session.lock().unwrap().active
            || matches!(
                *self.status.lock().unwrap(),
                Preparing | Streaming { .. } | Moving | Reconnecting
            )
    }

    /// The last hardware passport with the Moonlight link marked, if one was read.
    fn hardware_report(&self) -> Option<(String, HardwareReport)> {
        let snapshot = platform::hardware::peek()?;
        let mut report = snapshot.report;
        let bind = self.network.lock().unwrap().active().bind;
        platform::hardware::mark_bind(&mut report.network, bind);
        Some((snapshot.revision, report))
    }

    /// What the preset catalog and the recommendation are computed from: the
    /// inventory, the settings, and the passport and encoder test if there are any.
    pub(super) fn tuning_inputs(
        &self,
        capabilities: &Capabilities,
        settings: &Settings,
    ) -> tuning::Inputs {
        let hardware = self.hardware_report();
        self.tuning_inputs_from(capabilities, settings, hardware.as_ref())
    }

    fn tuning_inputs_from(
        &self,
        capabilities: &Capabilities,
        settings: &Settings,
        hardware: Option<&(String, HardwareReport)>,
    ) -> tuning::Inputs {
        let report = hardware.map(|(_, report)| report);
        tuning::Inputs::new(capabilities, settings, report, self.test_summary(report))
    }

    /// `/hardware`: the passport, read now, with the stored encoder test.
    pub(super) fn hardware(&self) -> Value {
        let mut snapshot = platform::hardware::snapshot(false);
        let bind = self.network.lock().unwrap().active().bind;
        platform::hardware::mark_bind(&mut snapshot.report.network, bind);
        let test = match self.test_validity(Some(&snapshot.report)) {
            Validity::None => {
                json!({"state": "none", "stale_reason": null, "completed_at_ms": null, "steps": 0, "rows": []})
            }
            // A step can fill two rows, so the panel counts the steps themselves.
            Validity::Valid(stored) => json!({
                "state": "valid", "stale_reason": null,
                "completed_at_ms": stored.completed_at_ms,
                "steps": stored.outcome.steps.len(),
                "rows": encoder_test::rows(&stored.outcome),
            }),
            Validity::Stale(stored, reason) => json!({
                "state": "stale", "stale_reason": reason,
                "completed_at_ms": stored.completed_at_ms,
                "steps": stored.outcome.steps.len(),
                "rows": encoder_test::rows(&stored.outcome),
            }),
        };
        json!({
            "revision": snapshot.revision,
            "generated_at_ms": snapshot.generated_at_ms,
            "report": snapshot.report,
            "test": test,
        })
    }

    /// The label of the screen being streamed. A display name gets its current mode,
    /// or the reason the mode is unknown.
    fn screen(&self) -> String {
        let name = self.detail.lock().unwrap().clone();
        if self.screen_is_labelled || name.is_empty() {
            return name;
        }
        match mode_label(&name) {
            Ok(label) => label,
            Err(e) => format!("{name} · {e}"),
        }
    }

    /// `/state`: everything the pages of the panel show.
    /// `/timeline`: the last ten minutes of the running or last stream, one point a second.
    pub(super) fn timeline(&self) -> Value {
        let timeline = self.session.lock().unwrap().timeline.clone();
        let timeline = timeline.lock().unwrap();
        let from = timeline
            .end()
            .saturating_sub(crate::host::stream_timeline::PANEL_POINTS);
        let (points, _) = timeline.since(from);
        json!({ "points": points })
    }

    pub(super) fn state(&self, mut capabilities: Capabilities) -> Value {
        let (pending, pending_label) = self.engine.pending_pairing().unzip();
        let clients = self.engine.clients();
        capabilities
            .diagnostics
            .extend(self.engine.listener_diagnostics());
        let screen = self.screen();
        let (profiles, profile_errors) = {
            let saved = self.profiles.lock().unwrap();
            (json!(saved.devices), json!(saved.errors))
        };
        let settings = self.settings.lock().unwrap().clone();
        let app_ids: std::collections::BTreeMap<_, _> = settings
            .apps()
            .into_iter()
            .map(|app| {
                let id = app.id();
                (app.title, id)
            })
            .collect();
        let status = self.status.lock().unwrap().clone();
        let hardware = self.hardware_report();
        let test = self.test.status(|| Os::encoder_test(TestCommand::Status));
        let unavailable = encoder_test::unavailable_reason(
            &capabilities.os,
            &capabilities.encoders,
            self.streaming(),
        );
        let tuning = {
            let devices = self.profiles.lock().unwrap().devices.clone();
            let inputs = self.tuning_inputs_from(&capabilities, &settings, hardware.as_ref());
            tuning::view(&inputs, &settings, &devices)
        };
        json!({
            // The passport page refetches /hardware when this changes: a new
            // report or a newly stored encoder test.
            "hardware": {"revision": hardware.as_ref().map(|(revision, _)| {
                format!("{revision}.{}", self.test.stamp())
            })},
            "onboarding": {"done": settings.onboarding_done.unwrap_or(true)},
            "hardware_test": {
                "state": test.state,
                "available": unavailable.is_none() && test.state != TestState::Running,
                "unavailable_reason": unavailable,
                "progress": test.progress,
                "elapsed_ms": test.elapsed_ms,
                "error": test.error,
            },
            "tuning": tuning,
            // A newer release, from the daily look: null without one.
            "update": crate::host::updates::LATEST.lock().unwrap().clone(),

            "network": self.network.lock().unwrap().view(),
            "settings": settings,
            "app_ids": app_ids,
            "profiles": profiles,
            "profile_errors": profile_errors,
            "screen": screen,
            "driver": capabilities.virtual_display.unwrap_or(false),
            "pending": pending,
            "pending_label": pending_label,
            "clients": clients,
            "client_names": self.engine.client_names(),
            "status": status.to_string(),
            "host_status": status,
            "displays": capabilities.displays.iter().map(|d| &d.id).collect::<Vec<_>>(),
            "gamepad": capabilities.gamepad.unwrap_or(false),
            "capabilities": capabilities,
            "session": *self.session.lock().unwrap()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::loopback_panel;
    use super::*;
    use anyhow::Result;

    fn keys(value: &Value) -> Vec<&str> {
        let mut keys: Vec<_> = value
            .as_object()
            .expect("a JSON object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        keys
    }

    /// The React panel and `scripts/verify-moonlight.py` read these fields by name.
    #[test]
    fn state_keeps_the_fields_its_readers_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let state = panel.api("/state", None, platform::Capabilities::default)?;
        assert_eq!(
            keys(&state),
            [
                "app_ids",
                "capabilities",
                "client_names",
                "clients",
                "displays",
                "driver",
                "gamepad",
                "hardware",
                "hardware_test",
                "host_status",
                "network",
                "onboarding",
                "pending",
                "pending_label",
                "profile_errors",
                "profiles",
                "screen",
                "session",
                "settings",
                "status",
                "tuning",
                "update",
            ]
        );
        assert_eq!(state["host_status"], json!({"kind": "waiting"}));
        assert_eq!(state["status"], "Ожидание подключения");
        assert_eq!(keys(&state["hardware"]), ["revision"]);
        assert_eq!(keys(&state["onboarding"]), ["done"]);
        assert_eq!(
            keys(&state["hardware_test"]),
            [
                "available",
                "elapsed_ms",
                "error",
                "progress",
                "state",
                "unavailable_reason"
            ]
        );
        assert_eq!(
            keys(&state["network"]),
            [
                "active",
                "cli",
                "interfaces",
                "panel_port",
                "pending",
                "saved",
                "tcp",
                "udp",
                "warning"
            ]
        );
        assert_eq!(
            keys(&state["tuning"]),
            ["device_presets", "devices", "host", "measured", "presets"]
        );
        assert_eq!(
            keys(&state["capabilities"]),
            [
                "audio_outputs",
                "codecs",
                "default_audio",
                "diagnostics",
                "displays",
                "encoders",
                "gamepad",
                "games",
                "lock_after_stream",
                "match_mode",
                "nvenc_bgra",
                "os",
                "virtual_display",
                "virtual_microphone",
            ]
        );
        let mut session = vec![
            "active",
            "application",
            "audio_metrics",
            "bitrate",
            "bitrate_limit_mbps",
            "client",
            "codec",
            "encoder",
            "extensions",
            "fec_percent",
            "fps",
            "height",
            "metrics",
            "production",
            "profile_overrides",
            "requested_bitrate",
            "screen",
            "startup",
            "width",
        ];
        if cfg!(windows) {
            session.extend([
                "amf",
                "audio_device",
                "nvenc_input",
                "nvenc_nv12",
                "nvenc_nv12_actual",
                "nvenc_preset",
                "windows_encoder",
            ]);
        }
        session.sort_unstable();
        assert_eq!(keys(&state["session"]), session);
        assert_eq!(
            keys(&state["session"]["production"]),
            [
                "backpressure_idr",
                "queue_drops",
                "skipped_before_encode",
                "waiting_for_idr"
            ]
        );
        Ok(())
    }

    #[test]
    fn a_finished_screen_label_is_shown_as_it_is() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut panel = loopback_panel(dir.path())?;
        assert_eq!(panel.screen(), "");
        // A display name gets its mode; one that cannot be read says why.
        *panel.detail.lock().unwrap() = "No such display".into();
        assert!(panel.screen().starts_with("No such display · "));
        // The capture worker of a service labels its screen itself.
        panel.screen_is_labelled = true;
        *panel.detail.lock().unwrap() = "DISPLAY1 · 2560×1440 · 120 Гц".into();
        assert_eq!(panel.screen(), "DISPLAY1 · 2560×1440 · 120 Гц");
        Ok(())
    }

    #[test]
    fn the_timeline_gives_the_chart_its_last_ten_minutes() -> Result<()> {
        use rustyshine_protocol::seam::TimelinePoint;
        let dir = tempfile::tempdir()?;
        let panel = loopback_panel(dir.path())?;
        let points = |panel: &Panel| -> Result<Vec<Value>> {
            let reply = panel.api("/timeline", None, || unreachable!())?;
            Ok(reply["points"].as_array().cloned().unwrap_or_default())
        };
        // No stream yet: an empty chart.
        assert!(points(&panel)?.is_empty());
        let timeline = panel.session.lock().unwrap().timeline.clone();
        for second in 1..=700 {
            timeline.lock().unwrap().push(TimelinePoint {
                t: f64::from(second),
                send_fps: 60.,
                update_fps: 60.,
                video_mbps: 20.,
                p95_ms: Some(7.),
                present_lag_p95_ms: None,
                client: None,
            });
        }
        let chart = points(&panel)?;
        assert_eq!(chart.len(), crate::host::stream_timeline::PANEL_POINTS);
        assert_eq!(chart[0]["t"], 101.0);
        assert_eq!(chart[599]["t"], 700.0);
        assert!(chart[599]["client"].is_null());
        Ok(())
    }
}
