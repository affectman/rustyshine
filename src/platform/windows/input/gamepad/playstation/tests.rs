#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use crate::{
    platform::windows::input::gamepad::{ACCELEROMETER, GYROSCOPE, Gamepads, RUMBLE, TOUCHPAD},
    settings::VirtualGamepad,
};
use anyhow::ensure;
use rustyshine_gamepad_wire::{ds4, dualsense};
use rustyshine_protocol::seam::{GamepadFeedback, GamepadFeedbackSink, InputEvent};
use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    io::{Read, Write},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::Devices::DeviceAndDriverInstallation::*,
    core::{GUID, PCWSTR},
};

#[test]
fn contacts_survive_slot_churn_and_cancel() {
    let mut state = ReportState::<ds4::Input>::new();
    assert!(state.touch(TouchAction::Down, 489, 0., 0.));
    assert!(state.touch(TouchAction::Down, 910, 1., 1.));
    let id = state.report.contact(1).unwrap().tracking;
    assert!(!state.touch(TouchAction::Down, 777, 0.5, 0.5));
    assert!(state.touch(TouchAction::Up, 489, 0., 0.));
    assert!(state.touch(TouchAction::Move, 910, 0.5, 0.5));
    let second = state.report.contact(1).unwrap();
    assert_eq!((second.x, second.y, second.tracking), (960, 471, id));
    assert_eq!(state.report.contact(0), None);
    assert!(state.touch(TouchAction::CancelAll, 0, 0., 0.));
    assert_eq!(state.report.contact(1), None);
    assert!(!state.touch(TouchAction::Move, 910, 1., 1.));
}

#[test]
fn a_new_finger_gets_a_new_tracking_number() {
    let mut state = ReportState::<ds4::Input>::new();
    state.touch(TouchAction::Down, 1, 0.1, 0.1);
    let first = state.report.contact(0).unwrap().tracking;
    let packet = state.report.0[34];
    state.touch(TouchAction::Up, 1, 0.1, 0.1);
    assert_ne!(
        state.report.0[34], packet,
        "every change is a new touch packet"
    );
    state.touch(TouchAction::Down, 1, 0.1, 0.1);
    assert_eq!(state.report.contact(0).unwrap().tracking, first + 1);
}

#[test]
fn axes_and_buttons_preserve_motion_and_contact() {
    let mut state = ReportState::<ds4::Input>::new();
    state.touch(TouchAction::Down, 42, 0.5, 1.);
    state.motion(MotionSensor::Gyroscope, [540., -540., f32::MAX]);
    state.buttons(&Gamepad {
        index: 0,
        button_flags: MISC | 0x100000 | 0x1000 | 0x0200 | 0x0400 | 0x9,
        left_trigger: 125,
        right_trigger: 0,
        left_stick: (i16::MIN, i16::MIN),
        right_stick: (i16::MAX, i16::MAX),
    });
    let report = state.report;
    assert_eq!(report.motion()[..3], [8839, -8886, i16::MAX]);
    assert_eq!(report.0[1..5], [0, 255, 255, 0]);
    assert_eq!(report.hat(), Hat::UpRight.ds4());
    assert_eq!(report.buttons(), button::CROSS | button::R1 | button::L2);
    assert_eq!(report.special(), special::TOUCHPAD | special::PS);
    assert!(report.contact(0).is_some());
}

#[test]
fn a_dualsense_takes_the_same_events_in_its_own_units() {
    let mut state = ReportState::<dualsense::Input>::new();
    assert_eq!(
        state.report.motion(),
        [0, 0, 0, 0, 8192, 0],
        "level and still"
    );
    state.touch(TouchAction::Down, 42, 0.5, 1.);
    state.motion(MotionSensor::Gyroscope, [540., -540., f32::MAX]);
    state.motion(MotionSensor::Accelerometer, [GRAVITY, 0., -GRAVITY]);
    state.buttons(&Gamepad {
        index: 0,
        button_flags: MISC | 0x8000,
        left_trigger: 0,
        right_trigger: 200,
        left_stick: (0, 0),
        right_stick: (0, 0),
    });
    let report = state.report;
    assert_eq!(report.motion(), [8847, -8847, i16::MAX, 8192, 0, -8192]);
    let contact = report.contact(0).unwrap();
    assert_eq!((contact.x, contact.y), (960, 1079));
    assert_eq!(report.buttons(), button::TRIANGLE | button::R2);
    assert_eq!(report.special(), special::MUTE);
    assert_eq!(report.0[5..7], [0, 200]);
}

// Read and write through HIDClass like a game. Only open the new device created by this test.
#[test]
#[ignore = "requires the Rustyshine gamepad driver"]
fn virtual_ds4_reports_motion_touch_and_receives_game_rumble() -> Result<()> {
    let before = ds4_paths()?;
    let feedback = GamepadFeedbackSink::default();
    let mut pads = Gamepads::new(feedback.clone(), VirtualGamepad::Auto);
    ensure!(pads.send(InputEvent::GamepadArrival {
        index: 3,
        kind: 2,
        capabilities: RUMBLE | TOUCHPAD | ACCELEROMETER | GYROSCOPE,
        supported_buttons: 0xffff,
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    let path = loop {
        let new: Vec<_> = ds4_paths()?.difference(&before).cloned().collect();
        if new.len() == 1 {
            break new.into_iter().next().unwrap();
        }
        ensure!(
            Instant::now() < deadline,
            "expected one newly attached DS4, found {new:?}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let mut output = OpenOptions::new().write(true).open(&path)?;
    let mut input = File::open(&path)?;
    let (tx, rx) = crossbeam_channel::bounded(8);
    let reader = thread::spawn(move || {
        let mut packet = [0; 64];
        while input.read_exact(&mut packet).is_ok() && tx.send(packet).is_ok() {}
    });
    let sample = |predicate: &dyn Fn(&ds4::Input) -> bool| -> Result<ds4::Input> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let report = ds4::Input(rx.recv_deadline(deadline)?);
            if report.0[0] == 1 && predicate(&report) {
                return Ok(report);
            }
        }
    };
    // Feature report 0x02 advertises the raw values at rest and at +/-g.
    let neutral = sample(&|p| p.motion() == [1, 0, 0, -297, 8032, -512])?;
    sample(&|p| p.timestamp() != neutral.timestamp() && p.motion() == neutral.motion())?;
    for (sensor, axes) in [
        (MotionSensor::Gyroscope, [540., -540., 540.]),
        (MotionSensor::Accelerometer, [GRAVITY, -GRAVITY, GRAVITY]),
    ] {
        pads.send(InputEvent::GamepadMotion {
            index: 3,
            sensor,
            axes,
        });
    }
    pads.send(InputEvent::GamepadTouch {
        index: 3,
        action: TouchAction::Down,
        pointer: 51,
        x: 1.,
        y: 1.,
    });
    let contact = sample(&|p| {
        p.motion() == [8839, -8886, 8893, 7808, -8116, 7482]
            && p.contact(0).is_some_and(|c| (c.x, c.y) == (1919, 942))
    })?;
    pads.send(InputEvent::GamepadTouch {
        index: 3,
        action: TouchAction::Up,
        pointer: 51,
        x: 1.,
        y: 1.,
    });
    sample(&|p| p.contact(0).is_none() && p.0[34] != contact.0[34])?;
    while feedback.pop().is_some() {}
    for (low, high) in [(147u8, 0u8), (0, 61), (0, 0)] {
        let mut command = [0; 32];
        command[0] = 5;
        command[1] = 1;
        command[4] = high;
        command[5] = low;
        output.write_all(&command)?;
        let expected = GamepadFeedback::Rumble {
            index: 3,
            low: u16::from(low) * 257,
            high: u16::from(high) * 257,
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while feedback.pop() != Some(expected) {
            ensure!(
                Instant::now() < deadline,
                "missing HID feedback {expected:?}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    let mut led = [0; 32];
    led[0] = 5;
    led[1] = 2;
    led[6] = 255;
    output.write_all(&led)?;
    thread::sleep(Duration::from_millis(50));
    assert_eq!(
        feedback.pop(),
        None,
        "lightbar-only change must leave rumble untouched"
    );
    drop(rx);
    drop(output);
    drop(pads);
    reader.join().unwrap();
    Ok(())
}

fn ds4_paths() -> Result<BTreeSet<String>> {
    const HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut len = 0;
    ensure!(
        unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &HID, PCWSTR::null(), flags) }
            == CR_SUCCESS
    );
    let mut entries = vec![0; len as usize];
    ensure!(
        unsafe { CM_Get_Device_Interface_ListW(&HID, PCWSTR::null(), &mut entries, flags) }
            == CR_SUCCESS
    );
    Ok(entries
        .split(|c| *c == 0)
        .map(String::from_utf16_lossy)
        .filter(|p| p.to_ascii_lowercase().contains("vid_054c&pid_05c4"))
        .collect())
}
