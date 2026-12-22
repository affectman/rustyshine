//! Virtual gamepads on the Rustyshine gamepad driver (`drivers/vgamepad`).
//! One control handle serves every pad of a session; closing it unplugs them.

mod playstation;
#[cfg(test)]
mod tests;
mod xbox;

use crate::settings::VirtualGamepad;
use anyhow::{Context, Result};
use playstation::{MISC, PlayStation, Wired};
use rustyshine_gamepad_wire::{
    Feedback, Plug, Profile,
    client::{Control, Listener},
    ds4, dualsense, xbox as xbox_wire,
};
use rustyshine_protocol::seam::{
    GamepadFeedback, GamepadFeedbackSink, InputEvent, MotionSensor, TriggerSide,
};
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
/// Moonlight's controller type of every PlayStation pad (LI_CTYPE_PS).
const PLAYSTATION: u8 = 2;
/// A game that holds a rumble writes it every frame. The client hears of it this
/// often, before a controller lets its motors run out.
const RUMBLE_RENEWAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct PadInfo {
    kind: u8,
    capabilities: u16,
    /// The controller has the button Moonlight calls misc. Of the PlayStation pads
    /// only the DualSense does, on its microphone.
    misc: bool,
}

impl PadInfo {
    // Older GameStream clients send controller state without an arrival packet.
    const LEGACY: Self = Self {
        kind: 0,
        capabilities: RUMBLE,
        misc: false,
    };

    /// The pad games should see for this controller.
    fn profile(self, choice: VirtualGamepad) -> Profile {
        match choice {
            VirtualGamepad::Xbox => Profile::Xbox,
            VirtualGamepad::Ds4 => Profile::Ds4,
            VirtualGamepad::DualSense => Profile::DualSense,
            VirtualGamepad::Auto => {
                let sensors = self.supports(TOUCHPAD | ACCELEROMETER | GYROSCOPE);
                match self.kind {
                    PLAYSTATION if self.misc => Profile::DualSense,
                    PLAYSTATION => Profile::Ds4,
                    _ if sensors => Profile::Ds4,
                    _ => Profile::Xbox,
                }
            }
        }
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
struct Route {
    index: u16,
    capabilities: u16,
    profile: Profile,
    /// The last event of each target and when it left for the client.
    sent: Vec<(GamepadFeedback, Instant)>,
}

impl Route {
    fn new(index: u16, capabilities: u16, profile: Profile) -> Self {
        Self {
            index,
            capabilities,
            profile,
            sent: Vec::new(),
        }
    }

    /// Whether the client has to hear of `event`. Games write the state of the whole
    /// pad every frame, mostly the same one.
    fn is_news(&mut self, event: GamepadFeedback, now: Instant) -> bool {
        let last = self
            .sent
            .iter_mut()
            .find(|(last, _)| last.target() == event.target());
        let Some((last, at)) = last else {
            self.sent.push((event, now));
            return true;
        };
        let runs_out = matches!(
            event,
            GamepadFeedback::Rumble { .. } | GamepadFeedback::TriggerRumble { .. }
        ) && event.stop() != Some(event);
        if *last == event && !(runs_out && now.duration_since(*at) >= RUMBLE_RENEWAL) {
            return false;
        }
        (*last, *at) = (event, now);
        true
    }

    /// What ends the effects the game left running on the client's controller.
    fn stops(self) -> impl Iterator<Item = GamepadFeedback> {
        self.sent
            .into_iter()
            .filter_map(|(effect, _)| effect.stop().filter(|stop| *stop != effect))
    }
}

/// Pads whose motors the client can drive, by driver pad ID.
type Routes = Arc<Mutex<HashMap<u16, Route>>>;

/// The control handle and the thread that reads what games write back.
struct Driver {
    control: Arc<Control>,
    /// `Profile::bit` of every pad it can plug.
    profiles: u8,
    _listener: Listener,
}

pub(in crate::platform::windows) struct Gamepads {
    slots: BTreeMap<u16, Slot>,
    driver: Option<Driver>,
    routes: Routes,
    feedback: GamepadFeedbackSink,
    choice: VirtualGamepad,
}

impl Gamepads {
    pub(in crate::platform::windows) fn new(
        feedback: GamepadFeedbackSink,
        choice: VirtualGamepad,
    ) -> Self {
        Self {
            slots: BTreeMap::new(),
            driver: None,
            routes: Routes::default(),
            feedback,
            choice,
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
                kind,
                capabilities,
                supported_buttons,
                ..
            } => {
                let info = PadInfo {
                    kind,
                    capabilities,
                    misc: supported_buttons & MISC != 0,
                };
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
                    Some(Device::PlayStation(target)) => target.update(&state),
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
                    && let Some(Device::PlayStation(target)) = &mut slot.target
                {
                    let result = target.motion(sensor, axes);
                    return slot.check_update(index, &self.routes, &self.feedback, result);
                }
                false
            }
            GamepadBattery { state, percent, .. } => {
                if let Some(slot) = self.slots.get_mut(&index)
                    && let Some(Device::PlayStation(target)) = &mut slot.target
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
                    && let Some(Device::PlayStation(target)) = &mut slot.target
                {
                    let result = target.touch(action, pointer, x, y);
                    return slot.check_update(index, &self.routes, &self.feedback, result);
                }
                false
            }
            _ => false,
        }
    }

    /// Open the driver and start reading output reports, once per session. Returns the
    /// control handle and the pads the driver can plug.
    fn driver(&mut self) -> Result<(Arc<Control>, u8)> {
        if let Some(driver) = &self.driver {
            return Ok((driver.control.clone(), driver.profiles));
        }
        let control =
            Arc::new(Control::open()?.context("The Rustyshine gamepad driver is not installed")?);
        let profiles = control.query()?.profiles;
        let (routes, sink) = (self.routes.clone(), self.feedback.clone());
        let listener = control.listen(move |output| deliver(&routes, &sink, &output))?;
        self.driver = Some(Driver {
            control: control.clone(),
            profiles,
            _listener: listener,
        });
        Ok((control, profiles))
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
        let wanted = info.profile(self.choice);
        let attach = self.driver().and_then(|(control, profiles)| {
            let profile = if profiles & wanted.bit() != 0 {
                wanted
            } else {
                tracing::warn!(
                    index,
                    "The installed gamepad driver has no {}; games see a DualShock 4",
                    name(wanted)
                );
                Profile::Ds4
            };
            let pad = control.plug(Plug {
                profile,
                client_index: index as u8,
                address: address(profile, index),
            })?;
            let device = match profile {
                Profile::Xbox => Device::Xbox(Xbox::new(control, pad)),
                Profile::Ds4 => {
                    Device::PlayStation(Box::new(Wired::<ds4::Input>::new(control, pad)?))
                }
                Profile::DualSense => {
                    Device::PlayStation(Box::new(Wired::<dualsense::Input>::new(control, pad)?))
                }
            };
            Ok((profile, device))
        });
        let slot = self.slots.entry(index).or_insert(Slot {
            info,
            target: None,
            retry_at: None,
        });
        match attach {
            Ok((profile, target)) => {
                tracing::info!(index, profile = name(profile), "Virtual gamepad attached");
                // Moonlight has no capability for adaptive triggers: every client of a
                // DualSense gets the effects, and one that cannot play them drops them.
                if info.supports(FEEDBACK) || profile == Profile::DualSense {
                    let route = Route::new(index, info.capabilities, profile);
                    lock(&self.routes).insert(target.pad(), route);
                }
                if matches!(target, Device::PlayStation(_)) {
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

fn name(profile: Profile) -> &'static str {
    match profile {
        Profile::Xbox => "Xbox Series",
        Profile::Ds4 => "DualShock 4",
        Profile::DualSense => "DualSense",
    }
}

/// The pad's Bluetooth-style address: the same for a profile and controller
/// number every session, so games and Steam keep their per-pad settings.
fn address(profile: Profile, index: u16) -> [u8; 6] {
    [0x02, b'R', b'S', b'G', profile as u8, index as u8]
}

/// Hand a game's output report to the client's controller.
fn deliver(routes: &Routes, sink: &GamepadFeedbackSink, output: &Feedback) {
    // Holding the routes keeps a release from slipping between lookup and send.
    let mut routes = lock(routes);
    let Some(route) = routes.get_mut(&output.pad) else {
        return;
    };
    let now = Instant::now();
    let events = feedback_events(
        route.index,
        route.capabilities,
        route.profile,
        &output.report,
    );
    for event in events {
        if route.is_news(event, now) {
            sink.send(event);
        }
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
    // What a PlayStation report leaves out stays as it is: a colour alone does not
    // stop the motors.
    let playstation = |rumble: Option<(u8, u8)>, lightbar: Option<[u8; 3]>| {
        let rumble = rumble
            .filter(|_| can(RUMBLE))
            .map(|(heavy, light)| GamepadFeedback::Rumble {
                index,
                low: u16::from(heavy) * 257,
                high: u16::from(light) * 257,
            });
        let light =
            lightbar
                .filter(|_| can(RGB_LED))
                .map(|[red, green, blue]| GamepadFeedback::Led {
                    index,
                    red,
                    green,
                    blue,
                });
        rumble.into_iter().chain(light)
    };
    match profile {
        Profile::Ds4 => {
            if let Some(output) = ds4::parse_output(report) {
                events.extend(playstation(output.rumble, output.lightbar));
            }
        }
        Profile::DualSense => {
            if let Some(output) = dualsense::parse_output(report) {
                events.extend(playstation(output.rumble, output.lightbar));
                for (side, effect) in [
                    (TriggerSide::Left, output.left_trigger),
                    (TriggerSide::Right, output.right_trigger),
                ] {
                    events.extend(effect.map(|effect| GamepadFeedback::AdaptiveTrigger {
                        index,
                        side,
                        effect,
                    }));
                }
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
        let sensors = matches!(target, Device::PlayStation(_));
        // No report of the old occupant reaches the client after its final stop.
        let route = lock(routes).remove(&target.pad());
        drop(target);
        feedback.clear(index);
        for stop in route.into_iter().flat_map(Route::stops) {
            feedback.send(stop);
        }
        if sensors {
            self.info.request_motion(feedback, index, 0);
        }
    }
}

enum Device {
    Xbox(Xbox),
    PlayStation(Box<dyn PlayStation>),
}

impl Device {
    fn pad(&self) -> u16 {
        match self {
            Self::Xbox(pad) => pad.id(),
            Self::PlayStation(pad) => pad.id(),
        }
    }
}
