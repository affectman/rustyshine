//! Keeps Linux awake while a client holds a session. `systemd-inhibit` holds a logind
//! inhibitor lock for as long as its child runs, so dropping the guard ends both.
use std::process::{Child, Command, Stdio};

pub(super) struct KeepAwake(Child);

impl KeepAwake {
    pub(super) fn new() -> Option<Self> {
        Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=Rustyshine",
                "--why=A client is connected to the stream",
                "--mode=block",
                "sleep",
                "infinity",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .inspect_err(|error| tracing::debug!("systemd-inhibit is unavailable: {error}"))
            .ok()
            .map(Self)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
