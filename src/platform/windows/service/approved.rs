use crate::panel::approved;
use crate::settings::Game;
use anyhow::{Context, Result};

pub(super) fn launch<T>(
    app: i32,
    command: Option<&str>,
    run: impl FnOnce(&Game) -> Result<T>,
) -> Result<T> {
    let dir = dirs::data_local_dir()
        .context("LocalAppData")?
        .join("Rustyshine");
    approved::launch(
        &approved::path(&dir, true),
        app,
        command.context("The approved launch command is missing")?,
        run,
    )
}
