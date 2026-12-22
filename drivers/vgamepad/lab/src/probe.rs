//! The game side of a lab scenario. `labclient scenario` on another machine streams from
//! this host and sends controller states; the probe waits for each one where a game would
//! read it and answers with feedback that only that state explains. Neither side relies on
//! the other's clock.

use super::{
    Result, feature, open_pad, pad_paths, read_reports,
    sony::{self, Sony},
    wait_for, xinput,
};
use rustyshine_gamepad_wire::{
    Profile,
    playstation::{INPUT_ID, INPUT_LEN, button, special},
};
use std::{
    io::Write,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::Input::XboxController::{XINPUT_VIBRATION, XInputSetState};

const LIMIT: Duration = Duration::from_secs(60);

fn vibrate(slot: u32, strong: u16, weak: u16) -> Result<()> {
    let vibration = XINPUT_VIBRATION {
        wLeftMotorSpeed: strong,
        wRightMotorSpeed: weak,
    };
    // SAFETY: a valid in pointer.
    match unsafe { XInputSetState(slot, &vibration) } {
        0 => Ok(()),
        rc => Err(format!("XInputSetState {rc}")),
    }
}

pub(super) fn xbox() -> Result<()> {
    let started = Instant::now();
    let seen = |what: &str| println!("ok   {what}: {} ms", started.elapsed().as_millis());
    let slot = wait_for("the client's marker in XInput", LIMIT, || {
        (0..4).find(|&slot| xinput(slot).is_some_and(|s| s.Gamepad.sThumbLX == 11111))
    })?;
    seen(&format!("marker in XInput slot {slot}"));
    vibrate(slot, 0x8000, 0x4000)?;
    let held = wait_for("A+LB+LT in XInput", LIMIT, || {
        xinput(slot).filter(|s| s.Gamepad.sThumbLX == -22222)
    })?;
    let g = held.Gamepad;
    let mapped = g.wButtons.0 & 0x1100 == 0x1100 && g.bLeftTrigger == 200;
    if !mapped {
        return Err(format!(
            "buttons {:#06x} and left trigger {} instead of A+LB and 200",
            g.wButtons.0, g.bLeftTrigger
        ));
    }
    seen("A+LB+LT in XInput");
    vibrate(slot, 0x2000, 0xc000)?;
    // The client disconnects as soon as it has that answer; a stop to a pad that is
    // already gone (ERROR_DEVICE_NOT_CONNECTED) is fine.
    thread::sleep(Duration::from_millis(300));
    match vibrate(slot, 0, 0) {
        Ok(()) => {}
        Err(error) if error.ends_with(" 1167") => {}
        Err(error) => return Err(error),
    }
    wait_for("the pad to leave XInput", LIMIT, || {
        xinput(slot).is_none().then_some(())
    })?;
    seen("pad left XInput");
    Ok(())
}

pub(super) fn playstation<P: Sony + Send + 'static>() -> Result<()> {
    let started = Instant::now();
    let seen = |what: &str| println!("ok   {what}: {} ms", started.elapsed().as_millis());
    // The client may plug in before the probe starts, so the pad is found by the address the
    // host gives controller 0 of this profile (02:52:53:47:<profile>:00), which the pairing
    // feature holds reversed.
    let wanted = [0x00, P::PROFILE as u8, 0x47, 0x53, 0x52, 0x02];
    let (pairing, length) = P::FEATURES[0];
    let path = wait_for("the client's pad in HID", LIMIT, || {
        pad_paths(P::PROFILE).into_iter().find(|path| {
            open_pad(path)
                .ok()
                .and_then(|file| feature(&file, pairing, length))
                .is_some_and(|pairing| pairing[1..7] == wanted)
        })
    })?;
    seen(&format!("{} in HID", P::NAME));
    let mut file = open_pad(&path)?;
    let rx = read_reports::<P>(&file)?;
    let mut write = |report: Vec<u8>| -> Result<()> {
        file.write_all(&report)
            .map_err(|e| format!("WriteFile: {e}"))
    };
    let next = |what: &str, accept: &dyn Fn(&P) -> bool| -> Result<P> {
        let deadline = Instant::now() + LIMIT;
        let mut last: Option<P> = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (_, report) = rx.recv_timeout(remaining).map_err(|_| {
                let seen = last.map_or("no report".to_owned(), |r| {
                    format!(
                        "last: buttons {:#06x} hat {} special {} contact {:?} motion {:?} bytes {:02x?}",
                        r.buttons(),
                        r.hat(),
                        r.special(),
                        r.contact(0),
                        r.motion(),
                        r.bytes()
                    )
                });
                format!("timed out waiting for {what}; {seen}")
            })?;
            last = Some(report);
            if report.bytes()[0] == INPUT_ID && accept(&report) {
                return Ok(report);
            }
        }
    };
    // Cross, 40 % on battery, a finger in the middle, 90 deg/s and 1 g as the host scales
    // them. The DualSense client also holds the microphone button.
    let mut battery = P::neutral();
    battery.set_battery(Some((40, false)));
    let power = |report: &P| {
        (0..INPUT_LEN).all(|at| {
            battery.bytes()[at] == P::neutral().bytes()[at]
                || report.bytes()[at] == battery.bytes()[at]
        })
    };
    let dualsense = P::PROFILE == Profile::DualSense;
    let held = next("cross, battery, touch and motion", &|r| {
        r.buttons() & button::CROSS != 0
            && (r.special() & special::MUTE != 0) == dualsense
            && power(r)
            && r.contact(0).is_some_and(|c| (c.x, c.y) == P::MIDDLE)
            && r.motion()[0] == P::TURN
            && r.motion()[4] == P::ONE_G
    })?;
    seen(&format!(
        "cross, battery, touch and motion in HID (motion {:?})",
        held.motion()
    ));
    if dualsense {
        write(sony::right_trigger(sony::WEAPON))?;
    }
    write(P::command((None, Some([10, 20, 30]))))?;
    next("release", &|r| {
        r.buttons() & button::CROSS == 0 && r.contact(0).is_none()
    })?;
    seen("release in HID");
    write(P::command((Some((120, 60)), None)))?;
    wait_for("the pad to leave HID", LIMIT, || {
        (!pad_paths(P::PROFILE).contains(&path)).then_some(())
    })?;
    seen(&format!("{} left HID", P::NAME));
    Ok(())
}
