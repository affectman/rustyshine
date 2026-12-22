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
fn games_see_the_closest_pad_unless_the_owner_chose_one() {
    let pad = |kind, capabilities, misc| PadInfo {
        kind,
        capabilities,
        misc,
    };
    let motion = GYROSCOPE | ACCELEROMETER;
    let dualsense = pad(PLAYSTATION, motion | TOUCHPAD, true);
    let xbox_series = pad(1, RUMBLE | TRIGGER_RUMBLE, true);
    for (controller, closest) in [
        (dualsense, Profile::DualSense),
        (pad(PLAYSTATION, motion | TOUCHPAD, false), Profile::Ds4),
        (pad(PLAYSTATION, 0, false), Profile::Ds4),
        (pad(0, motion, false), Profile::Ds4),
        (pad(3, motion, true), Profile::Ds4),
        (xbox_series, Profile::Xbox),
        (PadInfo::LEGACY, Profile::Xbox),
    ] {
        assert_eq!(controller.profile(VirtualGamepad::Auto), closest);
        for (choice, profile) in [
            (VirtualGamepad::Xbox, Profile::Xbox),
            (VirtualGamepad::Ds4, Profile::Ds4),
            (VirtualGamepad::DualSense, Profile::DualSense),
        ] {
            assert_eq!(controller.profile(choice), profile);
        }
    }
    assert!(PadInfo::LEGACY.supports(RUMBLE));
}

#[test]
fn a_game_that_repeats_itself_every_frame_reaches_the_client_once() {
    let mut route = Route::new(2, RUMBLE, Profile::DualSense);
    let start = Instant::now();
    let mut news = |event, ms| route.is_news(event, start + Duration::from_millis(ms));
    let rumble = |low| GamepadFeedback::Rumble {
        index: 2,
        low,
        high: 0,
    };
    let trigger = |side, strength| GamepadFeedback::AdaptiveTrigger {
        index: 2,
        side,
        effect: [strength; 11],
    };
    let (left, right) = (TriggerSide::Left, TriggerSide::Right);
    assert!(news(rumble(500), 0));
    assert!(news(trigger(left, 1), 0) && news(trigger(right, 1), 0));
    for ms in [4, 8, 999] {
        assert!(!news(rumble(500), ms));
        assert!(!news(trigger(left, 1), ms) && !news(trigger(right, 1), ms));
    }
    assert!(news(rumble(500), 1000), "renewed before the motors run out");
    assert!(!news(rumble(500), 1004));
    assert!(!news(trigger(left, 1), 5000), "a trigger keeps its effect");
    assert!(news(trigger(left, 2), 5004) && !news(trigger(right, 1), 5004));
    assert!(news(rumble(0), 5008));
    assert!(!news(rumble(0), 9000), "nothing to renew once stopped");
    assert!(news(rumble(500), 9004));
}

#[test]
fn a_released_pad_ends_only_what_its_game_left_running() {
    let rumble = |low| GamepadFeedback::Rumble {
        index: 1,
        low,
        high: 0,
    };
    let trigger = |side, effect| GamepadFeedback::AdaptiveTrigger {
        index: 1,
        side,
        effect,
    };
    let off = GamepadFeedback::TRIGGER_OFF;
    let mut route = Route::new(1, RUMBLE, Profile::DualSense);
    let now = Instant::now();
    for event in [
        rumble(9),
        trigger(TriggerSide::Left, [2; 11]),
        trigger(TriggerSide::Right, [2; 11]),
        rumble(0),
        trigger(TriggerSide::Left, off),
    ] {
        assert!(route.is_news(event, now));
    }
    let stops: Vec<_> = route.stops().collect();
    assert_eq!(stops, [trigger(TriggerSide::Right, off)]);
}

#[test]
#[ignore = "requires the Rustyshine gamepad driver"]
fn auto_and_xbox_profiles_apply_announced_sensor_capabilities() {
    for force_xbox in [false, true] {
        let feedback = GamepadFeedbackSink::default();
        let choice = if force_xbox {
            VirtualGamepad::Xbox
        } else {
            VirtualGamepad::Auto
        };
        let mut pads = Gamepads::new(feedback.clone(), choice);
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
    let mut pads = Gamepads::new(feedback.clone(), VirtualGamepad::Auto);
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
    let mut dualsense = [0u8; 48];
    dualsense[0] = 2;
    dualsense[1] = 0x01 | 0x08;
    dualsense[3..5].copy_from_slice(&[61, 147]);
    dualsense[22..33].copy_from_slice(&[0x25, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let left = GamepadFeedback::AdaptiveTrigger {
        index: 3,
        side: TriggerSide::Left,
        effect: [0x25, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
    };
    assert_eq!(
        feedback_events(3, all, Profile::DualSense, &dualsense),
        [
            GamepadFeedback::Rumble {
                index: 3,
                low: 147 * 257,
                high: 61 * 257
            },
            left
        ]
    );
    assert_eq!(
        feedback_events(3, 0, Profile::DualSense, &dualsense),
        [left],
        "no capability says whether a controller has adaptive triggers"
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
