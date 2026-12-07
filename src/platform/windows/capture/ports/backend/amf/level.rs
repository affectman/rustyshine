//! The level a stream declares in its parameter sets. A decoder sizes its buffers and
//! may refuse a stream by it, so it has to cover the picture size and the frame rate.

/// The lowest H.264 level, from 4.2 up, that allows this picture size, frame rate and
/// bitrate in the High profile (table A-1 of the standard).
///
/// The driver's own choice follows the picture size only: it marks 2560×1440 at 120
/// frames a second as level 5, which stops at 41 frames a second for that size.
pub(super) fn h264(width: u32, height: u32, fps: u32, bitrate: u32) -> i64 {
    // (level_idc, macroblocks a second, macroblocks a frame, kilobits a second)
    const LEVELS: [(i64, u64, u64, u64); 7] = [
        (42, 522_240, 8_704, 62_500),
        (50, 589_824, 22_080, 168_750),
        (51, 983_040, 36_864, 300_000),
        (52, 2_073_600, 36_864, 300_000),
        (60, 4_177_920, 139_264, 300_000),
        (61, 8_355_840, 139_264, 600_000),
        (62, 16_711_680, 139_264, 1_000_000),
    ];
    let frame = u64::from(width.div_ceil(16)) * u64::from(height.div_ceil(16));
    let rate = frame * u64::from(fps);
    let kbps = u64::from(bitrate.div_ceil(1000));
    LEVELS
        .iter()
        .find(|(_, per_second, per_frame, limit)| {
            frame <= *per_frame && rate <= *per_second && kbps <= *limit
        })
        .map_or(62, |(level, ..)| *level)
}

/// The lowest HEVC level, from 4 up, that allows this picture size and frame rate
/// (table A.8 of the standard), as `general_level_idc`: thirty times the level.
///
/// The bitrate is left out, as NVENC leaves it out: it writes level 5.1 in the Main
/// tier for 1440p120 whatever the bitrate. A stream above the tier's bitrate decodes
/// everywhere a client has been tried, while a higher level or the High tier is what
/// a television's decoder may refuse.
pub(super) fn hevc(width: u32, height: u32, fps: u32) -> i64 {
    // (general_level_idc, luma samples a picture, luma samples a second)
    const LEVELS: [(i64, u64, u64); 8] = [
        (120, 2_228_224, 66_846_720),
        (123, 2_228_224, 133_693_440),
        (150, 8_912_896, 267_386_880),
        (153, 8_912_896, 534_773_760),
        (156, 8_912_896, 1_069_547_520),
        (180, 35_651_584, 1_069_547_520),
        (183, 35_651_584, 2_139_095_040),
        (186, 35_651_584, 4_278_190_080),
    ];
    // Pictures are coded in whole blocks of eight samples.
    let (width, height) = (
        u64::from(width.div_ceil(8) * 8),
        u64::from(height.div_ceil(8) * 8),
    );
    let picture = width * height;
    let rate = picture * u64::from(fps);
    LEVELS
        .iter()
        .find(|(_, per_picture, per_second)| {
            // A side may not exceed the square root of eight pictures of the limit.
            let side = width.max(height);
            picture <= *per_picture && rate <= *per_second && side * side <= 8 * per_picture
        })
        .map_or(186, |(level, ..)| *level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_h264_level_follows_frame_rate_and_bitrate_as_well_as_size() {
        // Small pictures stay at the level drivers default to.
        assert_eq!(h264(320, 180, 60, 2_000_000), 42);
        assert_eq!(h264(1920, 1080, 60, 20_000_000), 42);
        // 62.5 Mbit/s is the most level 4.2 carries in the High profile.
        assert_eq!(h264(1920, 1080, 60, 80_000_000), 50);
        assert_eq!(h264(1920, 1080, 120, 20_000_000), 51);
        // The driver alone says 5 here: enough macroblocks a frame, not a second.
        assert_eq!(h264(2560, 1440, 60, 30_000_000), 51);
        assert_eq!(h264(2560, 1440, 120, 30_000_000), 52);
        assert_eq!(h264(2560, 1600, 120, 62_000_000), 52);
        assert_eq!(h264(3840, 2160, 60, 80_000_000), 52);
        assert_eq!(h264(3840, 2160, 120, 150_000_000), 60);
    }

    #[test]
    fn the_hevc_level_is_the_one_nvenc_writes() {
        assert_eq!(hevc(320, 180, 60), 120);
        assert_eq!(hevc(1920, 1080, 60), 123);
        assert_eq!(hevc(1920, 1080, 120), 150);
        assert_eq!(hevc(2560, 1440, 60), 150);
        // The baseline NVENC stream of this size and rate declares 153.
        assert_eq!(hevc(2560, 1440, 120), 153);
        assert_eq!(hevc(2560, 1600, 120), 153);
        assert_eq!(hevc(3840, 2160, 60), 153);
        assert_eq!(hevc(3840, 2160, 120), 156);
        // 1080 rows are coded as 1080: a multiple of eight.
        assert_eq!(hevc(1920, 1088, 60), 123);
        // A side longer than level 4 allows needs level 5, however few samples.
        assert_eq!(hevc(4400, 200, 30), 150);
    }
}
