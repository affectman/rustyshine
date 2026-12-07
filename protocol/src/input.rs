use crate::seam::{InputEvent, PointerAction};
#[cfg(windows)]
use crate::windows_trace::InputTrace;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub(crate) const MAX_TOUCH_CONTACTS: usize = 10;
const POINTER_REFRESH: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(crate) struct PointerRefresh {
    epoch: u64,
    pen: bool,
    touches: [Option<u32>; MAX_TOUCH_CONTACTS],
    due: Option<Instant>,
}

impl PointerRefresh {
    #[cfg(fuzzing)]
    pub(crate) fn check_invariants(&self, epoch: u64) {
        assert_eq!(self.epoch, epoch);
        for (index, contact) in self.touches.iter().enumerate() {
            if contact.is_some() {
                assert!(!self.touches[..index].contains(contact));
            }
        }
        assert_eq!(
            self.due.is_some(),
            self.pen || self.touches.iter().any(Option::is_some)
        );
    }

    fn attach(&mut self, epoch: u64) {
        if self.epoch != epoch {
            *self = Self {
                epoch,
                ..Self::default()
            };
        }
    }

    pub(crate) fn observe(&mut self, event: &InputEvent, epoch: u64, now: Instant) {
        use PointerAction::*;
        self.attach(epoch);
        match *event {
            InputEvent::Pen {
                action: Down | Hover,
                ..
            } => self.pen = true,
            InputEvent::Pen {
                action: Cancel | CancelAll | Leave,
                ..
            } => self.pen = false,
            InputEvent::Touch {
                action: CancelAll, ..
            } => self.touches.fill(None),
            InputEvent::Touch {
                action: Down | Hover,
                pointer,
                ..
            } => {
                if !self.touches.contains(&Some(pointer))
                    && let Some(free) = self.touches.iter_mut().find(|entry| entry.is_none())
                {
                    *free = Some(pointer);
                }
            }
            InputEvent::Touch {
                action: Up | Cancel | Leave,
                pointer,
                ..
            } => {
                if let Some(active) = self
                    .touches
                    .iter_mut()
                    .find(|entry| **entry == Some(pointer))
                {
                    *active = None;
                }
            }
            InputEvent::Pen { .. } | InputEvent::Touch { .. } => (),
            _ => return,
        }
        // Traffic for the pen must not postpone a refresh for a stationary finger.
        if self.pen || self.touches.iter().any(Option::is_some) {
            self.due.get_or_insert(now + POINTER_REFRESH);
        } else {
            self.due = None;
        }
    }

    pub(crate) fn take_due(&mut self, epoch: u64, now: Instant) -> bool {
        self.attach(epoch);
        if self.due.is_some_and(|due| now >= due) {
            self.due = Some(now + POINTER_REFRESH);
            true
        } else {
            false
        }
    }
}

/// How long a key is held before it repeats, and how often it repeats after that: what
/// Windows has by default.
const KEY_REPEAT_DELAY: Duration = Duration::from_millis(500);
const KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(33);
/// A client reports every 100 ms. While it is silent for longer no key repeats: the
/// release may be on its way, and nobody sees what the repeats do.
const KEY_REPEAT_SILENCE: Duration = Duration::from_millis(250);

/// The repeat of a held key. A client sends the press of a key and its release and
/// nothing between, as Moonlight does, and Windows repeats a key that a keyboard holds
/// down, not one that software does. So the host presses the key again, the way a
/// keyboard would: the key pressed last repeats until it is released.
#[derive(Default)]
pub(crate) struct KeyRepeat {
    epoch: u64,
    held: Option<(u32, Instant)>,
}

impl KeyRepeat {
    fn attach(&mut self, epoch: u64) {
        // The keys of the desktop the stream left were released there.
        if self.epoch != epoch {
            *self = Self { epoch, held: None };
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.held.is_some()
    }

    /// A key event of the client goes to the platform.
    pub(crate) fn observe(&mut self, event: &InputEvent, epoch: u64, now: Instant) {
        self.attach(epoch);
        match *event {
            // Shift, Ctrl, Alt and Win: nothing reads their repeats, and a keyboard
            // stops repeating the key before them too.
            InputEvent::KeyDown {
                keycode: 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5,
            } => self.held = None,
            // A press that a client repeats by itself starts the wait again, so the
            // host adds nothing to it.
            InputEvent::KeyDown { keycode } => self.held = Some((keycode, now + KEY_REPEAT_DELAY)),
            InputEvent::KeyUp { keycode } if self.held.is_some_and(|(held, _)| held == keycode) => {
                self.held = None
            }
            _ => {}
        }
    }

    /// The key to press again now, if one is due. `heard` is when the client last sent
    /// anything.
    pub(crate) fn take_due(&mut self, epoch: u64, heard: Instant, now: Instant) -> Option<u32> {
        self.attach(epoch);
        let (keycode, due) = self.held.as_mut()?;
        if now.saturating_duration_since(heard) > KEY_REPEAT_SILENCE {
            // Once the client is back, its queued release gets here before a repeat.
            *due = (*due).max(now + KEY_REPEAT_INTERVAL);
            return None;
        }
        if now < *due {
            return None;
        }
        // A late pass does not owe the repeats it missed.
        let next = *due + KEY_REPEAT_INTERVAL;
        *due = if next > now {
            next
        } else {
            now + KEY_REPEAT_INTERVAL
        };
        Some(*keycode)
    }
}

/// Internal host message. Only the event itself comes from Moonlight.
#[derive(Serialize, Deserialize)]
pub struct ReceivedInput {
    pub event: InputEvent,
    // Identifies the desktop route at ingress. Each IPC connection binds its own desktop.
    #[serde(skip)]
    pub desktop_epoch: u64,
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<InputTrace>,
}

impl ReceivedInput {
    pub fn received(event: InputEvent, generation: u64, desktop_epoch: u64, depth: usize) -> Self {
        #[cfg(not(windows))]
        let _ = (generation, depth);
        Self {
            #[cfg(windows)]
            trace: if matches!(event, InputEvent::RefreshPointers) {
                None
            } else {
                InputTrace::begin(&event, generation, depth)
            },
            event,
            desktop_epoch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_refresh_stops_on_cancel_and_does_not_survive_a_desktop_epoch() {
        let mut refresh = PointerRefresh::default();
        let time = Instant::now();
        let touch = |action, pointer| InputEvent::Touch {
            action,
            pointer,
            sample: Default::default(),
        };
        refresh.observe(&touch(PointerAction::Down, 5), 1, time);
        let due = time + POINTER_REFRESH;
        assert!(!refresh.take_due(1, time));
        assert!(refresh.take_due(1, due));
        refresh.observe(&touch(PointerAction::Down, 8), 1, due);
        refresh.observe(&touch(PointerAction::Up, 5), 1, due);
        assert!(refresh.take_due(1, due + POINTER_REFRESH));
        refresh.observe(&touch(PointerAction::CancelAll, 0), 1, due);
        assert!(!refresh.take_due(1, due + POINTER_REFRESH * 2));
        refresh.observe(&touch(PointerAction::Down, 8), 1, due);
        assert!(!refresh.take_due(2, due + POINTER_REFRESH * 2));
    }

    const BACKSPACE: u32 = 0x08;
    const SHIFT: u32 = 0xa0;
    fn down(keycode: u32) -> InputEvent {
        InputEvent::KeyDown { keycode }
    }
    fn up(keycode: u32) -> InputEvent {
        InputEvent::KeyUp { keycode }
    }

    #[test]
    fn a_held_key_repeats_after_a_wait_until_it_is_released() {
        let mut repeat = KeyRepeat::default();
        let start = Instant::now();
        assert!(!repeat.active());
        repeat.observe(&down(BACKSPACE), 1, start);
        assert!(repeat.active());
        let first = start + KEY_REPEAT_DELAY;
        assert_eq!(repeat.take_due(1, start, start), None);
        assert_eq!(
            repeat.take_due(1, first, first - Duration::from_millis(1)),
            None
        );
        assert_eq!(repeat.take_due(1, first, first), Some(BACKSPACE));
        assert_eq!(repeat.take_due(1, first, first), None);
        // Passes of the loop a few milliseconds late keep the rate.
        let late = first + KEY_REPEAT_INTERVAL + Duration::from_millis(4);
        assert_eq!(repeat.take_due(1, late, late), Some(BACKSPACE));
        let on_time = first + KEY_REPEAT_INTERVAL * 2;
        assert_eq!(repeat.take_due(1, on_time, on_time), Some(BACKSPACE));
        // A pass that is very late presses the key once, not once per missed repeat.
        let stalled = on_time + KEY_REPEAT_INTERVAL * 10;
        assert_eq!(repeat.take_due(1, stalled, stalled), Some(BACKSPACE));
        assert_eq!(repeat.take_due(1, stalled, stalled), None);
        repeat.observe(&up(BACKSPACE), 1, stalled);
        assert!(!repeat.active());
        let later = stalled + KEY_REPEAT_DELAY;
        assert_eq!(repeat.take_due(1, later, later), None);
    }

    #[test]
    fn the_key_pressed_last_repeats_and_modifiers_do_not() {
        let mut repeat = KeyRepeat::default();
        let start = Instant::now();
        let due = |from: Instant| from + KEY_REPEAT_DELAY;
        // Shift, then a key: the key repeats, and releasing Shift changes nothing.
        repeat.observe(&down(SHIFT), 1, start);
        assert!(!repeat.active());
        repeat.observe(&down(0x41), 1, start);
        repeat.observe(&up(SHIFT), 1, start);
        assert_eq!(repeat.take_due(1, due(start), due(start)), Some(0x41));
        // Another key takes the repeat over, and its release ends it though the first
        // key is still down.
        let second = due(start);
        repeat.observe(&down(0x42), 1, second);
        assert_eq!(
            repeat.take_due(1, second, second + KEY_REPEAT_INTERVAL),
            None
        );
        assert_eq!(repeat.take_due(1, due(second), due(second)), Some(0x42));
        repeat.observe(&up(0x41), 1, due(second));
        assert!(repeat.active());
        repeat.observe(&up(0x42), 1, due(second));
        assert!(!repeat.active());
        // A modifier pressed while a key repeats ends the repeat, as on a keyboard.
        repeat.observe(&down(0x41), 1, start);
        repeat.observe(&down(SHIFT), 1, start);
        assert!(!repeat.active());
    }

    #[test]
    fn nothing_repeats_for_a_silent_client_or_on_another_desktop() {
        let mut repeat = KeyRepeat::default();
        let start = Instant::now();
        repeat.observe(&down(BACKSPACE), 1, start);
        // The client went silent while the key was down: no repeat, however long.
        let silent = start + KEY_REPEAT_DELAY + KEY_REPEAT_SILENCE;
        assert_eq!(repeat.take_due(1, start, silent), None);
        assert_eq!(
            repeat.take_due(1, start, silent + Duration::from_secs(2)),
            None
        );
        // It is back: a release that waited on the way arrives before the next repeat.
        let back = silent + Duration::from_secs(2);
        assert_eq!(repeat.take_due(1, back, back), None);
        assert_eq!(
            repeat.take_due(1, back, back + KEY_REPEAT_INTERVAL),
            Some(BACKSPACE)
        );
        // Silence during the wait does not shorten the wait.
        let mut repeat = KeyRepeat::default();
        repeat.observe(&down(BACKSPACE), 1, start);
        let early = start + KEY_REPEAT_SILENCE + Duration::from_millis(10);
        assert_eq!(repeat.take_due(1, start, early), None);
        let due = start + KEY_REPEAT_DELAY;
        let before = due - Duration::from_millis(1);
        assert_eq!(repeat.take_due(1, before, before), None);
        assert_eq!(repeat.take_due(1, due, due), Some(BACKSPACE));
        // The stream moved to another desktop: the key was released on the one it left.
        let mut repeat = KeyRepeat::default();
        repeat.observe(&down(BACKSPACE), 1, start);
        assert_eq!(repeat.take_due(2, due, due), None);
        assert!(!repeat.active());
    }
}
