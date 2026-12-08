//! Fixed-width integers read from untrusted bytes. Each reader returns `None` when the
//! input is too short, so a parser cannot panic on a truncated message.

pub(crate) fn le_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

pub(crate) fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

pub(crate) fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

pub(crate) fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

pub(crate) fn be_i16(bytes: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_input_reads_as_none() {
        let bytes = [0x12, 0x34, 0x56, 0x78];
        assert_eq!(le_u16(&bytes, 2), Some(0x7856));
        assert_eq!(be_u16(&bytes, 2), Some(0x5678));
        assert_eq!(le_u32(&bytes, 0), Some(0x7856_3412));
        assert_eq!(be_u32(&bytes, 0), Some(0x1234_5678));
        assert_eq!(be_i16(&[0xff, 0xfe], 0), Some(-2));
        assert_eq!(le_u16(&bytes, 3), None);
        assert_eq!(le_u32(&bytes, 1), None);
        assert_eq!(be_u32(&bytes, 4), None);
        assert_eq!(be_u16(&bytes, usize::MAX), None);
    }
}
