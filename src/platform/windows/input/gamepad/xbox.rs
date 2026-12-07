use anyhow::{Context, Result};
use rustyshine_gamepad_wire::{
    Hat,
    client::Control,
    xbox::{Input, button},
};
use rustyshine_protocol::seam::Gamepad;
use std::sync::Arc;

/// An Xbox Series pad; Windows' `xinputhid` serves it to XInput games.
pub(super) struct Xbox {
    control: Arc<Control>,
    pad: u16,
}

impl Xbox {
    pub(super) fn new(control: Arc<Control>, pad: u16) -> Self {
        Self { control, pad }
    }

    pub(super) fn id(&self) -> u16 {
        self.pad
    }

    pub(super) fn update(&self, state: &Gamepad) -> Result<()> {
        self.control
            .report(self.pad, &report(state).0)
            .context("Xbox pad report")
    }
}

impl Drop for Xbox {
    fn drop(&mut self) {
        // Closing the control handle unplugs it too; this frees the slot now.
        let _ = self.control.unplug(self.pad);
    }
}

/// Moonlight's controller state as the pad's input report.
pub(super) fn report(state: &Gamepad) -> Input {
    let flags = state.button_flags;
    let mapping = [
        (0x1000, button::A),
        (0x2000, button::B),
        (0x4000, button::X),
        (0x8000, button::Y),
        (0x0100, button::LB),
        (0x0200, button::RB),
        (0x0020, button::VIEW),
        (0x0010, button::MENU),
        (0x0400, button::GUIDE),
        (0x0040, button::LS),
        (0x0080, button::RS),
    ];
    let buttons = mapping
        .into_iter()
        .filter(|(mask, _)| flags & mask != 0)
        .fold(0, |all, (_, bit)| all | bit);
    let hat = Hat::from_dpad(
        flags & 1 != 0,
        flags & 2 != 0,
        flags & 4 != 0,
        flags & 8 != 0,
    );
    let mut report = Input::neutral();
    report.set_sticks([
        state.left_stick.0,
        state.left_stick.1,
        state.right_stick.0,
        state.right_stick.1,
    ]);
    report.set_triggers(state.left_trigger, state.right_trigger);
    // Moonlight's misc button is the Share button of Series pads.
    report.set_buttons(hat, buttons, flags & 0x20_0000 != 0);
    report
}
