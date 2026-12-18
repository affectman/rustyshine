//! A portal grant for one upcoming authenticated session. No persistent authorization is saved.
use super::{Mode, bridge::Bridge};
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use std::{
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub struct Selected {
    pub bridge: Bridge,
    pub name: String,
    pub mode: Option<Mode>,
    created: Instant,
}

enum State {
    Idle,
    Opening,
    Ready(Box<Selected>),
    Active,
    Error(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static CHANGED: Condvar = Condvar::new();

pub(super) fn status() -> Option<String> {
    match &*STATE.lock().unwrap() {
        State::Opening => {
            Some("Allow access to the screen, keyboard and mouse in the GNOME dialog.".into())
        }
        State::Ready(_) => {
            Some("The display is chosen. Open Desktop in Moonlight within two minutes.".into())
        }
        State::Error(reason) => Some(reason.clone()),
        _ => None,
    }
}

fn select() -> Result<Selected> {
    #[derive(Deserialize)]
    struct Selection {
        name: String,
        mode: Option<Mode>,
    }
    let bridge = Bridge::open()?;
    let bytes = bridge.wait(b'R', Duration::from_secs(92), &AtomicBool::new(false))?;
    let selected: Selection = serde_json::from_slice(&bytes)?;
    Ok(Selected {
        name: selected.name,
        mode: selected.mode,
        bridge,
        created: Instant::now(),
    })
}

pub fn authorize_display() -> Result<()> {
    let mut state = STATE.lock().unwrap();
    match *state {
        State::Opening | State::Ready(_) => return Ok(()),
        State::Active => bail!("A display is already chosen for the current session"),
        State::Idle | State::Error(_) => *state = State::Opening,
    }
    // Use one thread for the dialog and expiration. A second click never opens a second dialog.
    thread::spawn(|| {
        let selection = select();
        let mut state = STATE.lock().unwrap();
        *state = match selection {
            Ok(selection) => State::Ready(Box::new(selection)),
            Err(reason) => State::Error(format!("Linux portal: {reason:#}")),
        };
        CHANGED.notify_all();
        let State::Ready(grant) = &*state else { return };
        let issued = grant.created;
        let deadline = issued + Duration::from_secs(120);
        while let State::Ready(selected) = &mut *state {
            if selected.created != issued {
                break;
            }
            let reason = if selected.bridge.exited() {
                "Access to the chosen display was revoked"
            } else if Instant::now() >= deadline {
                "No connection came in time. Choose the display again."
            } else {
                state = CHANGED
                    .wait_timeout(state, Duration::from_millis(250))
                    .unwrap()
                    .0;
                continue;
            };
            let expired = std::mem::replace(&mut *state, State::Error(reason.into()));
            CHANGED.notify_all();
            drop(state);
            drop(expired);
            return;
        }
    });
    Ok(())
}

pub fn take(cancel: &AtomicBool) -> Result<Selected> {
    authorize_display()?;
    let mut state = STATE.lock().unwrap();
    loop {
        ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
        match &mut *state {
            State::Opening => {
                state = CHANGED
                    .wait_timeout(state, Duration::from_millis(100))
                    .unwrap()
                    .0;
            }
            State::Ready(selected) => {
                ensure!(
                    !selected.bridge.exited(),
                    "Choose the display again in the host panel"
                );
                let State::Ready(selected) = std::mem::replace(&mut *state, State::Active) else {
                    unreachable!()
                };
                CHANGED.notify_all();
                return Ok(*selected);
            }
            State::Error(reason) => bail!("{reason}"),
            _ => bail!("Choose the display again in the host panel"),
        }
    }
}

pub fn release() {
    let mut state = STATE.lock().unwrap();
    if matches!(*state, State::Active) {
        *state = State::Idle;
        CHANGED.notify_all();
    }
}
