//! One game launch per reservation, although its stream may reach several capture
//! workers: the console changes hands when the owner signs in or locks the PC.
use crate::host::games::Games;
use crate::settings::Game;
use anyhow::{Result, bail, ensure};

/// The game did not start: it is not approved, its file is gone, or Windows refused
/// it. Trying the stream again would only repeat the same launch, so the stream ends
/// with this, and the worker tells the service so.
#[derive(Debug)]
pub(super) struct LaunchFailed(pub String);

impl LaunchFailed {
    pub(super) fn wrap(error: anyhow::Error) -> anyhow::Error {
        anyhow::Error::new(Self(format!("{error:#}")))
    }
}

impl std::fmt::Display for LaunchFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LaunchFailed {}

/// What would stop a catalog game from starting, told when a device asks for it. A
/// game that runs as administrator needs the owner's approval of its command, which
/// the broker checks again. Any other game is checked by the owner's worker, which
/// starts it: no answer leaves the telling to the launch.
pub(super) fn check_game(app: i32, game: &Game) -> Result<()> {
    let command = crate::panel::approved::fingerprint(game)?;
    if game.elevated {
        ensure!(
            super::native::elevated_game_approved(app, &command),
            super::native::APPROVE_ELEVATED
        );
        return Ok(());
    }
    match super::console::console_launch_check(app, command) {
        Some(Err(reason)) => bail!("{reason}"),
        _ => Ok(()),
    }
}

enum LaunchState {
    Waiting,
    Sent(u32),
    Done,
}

/// Kept by the network service for one reservation: decides whether the worker a
/// stream connects to is asked to launch the game.
pub(super) struct GameDispatch {
    attempt: [u8; 16],
    state: LaunchState,
}

impl Default for GameDispatch {
    fn default() -> Self {
        Self {
            attempt: *uuid::Uuid::new_v4().as_bytes(),
            state: LaunchState::Waiting,
        }
    }
}

impl GameDispatch {
    pub(super) fn request(&mut self, pid: u32, owner_desktop: bool) -> Result<Option<[u8; 16]>> {
        match self.state {
            LaunchState::Done => return Ok(None),
            LaunchState::Sent(previous) if pid != previous => {
                // The previous worker may have spawned a breakaway process before we lost it.
                self.state = LaunchState::Done;
                tracing::warn!(
                    "The game launch was not confirmed; a new capture process does not repeat it"
                );
                return Ok(None);
            }
            LaunchState::Waiting | LaunchState::Sent(_) => {}
        }
        anyhow::ensure!(
            owner_desktop,
            "Launching a game requires the owner to be signed in"
        );
        self.state = LaunchState::Sent(pid);
        Ok(Some(self.attempt))
    }

    /// The same for a launch that is safe to ask for again: the broker starts a game
    /// that runs as administrator only after the worker's first frame, and never twice
    /// while it runs. A worker lost before its first frame left nothing started.
    pub(super) fn request_again(
        &mut self,
        pid: u32,
        owner_desktop: bool,
    ) -> Result<Option<[u8; 16]>> {
        if matches!(self.state, LaunchState::Sent(_)) {
            self.state = LaunchState::Waiting;
        }
        self.request(pid, owner_desktop)
    }

    /// Whether a worker was asked to launch the game: the commands before it may have run,
    /// whatever became of the game.
    pub(super) fn requested(&self) -> bool {
        !matches!(self.state, LaunchState::Waiting)
    }

    pub(super) fn confirmed(&mut self, pid: u32) {
        if matches!(self.state, LaunchState::Sent(worker) if worker == pid) {
            self.state = LaunchState::Done;
        }
    }
}

/// Kept by a capture worker: the games it started and the launch it last performed.
#[derive(Default)]
pub(super) struct WorkerGames {
    running: Games,
    last_launch: Option<[u8; 16]>,
}

impl WorkerGames {
    /// Run `launch` unless this worker already performed the attempt.
    pub(super) fn launch_once(
        &mut self,
        attempt: Option<[u8; 16]>,
        launch: impl FnOnce(&mut Games) -> Result<()>,
    ) -> Result<()> {
        if attempt.is_some() && self.last_launch == attempt {
            return Ok(());
        }
        // Retain the receipt even when a short-lived launcher process has exited.
        launch(&mut self.running)?;
        self.last_launch = attempt;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_acknowledged_worker_launch_is_not_replayed() -> Result<()> {
        let mut games = WorkerGames::default();
        let attempt = [1; 16];
        games.launch_once(Some(attempt), |_| Ok(()))?;
        games.launch_once(Some(attempt), |_| panic!("replayed an acknowledged launch"))?;
        let mut launched = false;
        games.launch_once(Some([2; 16]), |_| {
            launched = true;
            Ok(())
        })?;
        assert!(launched);
        Ok(())
    }

    #[test]
    fn a_definite_spawn_failure_can_be_retried_on_the_same_worker() -> Result<()> {
        let mut games = WorkerGames::default();
        let attempt = [3; 16];
        assert!(
            games
                .launch_once(Some(attempt), |_| anyhow::bail!("not spawned"))
                .is_err()
        );
        let mut launched = false;
        games.launch_once(Some(attempt), |_| {
            launched = true;
            Ok(())
        })?;
        assert!(launched);
        Ok(())
    }

    #[test]
    fn a_locked_worker_cannot_receive_a_new_game_launch() -> Result<()> {
        let mut dispatch = GameDispatch::default();
        assert!(dispatch.request(21, false).is_err());
        // Nothing ran, so there is nothing to run after the session either.
        assert!(!dispatch.requested());
        assert!(dispatch.request(42, true)?.is_some());
        assert!(dispatch.requested());
        Ok(())
    }

    #[test]
    fn a_launch_that_cannot_run_twice_is_asked_again_by_a_new_worker() -> Result<()> {
        let mut dispatch = GameDispatch::default();
        let attempt = dispatch.request_again(21, true)?;
        assert!(attempt.is_some());
        // The first worker went before its first frame: the broker was never asked.
        assert_eq!(dispatch.request_again(42, true)?, attempt);
        dispatch.confirmed(42);
        assert!(dispatch.request_again(63, true)?.is_none());
        Ok(())
    }
}
