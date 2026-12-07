#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use rustyshine_protocol::seam::Gamepad;
use std::thread;
use windows::Win32::UI::Input::XboxController::{
    XINPUT_STATE, XINPUT_VIBRATION, XInputGetState, XInputSetState,
};

#[test]
fn chooses_sensor_profile_and_preserves_xinput_override() {
    let motion_pad = PadInfo {
        kind: 0,
        capabilities: GYROSCOPE | ACCELEROMETER,
    };
    assert!(motion_pad.prefers_ds4(false));
    assert!(!motion_pad.prefers_ds4(true));
    assert!(!PadInfo::LEGACY.prefers_ds4(false));
    assert!(PadInfo::LEGACY.supports(RUMBLE));
}

#[test]
#[ignore = "requires the Rustyshine gamepad driver"]
fn auto_and_xbox_profiles_apply_announced_sensor_capabilities() {
    for force_xbox in [false, true] {
        let feedback = GamepadFeedbackSink::default();
        let mut pads = Gamepads::new(feedback.clone(), force_xbox);
        pads.send(InputEvent::GamepadArrival {
            index: 6,
            kind: 2,
            capabilities: GYROSCOPE,
            supported_buttons: 0xffff,
        });
        let target = pads
            .slots
            .get(&6)
            .and_then(|slot| slot.target.as_ref())
            .expect("virtual pad");
        assert_eq!(matches!(target, Device::Xbox(_)), force_xbox);
        let request = |rate_hz| GamepadFeedback::MotionRequest {
            index: 6,
            sensor: MotionSensor::Gyroscope,
            rate_hz,
        };
        assert_eq!(
            feedback.pop(),
            (!force_xbox).then(|| request(MOTION_RATE_HZ))
        );
        assert_eq!(
            feedback.pop(),
            None,
            "accelerometer and rumble were not announced"
        );
        pads.send(InputEvent::GamepadDisconnected { index: 6 });
        assert_eq!(feedback.pop(), (!force_xbox).then(|| request(0)));
        assert_eq!(feedback.pop(), None);
    }
}

// This waits on the real Windows driver.
#[test]
#[ignore = "requires the Rustyshine gamepad driver and two free XInput slots"]
fn xbox_gamepads_route_input_rumble_stop_and_reconnect() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .try_init();
    let feedback = GamepadFeedbackSink::default();
    let mut pads = Gamepads::new(feedback.clone(), false);
    let markers = [(2, 11079, -18721), (5, -7123, 24517)];
    for &(index, lx, ry) in &markers {
        pads.send(InputEvent::GamepadUpdate(Gamepad {
            index,
            button_flags: 0,
            left_trigger: 0,
            right_trigger: 0,
            left_stick: (lx, 0),
            right_stick: (0, ry),
        }));
    }
    let detect = |lx: i16, ry: i16| {
        wait_until("XInput gamepad state", || {
            (0..4).find(|&slot| {
                let mut state = XINPUT_STATE::default();
                // A report unique to this test identifies our pad, regardless of OS player order.
                let connected = unsafe { XInputGetState(slot, &mut state) == 0 };
                connected && state.Gamepad.sThumbLX == lx && state.Gamepad.sThumbRY == ry
            })
        })
    };
    let first = detect(markers[0].1, markers[0].2);
    let second = detect(markers[1].1, markers[1].2);
    assert_ne!(first, second);
    for (index, slot, low, high) in [(2, first, 69u8, 0u8), (5, second, 0, 194), (2, first, 0, 0)] {
        let vibration = XINPUT_VIBRATION {
            wLeftMotorSpeed: u16::from(low) * 257,
            wRightMotorSpeed: u16::from(high) * 257,
        };
        assert_eq!(unsafe { XInputSetState(slot, &vibration) }, 0);
        wait_until("Moonlight rumble feedback", || {
            while let Some(event) = feedback.pop() {
                // The Series pad carries motor strength in whole percent.
                let near = |got: u16, want: u16| got.abs_diff(want) <= 656;
                if let GamepadFeedback::Rumble {
                    index: got,
                    low,
                    high,
                } = event
                    && got == index
                    && near(low, vibration.wLeftMotorSpeed)
                    && near(high, vibration.wRightMotorSpeed)
                {
                    return Some(());
                }
            }
            None
        });
    }
    pads.send(InputEvent::GamepadDisconnected { index: 5 });
    let stops: Vec<_> = std::iter::from_fn(|| feedback.pop()).collect();
    assert!(stops.contains(&GamepadFeedback::Rumble {
        index: 5,
        low: 0,
        high: 0
    }));
    pads.send(InputEvent::GamepadArrival {
        index: 5,
        kind: 1,
        capabilities: 0,
        supported_buttons: 0xffff,
    });
    pads.send(InputEvent::GamepadUpdate(Gamepad {
        index: 5,
        button_flags: 0,
        left_trigger: 0,
        right_trigger: 0,
        left_stick: (13841, 0),
        right_stick: (0, 17001),
    }));
    let new_slot = detect(13841, 17001);
    assert_eq!(
        unsafe {
            XInputSetState(
                new_slot,
                &XINPUT_VIBRATION {
                    wLeftMotorSpeed: 0xaaaa,
                    wRightMotorSpeed: 0xbbbb,
                },
            )
        },
        0
    );
    thread::sleep(Duration::from_millis(100));
    let effects: Vec<_> = std::iter::from_fn(|| feedback.pop()).collect();
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, GamepadFeedback::Rumble { index: 5, .. })),
        "new occupant did not advertise rumble: {effects:?}"
    );
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn output_reports_reach_only_what_the_client_controller_has() {
    let mut ds4 = [0u8; 32];
    ds4[..11].copy_from_slice(&[5, 0x03, 0, 0, 61, 147, 10, 20, 30, 0, 0]);
    let all = RUMBLE | RGB_LED;
    assert_eq!(
        feedback_events(3, all, Profile::Ds4, &ds4),
        [
            GamepadFeedback::Rumble {
                index: 3,
                low: 147 * 257,
                high: 61 * 257
            },
            GamepadFeedback::Led {
                index: 3,
                red: 10,
                green: 20,
                blue: 30
            }
        ]
    );
    assert_eq!(feedback_events(3, RUMBLE, Profile::Ds4, &ds4).len(), 1);
    ds4[1] = 0x02;
    assert_eq!(
        feedback_events(3, all, Profile::Ds4, &ds4),
        [GamepadFeedback::Led {
            index: 3,
            red: 10,
            green: 20,
            blue: 30
        }],
        "a light bar write leaves the motors alone"
    );
    let xbox = [3, 0x0f, 25, 50, 100, 0, 0, 0, 0];
    assert_eq!(
        feedback_events(1, RUMBLE | TRIGGER_RUMBLE, Profile::Xbox, &xbox),
        [
            GamepadFeedback::Rumble {
                index: 1,
                low: 65535,
                high: 0
            },
            GamepadFeedback::TriggerRumble {
                index: 1,
                left: 16383,
                right: 32767
            }
        ]
    );
    assert!(feedback_events(1, 0, Profile::Xbox, &xbox).is_empty());
}
