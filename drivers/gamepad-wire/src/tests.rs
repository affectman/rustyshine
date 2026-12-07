use super::*;
use hid::{Kind, report_lengths};

#[test]
fn control_codes_match_the_driver_table() {
    assert_eq!(
        [QUERY, PLUG, UNPLUG, REPORT, FEEDBACK],
        [0x22e440, 0x22e444, 0x22e448, 0x22e44c, 0x22e450]
    );
}

#[test]
fn ds4_constants_match_its_descriptor() {
    let lengths = report_lengths(&ds4::DESCRIPTOR);
    assert!(lengths.contains(&(Kind::Input, ds4::INPUT_ID, ds4::INPUT_LEN)));
    assert!(lengths.contains(&(Kind::Output, ds4::OUTPUT_ID, ds4::OUTPUT_LEN)));
    let mut features: Vec<_> = lengths
        .iter()
        .filter(|(kind, ..)| *kind == Kind::Feature)
        .map(|&(_, id, length)| (id, length))
        .collect();
    features.sort();
    assert_eq!(features, ds4::FEATURES);
    for (id, length) in ds4::FEATURES {
        let report = ds4::feature(id, [0; 6]).unwrap();
        assert_eq!((report[0], report.len()), (id, length));
    }
    assert_eq!(ds4::feature(0x01, [0; 6]), None);
}

#[test]
fn xbox_constants_match_its_descriptor() {
    let lengths = report_lengths(&xbox::DESCRIPTOR);
    assert_eq!(
        lengths,
        [
            (Kind::Input, xbox::INPUT_ID, xbox::INPUT_LEN),
            (Kind::Output, xbox::OUTPUT_ID, xbox::OUTPUT_LEN)
        ]
    );
}

#[test]
fn hat_encodings_follow_each_pad() {
    assert_eq!(Hat::from_dpad(true, false, false, true), Hat::UpRight);
    assert_eq!(Hat::from_dpad(true, true, true, false), Hat::Left);
    assert_eq!(Hat::from_dpad(true, true, false, false), Hat::Neutral);
    assert_eq!(
        (Hat::Up.ds4(), Hat::UpLeft.ds4(), Hat::Neutral.ds4()),
        (0, 7, 8)
    );
    assert_eq!(
        (Hat::Up.xbox(), Hat::UpLeft.xbox(), Hat::Neutral.xbox()),
        (1, 8, 0)
    );
}

#[test]
fn ds4_report_packs_touch_motion_and_clock() {
    let mut report = ds4::Input::neutral();
    assert_eq!(report.hat(), 8);
    assert_eq!(report.0[30], 0x1b, "wired and full, as ViGEmBus reported");
    assert_eq!(report.contact(0), None);
    let contact = ds4::Contact {
        tracking: 5,
        x: 1919,
        y: 942,
    };
    report.set_touch(9, [Some(contact), None]);
    assert_eq!(report.0[33..39], [1, 9, 5, 0x7f, 0xe7, 0x3a]);
    assert_eq!(report.contact(0), Some(contact));
    report.set_touch(10, [None, None]);
    assert_eq!(report.0[35], 0x85, "a lifted finger keeps its number");
    report.set_special(ds4::special::PS);
    report.stamp(63, 0xbeef);
    assert_eq!(
        (report.counter(), report.special(), report.timestamp()),
        (63, 1, 0xbeef)
    );
    report.set_gyro([1, -2, 3]);
    report.set_accel([-4, 5, -6]);
    assert_eq!(report.motion(), [1, -2, 3, -4, 5, -6]);
    report.set_battery(Some((47, false)));
    assert_eq!(report.0[30], 4);
    report.set_battery(Some((47, true)));
    assert_eq!(report.0[30], 0x14);
    report.set_battery(Some((100, true)));
    assert_eq!(report.0[30], 0x1b, "charged on its cable");
    assert_eq!(ds4::ticks(100_000), 18_750);
    assert_eq!(
        ds4::ticks(1_000_000),
        56_428,
        "the 16-bit clock wraps every 350 ms"
    );
}

#[test]
fn ds4_edges_ignore_analog_and_clock() {
    let neutral = ds4::Input::neutral();
    let mut moved = neutral;
    moved.set_sticks([0, 255, 3, 4]);
    moved.set_gyro([100, 100, 100]);
    moved.stamp(7, 1234);
    assert_eq!(ds4::edges(&moved.0), ds4::edges(&neutral.0));
    let mut pressed = moved;
    pressed.set_buttons(Hat::Neutral, ds4::button::CROSS);
    assert_ne!(ds4::edges(&pressed.0), ds4::edges(&moved.0));
    let mut touched = moved;
    touched.set_touch(
        1,
        [
            None,
            Some(ds4::Contact {
                tracking: 1,
                x: 1,
                y: 1,
            }),
        ],
    );
    assert_ne!(ds4::edges(&touched.0), ds4::edges(&moved.0));
}

#[test]
fn ds4_output_separates_motors_lightbar_and_flash() {
    let mut command = [0u8; 32];
    command[..11].copy_from_slice(&[5, 0x07, 0, 0, 61, 147, 1, 2, 3, 10, 20]);
    let output = ds4::parse_output(&command).unwrap();
    assert_eq!(output.rumble, Some((147, 61)));
    assert_eq!(output.lightbar, Some([1, 2, 3]));
    assert_eq!(output.flash, Some((10, 20)));
    command[1] = 0x02;
    assert_eq!(ds4::parse_output(&command).unwrap().rumble, None);
    assert_eq!(ds4::parse_output(&command[..10]), None);
}

#[test]
fn ds4_features_carry_calibration_and_address() {
    let address = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let pairing = ds4::feature(0x12, address).unwrap();
    assert_eq!(pairing[1..7], [0x55, 0x44, 0x33, 0x22, 0x11, 0x02]);
    let mac = ds4::feature(0x81, address).unwrap();
    assert_eq!(mac[1..7], pairing[1..7]);
    let calibration = ds4::feature(0x02, address).unwrap();
    // Gyro bias, then the raw accelerometer values at +1 g and -1 g on X.
    assert_eq!(i16::from_le_bytes([calibration[1], calibration[2]]), 1);
    assert_eq!(i16::from_le_bytes([calibration[23], calibration[24]]), 7807);
    assert_eq!(
        i16::from_le_bytes([calibration[25], calibration[26]]),
        -8402
    );
}

#[test]
fn xbox_report_maps_xinput_ranges() {
    let mut report = xbox::Input::neutral();
    report.set_sticks([i16::MIN, i16::MAX, 0, i16::MIN]);
    let axes: Vec<u16> = (0..4).map(|i| u16_at(&report.0, 1 + 2 * i)).collect();
    assert_eq!(axes, [0, 0, 32768, 65535]);
    report.set_triggers(255, 125);
    assert_eq!((u16_at(&report.0, 9), u16_at(&report.0, 11)), (1023, 501));
    assert_eq!(
        u16_at(&report.0, 11) >> 2,
        125,
        "widening survives a shift back"
    );
    report.set_buttons(Hat::Down, xbox::button::A | xbox::button::GUIDE, true);
    assert_eq!(report.0[13..17], [5, 0x01, 0x10, 1]);
}

#[test]
fn xbox_output_honours_the_enable_mask() {
    let output = xbox::parse_output(&[3, 0x0c, 40, 50, 100, 27, 0xff, 0, 0]).unwrap();
    assert_eq!(
        output,
        xbox::Output {
            left_trigger: 0,
            right_trigger: 0,
            strong: 100,
            weak: 27
        }
    );
    assert_eq!(xbox::amplitude(100), 65535);
    assert_eq!(xbox::parse_output(&[4, 0x0f, 1, 1, 1, 1]), None);
}

#[test]
fn messages_round_trip_and_reject_damage() {
    let plug = Plug {
        profile: Profile::Ds4,
        client_index: 7,
        address: [1, 2, 3, 4, 5, 6],
    };
    assert_eq!(Plug::decode(&plug.encode()), Ok(plug));
    let mut wrong = plug.encode();
    wrong[2] = 9;
    assert_eq!(Plug::decode(&wrong), Err(Invalid::Profile));
    wrong[0] = 2;
    assert_eq!(Plug::decode(&wrong), Err(Invalid::Version));
    assert_eq!(Plug::decode(&wrong[..11]), Err(Invalid::Length));

    let neutral = Profile::Xbox.neutral();
    let message = report(3, &neutral);
    assert_eq!(decode_report(&message), Ok((3, &neutral[..])));
    assert_eq!(
        decode_report(&message[..message.len() - 1]),
        Err(Invalid::Length)
    );
    assert_eq!(check_input(Profile::Xbox, &neutral), Ok(()));
    assert_eq!(check_input(Profile::Ds4, &neutral), Err(Invalid::Report));

    assert_eq!(decode_unplug(&unplug(12)), Ok(12));
    assert_eq!(check_query(&query()), Ok(()));
    let feedback = Feedback {
        pad: 4,
        report: vec![3, 0x0c, 0, 0, 50, 50, 0, 0, 0],
    };
    assert_eq!(Feedback::decode(&feedback.encode()), Some(feedback));
    let capabilities = Capabilities {
        protocol: PROTOCOL,
        max_pads: 16,
        free: 15,
        driver: [0, 1, 0, 0],
    };
    assert_eq!(
        Capabilities::decode(&capabilities.encode()),
        Some(capabilities)
    );
}
