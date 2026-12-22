//! What the input reports of the DualShock 4 and the DualSense share. Both pads
//! send 64 bytes with report ID 0x01 and pack the same controls the same way,
//! only at other offsets.

use crate::Hat;

pub const INPUT_ID: u8 = 0x01;
pub const INPUT_LEN: usize = 64;

/// Both pads send an input report every 4 ms over USB.
pub const REPORT_INTERVAL_US: u64 = 4000;

/// Button bits over the two bytes at `Layout::buttons`. The low nibble of the
/// first is the hat.
pub mod button {
    pub const SQUARE: u16 = 1 << 4;
    pub const CROSS: u16 = 1 << 5;
    pub const CIRCLE: u16 = 1 << 6;
    pub const TRIANGLE: u16 = 1 << 7;
    pub const L1: u16 = 1 << 8;
    pub const R1: u16 = 1 << 9;
    pub const L2: u16 = 1 << 10;
    pub const R2: u16 = 1 << 11;
    /// Create on the DualSense.
    pub const SHARE: u16 = 1 << 12;
    pub const OPTIONS: u16 = 1 << 13;
    pub const L3: u16 = 1 << 14;
    pub const R3: u16 = 1 << 15;
}

/// Bits of the byte at `Layout::special`.
pub mod special {
    pub const PS: u8 = 1 << 0;
    pub const TOUCHPAD: u8 = 1 << 1;
    /// The microphone button. Only the DualSense has one.
    pub const MUTE: u8 = 1 << 2;
}

/// One touchpad contact: the 7-bit tracking number and its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub tracking: u8,
    pub x: u16,
    pub y: u16,
}

/// The sticks lead both reports: left X, left Y, right X, right Y.
const STICKS: usize = 1;

/// Report offsets, counted with the report ID at 0, and what the values mean.
pub struct Layout {
    pub buttons: usize,
    pub special: usize,
    /// The bits of the special byte that are buttons.
    pub special_bits: u8,
    pub triggers: usize,
    /// Three gyroscope axes, then three accelerometer axes, 16 bits each.
    pub motion: usize,
    /// Counts touch changes: a reader sees a new number on every change.
    pub touch_packet: usize,
    /// Two contacts of four bytes.
    pub touch: usize,
    /// Touchpad coordinates run from 0 to these values inclusive.
    pub touch_max: [u16; 2],
    /// The raw reading of each gyroscope axis at rest and its change per deg/s.
    /// These and `accel` undo the calibration the pad reports to games.
    pub gyro: [(f32, f32); 3],
    /// The raw reading of each accelerometer axis at rest and its change per g.
    pub accel: [(f32, f32); 3],
}

/// A complete input report of one of the pads.
pub trait InputReport: Copy {
    const LAYOUT: Layout;

    /// Centred sticks, nothing pressed, both fingers up, wired and full.
    fn neutral() -> Self;
    fn bytes(&self) -> &[u8; INPUT_LEN];
    fn bytes_mut(&mut self) -> &mut [u8; INPUT_LEN];
    /// `None` is a wired, full pad. `Some((percent, cable))` reports the
    /// client's battery.
    fn set_battery(&mut self, battery: Option<(u8, bool)>);

    /// Left X, left Y, right X, right Y; 0 is left or up, 0x80 is centred.
    fn set_sticks(&mut self, sticks: [u8; 4]) {
        self.bytes_mut()[STICKS..STICKS + 4].copy_from_slice(&sticks);
    }

    fn set_buttons(&mut self, hat: Hat, buttons: u16) {
        let value = (buttons & 0xfff0) | u16::from(hat.ds4());
        let at = Self::LAYOUT.buttons;
        self.bytes_mut()[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn buttons(&self) -> u16 {
        let at = Self::LAYOUT.buttons;
        u16::from_le_bytes([self.bytes()[at], self.bytes()[at + 1]]) & 0xfff0
    }

    fn hat(&self) -> u8 {
        self.bytes()[Self::LAYOUT.buttons] & 0x0f
    }

    /// Bits of [`special`]. What else the byte holds is kept.
    fn set_special(&mut self, bits: u8) {
        let mask = Self::LAYOUT.special_bits;
        let byte = &mut self.bytes_mut()[Self::LAYOUT.special];
        *byte = (*byte & !mask) | (bits & mask);
    }

    fn special(&self) -> u8 {
        self.bytes()[Self::LAYOUT.special] & Self::LAYOUT.special_bits
    }

    fn set_triggers(&mut self, left: u8, right: u8) {
        let at = Self::LAYOUT.triggers;
        self.bytes_mut()[at..at + 2].copy_from_slice(&[left, right]);
    }

    fn set_gyro(&mut self, axes: [i16; 3]) {
        put_axes(self.bytes_mut(), Self::LAYOUT.motion, axes);
    }

    fn set_accel(&mut self, axes: [i16; 3]) {
        put_axes(self.bytes_mut(), Self::LAYOUT.motion + 6, axes);
    }

    /// Gyroscope then accelerometer, raw.
    fn motion(&self) -> [i16; 6] {
        std::array::from_fn(|i| {
            let at = Self::LAYOUT.motion + 2 * i;
            i16::from_le_bytes([self.bytes()[at], self.bytes()[at + 1]])
        })
    }

    /// One touch packet with up to two contacts. `packet` counts touch changes.
    fn set_touch(&mut self, packet: u8, contacts: [Option<Contact>; 2]) {
        let Layout {
            touch,
            touch_max: [max_x, max_y],
            touch_packet,
            ..
        } = Self::LAYOUT;
        let bytes = self.bytes_mut();
        bytes[touch_packet] = packet;
        for (i, contact) in contacts.into_iter().enumerate() {
            let at = touch + 4 * i;
            match contact {
                Some(Contact { tracking, x, y }) => {
                    let (x, y) = (x.min(max_x), y.min(max_y));
                    bytes[at] = tracking & 0x7f;
                    bytes[at + 1] = x as u8;
                    bytes[at + 2] = ((x >> 8) as u8 & 0x0f) | ((y as u8 & 0x0f) << 4);
                    bytes[at + 3] = (y >> 4) as u8;
                }
                // A lifted finger keeps its last number and position, as on the pad.
                None => bytes[at] |= 0x80,
            }
        }
    }

    fn contact(&self, finger: usize) -> Option<Contact> {
        let at = Self::LAYOUT.touch + 4 * finger;
        let b = &self.bytes()[at..at + 4];
        (b[0] & 0x80 == 0).then(|| Contact {
            tracking: b[0],
            x: u16::from(b[1]) | u16::from(b[2] & 0x0f) << 8,
            y: u16::from(b[2] >> 4) | u16::from(b[3]) << 4,
        })
    }
}

fn put_axes(bytes: &mut [u8; INPUT_LEN], offset: usize, axes: [i16; 3]) {
    for (i, value) in axes.into_iter().enumerate() {
        let at = offset + 2 * i;
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
}

/// Everything a reader must not miss: buttons, hat, the special buttons and
/// whether each finger is down. Reports equal here differ only in analog values.
pub(crate) fn edges(layout: &Layout, report: &[u8]) -> [u8; 5] {
    let byte = |at: usize| report.get(at).copied().unwrap_or(0);
    [
        byte(layout.buttons),
        byte(layout.buttons + 1),
        byte(layout.special) & layout.special_bits,
        byte(layout.touch) & 0x80,
        byte(layout.touch + 4) & 0x80,
    ]
}

/// A Bluetooth address as the pads send it, least significant byte first.
pub(crate) fn reversed(mut address: [u8; 6]) -> [u8; 6] {
    address.reverse();
    address
}
