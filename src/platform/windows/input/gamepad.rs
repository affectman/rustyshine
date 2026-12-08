//! Virtual gamepads on the Rustyshine gamepad driver (`drivers/vgamepad`).
//! One control handle serves every pad of a session; closing it unplugs them.

mod ds4;
#[cfg(test)]
mod tests;
mod xbox;

use anyhow::{Context, Result};
use ds4::Ds4;
use rustyshine_gamepad_wire::{
    Feedback, Plug, Profile,
    client::{Control, Listener},
    ds4 as ds4_wire, xbox as xbox_wire,
};
use rustyshine_protocol::seam::{GamepadFeedback, GamepadFeedbackSink, InputEvent, MotionSensor};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use xbox::Xbox;

// Moonlight's controller capabilities (LI_CCAP_*).
const RUMBLE: u16 = 0x02;
const TRIGGER_RUMBLE: u16 = 0x04;
const TOUCHPAD: u16 = 0x08;
const ACCELEROMETER: u16 = 0x10;
const GYROSCOPE: u16 = 0x20;
const RGB_LED: u16 = 0x80;
/// Output a game can send that a client controller can show.
const FEEDBACK: u16 = RUMBLE | TRIGGER_RUMBLE | RGB_LED;
// The pad reports at 250 Hz; a client may send motion up to that rate.
const MOTION_RATE_HZ: u16 = 250;

#[derive(Clone, Copy, PartialEq, Eq)]
struct PadInfo {
    kind: u8,
    capabilities: u16,
}

impl PadInfo {
    // Older GameStream clients send controller state without an arrival packet.
    const LEGACY: Self = Self {
        kind: 0,
        capabilities: RUMBLE,
    };

    fn prefers_ds4(self, force_xbox: bool) -> bool {
        !force_xbox
            && (self.kind == 2 || self.capabilities & (TOUCHPAD | ACCELEROMETER | GYROSCOPE) != 0)
    }

    fn supports(self, capability: u16) -> bool {
        self.capabilities & capability != 0
    }

    fn request_motion(self, feedback: &GamepadFeedbackSink, index: u16, rate_hz: u16) {
        for (capability, sensor) in [
            (ACCELEROMETER, MotionSensor::Accelerometer),
            (GYROSCOPE, MotionSensor::Gyroscope),
        ] {
            if self.supports(capability) {
                feedback.send(GamepadFeedback::MotionRequest {
                    index,
                    sensor,
                    rate_hz,
                });
            }
        }
    }
}

/// Where a pad's output reports go: the client's controller, what it can
/// show, and the profile that decodes them.
#[derive(Clone, Copy)]
struct Route {
    index: u16,
    capabilities: u16,
    profile: Profile,
}

/// Pads whose motors the client can drive, by driver pad ID.
type Routes = Arc<Mutex<HashMap<u16, Route>>>;

/// The control handle and the thread that reads what games write back.
struct Driver {
    control: Arc<Control>,
    _listener: Listener,
}

pub(in crate::platform::windows) struct Gamepads {
    slots: BTreeMap<u16, Slot>,
    driver: Option<Driver>,
    routes: Routes,
    feedback: GamepadFeedbackSink,
    force_xbox: bool,
}

impl Gamepads {
    pub(in crate::platform::windows) fn new(
        feedback: GamepadFeedbackSink,
        force_xbox: bool,
    ) -> Self {
        Self {
            slots: BTreeMap::new(),
            driver: None,
            routes: Routes::default(),
            feedback,
            force_xbox,
        }
    }

    pub(in crate::platform::windows) fn send(&mut self, event: InputEvent) -> bool {
        use InputEvent::*;
        let index = match &event {
            GamepadArrival { index, .. }
            | GamepadMotion { index, .. }
            | GamepadTouch { index, .. }
            | GamepadBattery { index, .. }
            | GamepadDisconnected { index } => *index,
            GamepadUpdate(state) => state.index,
            _ => return false,
        };
        if index >= 16 {
            return false;
        }
        match event {
            GamepadDisconnected { .. } => {
                self.disconnect(index);
                true
            }
            GamepadArrival {
                kind, capabilities, ..
            } => {
                let info = PadInfo { kind, capabilities };
                if self.slots.get(&index).is_some_and(|slot| slot.info != info) {
                    self.disconnect(index);
                }
                self.ensure_device(index, info);
                self.slots.get(&index).is_some_and(|s| s.target.is_some())
            }
            GamepadUpdate(state) => {
                self.ensure_device(index, PadInfo::LEGACY);
                let Some(slot) = self.slots.get_mut(&index) else {
                    return false;
                };
                let result = match &mut slot.target {
                    Some(Device::Xbox(target)) => target.update(&state),
                    Some(Device::Ds4(target)) => target.update(&state),
                    None => return false,
                };
                slot.check_update(index, &self.routes, &self.feedback, result)
            }
            GamepadMotion { sensor, axes, .. } => {
                let capability = match sensor {
                    MotionSensor::Accelerometer => ACCELEROMETER,
                    MotionSensor::Gyroscope => GYROSCOPE,
                };
                if let Some(slot) = self.slots.get_mut(&index)
                    && slot.info.supports(capability)
                    && let Some(Device::Ds4(target)) = &mut slot.target
                {
                    let result = target.motion(sensor, axes);
                    return slot.check_update(index, &self.routes, &self.feedback, result);
                }
                false
            }
            GamepadBattery { state, percent, .. } => {
                if let Some(slot) = self.slots.get_mut(&index)
                    && let Some(Device::Ds4(target)) = &mut slot.target
                {
                    let result = target.battery(state, percent);
                    return slot.check_update(index, &self.routes, &self.feedback, result);
                }
                false
            }
            GamepadTouch {
                action,
                pointer,
                x,
                y,
                ..
            } => {
                if let Some(slot) = self.slots.get_mut(&index)
                    && slot.info.supports(TOUCHPAD)
                    && let Some(Device::Ds4(target)) = &mut slot.target
                {
                    let result = target.touch(action, pointer, x, y);
                    return slot.check_update(index, &self.routes, &self.feedback, result);
                }
                false
            }
            _ => false,
        }
    }

    /// Open the driver and start reading output reports, once per session.
    fn driver(&mut self) -> Result<Arc<Control>> {
        if let Some(driver) = &self.driver {
            return Ok(driver.control.clone());
        }
        let control =
            Arc::new(Control::open()?.context("The Rustyshine gamepad driver is not installed")?);
        let (routes, sink) = (self.routes.clone(), self.feedback.clone());
        let listener = control.listen(move |output| deliver(&routes, &sink, &output))?;
        self.driver = Some(Driver {
            control: control.clone(),
            _listener: listener,
        });
        Ok(control)
    }

    fn ensure_device(&mut self, index: u16, info: PadInfo) {
        let ready = self.slots.get(&index).is_some_and(|slot| {
            slot.target.is_some() || slot.retry_at.is_some_and(|time| Instant::now() < time)
        });
        if ready {
            return;
        }
        // A retry keeps what the client announced, whichever event triggers it.
        let info = self.slots.get(&index).map_or(info, |slot| slot.info);
        let ds4 = info.prefers_ds4(self.force_xbox);
        let attach = self.driver().and_then(|control| {
            let profile = if ds4 { Profile::Ds4 } else { Profile::Xbox };
            let pad = control.plug(Plug {
                profile,
                client_index: index as u8,
                address: address(profile, index),
            })?;
            Ok(match profile {
                Profile::Ds4 => Device::Ds4(Ds4::new(control, pad)?),
                Profile::Xbox => Device::Xbox(Xbox::new(control, pad)),
            })
        });
        let slot = self.slots.entry(index).or_insert(Slot {
            info,
            target: None,
            retry_at: None,
        });
        match attach {
            Ok(target) => {
                tracing::info!(
                    index,
                    profile = if ds4 { "DualShock 4" } else { "Xbox Series" },
                    "Virtual gamepad attached"
                );
                if info.supports(FEEDBACK) {
                    let route = Route {
                        index,
                        capabilities: info.capabilities,
                        profile: if ds4 { Profile::Ds4 } else { Profile::Xbox },
                    };
                    lock(&self.routes).insert(target.pad(), route);
                }
                if ds4 {
                    info.request_motion(&self.feedback, index, MOTION_RATE_HZ);
                }
                slot.target = Some(target);
                slot.retry_at = None;
            }
            Err(error) => {
                tracing::warn!(index, error = %format!("{error:#}"), "Could not attach virtual gamepad");
                slot.retry_at = Some(Instant::now() + Duration::from_secs(5));
                if !self.slots.values().any(|slot| slot.target.is_some()) {
                    self.driver = None;
                }
            }
        }
    }

    fn disconnect(&mut self, index: u16) {
        if let Some(mut slot) = self.slots.remove(&index) {
            slot.release(index, &self.routes, &self.feedback);
        }
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        for (index, mut slot) in std::mem::take(&mut self.slots) {
            slot.release(index, &self.routes, &self.feedback);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The pad's Bluetooth-style address: the same for a profile and controller
/// number every session, so games and Steam keep their per-pad settings.
fn address(profile: Profile, index: u16) -> [u8; 6] {
    [0x02, b'R', b'S', b'G', profile as u8, index as u8]
}

/// Hand a game's output report to the client's controller.
fn deliver(routes: &Routes, sink: &GamepadFeedbackSink, output: &Feedback) {
    // Holding the routes keeps a release from slipping between lookup and send.
    let routes = lock(routes);
    let Some(&Route {
        index,
        capabilities,
        profile,
    }) = routes.get(&output.pad)
    else {
        return;
    };
    for event in feedback_events(index, capabilities, profile, &output.report) {
        sink.send(event);
    }
}

/// What an output report means for a client controller with `capabilities`.
fn feedback_events(
    index: u16,
    capabilities: u16,
    profile: Profile,
    report: &[u8],
) -> Vec<GamepadFeedback> {
    let can = |capability| capabilities & capability != 0;
    let mut events = Vec::new();
    match profile {
        Profile::Ds4 => {
            let Some(output) = ds4_wire::parse_output(report) else {
                return events;
            };
            // An LED-only write leaves the motors as they are.
            if let Some((heavy, light)) = output.rumble.filter(|_| can(RUMBLE)) {
                events.push(GamepadFeedback::Rumble {
                    index,
                    low: u16::from(heavy) * 257,
                    high: u16::from(light) * 257,
                });
            }
            if let Some([red, green, blue]) = output.lightbar.filter(|_| can(RGB_LED)) {
                events.push(GamepadFeedback::Led {
                    index,
                    red,
                    green,
                    blue,
                });
            }
        }
        Profile::Xbox => {
            let Some(output) = xbox_wire::parse_output(report) else {
                return events;
            };
            if can(RUMBLE) {
                events.push(GamepadFeedback::Rumble {
                    index,
                    low: xbox_wire::amplitude(output.strong),
                    high: xbox_wire::amplitude(output.weak),
                });
            }
            if can(TRIGGER_RUMBLE) {
                events.push(GamepadFeedback::TriggerRumble {
                    index,
                    left: xbox_wire::amplitude(output.left_trigger),
                    right: xbox_wire::amplitude(output.right_trigger),
                });
            }
        }
    }
    events
}

struct Slot {
    info: PadInfo,
    target: Option<Device>,
    retry_at: Option<Instant>,
}

impl Slot {
    fn check_update(
        &mut self,
        index: u16,
        routes: &Routes,
        feedback: &GamepadFeedbackSink,
        result: Result<()>,
    ) -> bool {
        if let Err(error) = result {
            tracing::warn!(index, %error, "Virtual gamepad update failed");
            self.release(index, routes, feedback);
            self.retry_at = Some(Instant::now() + Duration::from_secs(2));
            return false;
        }
        true
    }

    fn release(&mut self, index: u16, routes: &Routes, feedback: &GamepadFeedbackSink) {
        let Some(target) = self.target.take() else {
            return;
        };
        let ds4 = matches!(target, Device::Ds4(_));
        // No report of the old occupant reaches the client after its final stop.
        lock(routes).remove(&target.pad());
        drop(target);
        feedback.clear(index);
        if self.info.supports(RUMBLE) {
            feedback.send(GamepadFeedback::Rumble {
                index,
                low: 0,
                high: 0,
            });
        }
        if !ds4 && self.info.supports(TRIGGER_RUMBLE) {
            feedback.send(GamepadFeedback::TriggerRumble {
                index,
                left: 0,
                right: 0,
            });
        }
        if ds4 {
            self.info.request_motion(feedback, index, 0);
        }
    }
}

enum Device {
    Xbox(Xbox),
    Ds4(Ds4),
}

impl Device {
    fn pad(&self) -> u16 {
        match self {
            Self::Xbox(pad) => pad.id(),
            Self::Ds4(pad) => pad.id(),
        }
    }
}
