//! One game launch per reservation, although its stream may reach several capture
//! workers: the console changes hands when the owner signs in or locks the PC.
use crate::host::games::Games;
use anyhow::Result;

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
        assert!(dispatch.request(42, true)?.is_some());
        Ok(())
    }
}
