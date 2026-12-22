//! How a negotiated stream becomes running capture, and how the displays come back.
//!
//! The host loop decides *when*: it follows the events of the GameStream engine. A
//! backend knows *how* on this system and in this process. One is picked at startup
//! and the loop never asks which.
use super::{
    games::{self, Games},
    settings::{DeviceProfile, Settings},
};
use crate::{
    panel::approved,
    platform::{ActiveStream, Os, Platform, Screen, StreamIo, StreamScreen},
};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::VideoStreamContext;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

/// One stream the engine negotiated and the host accepted.
pub(crate) struct Launch<'a> {
    /// The host settings with the device profile applied.
    pub settings: &'a Settings,
    pub profile: DeviceProfile,
    /// The certificate fingerprint of the streaming device.
    pub owner: &'a str,
    pub application_id: i32,
    pub video: &'a VideoStreamContext,
    pub io: StreamIo,
    /// Set once the client is gone, possibly before the stream is up.
    pub cancel: &'a AtomicBool,
}

pub(crate) struct Started {
    pub stream: Box<dyn ActiveStream>,
    /// The name of the screen being captured.
    pub screen: String,
}

/// Turns reservations and negotiated streams into capture. The caller drops the
/// running stream before `interrupt`, `stop` and `abandon`.
pub(crate) trait SessionBackend {
    /// The engine accepted a launch, or a resume of the session this backend still
    /// holds (`resumed`). A resume keeps the prepared screen and the launched game.
    fn reserve(&mut self, resumed: bool);
    /// Prepare the display, start capture and launch the application.
    fn start(&mut self, launch: Launch<'_>) -> Result<Started>;
    /// Called on every pass of the host loop while a stream runs.
    fn poll(&mut self, _stream: &mut dyn ActiveStream) {}
    /// Whether nothing here holds the displays, so a leftover journal may be applied.
    fn displays_idle(&self) -> bool;
    /// The capture side publishes finished screen labels. Otherwise the host knows
    /// only the display name and the panel adds its current mode.
    fn labels_screen(&self) -> bool {
        false
    }
    /// The client dropped and may come back.
    fn interrupt(&mut self) -> Result<()>;
    /// The session ended: put the displays back and report whether that worked.
    fn stop(&mut self) -> Result<()>;
    /// Give up everything held without reporting. The caller restores the displays.
    fn abandon(&mut self);
    /// Lock the computer behind a device that asked for it in its profile and left. Called
    /// after `interrupt` or `stop`. Only a host that can show the lock screen to the next
    /// stream locks: anywhere else the device would lock itself out.
    fn lock_computer(&mut self) -> Result<()> {
        anyhow::bail!("This host cannot lock the computer after a stream")
    }
}

/// Capture in the host's own session: the host prepares the display, starts the
/// stream and launches the game itself.
pub(crate) struct LocalBackend {
    held: Held,
    /// Games outlive their sessions.
    games: Games,
    /// Where the owner's approvals of game commands are kept.
    approvals: PathBuf,
}

/// What one reservation keeps while its client reconnects.
#[derive(Default)]
struct Held {
    screen: Option<Screen>,
    mode: Option<(u32, u32, u32)>,
    profile: DeviceProfile,
    selected: String,
    game_launched: bool,
    /// The commands to run once the session of the launched game is over.
    after: Vec<String>,
}

impl LocalBackend {
    pub(crate) fn new(approvals: PathBuf) -> Self {
        Self {
            held: Held::default(),
            games: Games::default(),
            approvals,
        }
    }

    /// The session is over: put the displays back, then run the commands of its game.
    fn finish(&mut self) -> Result<()> {
        let result = self.held.release();
        games::run_after(std::mem::take(&mut self.held).after);
        result
    }
}

impl Held {
    fn launch_once(&mut self, launch: impl FnOnce() -> Result<()>) -> Result<()> {
        if !self.game_launched {
            launch()?;
            self.game_launched = true;
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if let Some(mut screen) = self.screen.take() {
            screen.restore()?;
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        settings: &Settings,
        profile: DeviceProfile,
        video: &VideoStreamContext,
        cancel: &AtomicBool,
        owner: &str,
    ) -> Result<()> {
        let mode = (video.width, video.height, video.fps);
        // A different mode, or another device taking the session over with its own
        // profile, prepares the screen again.
        if self.mode != Some(mode) || (self.screen.is_some() && self.profile != profile) {
            self.release()?;
            self.mode = Some(mode);
        }
        if self.screen.is_none() {
            self.profile = profile;
            self.selected.clone_from(&settings.display);
        }
        if self.screen.is_none() {
            self.screen = Some(Os::prepare(
                &self.selected,
                &self.profile,
                video,
                cancel,
                owner,
            )?);
        }
        Ok(())
    }
}

impl SessionBackend for LocalBackend {
    fn reserve(&mut self, resumed: bool) {
        if !resumed && let Err(error) = self.finish() {
            tracing::warn!("Restoring displays: {error:#}");
        }
    }

    fn start(&mut self, launch: Launch<'_>) -> Result<Started> {
        let Launch {
            settings,
            profile,
            owner,
            application_id,
            video,
            io,
            cancel,
        } = launch;
        let control = io.control.clone();
        self.held.prepare(settings, profile, video, cancel, owner)?;
        let screen = self.held.screen.as_mut().context("Display unavailable")?;
        let stream = screen.start(video, &settings.audio_output, io)?;
        let name = screen.name().to_owned();
        ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
        let game = Games::from_catalog(application_id, settings)?;
        let (games, approvals) = (&mut self.games, &self.approvals);
        let mut after = None;
        let launched = self.held.launch_once(|| match game {
            // The catalog can change after the owner approved a command: launch
            // the approved one, and only while it still matches.
            Some(game) if Os::GAMES => approved::launch(
                approvals,
                application_id,
                &approved::fingerprint(game)?,
                |approved| {
                    after = Some(approved.after.clone());
                    games.launch_game(application_id, Some(approved))
                },
            ),
            game => games.launch_game(application_id, game),
        });
        // Also for a game that did not start: the commands before it have run.
        if let Some(after) = after {
            self.held.after = after;
        }
        launched?;
        ensure!(control.activate(), "Connection ended");
        Ok(Started {
            stream,
            screen: name,
        })
    }

    fn poll(&mut self, stream: &mut dyn ActiveStream) {
        if let Some(screen) = &self.held.screen {
            stream.poll_display(screen);
        }
    }

    fn displays_idle(&self) -> bool {
        self.held.screen.is_none()
    }

    fn interrupt(&mut self) -> Result<()> {
        if Os::RESTORES_DISPLAYS_ON_DISCONNECT {
            self.held.release()
        } else {
            Ok(())
        }
    }

    fn stop(&mut self) -> Result<()> {
        self.finish()
    }

    fn abandon(&mut self) {
        let after = std::mem::take(&mut self.held).after;
        games::run_after(after);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_local_launch_can_retry_but_a_successful_launch_survives_resume() -> Result<()> {
        let mut backend = LocalBackend::new(PathBuf::new());
        backend.reserve(false);
        assert!(
            backend
                .held
                .launch_once(|| anyhow::bail!("process not started"))
                .is_err()
        );
        let mut launches = 0;
        backend.held.launch_once(|| {
            launches += 1;
            Ok(())
        })?;

        backend.reserve(true);
        backend.held.launch_once(|| panic!("replayed launch"))?;
        backend.reserve(false);
        backend.held.launch_once(|| {
            launches += 1;
            Ok(())
        })?;
        assert_eq!(launches, 2);
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn a_session_that_is_over_runs_the_commands_of_its_game_once() -> Result<()> {
        use std::time::{Duration, Instant};
        type End = fn(&mut LocalBackend) -> Result<()>;
        let ends: [End; 3] = [
            |backend| backend.stop(),
            |backend| {
                backend.abandon();
                Ok(())
            },
            |backend| {
                backend.reserve(false);
                Ok(())
            },
        ];
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("after.txt");
        let mut backend = LocalBackend::new(PathBuf::new());
        for end in ends {
            backend.reserve(false);
            backend.held.after = vec![format!("cmd /c \"echo over>>\"{}\"\"", file.display())];
            // A client that dropped and came back did not end the session.
            backend.interrupt()?;
            backend.reserve(true);
            assert_eq!(backend.held.after.len(), 1);
            end(&mut backend)?;
            backend.stop()?;
            assert!(crate::host::commands::finished(
                Instant::now() + Duration::from_secs(10)
            ));
            assert_eq!(std::fs::read_to_string(&file)?, "over\r\n");
            std::fs::remove_file(&file)?;
        }
        Ok(())
    }

    #[test]
    fn a_reservation_without_a_screen_leaves_the_displays_free() {
        let mut backend = LocalBackend::new(PathBuf::new());
        assert!(backend.displays_idle());
        backend.reserve(false);
        assert!(backend.displays_idle());
        assert!(backend.interrupt().is_ok());
        assert!(backend.stop().is_ok());
        backend.abandon();
        assert!(backend.displays_idle());
    }
}
