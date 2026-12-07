//! The game side of a lab scenario. `labclient scenario` on another machine streams from
//! this host and sends controller states; the probe waits for each one where a game would
//! read it and answers with feedback that only that state explains. Neither side relies on
//! the other's clock.

use super::{Result, ds4_paths, feature, wait_for, xinput};
use rustyshine_gamepad_wire::ds4;
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    sync::mpsc,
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

pub(super) fn ds4() -> Result<()> {
    let started = Instant::now();
    let seen = |what: &str| println!("ok   {what}: {} ms", started.elapsed().as_millis());
    // The client may plug in before the probe starts, so the pad is found by the address the
    // host gives controller 0 as a DS4 (02:52:53:47:02:00), which feature 0x12 holds reversed.
    let wanted = [0x00, 0x02, 0x47, 0x53, 0x52, 0x02];
    let path = wait_for("the client's DS4 in HID", LIMIT, || {
        ds4_paths().into_iter().find(|path| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(3)
                .open(path)
                .ok()
                .and_then(|file| feature(&file, 0x12, 16))
                .is_some_and(|pairing| pairing[1..7] == wanted)
        })
    })?;
    seen("DS4 in HID");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(3)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let mut reader = file.try_clone().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<[u8; 64]>();
    thread::spawn(move || {
        let mut packet = [0u8; 64];
        while reader.read_exact(&mut packet).is_ok() && tx.send(packet).is_ok() {}
    });
    let mut writer = file;
    let mut write = |flags: u8, strong: u8, weak: u8, rgb: [u8; 3]| -> Result<()> {
        let mut report = [0u8; 32];
        report[..9].copy_from_slice(&[5, flags, 0x04, 0, weak, strong, rgb[0], rgb[1], rgb[2]]);
        writer
            .write_all(&report)
            .map_err(|e| format!("WriteFile: {e}"))
    };
    let next = |what: &str, accept: &dyn Fn(&ds4::Input) -> bool| -> Result<ds4::Input> {
        let deadline = Instant::now() + LIMIT;
        let mut last: Option<ds4::Input> = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let packet = rx.recv_timeout(remaining).map_err(|_| {
                let seen = last.map_or("no report".to_owned(), |r| {
                    format!(
                        "last: buttons {:#06x} hat {} special {} power {:#04x} contact {:?} motion {:?}",
                        r.buttons(),
                        r.hat(),
                        r.special(),
                        r.0[30],
                        r.contact(0),
                        r.motion()
                    )
                });
                format!("timed out waiting for {what}; {seen}")
            })?;
            let report = ds4::Input(packet);
            last = Some(report);
            if packet[0] == ds4::INPUT_ID && accept(&report) {
                return Ok(report);
            }
        }
    };
    // Cross, 40 % on battery, a finger in the middle, 90 deg/s and 1 g as the host scales them.
    let held = next("cross, battery, touch and motion", &|r| {
        r.buttons() & ds4::button::CROSS != 0
            && r.0[30] == 0x04
            && r.contact(0).is_some_and(|c| (c.x, c.y) == (960, 471))
            && r.motion()[0] == 1474
            && r.motion()[4] == 8032
    })?;
    seen(&format!(
        "cross, battery, touch and motion in HID (motion {:?})",
        held.motion()
    ));
    write(0x02, 0, 0, [10, 20, 30])?;
    next("release", &|r| {
        r.buttons() & ds4::button::CROSS == 0 && r.contact(0).is_none()
    })?;
    seen("release in HID");
    write(0x01, 120, 60, [0; 3])?;
    wait_for("the DS4 to leave HID", LIMIT, || {
        (!ds4_paths().contains(&path)).then_some(())
    })?;
    seen("DS4 left HID");
    Ok(())
}
