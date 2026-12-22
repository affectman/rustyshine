use super::settings::{Game, Settings};
use crate::platform::{Os, Platform};
use anyhow::{Context, Result};
use std::process::{Child, Command};

/// What the owner reads when Windows refuses a game that asks for administrator
/// rights, in its manifest or in the compatibility settings of its file.
pub(crate) const NEEDS_ADMINISTRATOR: &str = "The game needs administrator rights. Turn on \"Run as administrator\" for it in the local Rustyshine panel";
/// ERROR_ELEVATION_REQUIRED.
const ELEVATION_REQUIRED: i32 = 740;

/// Running games by application id. A game outlives its stream: reconnecting, or
/// another paired device taking the session over, streams the same process.
#[derive(Default)]
pub(crate) struct Games {
    running: std::collections::HashMap<i32, Child>,
}
impl Games {
    /// The catalog entry of an application. The desktop, the first application, has none.
    pub(crate) fn from_catalog(app_id: i32, settings: &Settings) -> Result<Option<&Game>> {
        let app = settings
            .apps()
            .iter()
            .position(|a| a.id() == app_id)
            .context("The game was removed from the catalog")?;
        Ok(app.checked_sub(1).map(|i| &settings.games[i]))
    }
    pub(crate) fn launch_game(&mut self, app_id: i32, game: Option<&Game>) -> Result<()> {
        // Before the check below: a game that still runs from the last session gets its
        // commands again, because those after that session took back what they had done.
        #[cfg(windows)]
        if let Some(game) = game {
            super::commands::before(&game.before);
        }
        self.running
            .retain(|_, child| !matches!(child.try_wait(), Ok(Some(_))));
        if self.running.contains_key(&app_id) {
            return Ok(());
        }
        if let Some(game) = game {
            // A process starts with the rights of the one that starts it. The Windows
            // service starts such a game itself, with the owner's full rights.
            anyhow::ensure!(
                !game.elevated || Os::process_elevated(),
                "Games that run as administrator need the Rustyshine service, or Rustyshine started as administrator"
            );
            let mut command = Command::new(&game.executable);
            command.args(&game.args);
            if let Some(dir) = game
                .working_directory
                .as_deref()
                .or_else(|| game.executable.parent())
            {
                command.current_dir(dir);
            }
            let child = command.spawn().map_err(launch_error)?;
            self.running.insert(app_id, child);
        }
        Ok(())
    }
}

/// Run the commands of a game whose session is over.
pub(super) fn run_after(lines: Vec<String>) {
    #[cfg(windows)]
    super::commands::after(lines, || ());
    #[cfg(not(windows))]
    drop(lines);
}

fn launch_error(error: std::io::Error) -> anyhow::Error {
    if error.raw_os_error() == Some(ELEVATION_REQUIRED) && cfg!(windows) {
        return anyhow::anyhow!(NEEDS_ADMINISTRATOR);
    }
    anyhow::Error::new(error).context("Game launch failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_that_asks_for_administrator_rights_says_how_to_run_it() {
        let refused = launch_error(std::io::Error::from_raw_os_error(ELEVATION_REQUIRED));
        if cfg!(windows) {
            assert_eq!(refused.to_string(), NEEDS_ADMINISTRATOR);
        }
        let missing = launch_error(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(format!("{missing:#}").starts_with("Game launch failed: "));
    }
}
