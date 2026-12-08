use super::settings::{Game, Settings};
use anyhow::{Context, Result};
use std::process::{Child, Command};

/// Running games by application id. A game outlives its stream: reconnecting, or
/// another paired device taking the session over, streams the same process.
#[derive(Default)]
pub(crate) struct Games {
    running: std::collections::HashMap<i32, Child>,
}
impl Games {
    /// The catalog entry of an application. The desktop, the first application, has none.
    pub(super) fn from_catalog(app_id: i32, settings: &Settings) -> Result<Option<&Game>> {
        let app = settings
            .apps()
            .iter()
            .position(|a| a.id() == app_id)
            .context("The game was removed from the catalog")?;
        Ok(app.checked_sub(1).map(|i| &settings.games[i]))
    }
    pub(crate) fn launch_game(&mut self, app_id: i32, game: Option<&Game>) -> Result<()> {
        self.running
            .retain(|_, child| !matches!(child.try_wait(), Ok(Some(_))));
        if self.running.contains_key(&app_id) {
            return Ok(());
        }
        if let Some(game) = game {
            let mut command = Command::new(&game.executable);
            command.args(&game.args);
            if let Some(dir) = game
                .working_directory
                .as_deref()
                .or_else(|| game.executable.parent())
            {
                command.current_dir(dir);
            }
            self.running
                .insert(app_id, command.spawn().context("Game launch failed")?);
        }
        Ok(())
    }
}
