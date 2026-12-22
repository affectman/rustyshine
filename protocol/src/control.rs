use crate::bytes::{be_i16, be_u32, le_u16, le_u32};
use crate::seam::{
    BatteryState, Gamepad, GamepadFeedback, HdrMetadata, InputEvent, MotionSensor, PointerAction,
    PointerSample, TouchAction, TriggerSide,
};
use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use std::io;
// A delayed reliable key release can arrive after thousands of best-effort
// mouse updates on another channel. Track replay across that whole interval.
pub(crate) const REPLAY_WINDOW: u32 = 16_384;
// A window starting partway through a 64-packet group spans one extra group.
const REPLAY_GROUPS: usize = (REPLAY_WINDOW / 64 + 1) as usize;
#[derive(Clone, Copy, Default)]
struct ReplayGroup {
    number: u32,
    bits: u64,
}
pub struct Decoder {
    cipher: LessSafeKey,
    next_host_sequence: Option<u32>,
    highest: u32,
    seen: Box<[ReplayGroup]>,
    scratch: Vec<u8>,
}
pub enum Message {
    Alive,
    Start,
    Idr,
    InvalidateReferences {
        first: u32,
        last: u32,
    },
    Input(InputEvent),
    /// A Rustyshine extension message, 0x5600–0x56FF.
    Extension(u16, Vec<u8>),
}
impl Decoder {
    pub fn new(key: &[u8; 16]) -> Self {
        Self {
            cipher: LessSafeKey::new(UnboundKey::new(&AES_128_GCM, key).unwrap()),
            next_host_sequence: Some(0),
            highest: 0,
            seen: vec![ReplayGroup::default(); REPLAY_GROUPS].into_boxed_slice(),
            scratch: Vec::with_capacity(128),
        }
    }
    pub fn read(&mut self, wire: &[u8]) -> Option<Message> {
        if wire.len() < 28
            || le_u16(wire, 0)? != 1
            || usize::from(le_u16(wire, 2)?) + 4 != wire.len()
        {
            return None;
        }
        let seq = le_u32(wire, 4)?;
        let number = seq / 64;
        let group = &mut self.seen[number as usize % REPLAY_GROUPS];
        let mask = 1u64 << (seq % 64);
        if self.highest.saturating_sub(seq) >= REPLAY_WINDOW
            || (group.number == number && group.bits & mask != 0)
        {
            return None;
        }
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&seq.to_le_bytes());
        nonce[10..].copy_from_slice(b"CC");
        self.scratch.clear();
        self.scratch.extend_from_slice(&wire[24..]);
        let msg = self
            .cipher
            .open_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &wire[8..24],
                &mut self.scratch,
            )
            .ok()?;
        self.highest = self.highest.max(seq);
        if group.number != number {
            *group = ReplayGroup { number, bits: 0 };
        }
        group.bits |= mask;
        if le_u16(msg, 2)? as usize + 4 != msg.len() {
            return None;
        }
        match le_u16(msg, 0)? {
            0x0307 => Some(Message::Start),
            0x0301 => Some(reference_request(&msg[4..]).unwrap_or(Message::Idr)),
            0x0302 => Some(Message::Idr),
            0x0206 => input(&msg[4..]).map(Message::Input),
            kind @ 0x5600..=0x56ff => Some(Message::Extension(kind, msg[4..].to_vec())),
            _ => Some(Message::Alive),
        }
    }
    pub fn feedback(&mut self, feedback: GamepadFeedback) -> io::Result<Vec<u8>> {
        let (kind, data) = feedback_payload(feedback);
        self.seal(kind, &data)
    }
    pub fn termination(mut self) -> io::Result<Vec<u8>> {
        self.seal(0x0109, &0x80030023u32.to_be_bytes())
    }
    pub fn extension(&mut self, kind: u16, data: &[u8]) -> io::Result<Vec<u8>> {
        debug_assert!((0x5600..=0x56ff).contains(&kind));
        self.seal(kind, data)
    }
    pub fn hdr_mode(&mut self, metadata: HdrMetadata) -> io::Result<Vec<u8>> {
        self.seal(0x010e, &hdr_payload(metadata))
    }
    fn seal(&mut self, kind: u16, data: &[u8]) -> io::Result<Vec<u8>> {
        let seq = self
            .next_host_sequence
            .ok_or_else(|| io::Error::other("control sequence exhausted"))?;
        self.next_host_sequence = seq.checked_add(1);
        let mut wire = Vec::with_capacity(28 + data.len());
        wire.extend_from_slice(&1u16.to_le_bytes());
        wire.extend_from_slice(&(24 + data.len() as u16).to_le_bytes());
        wire.extend_from_slice(&seq.to_le_bytes());
        wire.resize(24, 0);
        wire.extend_from_slice(&kind.to_le_bytes());
        wire.extend_from_slice(&(data.len() as u16).to_le_bytes());
        wire.extend_from_slice(data);
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&seq.to_le_bytes());
        nonce[10..].copy_from_slice(b"HC");
        let tag = self
            .cipher
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut wire[24..],
            )
            .expect("fixed-length control message");
        wire[8..24].copy_from_slice(tag.as_ref());
        Ok(wire)
    }
}

fn reference_request(payload: &[u8]) -> Option<Message> {
    // GameStream sends a pair of frame numbers in 64-bit slots, then a reserved zero.
    let ([start, end, reserved], []) = payload.as_chunks::<8>() else {
        return None;
    };
    if *reserved != [0; 8] {
        return None;
    }
    Some(Message::InvalidateReferences {
        first: u64::from_le_bytes(*start).try_into().ok()?,
        last: u64::from_le_bytes(*end).try_into().ok()?,
    })
}

fn hdr_payload(metadata: HdrMetadata) -> [u8; 27] {
    let mut data = [0; 27];
    data[0] = 1;
    let values = metadata
        .display_primaries
        .into_iter()
        .flatten()
        .chain(metadata.white_point)
        .chain([
            metadata.max_display_luminance,
            metadata.min_display_luminance,
            0, // MaxCLL is content-specific and not supplied by Windows.
            0, // MaxFALL is content-specific and not supplied by Windows.
            metadata.max_full_frame_luminance,
        ]);
    for (bytes, value) in data[1..].as_chunks_mut::<2>().0.iter_mut().zip(values) {
        bytes.copy_from_slice(&value.to_le_bytes());
    }
    data
}
fn little_float(bytes: &[u8], pos: usize) -> Option<f32> {
    let sample = f32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?);
    sample.is_finite().then_some(sample)
}
fn pointer_action(value: u8) -> Option<PointerAction> {
    use PointerAction::*;
    Some(match value {
        0 => Hover,
        1 => Down,
        2 => Up,
        3 => Move,
        4 => Cancel,
        5 => Buttons,
        6 => Leave,
        7 => CancelAll,
        _ => return None,
    })
}
fn pointer_sample(p: &[u8], axes: usize, area: usize, rotation: usize) -> Option<PointerSample> {
    let unit = |offset| Some(little_float(p, offset)?.clamp(0.0, 1.0));
    let rotation = match le_u16(p, rotation)? {
        u16::MAX => None,
        value @ 0..=360 => Some(value % 360),
        _ => return None,
    };
    Some(PointerSample {
        x: unit(axes)?,
        y: unit(axes + 4)?,
        pressure: unit(axes + 8)?,
        major: unit(area)?,
        minor: unit(area + 4)?,
        rotation,
    })
}
/// The control message kind and plaintext for a controller feedback, as
/// Sunshine sends them: little-endian controller number first.
fn feedback_payload(feedback: GamepadFeedback) -> (u16, Vec<u8>) {
    let mut data = Vec::with_capacity(25);
    let kind = match feedback {
        GamepadFeedback::Rumble { index, low, high } => {
            // Reserved prefix used by GameStream before the two motor amplitudes.
            data.extend(0xc0ffee_u32.to_le_bytes());
            data.extend(index.to_le_bytes());
            data.extend(low.to_le_bytes());
            data.extend(high.to_le_bytes());
            0x010b
        }
        GamepadFeedback::TriggerRumble { index, left, right } => {
            data.extend(index.to_le_bytes());
            data.extend(left.to_le_bytes());
            data.extend(right.to_le_bytes());
            0x5500
        }
        GamepadFeedback::MotionRequest {
            index,
            sensor,
            rate_hz,
        } => {
            data.extend(index.to_le_bytes());
            data.extend(rate_hz.to_le_bytes());
            data.push(sensor as u8);
            0x5501
        }
        GamepadFeedback::Led {
            index,
            red,
            green,
            blue,
        } => {
            data.extend(index.to_le_bytes());
            data.extend([red, green, blue]);
            0x5502
        }
        GamepadFeedback::AdaptiveTrigger {
            index,
            side,
            effect: [kind, parameters @ ..],
        } => {
            // The message has room for both triggers; the flags say which half counts.
            let none = [0; 10];
            let (flags, kinds, left, right) = match side {
                TriggerSide::Left => (0x08, [kind, 0], parameters, none),
                TriggerSide::Right => (0x04, [0, kind], none, parameters),
            };
            data.extend(index.to_le_bytes());
            data.push(flags);
            data.extend(kinds);
            data.extend(left);
            data.extend(right);
            0x5503
        }
    };
    (kind, data)
}

fn input(b: &[u8]) -> Option<InputEvent> {
    use InputEvent::*;
    if b.len() < 8 || be_u32(b, 0)? as usize != b.len() - 4 {
        return None;
    }
    let kind = le_u32(b, 4)?;
    let p = &b[8..];
    Some(match kind {
        3 if p.len() == 6 => KeyDown {
            keycode: u32::from(*p.get(1)?),
        },
        4 if p.len() == 6 => KeyUp {
            keycode: u32::from(*p.get(1)?),
        },
        0x17 if (1..=32).contains(&p.len()) => Text {
            value: std::str::from_utf8(p).ok()?.to_owned(),
        },
        5 => MouseMoveAbsolute {
            x: be_i16(p, 0)?,
            y: be_i16(p, 2)?,
            screen_width: be_i16(p, 6)?,
            screen_height: be_i16(p, 8)?,
        },
        7 => MouseMoveRelative {
            dx: be_i16(p, 0)?,
            dy: be_i16(p, 2)?,
        },
        8 | 9 => {
            let button = match p.first()? {
                1 => 0x110,
                2 => 0x112,
                3 => 0x111,
                4 => 0x113,
                5 => 0x114,
                _ => return None,
            };
            if kind == 8 {
                MouseButtonDown { button }
            } else {
                MouseButtonUp { button }
            }
        }
        10 => ScrollVertical {
            amount: be_i16(p, 0)?,
        },
        0x55000001 => ScrollHorizontal {
            amount: be_i16(p, 0)?,
        },
        0x55000002 if p.len() == 28 => {
            let action = pointer_action(p[0])?;
            let sample = match action {
                PointerAction::Buttons => return None,
                PointerAction::Cancel | PointerAction::CancelAll => PointerSample::default(),
                _ => pointer_sample(p, 8, 20, 2)?,
            };
            Touch {
                action,
                pointer: le_u32(p, 4)?,
                sample,
            }
        }
        0x55000003 if p.len() == 28 && p[1] <= 2 && p[2] <= 7 => {
            let action = pointer_action(p[0])?;
            let (sample, tilt) = match action {
                PointerAction::Cancel | PointerAction::CancelAll | PointerAction::Buttons => {
                    (PointerSample::default(), None)
                }
                _ => {
                    let tilt = match p[18] {
                        u8::MAX => None,
                        value @ 0..=90 => Some(value),
                        _ => return None,
                    };
                    (pointer_sample(p, 4, 20, 16)?, tilt)
                }
            };
            Pen {
                action,
                tool: p[1],
                buttons: p[2],
                tilt,
                sample,
            }
        }
        0x55000004..=0x55000007 => return sunshine_gamepad(kind, p),
        12 if p.len() == 26 => {
            let index = le_u16(p, 2)?;
            if index >= 16 {
                return None;
            }
            if le_u16(p, 4)? & (1 << index) == 0 {
                return Some(GamepadDisconnected { index });
            }
            GamepadUpdate(Gamepad {
                index,
                button_flags: u32::from(le_u16(p, 8)?) | (u32::from(le_u16(p, 22)?) << 16),
                left_trigger: *p.get(10)?,
                right_trigger: *p.get(11)?,
                left_stick: (le_u16(p, 12)? as i16, le_u16(p, 14)? as i16),
                right_stick: (le_u16(p, 16)? as i16, le_u16(p, 18)? as i16),
            })
        }
        _ => return None,
    })
}

/// Sunshine's controller extensions: arrival, touchpad, motion and battery.
fn sunshine_gamepad(kind: u32, p: &[u8]) -> Option<InputEvent> {
    use InputEvent::*;
    Some(match kind {
        0x55000004 if p.len() == 8 && p[0] < 16 => GamepadArrival {
            index: u16::from(p[0]),
            kind: p[1],
            capabilities: le_u16(p, 2)?,
            supported_buttons: le_u32(p, 4)?,
        },
        // DS4 has one touchpad. The controller's touchpad button is reported
        // separately via the high word of the ordinary controller buttons.
        0x55000005 if p.len() == 20 && p[0] < 16 && p[3] == 0 => {
            let action = match p[1] {
                1 => TouchAction::Down,
                2 => TouchAction::Up,
                3 => TouchAction::Move,
                4 => TouchAction::Cancel,
                7 => TouchAction::CancelAll,
                _ => return None,
            };
            let (x, y) = match action {
                TouchAction::Down | TouchAction::Move => (
                    little_float(p, 8)?.clamp(0.0, 1.0),
                    little_float(p, 12)?.clamp(0.0, 1.0),
                ),
                _ => (0.0, 0.0),
            };
            GamepadTouch {
                index: u16::from(p[0]),
                action,
                pointer: le_u32(p, 4)?,
                x,
                y,
            }
        }
        0x55000007 if p.len() == 4 && p[0] < 16 => GamepadBattery {
            index: u16::from(p[0]),
            state: match p[1] {
                1 => BatteryState::NotPresent,
                2 => BatteryState::Discharging,
                3 => BatteryState::Charging,
                4 => BatteryState::NotCharging,
                5 => BatteryState::Full,
                _ => BatteryState::Unknown,
            },
            percent: (p[2] <= 100).then_some(p[2]),
        },
        0x55000006 if p.len() == 16 && p[0] < 16 => GamepadMotion {
            index: u16::from(p[0]),
            sensor: match p[1] {
                1 => MotionSensor::Accelerometer,
                2 => MotionSensor::Gyroscope,
                _ => return None,
            },
            axes: [
                little_float(p, 4)?,
                little_float(p, 8)?,
                little_float(p, 12)?,
            ],
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) fn encrypted_test_message(seq: u32, kind: u16, payload: &[u8]) -> Vec<u8> {
    let cipher = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &[0x64; 16]).unwrap());
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&seq.to_le_bytes());
    nonce[10..].copy_from_slice(b"CC");
    let mut text = kind.to_le_bytes().to_vec();
    text.extend((payload.len() as u16).to_le_bytes());
    text.extend(payload);
    let tag = cipher
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut text)
        .unwrap();
    let mut outer = vec![1, 0];
    outer.extend(((20 + text.len()) as u16).to_le_bytes());
    outer.extend(seq.to_le_bytes());
    outer.extend(tag.as_ref());
    outer.extend(text);
    outer
}

#[cfg(test)]
mod tests {
    use super::encrypted_test_message as encrypted;
    use super::*;

    #[test]
    fn reference_requests_distinguish_legacy_or_invalid_ranges_from_idr() {
        let mut decoder = Decoder::new(&[0x64; 16]);
        let mut range = [0; 24];
        range[..4].copy_from_slice(&12_u32.to_le_bytes());
        range[8..12].copy_from_slice(&14_u32.to_le_bytes());
        assert!(matches!(
            decoder.read(&encrypted(1, 0x0301, &range)),
            Some(Message::InvalidateReferences {
                first: 12,
                last: 14
            })
        ));
        assert!(matches!(
            decoder.read(&encrypted(2, 0x0302, &[0, 0])),
            Some(Message::Idr)
        ));
        range[4] = 1;
        assert!(matches!(
            decoder.read(&encrypted(3, 0x0301, &range)),
            Some(Message::Idr)
        ));
        assert!(matches!(
            decoder.read(&encrypted(4, 0x0301, &[0, 0])),
            Some(Message::Idr)
        ));
    }

    #[test]
    fn pen_and_touch_wire_reports_validate_before_local_delivery() {
        use crate::seam::PointerAction;

        let report = [
            0, 0, 0, 32, 3, 0, 0, 85, 1, 2, 3, 0, 0, 0, 128, 62, 0, 0, 0, 63, 0, 0, 64, 63, 14, 1,
            45, 0, 0, 0, 0, 62, 0, 0, 128, 61,
        ];
        assert!(
            matches!(input(&report), Some(InputEvent::Pen { action: PointerAction::Down,
            tool: 2, buttons: 3, tilt: Some(45), sample }) if sample.x == 0.25 && sample.y == 0.5
            && sample.pressure == 0.75 && sample.rotation == Some(270) && sample.minor == 0.0625)
        );
        let mut malformed = report;
        malformed[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(input(&malformed).is_none());
        assert!(input(&report[..35]).is_none());
        let mut cancelled = report;
        cancelled[8] = 7;
        assert!(matches!(
            input(&cancelled),
            Some(InputEvent::Pen {
                action: PointerAction::CancelAll,
                ..
            })
        ));

        let touch = [
            0, 0, 0, 32, 2, 0, 0, 85, 3, 0, 255, 255, 4, 3, 2, 1, 0, 0, 0, 63, 0, 0, 64, 63, 0, 0,
            128, 63, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert!(
            matches!(input(&touch), Some(InputEvent::Touch { action: PointerAction::Move,
            pointer: 0x01020304, sample }) if sample.x == 0.5 && sample.y == 0.75
            && sample.pressure == 1.0 && sample.rotation.is_none())
        );
        let mut malformed = touch;
        malformed[8] = 5;
        assert!(input(&malformed).is_none());
    }
    #[test]
    fn accepts_bounded_utf8_text_packets() {
        let packet = |bytes: &[u8]| {
            let mut packet = u32::try_from(bytes.len() + 4)
                .unwrap()
                .to_be_bytes()
                .to_vec();
            packet.extend_from_slice(&0x17u32.to_le_bytes());
            packet.extend_from_slice(bytes);
            packet
        };
        assert!(
            matches!(input(&packet("Я🎮".as_bytes())), Some(InputEvent::Text { value }) if value == "Я🎮")
        );
        assert!(input(&packet(&[])).is_none());
        assert!(input(&packet(&[0xff])).is_none());
        assert!(input(&packet(&[b'a'; 33])).is_none());
    }
    #[test]
    fn rejects_replay_and_preserves_late_authenticated_input() {
        let mut decoder = Decoder::new(&[0x64; 16]);
        let down = encrypted(
            3,
            0x0206,
            &[0, 0, 0, 10, 3, 0, 0, 0, 0, 0x41, 0x80, 0, 0, 0],
        );
        assert!(matches!(
            decoder.read(&down),
            Some(Message::Input(InputEvent::KeyDown { keycode: 0x41 }))
        ));
        assert!(decoder.read(&down).is_none());
        let ahead = encrypted(700, 0x0200, &[]);
        assert!(matches!(decoder.read(&ahead), Some(Message::Alive)));
        let up = encrypted(
            4,
            0x0206,
            &[0, 0, 0, 10, 4, 0, 0, 0, 0, 0x41, 0x80, 0, 0, 0],
        );
        let mut damaged = up.clone();
        damaged[8] ^= 0x20;
        assert!(decoder.read(&damaged).is_none());
        assert!(matches!(
            decoder.read(&up),
            Some(Message::Input(InputEvent::KeyUp { keycode: 0x41 }))
        ));
        assert!(decoder.read(&up).is_none());
    }
    #[test]
    fn replay_window_survives_group_reuse() {
        let mut decoder = Decoder::new(&[0x64; 16]);
        let old = encrypted(64, 0x0200, &[]);
        assert!(decoder.read(&old).is_some());
        assert!(
            decoder
                .read(&encrypted(64 + REPLAY_WINDOW + 1, 0x0200, &[]))
                .is_some()
        );
        assert!(decoder.read(&old).is_none());
        let late = encrypted(66, 0x0200, &[]);
        assert!(decoder.read(&late).is_some());
        assert!(decoder.read(&late).is_none());
        let reused = encrypted(64 + 64 * REPLAY_GROUPS as u32, 0x0200, &[]);
        assert!(decoder.read(&reused).is_some());
        assert!(decoder.read(&reused).is_none());
    }

    #[test]
    fn host_termination_matches_authenticated_wire_vector() {
        let expected =
            hex::decode("01001c000000000003fe90220a57cc68794bc4388d91ec791dd1113fe796f1bf")
                .unwrap();
        assert_eq!(Decoder::new(&[0x64; 16]).termination().unwrap(), expected);
    }
    #[test]
    fn feedback_and_termination_share_one_host_nonce_sequence() {
        // Independent AES-GCM vectors for the packed Moonlight control structures.
        let mut decoder = Decoder::new(&[0x64; 16]);
        let rumble = GamepadFeedback::Rumble {
            index: 7,
            low: 0x1234,
            high: 0xabcd,
        };
        let motion = GamepadFeedback::MotionRequest {
            index: 4,
            sensor: MotionSensor::Gyroscope,
            rate_hz: 120,
        };
        assert_eq!(
            hex::encode(decoder.feedback(rumble).unwrap()),
            "0100220000000000743340da0a3f57dada054d794602f5061fd11f3f896a319cbff8b177902f"
        );
        assert_eq!(
            hex::encode(decoder.feedback(motion).unwrap()),
            "01001d0001000000f8fe04310ced9a0540df183f74e74695c0d033f9457bdeefbb"
        );
        assert_eq!(
            hex::encode(decoder.termination().unwrap()),
            "01001c00020000003ced38c5d71f35f7aef105a4b2a1eb32f1a923db1228867f"
        );
        let mut last = Decoder::new(&[0x64; 16]);
        last.next_host_sequence = Some(u32::MAX);
        assert!(last.feedback(rumble).is_ok());
        assert!(last.termination().is_err());
    }
    #[test]
    fn decodes_the_client_battery() {
        let mut battery = hex::decode("000000080700005503032a00").unwrap();
        assert!(matches!(
            input(&battery),
            Some(InputEvent::GamepadBattery {
                index: 3,
                state: BatteryState::Charging,
                percent: Some(42)
            })
        ));
        battery[10] = 0xff;
        battery[9] = 9;
        assert!(matches!(
            input(&battery),
            Some(InputEvent::GamepadBattery {
                state: BatteryState::Unknown,
                percent: None,
                ..
            })
        ));
        battery[8] = 16;
        assert!(input(&battery).is_none());
    }
    #[test]
    fn trigger_rumble_and_light_bar_use_sunshine_layouts() {
        assert_eq!(
            feedback_payload(GamepadFeedback::TriggerRumble {
                index: 2,
                left: 0x1234,
                right: 0xabcd
            }),
            (0x5500, vec![2, 0, 0x34, 0x12, 0xcd, 0xab])
        );
        assert_eq!(
            feedback_payload(GamepadFeedback::Led {
                index: 1,
                red: 10,
                green: 20,
                blue: 30
            }),
            (0x5502, vec![1, 0, 10, 20, 30])
        );
    }
    #[test]
    fn an_adaptive_trigger_travels_in_sunshines_message_with_the_other_side_unset() {
        let effect = [0x26, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let message = |side| {
            feedback_payload(GamepadFeedback::AdaptiveTrigger {
                index: 3,
                side,
                effect,
            })
        };
        let (kind, left) = message(TriggerSide::Left);
        assert_eq!((kind, left.len()), (0x5503, 25));
        assert_eq!(left[..5], [3, 0, 0x08, 0x26, 0]);
        assert_eq!((&left[5..15], &left[15..]), (&effect[1..], &[0; 10][..]));
        let (_, right) = message(TriggerSide::Right);
        assert_eq!(right[..5], [3, 0, 0x04, 0, 0x26]);
        assert_eq!((&right[5..15], &right[15..]), (&[0; 10][..], &effect[1..]));
    }
    #[test]
    fn decodes_gamepad_capabilities_motion_touch_and_extended_buttons() {
        let arrival = hex::decode("0000000c0400005503023a00ffff1000").unwrap();
        assert!(matches!(
            input(&arrival),
            Some(InputEvent::GamepadArrival {
                index: 3,
                kind: 2,
                capabilities: 0x3a,
                supported_buttons: 0x10ffff
            })
        ));
        let mut motion = hex::decode("00000014060000550301000000001cc1000000000000a03f").unwrap();
        assert!(matches!(
            input(&motion),
            Some(InputEvent::GamepadMotion {
                index: 3,
                sensor: MotionSensor::Accelerometer,
                axes: [-9.75, 0.0, 1.25]
            })
        ));
        motion[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(input(&motion).is_none());
        let mut touch =
            hex::decode("000000180500005503010000403020100000803e0000403f0000803f").unwrap();
        assert!(matches!(
            input(&touch),
            Some(InputEvent::GamepadTouch {
                index: 3,
                action: TouchAction::Down,
                pointer: 0x10203040,
                x: 0.25,
                y: 0.75
            })
        ));
        touch[9] = 7;
        touch[16..20].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(matches!(
            input(&touch),
            Some(InputEvent::GamepadTouch {
                action: TouchAction::CancelAll,
                ..
            })
        ));
        touch[11] = 1;
        assert!(input(&touch).is_none());
        let mut update =
            hex::decode("0000001e0c0000001a0003000900140000100c2d85ff02000300bffe9c0010005500")
                .unwrap();
        assert!(matches!(
            input(&update),
            Some(InputEvent::GamepadUpdate(Gamepad {
                index: 3,
                button_flags: 0x101000,
                left_trigger: 12,
                right_trigger: 45,
                left_stick: (-123, 2),
                right_stick: (3, -321)
            }))
        ));
        // Slot 0 remains connected while slot 3 leaves.
        update[12] = 1;
        assert!(matches!(
            input(&update),
            Some(InputEvent::GamepadDisconnected { index: 3 })
        ));
        update[10] = 16;
        assert!(input(&update).is_none());
    }
    #[test]
    fn decodes_mixed_endian_pointer_and_gamepad() {
        let xy = [0, 0, 0, 8, 7, 0, 0, 0, 0xff, 0xff, 0x01, 0x03];
        assert!(matches!(
            input(&xy),
            Some(InputEvent::MouseMoveRelative { dx: -1, dy: 259 })
        ));
        let mut gamepad = vec![0, 0, 0, 30, 12, 0, 0, 0];
        gamepad.extend([0u8; 26]);
        gamepad[12] = 1;
        gamepad[17] = 0x10;
        gamepad[18] = 254;
        gamepad[20] = 0xfe;
        gamepad[21] = 0xff;
        assert!(matches!(
            input(&gamepad),
            Some(InputEvent::GamepadUpdate(Gamepad {
                button_flags: 0x1000,
                left_trigger: 254,
                left_stick: (-2, 0),
                ..
            }))
        ));
        gamepad[12] = 0;
        assert!(matches!(
            input(&gamepad),
            Some(InputEvent::GamepadDisconnected { index: 0 })
        ));
        gamepad.pop();
        assert!(input(&gamepad).is_none());
    }
}
