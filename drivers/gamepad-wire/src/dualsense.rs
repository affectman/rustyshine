//! A wired DualSense (054C:0CE6) as games see it over USB. Next to what a
//! DualShock 4 has, it brings a microphone button and adaptive triggers, whose
//! effects come in output report 0x02 as a type and ten parameters each.
//!
//! The report descriptor and the firmware report are taken from inputtino,
//! Copyright (c) 2021-2024 Games on Whales, under the MIT License. Its full
//! text is in docs/THIRD-PARTY.md in the repository.

use crate::playstation::{self, INPUT_LEN, InputReport, Layout, reversed};

pub use crate::playstation::{Contact, button, special};

pub const VENDOR: u16 = 0x054c;
pub const PRODUCT: u16 = 0x0ce6;
pub const VERSION: u16 = 0x0100;

/// Hardware IDs of the virtual HID device. The pad is the fourth interface of
/// its USB device, behind the sound card, so its path reads
/// `HID#VID_054C&PID_0CE6&MI_03#...`; some software finds the pad by that text.
pub const HARDWARE_IDS: [&str; 2] = [
    r"HID\VID_054C&PID_0CE6&MI_03",
    r"HID\VID_054C&PID_0CE6&REV_0100&MI_03",
];

pub const OUTPUT_ID: u8 = 0x02;
pub const OUTPUT_LEN: usize = 48;

/// Input report offsets that only this pad has, counted with the report ID at 0.
mod at {
    pub const COUNTER: usize = 7;
    pub const SEQUENCE: usize = 12;
    pub const TIMESTAMP: usize = 28;
    pub const DEVICE_TIME: usize = 49;
    pub const POWER: usize = 53;
    pub const CONNECTION: usize = 54;
}

/// Bits of the connection byte.
const USB_DATA: u8 = 1 << 3;
const USB_POWER: u8 = 1 << 4;

/// Raw units of the sensors: the ranges are ±2000 deg/s and ±4 g over 16 bits.
/// Software that reads the raw values without the calibration assumes these.
const GYRO_PER_DEGREE: f32 = 16.384;
const ACCEL_PER_G: f32 = 8192.;

pub(crate) const LAYOUT: Layout = Layout {
    buttons: 8,
    special: 10,
    special_bits: special::PS | special::TOUCHPAD | special::MUTE,
    triggers: 5,
    motion: 16,
    touch_packet: 41,
    touch: 33,
    touch_max: [1919, 1079],
    gyro: [(0., GYRO_PER_DEGREE); 3],
    accel: [(0., ACCEL_PER_G); 3],
};

/// A complete input report 0x01.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input(pub [u8; INPUT_LEN]);

impl Default for Input {
    fn default() -> Self {
        Self::neutral()
    }
}

impl InputReport for Input {
    const LAYOUT: Layout = LAYOUT;

    fn neutral() -> Self {
        let mut report = Self([0; INPUT_LEN]);
        report.0[0] = playstation::INPUT_ID;
        report.set_sticks([0x80; 4]);
        report.set_buttons(crate::Hat::Neutral, 0);
        report.set_battery(None);
        report.set_touch(0, [None, None]);
        report
    }

    fn bytes(&self) -> &[u8; INPUT_LEN] {
        &self.0
    }

    fn bytes_mut(&mut self) -> &mut [u8; INPUT_LEN] {
        &mut self.0
    }

    /// Tenths in the low nibble; the high one is 0 on battery, 1 charging, 2 full.
    fn set_battery(&mut self, battery: Option<(u8, bool)>) {
        let (level, state, cable) = match battery {
            None | Some((100.., true)) => (10, 2, true),
            Some((percent, true)) => (percent / 10, 1, true),
            Some((percent, false)) => (percent.min(100) / 10, 0, false),
        };
        self.0[at::POWER] = level | state << 4;
        self.0[at::CONNECTION] = USB_DATA | if cable { USB_POWER } else { 0 };
    }
}

impl Input {
    pub fn timestamp(&self) -> u32 {
        u32::from_le_bytes(self.0[at::TIMESTAMP..at::TIMESTAMP + 4].try_into().unwrap())
    }

    pub fn counter(&self) -> u8 {
        self.0[at::COUNTER]
    }
}

/// The pad's own clock and counters, written as the report leaves for Windows.
/// The clock ticks three times a microsecond.
pub fn stamp(report: &mut [u8], count: u32, elapsed_us: u64) {
    let clock = ((elapsed_us * 3) as u32).to_le_bytes();
    report[at::COUNTER] = count as u8;
    report[at::SEQUENCE..at::SEQUENCE + 4].copy_from_slice(&count.to_le_bytes());
    report[at::TIMESTAMP..at::TIMESTAMP + 4].copy_from_slice(&clock);
    report[at::DEVICE_TIME..at::DEVICE_TIME + 4].copy_from_slice(&clock);
}

/// Output report offsets, counted with the report ID at 0.
pub mod output {
    /// Three bytes whose bits say which parts of the report are set.
    pub const FLAGS: [usize; 3] = [1, 2, 39];
    /// The light (right) motor, then the heavy (left) one.
    pub const MOTORS: usize = 3;
    pub const RIGHT_TRIGGER: usize = 11;
    pub const LEFT_TRIGGER: usize = 22;
    pub const LIGHTBAR: usize = 45;

    /// Bits of the first flag byte.
    pub const RUMBLE: u8 = 1 << 0;
    /// The motors follow the values above instead of the haptic sound channels.
    pub const RUMBLE_NOT_HAPTICS: u8 = 1 << 1;
    pub const SET_RIGHT_TRIGGER: u8 = 1 << 2;
    pub const SET_LEFT_TRIGGER: u8 = 1 << 3;
    /// Bit of the second.
    pub const SET_LIGHTBAR: u8 = 1 << 2;
    /// Bit of the third: rumble as firmware 2.24 and newer takes it.
    pub const RUMBLE_V2: u8 = 1 << 2;
}

/// The effect of one trigger: its type and ten parameters, as the pad takes them.
pub type TriggerEffect = [u8; 11];

/// What a game asked for in output report 0x02.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// Heavy (left) and light (right) motor, 0-255.
    pub rumble: Option<(u8, u8)>,
    pub lightbar: Option<[u8; 3]>,
    pub left_trigger: Option<TriggerEffect>,
    pub right_trigger: Option<TriggerEffect>,
}

pub fn parse_output(report: &[u8]) -> Option<Output> {
    if report.len() < OUTPUT_LEN || report[0] != OUTPUT_ID {
        return None;
    }
    let flags = output::FLAGS.map(|at| report[at]);
    // SDL, and Steam with it, stops the motors with a report that sets nothing at
    // all: without the rumble bits the pad hands them back to the haptic channels.
    let silent = flags == [0; 3];
    let rumble = flags[0] & output::RUMBLE != 0 || flags[2] & output::RUMBLE_V2 != 0;
    let bytes = |at: usize| report[at..at + 11].try_into().unwrap();
    Some(Output {
        rumble: match (rumble, silent) {
            (true, _) => Some((report[output::MOTORS + 1], report[output::MOTORS])),
            (false, true) => Some((0, 0)),
            (false, false) => None,
        },
        lightbar: (flags[1] & output::SET_LIGHTBAR != 0)
            .then(|| std::array::from_fn(|i| report[output::LIGHTBAR + i])),
        left_trigger: (flags[0] & output::SET_LEFT_TRIGGER != 0)
            .then(|| bytes(output::LEFT_TRIGGER)),
        right_trigger: (flags[0] & output::SET_RIGHT_TRIGGER != 0)
            .then(|| bytes(output::RIGHT_TRIGGER)),
    })
}

/// Feature reports the descriptor declares, with their length including the ID.
pub const FEATURES: [(u8, usize); 20] = [
    (0x05, 41),
    (0x08, 48),
    (0x09, 20),
    (0x0a, 27),
    (0x20, 64),
    (0x21, 5),
    (0x22, 64),
    (0x80, 64),
    (0x81, 64),
    (0x82, 10),
    (0x83, 64),
    (0x84, 64),
    (0x85, 3),
    (0xa0, 2),
    (0xe0, 64),
    (0xf0, 64),
    (0xf1, 64),
    (0xf2, 16),
    (0xf4, 64),
    (0xf5, 4),
];

/// Degrees per second the calibration pairs below were read at, in each direction.
const CALIBRATION_SPEED: i16 = 500;

/// Report 0x05: no bias, and the raw readings of every axis at ±500 deg/s and ±1 g.
fn calibration(report: &mut [u8]) {
    let turn = (f32::from(CALIBRATION_SPEED) * GYRO_PER_DEGREE) as i16;
    let g = ACCEL_PER_G as i16;
    let speed = CALIBRATION_SPEED;
    let words = [
        0, 0, 0, turn, -turn, turn, -turn, turn, -turn, speed, speed, g, -g, g, -g, g, -g,
    ];
    for (bytes, word) in report[1..].as_chunks_mut().0.iter_mut().zip(words) {
        *bytes = word.to_le_bytes();
    }
}

/// Report 0x20: firmware build date and versions of a retail pad. The update
/// version at 44 is 2.24, from which SDL, Steam and Linux send full-strength
/// rumble; below it they send half.
const FIRMWARE: [u8; 64] = [
    0x20, 0x4a, 0x75, 0x6e, 0x20, 0x31, 0x39, 0x20, 0x32, 0x30, 0x32, 0x33, 0x31, 0x34, 0x3a, 0x34,
    0x37, 0x3a, 0x33, 0x34, 0x03, 0x00, 0x44, 0x00, 0x08, 0x02, 0x00, 0x01, 0x36, 0x00, 0x00, 0x01,
    0xc1, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x02, 0x00, 0x00,
    0x14, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Answer a feature request. `address` is the pad's own Bluetooth address,
/// most significant byte first; the pad sends it least significant first.
pub fn feature(id: u8, address: [u8; 6]) -> Option<Vec<u8>> {
    let &(_, length) = FEATURES.iter().find(|(feature, _)| *feature == id)?;
    let mut report = vec![0; length];
    report[0] = id;
    match id {
        0x05 => calibration(&mut report),
        0x09 => {
            report[1..7].copy_from_slice(&reversed(address));
            report[7..10].copy_from_slice(&[0x08, 0x25, 0x00]);
        }
        0x20 => report.copy_from_slice(&FIRMWARE),
        _ => {}
    }
    Some(report)
}

pub const DESCRIPTOR: [u8; 273] = [
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35,
    0x09, 0x33, 0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x06, 0x81, 0x02, 0x06,
    0x00, 0xff, 0x09, 0x20, 0x95, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x39, 0x15, 0x00, 0x25, 0x07,
    0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x65, 0x00, 0x05,
    0x09, 0x19, 0x01, 0x29, 0x0f, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0f, 0x81, 0x02, 0x06,
    0x00, 0xff, 0x09, 0x21, 0x95, 0x0d, 0x81, 0x02, 0x06, 0x00, 0xff, 0x09, 0x22, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x75, 0x08, 0x95, 0x34, 0x81, 0x02, 0x85, 0x02, 0x09, 0x23, 0x95, 0x2f, 0x91, 0x02,
    0x85, 0x05, 0x09, 0x33, 0x95, 0x28, 0xb1, 0x02, 0x85, 0x08, 0x09, 0x34, 0x95, 0x2f, 0xb1, 0x02,
    0x85, 0x09, 0x09, 0x24, 0x95, 0x13, 0xb1, 0x02, 0x85, 0x0a, 0x09, 0x25, 0x95, 0x1a, 0xb1, 0x02,
    0x85, 0x20, 0x09, 0x26, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x21, 0x09, 0x27, 0x95, 0x04, 0xb1, 0x02,
    0x85, 0x22, 0x09, 0x40, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x80, 0x09, 0x28, 0x95, 0x3f, 0xb1, 0x02,
    0x85, 0x81, 0x09, 0x29, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x82, 0x09, 0x2a, 0x95, 0x09, 0xb1, 0x02,
    0x85, 0x83, 0x09, 0x2b, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0x84, 0x09, 0x2c, 0x95, 0x3f, 0xb1, 0x02,
    0x85, 0x85, 0x09, 0x2d, 0x95, 0x02, 0xb1, 0x02, 0x85, 0xa0, 0x09, 0x2e, 0x95, 0x01, 0xb1, 0x02,
    0x85, 0xe0, 0x09, 0x2f, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf0, 0x09, 0x30, 0x95, 0x3f, 0xb1, 0x02,
    0x85, 0xf1, 0x09, 0x31, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf2, 0x09, 0x32, 0x95, 0x0f, 0xb1, 0x02,
    0x85, 0xf4, 0x09, 0x35, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf5, 0x09, 0x36, 0x95, 0x03, 0xb1, 0x02,
    0xc0,
];
