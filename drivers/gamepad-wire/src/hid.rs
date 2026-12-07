//! Report lengths declared by a HID report descriptor, enough to check the
//! constants below against the descriptor bytes instead of trusting them.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Input,
    Output,
    Feature,
}

/// Every report a descriptor declares, as (kind, report ID, bytes including the ID).
pub fn report_lengths(descriptor: &[u8]) -> Vec<(Kind, u8, usize)> {
    let mut bits: Vec<(Kind, u8, usize)> = Vec::new();
    let (mut size, mut count, mut id) = (0usize, 0usize, 0u8);
    let mut stack = Vec::new();
    let mut at = 0;
    while at < descriptor.len() {
        let prefix = descriptor[at];
        if prefix == 0xfe {
            // Long item: size in the next byte, never used by gamepads.
            at += 3 + usize::from(*descriptor.get(at + 1).unwrap_or(&0));
            continue;
        }
        let length = [0, 1, 2, 4][usize::from(prefix & 3)];
        let data = descriptor
            .get(at + 1..at + 1 + length)
            .unwrap_or_default()
            .iter()
            .rev()
            .fold(0usize, |value, &byte| value << 8 | usize::from(byte));
        match prefix & 0xfc {
            0x74 => size = data,
            0x94 => count = data,
            0x84 => id = data as u8,
            0xa4 => stack.push((size, count, id)),
            0xb4 => (size, count, id) = stack.pop().unwrap_or((size, count, id)),
            tag @ (0x80 | 0x90 | 0xb0) => {
                let kind = match tag {
                    0x80 => Kind::Input,
                    0x90 => Kind::Output,
                    _ => Kind::Feature,
                };
                match bits.iter_mut().find(|(k, i, _)| *k == kind && *i == id) {
                    Some(entry) => entry.2 += size * count,
                    None => bits.push((kind, id, size * count)),
                }
            }
            _ => {}
        }
        at += 1 + length;
    }
    bits.into_iter()
        .map(|(kind, id, bits)| (kind, id, usize::from(id != 0) + bits.div_ceil(8)))
        .collect()
}
