use super::*;

fn edid(profile: u32) -> Vec<u8> {
    build(profile, Identity::Persistent, None)
}

fn keys(modes: &[MonitorMode]) -> Vec<(u32, u32, u32, u32, u32, u32)> {
    let mut keys: Vec<_> = modes
        .iter()
        .map(|mode| {
            (
                mode.width,
                mode.height,
                mode.refresh_numerator,
                mode.refresh_denominator,
                mode.total_width,
                mode.total_height,
            )
        })
        .collect();
    keys.sort_unstable();
    keys
}

/// The 25 catalog modes of the Standard profile, as the earlier static table listed them.
fn catalog_keys() -> Vec<(u32, u32, u32, u32, u32, u32)> {
    let mut expected = vec![
        (1920, 1080, 60, 1, 2200, 1125),
        (2560, 1440, 120, 1, 2720, 1525),
        (1280, 720, 60, 1, 1650, 750),
        (1280, 800, 60, 1, 1440, 850),
        (1920, 1080, 120, 1, 2200, 1125),
        (1920, 1080, 144, 1, 2080, 1250),
        (1920, 1080, 240, 1, 2080, 1250),
        (1920, 1200, 60, 1, 2080, 1250),
        (2560, 1440, 60, 1, 2720, 1500),
        (2560, 1600, 60, 1, 2720, 1650),
        (3440, 1440, 60, 1, 3600, 1500),
        (3440, 1440, 100, 1, 3600, 1525),
        (3840, 2160, 30, 1, 4400, 2250),
        (3840, 2160, 60, 1, 4400, 2250),
        (640, 480, 60, 1, 800, 525),
        (720, 480, 60, 1, 858, 525),
        (3840, 2160, 120, 1, 4400, 2250),
        (1920, 1080, 60_000, 1001, 2200, 1125),
        (640, 480, 60_000, 1001, 800, 525),
        (720, 480, 60_000, 1001, 858, 525),
        (1280, 720, 60_000, 1001, 1650, 750),
        (1920, 1080, 120_000, 1001, 2200, 1125),
        (3840, 2160, 30_000, 1001, 4400, 2250),
        (3840, 2160, 60_000, 1001, 4400, 2250),
        (3840, 2160, 120_000, 1001, 4400, 2250),
    ];
    expected.sort_unstable();
    expected
}

fn request(width: u32, height: u32, numerator: u32, denominator: u32) -> ModeRequest {
    ModeRequest {
        width,
        height,
        refresh_numerator: numerator,
        refresh_denominator: denominator,
    }
}

fn assert_blocks_valid(edid: &[u8]) {
    let (blocks, rest) = edid.as_chunks::<BLOCK_SIZE>();
    assert!(rest.is_empty());
    assert_eq!(usize::from(blocks[0][126]), blocks.len() - 1);
    for block in blocks {
        assert!(checksum_ok(block));
    }
}

#[test]
fn standard_catalog_keeps_the_25_modes_with_1080p60_preferred() {
    let parsed = parse(&edid(STANDARD_PROFILE)).unwrap();
    assert_eq!(keys(&parsed.modes), catalog_keys());
    assert_eq!(parsed.modes[0].key(), (1920, 1080, 60, 1));
    assert!(!parsed.hdr);
}

#[test]
fn hdr_catalog_advertises_rgb_pq_and_static_metadata_with_the_same_modes() {
    let description = edid(HDR_PROFILE);
    let sdr = edid(STANDARD_PROFILE);
    assert_blocks_valid(&description);
    assert_eq!(description[20] & 0x70, 0x30);
    assert_eq!(description[24] & 0x04, 0);
    assert_eq!(&description[54..90], &sdr[54..90]);
    let coordinates: Vec<_> = (0..8)
        .map(|i| {
            u16::from(description[27 + i]) * 4
                + u16::from((description[25 + i / 4] >> (6 - 2 * (i % 4))) & 3)
        })
        .collect();
    assert_eq!(coordinates, [725, 299, 174, 816, 134, 47, 320, 337]);
    let cta = &description[2 * BLOCK_SIZE..3 * BLOCK_SIZE];
    assert_eq!(&cta[CTA_FIRST_DTD..usize::from(cta[2])], HDR_DATA);
    let parsed = parse(&description).unwrap();
    assert!(parsed.hdr);
    // The 4K60 DTD gave its slot to the HDR blocks; VIC 97 still carries the mode.
    assert_eq!(keys(&parsed.modes), catalog_keys());
}

#[test]
fn compatibility_profile_is_the_original_base_block_with_two_modes() {
    let description = edid(COMPATIBILITY_PROFILE);
    assert_eq!(description.len(), 128);
    assert_eq!(description[35], 0);
    assert_eq!(description[126], 0);
    assert_eq!(description[54..90], edid(STANDARD_PROFILE)[54..90]);
    let parsed = parse(&description).unwrap();
    assert_eq!(
        parsed
            .modes
            .iter()
            .map(MonitorMode::key)
            .collect::<Vec<_>>(),
        [(1920, 1080, 60, 1), (2560, 1440, 120, 1)]
    );
}

#[test]
fn edid_keeps_the_exact_1080p60_and_1440p120_timings_of_the_first_prototype() {
    let bytes = edid(STANDARD_PROFILE);
    assert_eq!(&bytes[..8], &[0, 255, 255, 255, 255, 255, 255, 0]);
    assert_eq!(&bytes[8..12], &[0x4a, 0x76, 1, 0]); // RSV0001
    assert_eq!(&bytes[95..108], b"Rustyshine VD");
    assert_eq!(
        &bytes[54..72],
        &[
            0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0, 0xfd, 0x1e, 0x11,
            0, 0, 0x1e
        ]
    );
    assert_eq!(
        &bytes[72..90],
        &[
            0x70, 0xc2, 0, 0xa0, 0xa0, 0xa0, 0x55, 0x50, 0x30, 0x20, 0x35, 0, 0xfd, 0x1e, 0x11, 0,
            0, 0x1a
        ]
    );
    assert_eq!(&bytes[35..38], &[1 << 5, 0, 0]);
    assert_eq!(&bytes[38..54], &[1; 16]);
}

#[test]
fn catalog_extensions_are_a_block_map_and_two_cta_blocks() {
    let bytes = edid(STANDARD_PROFILE);
    assert_blocks_valid(&bytes);
    let blocks = bytes.as_chunks::<BLOCK_SIZE>().0;
    assert_eq!(blocks.len(), 4);
    assert_eq!(&blocks[1][..3], &[0xf0, 2, 2]);
    assert_eq!(&blocks[2][4..13], &[0x48, 0x90, 1, 2, 4, 63, 95, 97, 118]);
    assert_eq!(&blocks[2][..4], &[2, 3, 13, 0x81]);
    assert_eq!(&blocks[3][..4], &[2, 3, 4, 0x81]);
}

#[test]
fn session_identity_changes_product_and_serial_but_not_the_timings() {
    for profile in [STANDARD_PROFILE, COMPATIBILITY_PROFILE, HDR_PROFILE] {
        let persistent = edid(profile);
        let session = build(profile, Identity::Session(0xabcd_ef01), None);
        assert_eq!(session.len(), persistent.len());
        assert_eq!(&session[10..12], &[2, 0]); // RSV0002
        assert_eq!(&session[12..16], &0xabcd_ef01_u32.to_le_bytes());
        assert_eq!(&session[16..127], &persistent[16..127]);
        assert_eq!(&session[128..], &persistent[128..]);
        assert_eq!(parse(&session).unwrap(), parse(&persistent).unwrap());
    }
}

/// Modes Moonlight and Rustylight clients ask for, plus the driver's limits.
const CLIENT_MODES: [(u32, u32, u32); 16] = [
    (1920, 1080, 60),
    (2560, 1440, 120),
    (2560, 1600, 120),
    (3024, 1964, 120),
    (3024, 1964, 60),
    (3456, 2160, 120),
    (2880, 1800, 120),
    (3440, 1440, 100),
    (1280, 800, 60),
    (2732, 2048, 120),
    (2400, 1080, 120),
    (1366, 768, 60),
    (3840, 2160, 120),
    (1920, 1080, 240),
    (64, 64, 1),
    (7680, 4320, 60),
];

#[test]
fn every_client_mode_becomes_the_preferred_mode_at_its_exact_rate() {
    for profile in [STANDARD_PROFILE, HDR_PROFILE] {
        for (width, height, refresh) in CLIENT_MODES {
            let request = request(width, height, refresh, 1);
            let description = describe(profile, Identity::Session(7), Some(request))
                .unwrap_or_else(|| panic!("{width}x{height}@{refresh}"));
            assert_blocks_valid(&description.edid);
            let parsed = parse(&description.edid).unwrap();
            assert_eq!(parsed.modes, description.modes.to_vec());
            assert_eq!(parsed.hdr, profile == HDR_PROFILE);
            let preferred = description.modes[0];
            assert_eq!(preferred.key(), (width, height, refresh, 1));
            assert_eq!(
                description
                    .modes
                    .iter()
                    .filter(|mode| (mode.width, mode.height) == (width, height))
                    .filter(|mode| mode.refresh_numerator == refresh * mode.refresh_denominator)
                    .count(),
                1,
                "{width}x{height}@{refresh} is listed once"
            );
            // Everything the catalog offers stays available for manual switching.
            for key in catalog_keys() {
                assert!(
                    description
                        .modes
                        .iter()
                        .any(|mode| mode.key() == (key.0, key.1, key.2, key.3)),
                    "{key:?} kept next to {width}x{height}@{refresh}"
                );
            }
        }
    }
}

#[test]
fn a_mode_beyond_a_legacy_dtd_moves_to_a_displayid_block() {
    let dtd = describe(
        STANDARD_PROFILE,
        Identity::Session(1),
        Some(request(2560, 1600, 120, 1)),
    )
    .unwrap();
    assert_eq!(dtd.edid.len(), 512);
    let catalog = edid(STANDARD_PROFILE);
    assert_ne!(&dtd.edid[54..72], &catalog[54..72]);
    assert_eq!(&dtd.edid[72..90], &catalog[54..72]);
    assert_eq!(&dtd.edid[108..126], &catalog[72..90]);

    for (width, height) in [(3840, 2160), (7680, 4320)] {
        let wide = describe(
            STANDARD_PROFILE,
            Identity::Session(1),
            Some(request(
                width,
                height,
                60 + 60 * u32::from(width == 3840),
                1,
            )),
        )
        .unwrap();
        assert_eq!(wide.edid.len(), 640);
        let blocks = wide.edid.as_chunks::<BLOCK_SIZE>().0;
        assert_eq!(&blocks[1][..4], &[0xf0, 2, 2, DISPLAYID_TAG]);
        assert_eq!(&blocks[4][..2], &[DISPLAYID_TAG, DISPLAYID_V2]);
        // The base block keeps the catalog layout, so 1080p60 stays its first DTD.
        assert_eq!(&blocks[0][54..90], &catalog[54..90]);
        assert_eq!((wide.modes[0].width, wide.modes[0].height), (width, height));
    }
}

#[test]
fn fractional_requests_keep_the_ntsc_rate() {
    let description = describe(
        STANDARD_PROFILE,
        Identity::Session(1),
        Some(request(2560, 1440, 60_000, 1001)),
    )
    .unwrap();
    assert_eq!(description.modes[0].key(), (2560, 1440, 60_000, 1001));
}

#[test]
fn a_request_for_a_catalog_mode_replaces_the_catalog_entry() {
    let description = describe(
        STANDARD_PROFILE,
        Identity::Session(1),
        Some(request(1920, 1080, 60, 1)),
    )
    .unwrap();
    let matching: Vec<_> = description
        .modes
        .iter()
        .filter(|mode| mode.key() == (1920, 1080, 60, 1))
        .collect();
    assert_eq!(matching.len(), 1);
    assert!(std::ptr::eq(matching[0], &description.modes[0]));
    assert_eq!(description.modes.len(), 25);
}

#[test]
fn invalid_requests_are_refused_before_any_edid_exists() {
    for request in [
        request(1921, 1080, 60, 1),
        request(1920, 1079, 60, 1),
        request(62, 1080, 60, 1),
        request(MAX_WIDTH + 2, 1080, 60, 1),
        request(1920, MAX_HEIGHT + 2, 60, 1),
        request(1920, 1080, 0, 1),
        request(1920, 1080, 60, 0),
        request(1920, 1080, 241, 1),
        request(1920, 1080, 60_000, 1002),
        request(1920, 1080, 1, 2),
        request(7680, 4320, 120, 1),
    ] {
        assert!(
            describe(STANDARD_PROFILE, Identity::Session(1), Some(request)).is_none(),
            "{request:?}"
        );
    }
}

#[test]
fn type7_descriptor_round_trips_every_field() {
    let timing = Timing::for_request(request(3840, 2160, 120, 1)).unwrap();
    assert!(!timing.dtd_exact());
    for preferred in [false, true] {
        let mut bytes = [0; TYPE7_SIZE];
        timing.write_type7(&mut bytes, preferred);
        assert_eq!(Timing::parse_type7(&bytes), Some((timing, preferred)));
    }
}

#[test]
fn generated_dtds_round_trip_every_field() {
    for (width, height, refresh) in CLIENT_MODES {
        let timing = Timing::for_request(request(width, height, refresh, 1)).unwrap();
        if timing.dtd_exact() {
            let mut bytes = [0; DTD_SIZE];
            timing.write_dtd(&mut bytes);
            assert_eq!(Timing::parse_dtd(&bytes), Some(timing));
        }
    }
    for timing in TIMINGS {
        let mut bytes = [0; DTD_SIZE];
        timing.write_dtd(&mut bytes);
        assert_eq!(Timing::parse_dtd(&bytes), Some(timing));
    }
}

#[test]
fn foreign_or_damaged_descriptions_are_refused() {
    let good = edid(STANDARD_PROFILE);
    assert!(parse(&good).is_some());
    assert!(
        parse(&good[..128 * 3]).is_none(),
        "extension count mismatch"
    );
    assert!(parse(&good[..100]).is_none());
    assert!(parse(&[]).is_none());
    let mut foreign = good.clone();
    foreign[8..10].copy_from_slice(&[0x10, 0xac]); // Another vendor.
    checksum(&mut foreign[..BLOCK_SIZE]);
    assert!(parse(&foreign).is_none());
    let mut damaged = good.clone();
    damaged[200] ^= 1;
    assert!(parse(&damaged).is_none());
    let mut unknown = good.clone();
    unknown[3 * BLOCK_SIZE] = 0x40; // Unknown extension tag.
    checksum(&mut unknown[3 * BLOCK_SIZE..]);
    assert!(parse(&unknown).is_none());
    let mut overrun = good.clone();
    overrun[2 * BLOCK_SIZE + 4] = (2 << 5) | 31; // Video block longer than the collection.
    checksum(&mut overrun[2 * BLOCK_SIZE..3 * BLOCK_SIZE]);
    assert!(parse(&overrun).is_none());
    let mut wide = describe(
        STANDARD_PROFILE,
        Identity::Session(1),
        Some(request(3840, 2160, 120, 1)),
    )
    .unwrap()
    .edid
    .to_vec();
    wide[4 * BLOCK_SIZE + 10] ^= 1; // Inside the DisplayID section only.
    checksum(&mut wide[4 * BLOCK_SIZE..]);
    assert!(parse(&wide).is_none(), "section checksum");
}

#[test]
#[should_panic(expected = "pixel clock cannot be represented exactly")]
fn refuses_4k120_in_a_legacy_dtd() {
    Timing::dtd([3840, 2160], [4400, 2250], 120, [176, 8], [88, 10], true);
}

#[test]
#[should_panic(expected = "pixel clock cannot be represented exactly")]
fn refuses_to_round_an_unrepresentable_clock() {
    Timing::reduced_blanking([2560, 1440], [2720, 1481], 60);
}
