#[cfg(test)]
mod tests;
use anyhow::{Context, Result};
use rustyshine_gamepad_wire::{
    Hat,
    client::Control,
    playstation::{Contact, InputReport, button, special},
};
use rustyshine_protocol::seam::{BatteryState, Gamepad, MotionSensor, TouchAction};
use std::sync::Arc;

/// What a DualShock 4 and a DualSense take from the client beyond an Xbox pad.
pub(super) trait PlayStation: Send {
    fn id(&self) -> u16;
    fn update(&mut self, gamepad: &Gamepad) -> Result<()>;
    fn motion(&mut self, sensor: MotionSensor, axes: [f32; 3]) -> Result<()>;
    fn touch(&mut self, action: TouchAction, pointer: u32, x: f32, y: f32) -> Result<()>;
    /// The client controller's battery, so games show its charge.
    fn battery(&mut self, state: BatteryState, percent: Option<u8>) -> Result<()>;
}

/// A wired pad with the input report `R`. The driver keeps every transition in
/// order and repeats the state every 4 ms with the pad's clock, so a report goes
/// out whenever anything changes and nothing else is needed here.
pub(super) struct Wired<R: InputReport> {
    control: Arc<Control>,
    pad: u16,
    state: ReportState<R>,
}

impl<R: InputReport> Wired<R> {
    pub(super) fn new(control: Arc<Control>, pad: u16) -> Result<Self> {
        let wired = Self {
            control,
            pad,
            state: ReportState::new(),
        };
        wired.submit()?;
        Ok(wired)
    }

    fn submit(&self) -> Result<()> {
        self.control
            .report(self.pad, self.state.report.bytes())
            .context("PlayStation pad report")
    }
}

impl<R: InputReport + Send> PlayStation for Wired<R> {
    fn id(&self) -> u16 {
        self.pad
    }

    fn update(&mut self, gamepad: &Gamepad) -> Result<()> {
        self.state.buttons(gamepad);
        self.submit()
    }

    fn motion(&mut self, sensor: MotionSensor, axes: [f32; 3]) -> Result<()> {
        self.state.motion(sensor, axes);
        self.submit()
    }

    fn touch(&mut self, action: TouchAction, pointer: u32, x: f32, y: f32) -> Result<()> {
        if self.state.touch(action, pointer, x, y) {
            self.submit()?;
        }
        Ok(())
    }

    fn battery(&mut self, state: BatteryState, percent: Option<u8>) -> Result<()> {
        let power = match state {
            BatteryState::Unknown | BatteryState::NotPresent => None,
            BatteryState::Full => Some((100, true)),
            BatteryState::Charging | BatteryState::NotCharging => {
                Some((percent.unwrap_or(100), true))
            }
            BatteryState::Discharging => Some((percent.unwrap_or(100), false)),
        };
        self.state.report.set_battery(power);
        self.submit()
    }
}

impl<R: InputReport> Drop for Wired<R> {
    fn drop(&mut self) {
        let _ = self.control.unplug(self.pad);
    }
}

struct ReportState<R> {
    report: R,
    /// Client pointer and pad contact of each finger.
    contacts: [Option<(u32, Contact)>; 2],
    next_tracking: u8,
    /// Counts touch packets: a reader sees a new packet number on every change.
    packet: u8,
}

const GRAVITY: f32 = 9.80665;
/// Moonlight's flag for the button only this kind of pad has: the microphone
/// button of a DualSense, Share on an Xbox Series pad.
pub(super) const MISC: u32 = 0x20_0000;

impl<R: InputReport> ReportState<R> {
    fn new() -> Self {
        let mut state = Self {
            report: R::neutral(),
            contacts: [None; 2],
            next_tracking: 0,
            packet: 0,
        };
        state.apply_touch();
        state.motion(MotionSensor::Accelerometer, [0., GRAVITY, 0.]);
        state.motion(MotionSensor::Gyroscope, [0.; 3]);
        state
    }

    fn buttons(&mut self, gamepad: &Gamepad) {
        let mapping = [
            (0x0010, button::OPTIONS),
            (0x0020, button::SHARE),
            (0x0040, button::L3),
            (0x0080, button::R3),
            (0x0100, button::L1),
            (0x0200, button::R1),
            (0x1000, button::CROSS),
            (0x2000, button::CIRCLE),
            (0x4000, button::SQUARE),
            (0x8000, button::TRIANGLE),
        ];
        let flags = gamepad.button_flags;
        let mut buttons = mapping
            .into_iter()
            .filter(|(mask, _)| flags & mask != 0)
            .fold(0, |all, (_, bit)| all | bit);
        if gamepad.left_trigger != 0 {
            buttons |= button::L2;
        }
        if gamepad.right_trigger != 0 {
            buttons |= button::R2;
        }
        let hat = Hat::from_dpad(
            flags & 1 != 0,
            flags & 2 != 0,
            flags & 4 != 0,
            flags & 8 != 0,
        );
        self.report.set_buttons(hat, buttons);
        let mut extra = 0;
        if flags & 0x400 != 0 {
            extra |= special::PS;
        }
        if flags & 0x10_0000 != 0 {
            extra |= special::TOUCHPAD;
        }
        // The report of a DualShock 4 leaves this one out.
        if flags & MISC != 0 {
            extra |= special::MUTE;
        }
        self.report.set_special(extra);
        self.report
            .set_triggers(gamepad.left_trigger, gamepad.right_trigger);
        let stick = |v: i16| ((i32::from(v) + 32768) >> 8) as u8;
        self.report.set_sticks([
            stick(gamepad.left_stick.0),
            stick(gamepad.left_stick.1.saturating_neg()),
            stick(gamepad.right_stick.0),
            stick(gamepad.right_stick.1.saturating_neg()),
        ]);
    }

    fn motion(&mut self, sensor: MotionSensor, axes: [f32; 3]) {
        // The raw values from which the calibration the pad reports gives `axes` back.
        let raw = |scale: [(f32, f32); 3], unit: f32| {
            std::array::from_fn(|i| {
                let (rest, per_unit) = scale[i];
                (rest + axes[i] * (per_unit / unit)).round() as i16
            })
        };
        match sensor {
            MotionSensor::Accelerometer => {
                self.report.set_accel(raw(R::LAYOUT.accel, GRAVITY));
            }
            MotionSensor::Gyroscope => self.report.set_gyro(raw(R::LAYOUT.gyro, 1.)),
        }
    }

    fn touch(&mut self, action: TouchAction, pointer: u32, x: f32, y: f32) -> bool {
        let existing = self
            .contacts
            .iter()
            .position(|c| c.is_some_and(|(id, _)| id == pointer));
        match action {
            TouchAction::CancelAll => self.contacts = [None; 2],
            TouchAction::Up | TouchAction::Cancel => {
                let Some(slot) = existing else { return false };
                self.contacts[slot] = None;
            }
            TouchAction::Down | TouchAction::Move => {
                let slot = existing.or_else(|| {
                    if matches!(action, TouchAction::Down) {
                        self.contacts.iter().position(Option::is_none)
                    } else {
                        None
                    }
                });
                let Some(slot) = slot else { return false };
                // A new finger gets the next tracking number; a moving one keeps its own.
                let tracking = match self.contacts[slot] {
                    Some((_, contact)) => contact.tracking,
                    None => {
                        let tracking = self.next_tracking;
                        self.next_tracking = (self.next_tracking + 1) & 0x7f;
                        tracking
                    }
                };
                let [max_x, max_y] = R::LAYOUT.touch_max;
                let place = |at: f32, max: u16| (at.clamp(0., 1.) * f32::from(max)).round() as u16;
                let contact = Contact {
                    tracking,
                    x: place(x, max_x),
                    y: place(y, max_y),
                };
                self.contacts[slot] = Some((pointer, contact));
            }
        }
        self.apply_touch();
        true
    }

    fn apply_touch(&mut self) {
        self.packet = self.packet.wrapping_add(1);
        let [first, second] = self.contacts.map(|c| c.map(|(_, contact)| contact));
        self.report.set_touch(self.packet, [first, second]);
    }
}
