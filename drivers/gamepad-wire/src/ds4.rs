//! A wired DualShock 4 (CUH-ZCT1, 054C:05C4), byte for byte as the USB pad
//! reports itself. ViGEmBus emulated the same model, so games, Steam and SDL
//! that handled Rustyshine's DS4 before see the same device now.
//!
//! The report descriptor and the calibration, firmware and pairing feature
//! reports below are taken from ViGEmBus, Copyright (c) 2016-2020, Nefarius
//! Software Solutions e.U., under the BSD 3-Clause License. Its full text is in
//! THIRD-PARTY.md at the root of the repository.

use crate::Hat;

pub const VENDOR: u16 = 0x054c;
pub const PRODUCT: u16 = 0x05c4;
pub const VERSION: u16 = 0x0100;

/// Hardware IDs of the virtual HID device. Windows names the game controller
/// after the first, so its path reads `HID#VID_054C&PID_05C4#...` as a USB
/// pad's does; some software finds the pad by that text.
pub const HARDWARE_IDS: [&str; 2] = [r"HID\VID_054C&PID_05C4", r"HID\VID_054C&PID_05C4&REV_0100"];

pub const INPUT_ID: u8 = 0x01;
pub const INPUT_LEN: usize = 64;
pub const OUTPUT_ID: u8 = 0x05;
pub const OUTPUT_LEN: usize = 32;

/// Touchpad coordinates run from 0 to these values inclusive.
pub const TOUCH_MAX_X: u16 = 1919;
pub const TOUCH_MAX_Y: u16 = 942;

/// The real pad sends an input report every 4 ms over USB.
pub const REPORT_INTERVAL_US: u64 = 4000;

/// Button bits over input bytes 5 and 6. The low nibble of byte 5 is the hat.
pub mod button {
    pub const SQUARE: u16 = 1 << 4;
    pub const CROSS: u16 = 1 << 5;
    pub const CIRCLE: u16 = 1 << 6;
    pub const TRIANGLE: u16 = 1 << 7;
    pub const L1: u16 = 1 << 8;
    pub const R1: u16 = 1 << 9;
    pub const L2: u16 = 1 << 10;
    pub const R2: u16 = 1 << 11;
    pub const SHARE: u16 = 1 << 12;
    pub const OPTIONS: u16 = 1 << 13;
    pub const L3: u16 = 1 << 14;
    pub const R3: u16 = 1 << 15;
}

/// Bits of input byte 7 below the 6-bit report counter.
pub mod special {
    pub const PS: u8 = 1 << 0;
    pub const TOUCHPAD: u8 = 1 << 1;
}

/// Input report offsets, counted with the report ID at 0.
mod at {
    pub const STICKS: usize = 1;
    pub const BUTTONS: usize = 5;
    pub const SPECIAL: usize = 7;
    pub const TRIGGERS: usize = 8;
    pub const TIMESTAMP: usize = 10;
    pub const BATTERY: usize = 12;
    pub const GYRO: usize = 13;
    pub const ACCEL: usize = 19;
    pub const POWER: usize = 30;
    pub const TOUCH_PACKETS: usize = 33;
    pub const TOUCH: usize = 34;
}

/// A complete input report 0x01.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input(pub [u8; INPUT_LEN]);

/// One touchpad contact: the 7-bit tracking number and its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub tracking: u8,
    pub x: u16,
    pub y: u16,
}

impl Default for Input {
    fn default() -> Self {
        Self::neutral()
    }
}

impl Input {
    /// Centred sticks, nothing pressed, both fingers up, wired and full.
    pub fn neutral() -> Self {
        let mut report = Self([0; INPUT_LEN]);
        report.0[0] = INPUT_ID;
        report.set_sticks([0x80; 4]);
        report.set_buttons(Hat::Neutral, 0);
        report.set_battery(None);
        report.set_touch(0, [None, None]);
        report
    }

    /// Left X, left Y, right X, right Y; 0 is left or up, 0x80 is centred.
    pub fn set_sticks(&mut self, sticks: [u8; 4]) {
        self.0[at::STICKS..at::STICKS + 4].copy_from_slice(&sticks);
    }

    pub fn set_buttons(&mut self, hat: Hat, buttons: u16) {
        let value = (buttons & 0xfff0) | u16::from(hat.ds4());
        self.0[at::BUTTONS..at::BUTTONS + 2].copy_from_slice(&value.to_le_bytes());
    }

    pub fn buttons(&self) -> u16 {
        u16::from_le_bytes([self.0[at::BUTTONS], self.0[at::BUTTONS + 1]]) & 0xfff0
    }

    pub fn hat(&self) -> u8 {
        self.0[at::BUTTONS] & 0x0f
    }

    /// `special::PS` and `special::TOUCHPAD`; the report counter is kept.
    pub fn set_special(&mut self, bits: u8) {
        self.0[at::SPECIAL] = (self.0[at::SPECIAL] & !3) | (bits & 3);
    }

    pub fn special(&self) -> u8 {
        self.0[at::SPECIAL] & 3
    }

    pub fn set_triggers(&mut self, left: u8, right: u8) {
        self.0[at::TRIGGERS] = left;
        self.0[at::TRIGGERS + 1] = right;
    }

    pub fn set_gyro(&mut self, axes: [i16; 3]) {
        self.set_axes(at::GYRO, axes);
    }

    pub fn set_accel(&mut self, axes: [i16; 3]) {
        self.set_axes(at::ACCEL, axes);
    }

    fn set_axes(&mut self, offset: usize, axes: [i16; 3]) {
        for (i, value) in axes.into_iter().enumerate() {
            let at = offset + 2 * i;
            self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
    }

    /// Gyroscope then accelerometer, raw.
    pub fn motion(&self) -> [i16; 6] {
        std::array::from_fn(|i| {
            let at = at::GYRO + 2 * i;
            i16::from_le_bytes([self.0[at], self.0[at + 1]])
        })
    }

    /// `None` is a wired, full pad. `Some((percent, cable))` reports the
    /// client's battery: the pad counts in tenths, 11 meaning charged on its cable.
    pub fn set_battery(&mut self, battery: Option<(u8, bool)>) {
        let (level, cable) = match battery {
            None | Some((100.., true)) => (11, true),
            Some((percent, cable)) => (percent.min(100) / 10, cable),
        };
        self.0[at::BATTERY] = 0xff;
        self.0[at::POWER] = level | if cable { 0x10 } else { 0 };
    }

    /// One touch packet with up to two contacts. `packet` counts touch changes.
    pub fn set_touch(&mut self, packet: u8, contacts: [Option<Contact>; 2]) {
        self.0[at::TOUCH_PACKETS] = 1;
        self.0[at::TOUCH] = packet;
        for (i, contact) in contacts.into_iter().enumerate() {
            let at = at::TOUCH + 1 + 4 * i;
            match contact {
                Some(Contact { tracking, x, y }) => {
                    let (x, y) = (x.min(TOUCH_MAX_X), y.min(TOUCH_MAX_Y));
                    self.0[at] = tracking & 0x7f;
                    self.0[at + 1] = x as u8;
                    self.0[at + 2] = ((x >> 8) as u8 & 0x0f) | ((y as u8 & 0x0f) << 4);
                    self.0[at + 3] = (y >> 4) as u8;
                }
                // A lifted finger keeps its last number and position, as on the pad.
                None => self.0[at] |= 0x80,
            }
        }
    }

    pub fn contact(&self, finger: usize) -> Option<Contact> {
        let at = at::TOUCH + 1 + 4 * finger;
        let b = &self.0[at..at + 4];
        (b[0] & 0x80 == 0).then(|| Contact {
            tracking: b[0],
            x: u16::from(b[1]) | u16::from(b[2] & 0x0f) << 8,
            y: u16::from(b[2] >> 4) | u16::from(b[3]) << 4,
        })
    }

    /// The pad's own clock and counter, written as the report leaves for Windows.
    pub fn stamp(&mut self, counter: u8, timestamp: u16) {
        self.0[at::SPECIAL] = (self.0[at::SPECIAL] & 3) | (counter << 2);
        self.0[at::TIMESTAMP..at::TIMESTAMP + 2].copy_from_slice(&timestamp.to_le_bytes());
    }

    pub fn timestamp(&self) -> u16 {
        u16::from_le_bytes([self.0[at::TIMESTAMP], self.0[at::TIMESTAMP + 1]])
    }

    pub fn counter(&self) -> u8 {
        self.0[at::SPECIAL] >> 2
    }
}

/// Everything a reader must not miss: buttons, hat, PS, touchpad click and
/// whether each finger is down. Reports equal here differ only in analog values.
pub fn edges(report: &[u8]) -> [u8; 5] {
    let byte = |at: usize| report.get(at).copied().unwrap_or(0);
    [
        byte(at::BUTTONS),
        byte(at::BUTTONS + 1),
        byte(at::SPECIAL) & 3,
        byte(at::TOUCH + 1) & 0x80,
        byte(at::TOUCH + 5) & 0x80,
    ]
}

/// Ticks of the 16-bit report clock, about 5.33 microseconds each.
pub fn ticks(elapsed_us: u64) -> u16 {
    (elapsed_us * 3 / 16) as u16
}

/// What a game asked for in output report 0x05.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// Heavy (left) and light (right) motor, 0-255.
    pub rumble: Option<(u8, u8)>,
    pub lightbar: Option<[u8; 3]>,
    /// Lightbar flash on and off time, in 10 ms steps.
    pub flash: Option<(u8, u8)>,
}

pub fn parse_output(report: &[u8]) -> Option<Output> {
    if report.len() < 11 || report[0] != OUTPUT_ID {
        return None;
    }
    let flags = report[1];
    Some(Output {
        rumble: (flags & 1 != 0).then_some((report[5], report[4])),
        lightbar: (flags & 2 != 0).then_some([report[6], report[7], report[8]]),
        flash: (flags & 4 != 0).then_some((report[9], report[10])),
    })
}

/// Feature reports the descriptor declares, with their length including the ID.
pub const FEATURES: [(u8, usize); 43] = [
    (0x02, 37),
    (0x04, 37),
    (0x08, 4),
    (0x10, 5),
    (0x11, 3),
    (0x12, 16),
    (0x13, 23),
    (0x14, 17),
    (0x15, 45),
    (0x80, 7),
    (0x81, 7),
    (0x82, 6),
    (0x83, 2),
    (0x84, 5),
    (0x85, 7),
    (0x86, 7),
    (0x87, 36),
    (0x88, 35),
    (0x89, 3),
    (0x90, 6),
    (0x91, 4),
    (0x92, 4),
    (0x93, 13),
    (0xa0, 7),
    (0xa1, 2),
    (0xa2, 2),
    (0xa3, 49),
    (0xa4, 14),
    (0xa5, 22),
    (0xa6, 22),
    (0xa7, 2),
    (0xa8, 2),
    (0xa9, 9),
    (0xaa, 2),
    (0xab, 58),
    (0xac, 58),
    (0xad, 12),
    (0xae, 2),
    (0xaf, 3),
    (0xb0, 64),
    (0xf0, 64),
    (0xf1, 64),
    (0xf2, 16),
];

/// Factory calibration in report 0x02, the values ViGEmBus answered with.
/// Rustyshine scales the client's motion against exactly these numbers.
const CALIBRATION: [u8; 37] = [
    0x02, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x87, 0x22, 0x7b, 0xdd, 0xb2, 0x22, 0x47, 0xdd, 0xbd,
    0x22, 0x43, 0xdd, 0x1c, 0x02, 0x1c, 0x02, 0x7f, 0x1e, 0x2e, 0xdf, 0x60, 0x1f, 0x4c, 0xe0, 0x3a,
    0x1d, 0xc6, 0xde, 0x08, 0x00,
];

/// Report 0xA3: firmware build date and versions of a retail pad.
const FIRMWARE: [u8; 49] = [
    0xa3, 0x41, 0x75, 0x67, 0x20, 0x20, 0x33, 0x20, 0x32, 0x30, 0x31, 0x33, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x30, 0x37, 0x3a, 0x30, 0x31, 0x3a, 0x31, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x31, 0x03, 0x00, 0x00, 0x00, 0x49, 0x00, 0x05, 0x00, 0x00, 0x80, 0x03,
    0x00,
];

/// The host address a paired pad remembers. Any value works over USB.
const HOST_ADDRESS: [u8; 6] = [0x1c, 0x66, 0x6d, 0x07, 0x09, 0x8b];

/// Answer a feature request. `address` is the pad's own Bluetooth address,
/// most significant byte first; the pad sends it least significant first.
pub fn feature(id: u8, address: [u8; 6]) -> Option<Vec<u8>> {
    let &(_, length) = FEATURES.iter().find(|(feature, _)| *feature == id)?;
    let mut report = vec![0; length];
    report[0] = id;
    let reversed = |bytes: [u8; 6]| {
        let mut bytes = bytes;
        bytes.reverse();
        bytes
    };
    match id {
        0x02 => report.copy_from_slice(&CALIBRATION),
        0xa3 => report.copy_from_slice(&FIRMWARE),
        0x12 => {
            report[1..7].copy_from_slice(&reversed(address));
            report[7..10].copy_from_slice(&[0x08, 0x25, 0x00]);
            report[10..16].copy_from_slice(&reversed(HOST_ADDRESS));
        }
        0x81 => report[1..7].copy_from_slice(&reversed(address)),
        _ => {}
    }
    Some(report)
}

pub const DESCRIPTOR: [u8; 467] = [
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35,
    0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x04, 0x81, 0x02, 0x09, 0x39, 0x15, 0x00, 0x25,
    0x07, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x65, 0x14, 0x75, 0x04, 0x95, 0x01, 0x81, 0x42, 0x65, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0e, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0e, 0x81, 0x02,
    0x06, 0x00, 0xff, 0x09, 0x20, 0x75, 0x06, 0x95, 0x01, 0x15, 0x00, 0x25, 0x7f, 0x81, 0x02, 0x05,
    0x01, 0x09, 0x33, 0x09, 0x34, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x02, 0x81, 0x02,
    0x06, 0x00, 0xff, 0x09, 0x21, 0x95, 0x36, 0x81, 0x02, 0x85, 0x05, 0x09, 0x22, 0x95, 0x1f, 0x91,
    0x02, 0x85, 0x04, 0x09, 0x23, 0x95, 0x24, 0xb1, 0x02, 0x85, 0x02, 0x09, 0x24, 0x95, 0x24, 0xb1,
    0x02, 0x85, 0x08, 0x09, 0x25, 0x95, 0x03, 0xb1, 0x02, 0x85, 0x10, 0x09, 0x26, 0x95, 0x04, 0xb1,
    0x02, 0x85, 0x11, 0x09, 0x27, 0x95, 0x02, 0xb1, 0x02, 0x85, 0x12, 0x06, 0x02, 0xff, 0x09, 0x21,
    0x95, 0x0f, 0xb1, 0x02, 0x85, 0x13, 0x09, 0x22, 0x95, 0x16, 0xb1, 0x02, 0x85, 0x14, 0x06, 0x05,
    0xff, 0x09, 0x20, 0x95, 0x10, 0xb1, 0x02, 0x85, 0x15, 0x09, 0x21, 0x95, 0x2c, 0xb1, 0x02, 0x06,
    0x80, 0xff, 0x85, 0x80, 0x09, 0x20, 0x95, 0x06, 0xb1, 0x02, 0x85, 0x81, 0x09, 0x21, 0x95, 0x06,
    0xb1, 0x02, 0x85, 0x82, 0x09, 0x22, 0x95, 0x05, 0xb1, 0x02, 0x85, 0x83, 0x09, 0x23, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0x84, 0x09, 0x24, 0x95, 0x04, 0xb1, 0x02, 0x85, 0x85, 0x09, 0x25, 0x95, 0x06,
    0xb1, 0x02, 0x85, 0x86, 0x09, 0x26, 0x95, 0x06, 0xb1, 0x02, 0x85, 0x87, 0x09, 0x27, 0x95, 0x23,
    0xb1, 0x02, 0x85, 0x88, 0x09, 0x28, 0x95, 0x22, 0xb1, 0x02, 0x85, 0x89, 0x09, 0x29, 0x95, 0x02,
    0xb1, 0x02, 0x85, 0x90, 0x09, 0x30, 0x95, 0x05, 0xb1, 0x02, 0x85, 0x91, 0x09, 0x31, 0x95, 0x03,
    0xb1, 0x02, 0x85, 0x92, 0x09, 0x32, 0x95, 0x03, 0xb1, 0x02, 0x85, 0x93, 0x09, 0x33, 0x95, 0x0c,
    0xb1, 0x02, 0x85, 0xa0, 0x09, 0x40, 0x95, 0x06, 0xb1, 0x02, 0x85, 0xa1, 0x09, 0x41, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0xa2, 0x09, 0x42, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xa3, 0x09, 0x43, 0x95, 0x30,
    0xb1, 0x02, 0x85, 0xa4, 0x09, 0x44, 0x95, 0x0d, 0xb1, 0x02, 0x85, 0xa5, 0x09, 0x45, 0x95, 0x15,
    0xb1, 0x02, 0x85, 0xa6, 0x09, 0x46, 0x95, 0x15, 0xb1, 0x02, 0x85, 0xf0, 0x09, 0x47, 0x95, 0x3f,
    0xb1, 0x02, 0x85, 0xf1, 0x09, 0x48, 0x95, 0x3f, 0xb1, 0x02, 0x85, 0xf2, 0x09, 0x49, 0x95, 0x0f,
    0xb1, 0x02, 0x85, 0xa7, 0x09, 0x4a, 0x95, 0x01, 0xb1, 0x02, 0x85, 0xa8, 0x09, 0x4b, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0xa9, 0x09, 0x4c, 0x95, 0x08, 0xb1, 0x02, 0x85, 0xaa, 0x09, 0x4e, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0xab, 0x09, 0x4f, 0x95, 0x39, 0xb1, 0x02, 0x85, 0xac, 0x09, 0x50, 0x95, 0x39,
    0xb1, 0x02, 0x85, 0xad, 0x09, 0x51, 0x95, 0x0b, 0xb1, 0x02, 0x85, 0xae, 0x09, 0x52, 0x95, 0x01,
    0xb1, 0x02, 0x85, 0xaf, 0x09, 0x53, 0x95, 0x02, 0xb1, 0x02, 0x85, 0xb0, 0x09, 0x54, 0x95, 0x3f,
    0xb1, 0x02, 0xc0,
];
