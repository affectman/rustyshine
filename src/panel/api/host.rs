//! Requests that act on the host itself: pairing, the network, the first-run
//! wizard, the encoder test and the displays.
use super::Panel;
use crate::{
    panel::{RestoreRequest, approved},
    platform::{
        Capabilities, Os, Platform,
        encoder_test::{self, TestCommand, TestState},
    },
    settings::{Game, save_json},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};

const PAIRING_EXPIRED: &str = "Запрос сопряжения истёк";

impl Panel {
    /// `/settings/network`: stage network settings for the next start.
    pub(super) fn stage_network(&self, mut body: Value) -> Result<()> {
        let previous = body
            .as_object_mut()
            .and_then(|value| value.remove("previous"));
        let next = serde_json::from_value(body)?;
        let mut network = self.network.lock().unwrap();
        super::validation::check_previous(previous, network.saved())?;
        network.stage(next)
    }

    /// `/pair/reject`: the owner does not know the device that asks to pair.
    pub(super) fn reject_pairing(&self, body: Value) -> Result<()> {
        #[derive(Deserialize)]
        struct Reject {
            id: String,
        }
        let reject: Reject = serde_json::from_value(body)?;
        self.engine
            .reject_pairing(&reject.id)
            .map_err(|_| anyhow::anyhow!(PAIRING_EXPIRED))
    }

    /// `/pin`: the owner typed the PIN the device shows.
    pub(super) fn register_pin(&self, body: Value) -> Result<()> {
        #[derive(Deserialize)]
        struct Pin {
            id: String,
            pin: String,
        }
        let pin: Pin = serde_json::from_value(body)?;
        ensure!(
            pin.pin.len() == 4 && pin.pin.bytes().all(|b| b.is_ascii_digit()),
            "Enter the four digits shown in Moonlight"
        );
        self.engine
            .register_pin(&pin.id, &pin.pin)
            .map_err(|_| anyhow::anyhow!(PAIRING_EXPIRED))
    }

    /// `/onboarding`: the first-run wizard was finished, skipped or reopened.
    pub(super) fn set_onboarding(&self, body: &Value) -> Result<()> {
        let done = body["done"].as_bool().context("Expected the done flag")?;
        let _saving = self.saving.lock().unwrap();
        let mut next = self.settings.lock().unwrap().clone();
        next.onboarding_done = Some(done);
        save_json(&self.path, &next)?;
        *self.settings.lock().unwrap() = next;
        Ok(())
    }

    /// `/hardware/test`: start the encoder test, unless a stream needs the encoder.
    pub(super) fn start_hardware_test(&self, capabilities: &Capabilities) -> Result<()> {
        if let Some(reason) = encoder_test::unavailable_reason(
            &capabilities.os,
            &capabilities.encoders,
            self.streaming(),
        ) {
            bail!(reason);
        }
        let snapshot = self
            .test
            .command(|| Os::encoder_test(TestCommand::Start), true);
        if snapshot.state == TestState::Failed {
            bail!(
                snapshot
                    .error
                    .unwrap_or_else(|| "The test did not start".into())
            );
        }
        Ok(())
    }

    /// `/hardware/test/cancel`.
    pub(super) fn cancel_hardware_test(&self) {
        self.test
            .command(|| Os::encoder_test(TestCommand::Cancel), false);
    }

    /// `/restore`: ask the host loop to end the session and put the displays back,
    /// and wait for its answer.
    pub(super) fn restore_displays(&self) -> Result<()> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let deadline = Instant::now() + Duration::from_secs(30);
        self.restore
            .try_send(RestoreRequest {
                deadline,
                reply: tx,
            })
            .map_err(|error| {
                anyhow::anyhow!(if error.is_full() {
                    "Display recovery is already waiting to run"
                } else {
                    "Host control is unavailable"
                })
            })?;
        rx.recv_deadline(deadline)
            .context("Timed out waiting for the display recovery reply")?
            .map_err(anyhow::Error::msg)
    }

    /// `/games/approve`: the transport records the approval of a game command. Here
    /// the host only confirms that the catalog still holds exactly that command.
    pub(super) fn check_game_to_approve(&self, body: &Value) -> Result<()> {
        let game: Game = serde_json::from_value(body["game"].clone())?;
        let expected = approved::fingerprint(&game)?;
        let settings = self.settings.lock().unwrap();
        let app = rustyshine_protocol::config::ApplicationConfig {
            title: game.name.clone(),
        }
        .id();
        let current = settings.games.iter().find(|g| g.name == game.name);
        if settings.apps().iter().filter(|a| a.id() == app).count() != 1
            || current.map(approved::fingerprint).transpose()? != Some(expected)
        {
            return Err(super::DraftConflict.into());
        }
        Ok(())
    }
}
