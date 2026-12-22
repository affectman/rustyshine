use super::*;
use hid::{Kind, report_lengths};
use playstation::Contact;

#[test]
fn control_codes_match_the_driver_table() {
    assert_eq!(
        [QUERY, PLUG, UNPLUG, REPORT, FEEDBACK],
        [0x22e440, 0x22e444, 0x22e448, 0x22e44c, 0x22e450]
    );
}

#[test]
fn playstation_constants_match_their_descriptors() {
    for (profile, output, declared) in [
        (
            Profile::Ds4,
            (ds4::OUTPUT_ID, ds4::OUTPUT_LEN),
            &ds4::FEATURES[..],
        ),
        (
            Profile::DualSense,
            (dualsense::OUTPUT_ID, dualsense::OUTPUT_LEN),
            &dualsense::FEATURES[..],
        ),
    ] {
        let lengths = report_lengths(profile.descriptor());
        assert!(lengths.contains(&(Kind::Input, profile.input_id(), profile.input_len())));
        assert!(lengths.contains(&(Kind::Output, output.0, output.1)));
        let mut features: Vec<_> = lengths
            .iter()
            .filter(|(kind, ..)| *kind == Kind::Feature)
            .map(|&(_, id, length)| (id, length))
            .collect();
        features.sort();
        assert_eq!(features, declared);
        for &(id, length) in declared {
            let report = profile.feature(id, [0; 6]).unwrap();
            assert_eq!((report[0], report.len()), (id, length));
        }
        assert_eq!(profile.feature(0x01, [0; 6]), None);
    }
    assert_eq!(Profile::Xbox.feature(0x05, [0; 6]), None);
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
    let contact = Contact {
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
    ds4::stamp(&mut report.0, 63, 0xbeef);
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
    ds4::stamp(&mut moved.0, 7, 1234);
    let edges = |report: &ds4::Input| Profile::Ds4.edges(&report.0);
    assert_eq!(edges(&moved), edges(&neutral));
    let mut pressed = moved;
    pressed.set_buttons(Hat::Neutral, ds4::button::CROSS);
    assert_ne!(edges(&pressed), edges(&moved));
    let mut touched = moved;
    touched.set_touch(
        1,
        [
            None,
            Some(Contact {
                tracking: 1,
                x: 1,
                y: 1,
            }),
        ],
    );
    assert_ne!(edges(&touched), edges(&moved));
}

#[test]
fn dualsense_report_packs_its_controls_where_the_pad_does() {
    let mut report = dualsense::Input::neutral();
    assert_eq!(
        report.0[..11],
        [1, 0x80, 0x80, 0x80, 0x80, 0, 0, 0, 8, 0, 0]
    );
    assert_eq!(report.0[53..55], [0x2a, 0x18], "full and on a USB cable");
    assert_eq!((report.contact(0), report.contact(1)), (None, None));
    report.set_sticks([1, 2, 3, 4]);
    report.set_triggers(5, 6);
    report.set_buttons(Hat::Left, dualsense::button::CROSS | dualsense::button::R3);
    report.set_special(dualsense::special::PS | dualsense::special::MUTE);
    assert_eq!(report.0[1..11], [1, 2, 3, 4, 5, 6, 0, 0x26, 0x80, 5]);
    assert_eq!(report.special(), 5);
    report.set_gyro([1, -2, 3]);
    report.set_accel([-4, 5, -6]);
    assert_eq!(report.0[16..18], [1, 0]);
    assert_eq!(report.0[22..24], [0xfc, 0xff]);
    assert_eq!(report.motion(), [1, -2, 3, -4, 5, -6]);
    let contact = Contact {
        tracking: 5,
        x: 1919,
        y: 2000,
    };
    report.set_touch(9, [None, Some(contact)]);
    assert_eq!(report.0[37..42], [5, 0x7f, 0x77, 0x43, 9]);
    assert_eq!(
        report.contact(1),
        Some(Contact { y: 1079, ..contact }),
        "the pad is 1080 high"
    );
    for (battery, power) in [
        (Some((47, false)), [0x04, 0x08]),
        (Some((47, true)), [0x14, 0x18]),
        (Some((100, true)), [0x2a, 0x18]),
        (Some((255, false)), [0x0a, 0x08]),
    ] {
        report.set_battery(battery);
        assert_eq!(report.0[53..55], power, "{battery:?}");
    }
    let before = report;
    Profile::DualSense.stamp(&mut report.0, 0x0102_0304, 2_000_000_000);
    assert_eq!((report.counter(), report.timestamp()), (4, 1_705_032_704));
    assert_eq!(report.0[12..16], [4, 3, 2, 1]);
    assert_eq!(report.0[49..53], report.0[28..32]);
    let edges = |report: &dualsense::Input| Profile::DualSense.edges(&report.0);
    assert_eq!(edges(&report), edges(&before), "the clock is no transition");
    let mut muted = report;
    muted.set_special(dualsense::special::PS);
    assert_ne!(edges(&muted), edges(&report));
}

#[test]
fn dualsense_output_separates_motors_lightbar_and_each_trigger() {
    let mut command = [0u8; 48];
    command[0] = 2;
    let parse = |command: &[u8]| dualsense::parse_output(command).unwrap();
    let nothing = dualsense::Output {
        rumble: None,
        lightbar: None,
        left_trigger: None,
        right_trigger: None,
    };
    assert_eq!(
        parse(&command),
        dualsense::Output {
            rumble: Some((0, 0)),
            ..nothing
        },
        "a report that sets nothing stops the motors"
    );
    command[3..5].copy_from_slice(&[61, 147]);
    command[11..14].copy_from_slice(&[0x21, 1, 2]);
    command[22..25].copy_from_slice(&[0x26, 3, 4]);
    command[45..48].copy_from_slice(&[10, 20, 30]);
    let rumble = dualsense::Output {
        rumble: Some((147, 61)),
        ..nothing
    };
    command[1] = 0x03;
    assert_eq!(parse(&command), rumble);
    (command[1], command[39]) = (0x02, 0x04);
    assert_eq!(parse(&command), rumble, "rumble of firmware 2.24");
    (command[1], command[39]) = (0x04, 0);
    let mut right = [0; 11];
    right[..3].copy_from_slice(&[0x21, 1, 2]);
    assert_eq!(
        parse(&command),
        dualsense::Output {
            right_trigger: Some(right),
            ..nothing
        },
        "one trigger leaves the motors and the other trigger alone"
    );
    (command[1], command[2]) = (0x08, 0x04);
    let mut left = [0; 11];
    left[..3].copy_from_slice(&[0x26, 3, 4]);
    assert_eq!(
        parse(&command),
        dualsense::Output {
            left_trigger: Some(left),
            lightbar: Some([10, 20, 30]),
            ..nothing
        }
    );
    assert_eq!(dualsense::parse_output(&command[..47]), None);
    command[0] = 0x31;
    assert_eq!(
        dualsense::parse_output(&command),
        None,
        "a Bluetooth report"
    );
}

/// Games turn raw readings into physical units with the pad's own calibration. The
/// layout the host scales with has to say the same.
#[test]
fn sensor_scales_match_the_calibration_each_pad_reports() {
    for (profile, id, layout) in [
        (Profile::Ds4, 0x02, ds4::LAYOUT),
        (Profile::DualSense, 0x05, dualsense::LAYOUT),
    ] {
        let report = profile.feature(id, [0; 6]).unwrap();
        let word = |at: usize| f32::from(i16::from_le_bytes([report[at], report[at + 1]]));
        // Bias of each gyroscope axis, a plus and a minus reading of each, the speeds
        // they were read at, then the accelerometer's plus and minus readings.
        let speeds = word(19) + word(21);
        for axis in 0..3 {
            let (rest, per_degree) = layout.gyro[axis];
            let span = word(7 + 4 * axis) - word(9 + 4 * axis);
            assert_eq!(rest, word(1 + 2 * axis), "{profile:?} gyro bias {axis}");
            assert!(
                (span / speeds - per_degree).abs() < 0.001,
                "{profile:?} gyro {axis}"
            );
            let (rest, per_g) = layout.accel[axis];
            for (raw, want) in [
                (word(23 + 4 * axis), rest + per_g),
                (word(25 + 4 * axis), rest - per_g),
            ] {
                assert!((raw - want).abs() <= 1., "{profile:?} accelerometer {axis}");
            }
        }
    }
}

#[test]
fn dualsense_features_carry_address_and_firmware() {
    let address = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let pairing = Profile::DualSense.feature(0x09, address).unwrap();
    assert_eq!(pairing[1..7], [0x55, 0x44, 0x33, 0x22, 0x11, 0x02]);
    let firmware = Profile::DualSense.feature(0x20, address).unwrap();
    assert_eq!(firmware[1..12], *b"Jun 19 2023");
    assert!(
        u16_at(&firmware, 44) >= 0x0224,
        "older firmware makes SDL halve the rumble"
    );
}

#[test]
fn output_reports_with_other_parts_are_told_apart() {
    let mut report = [0u8; 48];
    report[0] = 2;
    let parts = |report: &[u8]| Profile::DualSense.output_parts(report);
    let empty = parts(&report);
    report[45] = 7;
    assert_eq!(parts(&report), empty, "a value alone is no other part");
    for at in dualsense::output::FLAGS {
        let mut other = report;
        other[at] = 4;
        assert_ne!(parts(&other), empty, "flag byte {at}");
    }
    assert_ne!(
        Profile::Ds4.output_parts(&[5, 1, 0]),
        Profile::Ds4.output_parts(&[5, 2, 0])
    );
    assert_eq!(
        Profile::Xbox.output_parts(&[3, 0x0c, 9]),
        Profile::Xbox.output_parts(&[3, 0x0f, 1]),
        "an Xbox report always sets every motor"
    );
    assert_eq!(Profile::Xbox.output_parts(&[]), [0; 4]);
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
        profiles: Capabilities::all_profiles(),
        driver: [0, 1, 0, 0],
    };
    assert_eq!(
        Capabilities::decode(&capabilities.encode()),
        Some(capabilities)
    );
}
