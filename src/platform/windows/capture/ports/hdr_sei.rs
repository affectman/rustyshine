use rustyshine_protocol::seam::HdrMetadata;

pub(super) fn insert_mastering_display(frame: &mut Vec<u8>, metadata: HdrMetadata) {
    if metadata.max_display_luminance == 0 {
        return;
    }
    let Some(vcl) = frame.windows(5).position(|bytes| {
        (bytes[0..3] == [0, 0, 1] && bytes[3] >> 1 & 63 < 32)
            || (bytes[0..4] == [0, 0, 0, 1] && bytes[4] >> 1 & 63 < 32)
    }) else {
        return;
    };
    // Prefix SEI (NAL type 39), single layer, temporal_id of 0.
    let mut sei = vec![0, 0, 0, 1, 39 << 1, 1];
    let mut rbsp = vec![137, 24]; // mastering_display_colour_volume type and size.
    for [x, y] in [1, 2, 0].map(|index| metadata.display_primaries[index]) {
        rbsp.extend(x.to_be_bytes());
        rbsp.extend(y.to_be_bytes());
    }
    for coordinate in metadata.white_point {
        rbsp.extend(coordinate.to_be_bytes());
    }
    rbsp.extend((u32::from(metadata.max_display_luminance) * 10000).to_be_bytes());
    rbsp.extend(u32::from(metadata.min_display_luminance).to_be_bytes());
    rbsp.push(0x80); // rbsp_trailing_bits.
    let mut zeros = 0;
    for byte in rbsp {
        if zeros == 2 && byte <= 3 {
            sei.push(3);
            zeros = 0;
        }
        sei.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    frame.splice(vcl..vcl, sei);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_mastering_display_before_first_slice_only_for_known_luminance() {
        let config = [0, 0, 0, 1, 64, 1, 5];
        let slice = [0, 0, 1, 38, 1, 0x90];
        let mut frame = [config.as_slice(), &slice].concat();
        let mut metadata = HdrMetadata {
            display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
            white_point: [15635, 16450],
            max_display_luminance: 0,
            min_display_luminance: 1,
            max_full_frame_luminance: 300,
        };
        insert_mastering_display(&mut frame, metadata);
        assert_eq!(frame, [config.as_slice(), &slice].concat());
        metadata.max_display_luminance = 1000;
        insert_mastering_display(&mut frame, metadata);
        assert!(
            frame.starts_with(
                &[config.as_slice(), &[0, 0, 0, 1, 78, 1, 137, 24, 0x21, 0x34]].concat()
            )
        );
        assert!(frame.ends_with(&[&[0, 0, 3, 0, 1, 0x80][..], &slice].concat()));
    }
}
