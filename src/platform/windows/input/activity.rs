use rustyshine_protocol::seam::{Gamepad, InputEvent, MotionSensor};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Input is observed at the host, before it is routed to the normal or elevated
/// desktop. Only the wake flag crosses into the capture worker.
pub(in crate::platform::windows) struct InputActivity {
    pending: Arc<AtomicBool>,
    absolute: Option<(i16, i16, i16, i16)>,
    pads: [Gamepad; 16],
    motion: [[Option<[f32; 3]>; 2]; 16],
}

impl InputActivity {
    pub(in crate::platform::windows) fn new(
        enabled: bool,
        pending: &Arc<AtomicBool>,
    ) -> Option<Self> {
        enabled.then(|| Self {
            pending: pending.clone(),
            absolute: None,
            pads: Default::default(),
            motion: Default::default(),
        })
    }

    pub(in crate::platform::windows) fn observe(&mut self, event: &InputEvent) {
        use InputEvent::*;
        let changed = match event {
            KeyDown { .. }
            | KeyUp { .. }
            | Text { .. }
            | MouseButtonDown { .. }
            | MouseButtonUp { .. }
            | Pen { .. }
            | Touch { .. }
            | GamepadTouch { .. } => true,
            RefreshPointers => false,
            ScrollVertical { amount } | ScrollHorizontal { amount } => *amount != 0,
            MouseMoveRelative { dx, dy } => *dx != 0 || *dy != 0,
            MouseMoveAbsolute {
                x,
                y,
                screen_width,
                screen_height,
            } => {
                let pos = (*x, *y, *screen_width, *screen_height);
                self.absolute.replace(pos) != Some(pos)
            }
            GamepadUpdate(pad) => {
                let Some(old) = self.pads.get_mut(usize::from(pad.index)) else {
                    return;
                };
                // Ignore small resting-stick jitter for cadence only. Input delivery remains exact.
                let axis = |v: i16| if v.unsigned_abs() < 2048 { 0 } else { v };
                let state = Gamepad {
                    index: 0,
                    left_stick: (axis(pad.left_stick.0), axis(pad.left_stick.1)),
                    right_stick: (axis(pad.right_stick.0), axis(pad.right_stick.1)),
                    ..*pad
                };
                std::mem::replace(old, state) != state
            }
            GamepadMotion {
                index,
                sensor,
                axes,
            } => {
                let Some(pad) = self.motion.get_mut(usize::from(*index)) else {
                    return;
                };
                let (slot, threshold) = match sensor {
                    MotionSensor::Accelerometer => (0, 0.5),
                    MotionSensor::Gyroscope => (1, 3.0),
                };
                if !axes.iter().all(|v| v.is_finite()) {
                    return;
                }
                let baseline = pad[slot].get_or_insert(*axes);
                let moved = axes
                    .iter()
                    .zip(*baseline)
                    .any(|(v, old)| (v - old).abs() >= threshold);
                if moved {
                    *baseline = *axes;
                }
                moved
            }
            GamepadArrival { index, .. } | GamepadDisconnected { index } => {
                if let Some(pad) = self.pads.get_mut(usize::from(*index)) {
                    *pad = Gamepad::default();
                    self.motion[usize::from(*index)] = Default::default();
                }
                false
            }
            // A battery report is the client's, not the player's doing.
            GamepadBattery { .. } => false,
        };
        if changed {
            self.pending.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_controller_reports_do_not_hide_real_input() {
        let pending = Arc::default();
        let mut input = InputActivity::new(true, &pending).unwrap();
        let mut observe = |event| {
            input.observe(&event);
            pending.swap(false, Ordering::Relaxed)
        };
        let mut pad = Gamepad {
            index: 1,
            ..Default::default()
        };
        assert!(!observe(InputEvent::GamepadUpdate(pad)));
        pad.left_stick.0 = 80;
        assert!(!observe(InputEvent::GamepadUpdate(pad)));
        pad.button_flags = 1;
        assert!(observe(InputEvent::GamepadUpdate(pad)));
        assert!(!observe(InputEvent::GamepadUpdate(pad)));
        pad.button_flags = 0;
        assert!(observe(InputEvent::GamepadUpdate(pad)));
        assert!(observe(InputEvent::KeyDown { keycode: 65 }));
        assert!(observe(InputEvent::MouseMoveRelative { dx: 1, dy: 0 }));
        assert!(!observe(InputEvent::MouseMoveRelative { dx: 0, dy: 0 }));
        for (value, expected) in [(9.8, false), (9.81, false), (11.0, true)] {
            assert_eq!(
                observe(InputEvent::GamepadMotion {
                    index: 1,
                    sensor: MotionSensor::Accelerometer,
                    axes: [value, 0.0, 0.0]
                }),
                expected
            );
        }
    }
}
