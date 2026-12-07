use std::sync::OnceLock;

/// Enable the Windows NVENC experiment for a host process.
pub fn reference_frames_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("RUSTYSHINE_NVENC_RFI").as_deref() == Ok("1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ReferenceStamp {
    pub encoder: u128,
    pub timestamp: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct ReferenceFrame {
    pub stamp: ReferenceStamp,
    pub recovered: bool,
}

/// Only successfully delivered frames from the current encoder and recovery
/// epoch may map back to its DPB. Separate from the RTP presentation clock.
#[derive(Default)]
pub(crate) struct History {
    frames: [Option<(u32, ReferenceStamp)>; 16],
    encoder: Option<u128>,
}

impl History {
    pub(crate) fn clear(&mut self) {
        self.frames.fill(None);
        self.encoder = None;
    }

    pub(crate) fn record(&mut self, wire: u32, frame: Option<ReferenceFrame>, key: bool) {
        let Some(frame) = frame else {
            self.clear();
            return;
        };
        if key || frame.recovered || Some(frame.stamp.encoder) != self.encoder {
            // A loss spanning the latest recovery point must get an IDR.
            self.clear();
            self.encoder = Some(frame.stamp.encoder);
        } else {
            let index = wire as usize % self.frames.len();
            self.frames[index] = Some((wire, frame.stamp));
        }
    }

    pub(crate) fn resolve(&self, first: u32, last: u32) -> Option<ReferenceStamp> {
        let distance = last.wrapping_sub(first);
        if distance as usize >= self.frames.len() {
            return None;
        }
        let get = |wire: u32| {
            self.frames[wire as usize % self.frames.len()]
                .filter(|(number, _)| *number == wire)
                .map(|(_, stamp)| stamp)
        };
        let stamp = get(first)?;
        let mut previous = stamp.timestamp;
        for offset in 1..=distance {
            let next = get(first.wrapping_add(offset))?;
            if next.encoder != stamp.encoder || next.timestamp <= previous {
                return None;
            }
            previous = next.timestamp;
        }
        Some(stamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(encoder: u128, timestamp: u64, recovered: bool) -> Option<ReferenceFrame> {
        Some(ReferenceFrame {
            stamp: ReferenceStamp { encoder, timestamp },
            recovered,
        })
    }

    #[test]
    fn reference_mapping_uses_wire_ids_and_resets_at_recovery() {
        let mut history = History::default();
        history.record(27, frame(3, 100, false), true);
        history.record(28, frame(3, 101, false), false);
        history.record(29, frame(3, 104, false), false);
        assert_eq!(history.resolve(28, 29).unwrap().timestamp, 101);
        assert!(history.resolve(27, 29).is_none()); // lost IDR
        assert!(history.resolve(28, 30).is_none()); // future or failed send
        assert!(history.resolve(29, 28).is_none()); // reverse/out of window
        history.record(30, frame(3, 105, true), false);
        assert!(history.resolve(28, 29).is_none());
        history.record(31, frame(4, 1, false), true);
        assert!(history.resolve(29, 31).is_none()); // reopened encoder
    }

    #[test]
    fn reference_mapping_handles_wire_wrap_and_displaced_indices() {
        let mut history = History::default();
        history.record(u32::MAX - 1, frame(3, 2, false), true);
        history.record(u32::MAX, frame(3, 3, false), false);
        history.record(0, frame(3, 4, false), false);
        assert_eq!(history.resolve(u32::MAX, 0).unwrap().timestamp, 3);
        history.record(15, frame(3, 19, false), false);
        assert!(history.resolve(u32::MAX, 0).is_none());
    }
}
