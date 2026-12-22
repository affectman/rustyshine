//! The two PlayStation pads as the checks see them: one procedure for both, and
//! here what tells them apart.

use rustyshine_gamepad_wire::{
    Profile, ds4,
    dualsense::{self, output},
    playstation::{INPUT_LEN, InputReport},
};

/// Motors as (heavy, light) and the light bar colour an output report sets.
pub(super) type Effects = (Option<(u8, u8)>, Option<[u8; 3]>);

pub(super) trait Sony: InputReport {
    const PROFILE: Profile;
    const NAME: &'static str;
    /// Feature reports games ask for, with their length. The first one starts with the
    /// pad's address.
    const FEATURES: &'static [(u8, usize)];
    /// The report counter wraps after this many reports.
    const COUNTS: u16;
    /// A finger in the middle of the touchpad, 90 deg/s and 1 g in the pad's raw units.
    const MIDDLE: (u16, u16);
    const TURN: i16;
    const ONE_G: i16;

    fn read(bytes: [u8; INPUT_LEN]) -> Self;
    fn count(&self) -> u8;
    /// Microseconds on the pad's clock since `earlier`.
    fn since(&self, earlier: &Self) -> u32;
    /// The output report that sets these parts and leaves the rest alone.
    fn command(effects: Effects) -> Vec<u8>;
    fn parse(report: &[u8]) -> Option<Effects>;
}

impl Sony for ds4::Input {
    const PROFILE: Profile = Profile::Ds4;
    const NAME: &'static str = "DS4";
    const FEATURES: &'static [(u8, usize)] = &[(0x12, 16), (0x02, 37), (0x81, 7), (0xa3, 49)];
    const COUNTS: u16 = 64;
    const MIDDLE: (u16, u16) = (960, 471);
    const TURN: i16 = 1474;
    const ONE_G: i16 = 8032;

    fn read(bytes: [u8; INPUT_LEN]) -> Self {
        Self(bytes)
    }

    fn count(&self) -> u8 {
        self.counter()
    }

    fn since(&self, earlier: &Self) -> u32 {
        u32::from(self.timestamp().wrapping_sub(earlier.timestamp())) * 16 / 3
    }

    fn command((rumble, lightbar): Effects) -> Vec<u8> {
        let mut report = vec![0; ds4::OUTPUT_LEN];
        report[0] = ds4::OUTPUT_ID;
        report[2] = 0x04;
        if let Some((heavy, light)) = rumble {
            report[1] |= 1;
            report[4..6].copy_from_slice(&[light, heavy]);
        }
        if let Some(rgb) = lightbar {
            report[1] |= 2;
            report[6..9].copy_from_slice(&rgb);
        }
        report
    }

    fn parse(report: &[u8]) -> Option<Effects> {
        ds4::parse_output(report).map(|output| (output.rumble, output.lightbar))
    }
}

impl Sony for dualsense::Input {
    const PROFILE: Profile = Profile::DualSense;
    const NAME: &'static str = "DualSense";
    const FEATURES: &'static [(u8, usize)] = &[(0x09, 20), (0x05, 41), (0x20, 64)];
    const COUNTS: u16 = 256;
    const MIDDLE: (u16, u16) = (960, 540);
    const TURN: i16 = 1475;
    const ONE_G: i16 = 8192;

    fn read(bytes: [u8; INPUT_LEN]) -> Self {
        Self(bytes)
    }

    fn count(&self) -> u8 {
        self.counter()
    }

    fn since(&self, earlier: &Self) -> u32 {
        self.timestamp().wrapping_sub(earlier.timestamp()) / 3
    }

    fn command((rumble, lightbar): Effects) -> Vec<u8> {
        let mut report = vec![0; dualsense::OUTPUT_LEN];
        report[0] = dualsense::OUTPUT_ID;
        if let Some((heavy, light)) = rumble {
            // As SDL drives firmware 2.24 and newer.
            report[output::FLAGS[0]] |= output::RUMBLE_NOT_HAPTICS;
            report[output::FLAGS[2]] |= output::RUMBLE_V2;
            report[output::MOTORS..output::MOTORS + 2].copy_from_slice(&[light, heavy]);
        }
        if let Some(rgb) = lightbar {
            report[output::FLAGS[1]] |= output::SET_LIGHTBAR;
            report[output::LIGHTBAR..output::LIGHTBAR + 3].copy_from_slice(&rgb);
        }
        report
    }

    fn parse(report: &[u8]) -> Option<Effects> {
        dualsense::parse_output(report).map(|output| (output.rumble, output.lightbar))
    }
}

/// The output report that puts `effect` on the right trigger and nothing else.
pub(super) fn right_trigger(effect: dualsense::TriggerEffect) -> Vec<u8> {
    let mut report = dualsense::Input::command((None, None));
    report[output::FLAGS[0]] |= output::SET_RIGHT_TRIGGER;
    report[output::RIGHT_TRIGGER..output::RIGHT_TRIGGER + effect.len()].copy_from_slice(&effect);
    report
}

/// A weapon trigger: free until position 2, a break at 7, full strength.
pub(super) const WEAPON: dualsense::TriggerEffect = [0x25, 0x84, 0, 7, 0, 0, 0, 0, 0, 0, 0];
