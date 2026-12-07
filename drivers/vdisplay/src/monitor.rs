//! EDID for the virtual monitors and the mode list Windows gets from it.
//!
//! Every mode handed to IddCx comes from parsing the EDID that describes the
//! monitor, so the two never disagree. A session monitor can carry one
//! requested mode on top of the catalog. Its timing is generated with an exact
//! pixel clock, so the refresh rate Windows sees is the one that was asked for.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct MonitorMode {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) refresh_numerator: u32,
    pub(crate) refresh_denominator: u32,
    pub(crate) total_width: u32,
    pub(crate) total_height: u32,
}

impl MonitorMode {
    /// The mode as Windows identifies it: active size and reduced refresh rate.
    fn key(&self) -> (u32, u32, u32, u32) {
        (
            self.width,
            self.height,
            self.refresh_numerator,
            self.refresh_denominator,
        )
    }

    /// A mode with the rate `clock / (total_width × total_height)` in lowest terms.
    fn from_clock(active: [u32; 2], total: [u32; 2], clock: u64, scale: [u64; 2]) -> Option<Self> {
        let pixels = u64::from(total[0]) * u64::from(total[1]);
        if active.contains(&0) || pixels == 0 || clock == 0 || clock > MAX_PIXEL_CLOCK {
            return None;
        }
        let numerator = clock * scale[0];
        let denominator = pixels * scale[1];
        let divisor = gcd(numerator, denominator);
        Some(Self {
            width: active[0],
            height: active[1],
            refresh_numerator: u32::try_from(numerator / divisor).ok()?,
            refresh_denominator: u32::try_from(denominator / divisor).ok()?,
            total_width: total[0],
            total_height: total[1],
        })
    }
}

/// A mode a client asked for. The refresh rate is `numerator / denominator` Hz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModeRequest {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) refresh_numerator: u32,
    pub(crate) refresh_denominator: u32,
}

pub(crate) const MIN_SIZE: u32 = 64;
pub(crate) const MAX_WIDTH: u32 = 7680;
pub(crate) const MAX_HEIGHT: u32 = 4320;
pub(crate) const MAX_REFRESH: u32 = 240;
/// Keeps every reduced refresh numerator and IddCx signal field inside 32 bits.
const MAX_PIXEL_CLOCK: u64 = 4_000_000_000;
const MAX_REFRESH_DENOMINATOR: u32 = 1001;

impl ModeRequest {
    pub(crate) fn is_valid(&self) -> bool {
        let Self {
            width,
            height,
            refresh_numerator: numerator,
            refresh_denominator: denominator,
        } = *self;
        (MIN_SIZE..=MAX_WIDTH).contains(&width)
            && (MIN_SIZE..=MAX_HEIGHT).contains(&height)
            && width.is_multiple_of(2)
            && height.is_multiple_of(2)
            && (1..=MAX_REFRESH_DENOMINATOR).contains(&denominator)
            && numerator >= denominator
            && u64::from(numerator) <= u64::from(MAX_REFRESH) * u64::from(denominator)
    }
}

/// One detailed timing with an exact pixel clock in hertz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timing {
    active: [u32; 2],
    total: [u32; 2],
    front_porch: [u32; 2],
    sync_width: [u32; 2],
    clock_hz: u64,
    positive_vertical_sync: bool,
}

const DTD_CLOCK_STEP: u64 = 10_000;
const DISPLAYID_CLOCK_STEP: u64 = 1_000;
const DTD_MAX_CLOCK: u64 = 0xffff * DTD_CLOCK_STEP;

impl Timing {
    /// A catalog timing, checked at compile time to fit a legacy DTD exactly.
    const fn dtd(
        active: [u32; 2],
        total: [u32; 2],
        refresh: u32,
        front_porch: [u32; 2],
        sync_width: [u32; 2],
        positive_vertical_sync: bool,
    ) -> Self {
        let timing = Self {
            active,
            total,
            front_porch,
            sync_width,
            clock_hz: total[0] as u64 * total[1] as u64 * refresh as u64,
            positive_vertical_sync,
        };
        assert!(timing.fits_dtd(), "timing does not fit an EDID DTD");
        assert!(
            timing.clock_hz.is_multiple_of(DTD_CLOCK_STEP) && timing.clock_hz <= DTD_MAX_CLOCK,
            "pixel clock cannot be represented exactly by an EDID DTD"
        );
        timing
    }

    const fn reduced_blanking(active: [u32; 2], total: [u32; 2], refresh: u32) -> Self {
        Self::dtd(active, total, refresh, [48, 3], [32, 5], false)
    }

    /// The field widths of an 18-byte detailed timing descriptor.
    const fn fits_dtd(&self) -> bool {
        let [width, height] = self.active;
        let [total_width, total_height] = self.total;
        if width == 0 || height == 0 || total_width <= width || total_height <= height {
            return false;
        }
        let blank = [total_width - width, total_height - height];
        width <= 0xfff
            && height <= 0xfff
            && blank[0] <= 0xfff
            && blank[1] <= 0xfff
            && self.front_porch[0] <= 0x3ff
            && self.front_porch[1] <= 0x3f
            && self.sync_width[0] > 0
            && self.sync_width[0] <= 0x3ff
            && self.sync_width[1] > 0
            && self.sync_width[1] <= 0x3f
            && self.front_porch[0] + self.sync_width[0] < blank[0]
            && self.front_porch[1] + self.sync_width[1] < blank[1]
    }

    fn dtd_exact(&self) -> bool {
        self.fits_dtd()
            && self.clock_hz.is_multiple_of(DTD_CLOCK_STEP)
            && self.clock_hz <= DTD_MAX_CLOCK
    }

    fn mode(&self) -> Option<MonitorMode> {
        MonitorMode::from_clock(self.active, self.total, self.clock_hz, [1, 1])
    }

    /// Reduced blanking after CVT 2.0 RB v2: 80 pixels of horizontal blanking
    /// and at least 460 µs of vertical blanking. Within a small window the
    /// smallest pixel clock wins that is an exact multiple of the field step.
    /// A DTD is preferred; a DisplayID timing covers what a DTD cannot.
    pub(crate) fn for_request(request: ModeRequest) -> Option<Self> {
        if !request.is_valid() {
            return None;
        }
        Self::search(request, DTD_CLOCK_STEP)
            .or_else(|| Self::search(request, DISPLAYID_CLOCK_STEP))
    }

    fn search(request: ModeRequest, step: u64) -> Option<Self> {
        const H_BLANK: u32 = 80;
        const H_STEPS: u32 = 32;
        const V_SEARCH: u32 = 128;
        const FRONT_PORCH: [u32; 2] = [8, 3];
        const SYNC_WIDTH: [u32; 2] = [32, 8];
        const MIN_V_BACK_PORCH: u32 = 6;
        const MIN_V_BLANK_US: f64 = 460.0;

        let ModeRequest {
            width,
            height,
            refresh_numerator: numerator,
            refresh_denominator: denominator,
        } = request;
        let frame_us = 1e6 * f64::from(denominator) / f64::from(numerator);
        let line_us = (frame_us - MIN_V_BLANK_US) / f64::from(height);
        if line_us <= 0.0 {
            return None;
        }
        let blank_lines = (MIN_V_BLANK_US / line_us).floor() as u32 + 1;
        let min_blank = blank_lines.max(FRONT_PORCH[1] + SYNC_WIDTH[1] + MIN_V_BACK_PORCH);
        let mut best: Option<Self> = None;
        for extra_lines in 0..=V_SEARCH {
            let total_height = height + min_blank + extra_lines;
            for step_index in 0..=H_STEPS {
                let total_width = width + H_BLANK + 8 * step_index;
                let scaled =
                    u128::from(total_width) * u128::from(total_height) * u128::from(numerator);
                if !scaled.is_multiple_of(u128::from(denominator)) {
                    continue;
                }
                let clock = scaled / u128::from(denominator);
                if !clock.is_multiple_of(u128::from(step)) || clock > u128::from(MAX_PIXEL_CLOCK) {
                    continue;
                }
                let candidate = Self {
                    active: [width, height],
                    total: [total_width, total_height],
                    front_porch: FRONT_PORCH,
                    sync_width: SYNC_WIDTH,
                    clock_hz: clock as u64,
                    positive_vertical_sync: false,
                };
                if step == DTD_CLOCK_STEP && !candidate.dtd_exact() {
                    continue;
                }
                if best.is_none_or(|best| candidate.clock_hz < best.clock_hz) {
                    best = Some(candidate);
                }
            }
        }
        best
    }

    fn write_dtd(&self, output: &mut [u8]) {
        assert!(self.dtd_exact(), "timing must fit a DTD");
        let [width, height] = self.active;
        let horizontal_blank = self.total[0] - width;
        let vertical_blank = self.total[1] - height;
        let [horizontal_front, vertical_front] = self.front_porch;
        let [horizontal_sync, vertical_sync] = self.sync_width;
        let clock = (self.clock_hz / DTD_CLOCK_STEP) as u16;
        output[..2].copy_from_slice(&clock.to_le_bytes());
        output[2] = width as u8;
        output[3] = horizontal_blank as u8;
        output[4] = ((width >> 8) << 4 | (horizontal_blank >> 8)) as u8;
        output[5] = height as u8;
        output[6] = vertical_blank as u8;
        output[7] = ((height >> 8) << 4 | (vertical_blank >> 8)) as u8;
        output[8] = horizontal_front as u8;
        output[9] = horizontal_sync as u8;
        output[10] = ((vertical_front & 0xf) << 4 | (vertical_sync & 0xf)) as u8;
        output[11] = ((horizontal_front >> 8) << 6
            | (horizontal_sync >> 8) << 4
            | (vertical_front >> 4) << 2
            | (vertical_sync >> 4)) as u8;
        // Match the original EDID's 509 × 286 mm image size and use separate sync.
        output[12..18].copy_from_slice(&[
            0xfd,
            0x1e,
            0x11,
            0,
            0,
            if self.positive_vertical_sync {
                0x1e
            } else {
                0x1a
            },
        ]);
    }

    fn parse_dtd(bytes: &[u8]) -> Option<Self> {
        let clock = u64::from(u16::from_le_bytes([bytes[0], bytes[1]])) * DTD_CLOCK_STEP;
        if clock == 0 || bytes[17] & 0x80 != 0 {
            // A display descriptor, or an interlaced timing that IddCx cannot use.
            return None;
        }
        let width = u32::from(bytes[2]) | u32::from(bytes[4] >> 4) << 8;
        let horizontal_blank = u32::from(bytes[3]) | u32::from(bytes[4] & 0x0f) << 8;
        let height = u32::from(bytes[5]) | u32::from(bytes[7] >> 4) << 8;
        let vertical_blank = u32::from(bytes[6]) | u32::from(bytes[7] & 0x0f) << 8;
        let timing = Self {
            active: [width, height],
            total: [width + horizontal_blank, height + vertical_blank],
            front_porch: [
                u32::from(bytes[8]) | u32::from(bytes[11] >> 6) << 8,
                u32::from(bytes[10] >> 4) | u32::from((bytes[11] >> 2) & 3) << 4,
            ],
            sync_width: [
                u32::from(bytes[9]) | u32::from((bytes[11] >> 4) & 3) << 8,
                u32::from(bytes[10] & 0x0f) | u32::from(bytes[11] & 3) << 4,
            ],
            clock_hz: clock,
            positive_vertical_sync: bytes[17] & 0x1c == 0x1c,
        };
        timing.fits_dtd().then_some(timing)
    }

    /// A DisplayID 2.0 Type VII detailed timing. Each field holds its value minus one.
    fn write_type7(&self, output: &mut [u8; TYPE7_SIZE], preferred: bool) {
        let [width, height] = self.active;
        let clock = (self.clock_hz / DISPLAYID_CLOCK_STEP - 1) as u32;
        output[..3].copy_from_slice(&clock.to_le_bytes()[..3]);
        // Aspect ratio 8: computed from the active size.
        output[3] = if preferred { 0x88 } else { 0x08 };
        // Bit 15 of each front porch is the sync polarity; horizontal sync is positive.
        let vertical_polarity = if self.positive_vertical_sync {
            0x8000
        } else {
            0
        };
        let fields = [
            width - 1,
            self.total[0] - width - 1,
            (self.front_porch[0] - 1) | 0x8000,
            self.sync_width[0] - 1,
            height - 1,
            self.total[1] - height - 1,
            (self.front_porch[1] - 1) | vertical_polarity,
            self.sync_width[1] - 1,
        ];
        for (slot, value) in output[4..].as_chunks_mut::<2>().0.iter_mut().zip(fields) {
            *slot = (value as u16).to_le_bytes();
        }
    }

    fn parse_type7(bytes: &[u8]) -> Option<(Self, bool)> {
        if bytes[3] & 0x10 != 0 {
            return None; // Interlaced.
        }
        let field =
            |offset: usize| u32::from(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
        let clock = (u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])) + 1)
            * DISPLAYID_CLOCK_STEP;
        let width = field(4) + 1;
        let height = field(12) + 1;
        let timing = Self {
            active: [width, height],
            total: [width + field(6) + 1, height + field(14) + 1],
            front_porch: [(field(8) & 0x7fff) + 1, (field(16) & 0x7fff) + 1],
            sync_width: [field(10) + 1, field(18) + 1],
            clock_hz: clock,
            positive_vertical_sync: field(16) & 0x8000 != 0,
        };
        Some((timing, bytes[3] & 0x80 != 0))
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

const TIMINGS: [Timing; 14] = [
    Timing::dtd([1920, 1080], [2200, 1125], 60, [88, 4], [44, 5], true),
    Timing::reduced_blanking([2560, 1440], [2720, 1525], 120),
    Timing::dtd([1280, 720], [1650, 750], 60, [110, 5], [40, 5], true),
    Timing::reduced_blanking([1280, 800], [1440, 850], 60),
    Timing::dtd([1920, 1080], [2200, 1125], 120, [88, 4], [44, 5], true),
    Timing::reduced_blanking([1920, 1080], [2080, 1250], 144),
    Timing::reduced_blanking([1920, 1080], [2080, 1250], 240),
    Timing::reduced_blanking([1920, 1200], [2080, 1250], 60),
    Timing::reduced_blanking([2560, 1440], [2720, 1500], 60),
    Timing::reduced_blanking([2560, 1600], [2720, 1650], 60),
    Timing::reduced_blanking([3440, 1440], [3600, 1500], 60),
    Timing::reduced_blanking([3440, 1440], [3600, 1525], 100),
    Timing::dtd([3840, 2160], [4400, 2250], 30, [176, 8], [88, 10], true),
    Timing::dtd([3840, 2160], [4400, 2250], 60, [176, 8], [88, 10], true),
];

/// CTA-861 formats that the catalog carries in its Video Data Block and the
/// parser recognizes: VIC, active size, total size and integer refresh rate.
/// Each also has its 1000/1001 fractional variant.
const CTA_FORMATS: [(u8, [u32; 2], [u32; 2], u32); 8] = [
    (16, [1920, 1080], [2200, 1125], 60),
    (1, [640, 480], [800, 525], 60),
    (2, [720, 480], [858, 525], 60),
    (4, [1280, 720], [1650, 750], 60),
    (63, [1920, 1080], [2200, 1125], 120),
    (95, [3840, 2160], [4400, 2250], 30),
    (97, [3840, 2160], [4400, 2250], 60),
    (118, [3840, 2160], [4400, 2250], 120),
];
/// The Video Data Block. VIC 16 is marked native.
const SVDS: [u8; 8] = [0x90, 1, 2, 4, 63, 95, 97, 118];

const BASE_TIMINGS: usize = 2;
const BLOCK_SIZE: usize = 128;
const DTD_SIZE: usize = 18;
const CTA_HEADER: usize = 4;
const CTA_FIRST_DTD: usize = CTA_HEADER + 1 + SVDS.len();
// Both CTA blocks have room for six DTDs even with the Video Data Block in the first.
const CTA_TIMINGS: usize = (BLOCK_SIZE - 1 - CTA_FIRST_DTD) / DTD_SIZE;
const CTA_EXTENSIONS: usize = (TIMINGS.len() - BASE_TIMINGS).div_ceil(CTA_TIMINGS);
const MAX_BLOCKS: usize = 8;
pub(crate) const STANDARD_PROFILE: u32 = 0;
pub(crate) const COMPATIBILITY_PROFILE: u32 = 1;
pub(crate) const HDR_PROFILE: u32 = 2;
// CTA-861 extended blocks for BT.2020 RGB and PQ with static metadata type 1.
// The luminance codes describe a nominal 1000 / 400 / 0.1 nit virtual display.
const HDR_DATA: [u8; 11] = [0xe3, 5, 0x80, 0, 0xe6, 6, 5, 1, 138, 96, 26];
const MANUFACTURER: [u8; 2] = [0x4a, 0x76]; // "RSV"
const PRODUCT_PERSISTENT: u8 = 1;
const PRODUCT_SESSION: u8 = 2;
const DISPLAYID_TAG: u8 = 0x70;
const DISPLAYID_V2: u8 = 0x20;
const TYPE7_TAG: u8 = 0x22;
const TYPE7_SIZE: usize = 20;

/// Who the EDID describes: the optional persistent monitor `RSV0001`, or a
/// session monitor `RSV0002` with the serial derived from its client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Identity {
    Persistent,
    Session(u32),
}

fn base_block(
    extensions: u8,
    identity: Identity,
    hdr: bool,
    requested: Option<&Timing>,
) -> [u8; BLOCK_SIZE] {
    let mut bytes = [0; BLOCK_SIZE];
    let header = [
        0, 255, 255, 255, 255, 255, 255, 0, 0x4a, 0x76, 1, 0, 1, 0, 0, 0, 1, 36, 1, 4, 0xa5, 51,
        29, 120, 0x06, 0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54,
    ];
    bytes[..header.len()].copy_from_slice(&header);
    if let Identity::Session(serial) = identity {
        bytes[10..12].copy_from_slice(&[PRODUCT_SESSION, 0]);
        bytes[12..16].copy_from_slice(&serial.to_le_bytes());
    }
    if extensions != 0 {
        bytes[35] = 1 << 5; // 640 × 480p60 established timing, also in the CTA Video Data Block.
    }
    bytes[38..54].fill(1);
    match requested {
        // The requested mode is preferred; both catalog base timings follow it.
        Some(timing) => {
            timing.write_dtd(&mut bytes[54..72]);
            TIMINGS[0].write_dtd(&mut bytes[72..90]);
            TIMINGS[1].write_dtd(&mut bytes[108..126]);
        }
        // Keep 1080p60 preferred and both previously accepted DTDs in the base block.
        None => {
            TIMINGS[0].write_dtd(&mut bytes[54..72]);
            TIMINGS[1].write_dtd(&mut bytes[72..90]);
            bytes[111] = 0x10; // Dummy descriptor.
        }
    }
    bytes[93] = 0xfc;
    bytes[95..108].copy_from_slice(b"Rustyshine VD");
    if hdr {
        bytes[20] = 0xb5; // Digital RGB, 10 bits per component.
        bytes[24] &= !0x04; // Native primaries below instead of the sRGB default.
        // EDID packs the low two bits separately. Values are Rec.2020 and D65,
        // rounded to the nearest unit of 1/1024.
        let coordinates = [725u16, 299, 174, 816, 134, 47, 320, 337];
        bytes[25..27].fill(0);
        for (index, coordinate) in coordinates.into_iter().enumerate() {
            bytes[25 + index / 4] |= ((coordinate & 3) as u8) << (6 - 2 * (index % 4));
            bytes[27 + index] = (coordinate >> 2) as u8;
        }
    }
    bytes[126] = extensions;
    checksum(&mut bytes);
    bytes
}

fn cta_blocks(hdr: bool) -> [[u8; BLOCK_SIZE]; CTA_EXTENSIONS] {
    let mut blocks = [[0; BLOCK_SIZE]; CTA_EXTENSIONS];
    // The last 4K60 DTD is redundant with VIC 97. The HDR data blocks
    // consume one DTD slot, so carry that mode via the same VIC alone.
    let timing_end = TIMINGS.len() - usize::from(hdr);
    let mut timings = TIMINGS[BASE_TIMINGS..timing_end].iter();
    for (index, block) in blocks.iter_mut().enumerate() {
        let hdr_data = if hdr && index == 0 {
            &HDR_DATA[..]
        } else {
            &[]
        };
        let dtd_offset = if index == 0 {
            CTA_FIRST_DTD + hdr_data.len()
        } else {
            CTA_HEADER
        };
        // CTA rev 3, underscan, RGB only, no audio.
        let flags = if hdr { 0x80 } else { 0x81 };
        block[..4].copy_from_slice(&[2, 3, dtd_offset as u8, flags]);
        if index == 0 {
            block[CTA_HEADER] = (2 << 5) | SVDS.len() as u8;
            block[CTA_HEADER + 1..CTA_FIRST_DTD].copy_from_slice(&SVDS);
            block[CTA_FIRST_DTD..dtd_offset].copy_from_slice(hdr_data);
        }
        for (dtd, timing) in block[dtd_offset..127]
            .as_chunks_mut::<DTD_SIZE>()
            .0
            .iter_mut()
            .zip(&mut timings)
        {
            timing.write_dtd(dtd);
        }
        checksum(block);
    }
    debug_assert!(timings.next().is_none());
    blocks
}

fn displayid_block(timing: &Timing) -> [u8; BLOCK_SIZE] {
    let mut block = [0; BLOCK_SIZE];
    block[0] = DISPLAYID_TAG;
    let payload = 3 + TYPE7_SIZE;
    // Section header: version, payload bytes, primary use case and extension count.
    block[1..5].copy_from_slice(&[DISPLAYID_V2, payload as u8, 0, 0]);
    block[5..8].copy_from_slice(&[TYPE7_TAG, 0, TYPE7_SIZE as u8]);
    let descriptor: &mut [u8; TYPE7_SIZE] = (&mut block[8..8 + TYPE7_SIZE]).try_into().unwrap();
    timing.write_type7(descriptor, true);
    // The section checksum follows the payload and covers the section from its version byte.
    checksum(&mut block[1..=5 + payload]);
    checksum(&mut block);
    block
}

fn build(profile: u32, identity: Identity, requested: Option<&Timing>) -> Vec<u8> {
    let hdr = profile == HDR_PROFILE;
    if profile == COMPATIBILITY_PROFILE {
        let requested = requested.filter(|timing| timing.dtd_exact());
        return base_block(0, identity, false, requested).to_vec();
    }
    let (base_timing, displayid) = match requested {
        Some(timing) if timing.dtd_exact() => (Some(timing), None),
        Some(timing) => (None, Some(timing)),
        None => (None, None),
    };
    let extensions = 1 + CTA_EXTENSIONS + usize::from(displayid.is_some());
    let mut bytes = base_block(extensions as u8, identity, hdr, base_timing).to_vec();
    let mut block_map = [0; BLOCK_SIZE];
    block_map[0] = 0xf0;
    block_map[1..=CTA_EXTENSIONS].fill(2);
    if displayid.is_some() {
        block_map[CTA_EXTENSIONS + 1] = DISPLAYID_TAG;
    }
    checksum(&mut block_map);
    bytes.extend_from_slice(&block_map);
    for block in cta_blocks(hdr) {
        bytes.extend_from_slice(&block);
    }
    if let Some(timing) = displayid {
        bytes.extend_from_slice(&displayid_block(timing));
    }
    bytes
}

/// What a valid Rustyshine EDID describes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// The preferred mode first, then every other described mode once.
    pub(crate) modes: Vec<MonitorMode>,
    pub(crate) hdr: bool,
}

/// Parse an EDID this driver generated. Anything else, including Windows EDID
/// overrides copied from other monitors, is rejected.
pub(crate) fn parse(edid: &[u8]) -> Option<Parsed> {
    let (blocks, rest) = edid.as_chunks::<BLOCK_SIZE>();
    if blocks.is_empty() || blocks.len() > MAX_BLOCKS || !rest.is_empty() {
        return None;
    }
    let base = &blocks[0];
    if base[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
        || base[8..10] != MANUFACTURER
        || !matches!(base[10..12], [PRODUCT_PERSISTENT | PRODUCT_SESSION, 0])
        || base[18..20] != [1, 4]
        || usize::from(base[126]) != blocks.len() - 1
        || blocks.iter().any(|block| !checksum_ok(block))
    {
        return None;
    }
    let mut modes = Vec::new();
    let mut preferred = None;
    for offset in [54, 72, 90, 108] {
        // A zero clock marks a display descriptor, such as the monitor name.
        if base[offset..offset + 2] != [0, 0] {
            modes.push(Timing::parse_dtd(&base[offset..offset + DTD_SIZE])?.mode()?);
        }
    }
    let mut hdr = false;
    for block in &blocks[1..] {
        match block[0] {
            2 => hdr |= parse_cta(block, &mut modes)?,
            DISPLAYID_TAG => parse_displayid(block, &mut modes, &mut preferred)?,
            0xf0 => {}
            _ => return None,
        }
    }
    let mut unique: Vec<MonitorMode> = Vec::new();
    for mode in preferred.into_iter().chain(modes) {
        if !unique.iter().any(|known| known.key() == mode.key()) {
            unique.push(mode);
        }
    }
    (!unique.is_empty()).then_some(Parsed { modes: unique, hdr })
}

/// Collect the modes of one CTA block. Returns whether it declares PQ.
fn parse_cta(block: &[u8; BLOCK_SIZE], modes: &mut Vec<MonitorMode>) -> Option<bool> {
    if block[1] != 3 {
        return None;
    }
    let dtd_offset = usize::from(block[2]);
    if dtd_offset != 0 && !(CTA_HEADER..=127).contains(&dtd_offset) {
        return None;
    }
    let mut hdr = false;
    let mut offset = CTA_HEADER;
    while offset < dtd_offset {
        let tag = block[offset] >> 5;
        let length = usize::from(block[offset] & 0x1f);
        if offset + 1 + length > dtd_offset {
            return None;
        }
        let payload = &block[offset + 1..offset + 1 + length];
        match tag {
            2 => {
                for &svd in payload {
                    // 129–192 mark VICs 1–64 as native.
                    let vic = if (129..=192).contains(&svd) {
                        svd - 128
                    } else {
                        svd
                    };
                    if let Some(&(_, active, total, refresh)) =
                        CTA_FORMATS.iter().find(|format| format.0 == vic)
                    {
                        let clock = u64::from(total[0]) * u64::from(total[1]) * u64::from(refresh);
                        modes.push(MonitorMode::from_clock(active, total, clock, [1, 1])?);
                        modes.push(MonitorMode::from_clock(active, total, clock, [1000, 1001])?);
                    }
                }
            }
            // Extended tag 6 is HDR static metadata; bit 2 of its EOTF byte is SMPTE ST 2084.
            7 if payload.first() == Some(&6) => {
                hdr |= payload.get(1).is_some_and(|eotf| eotf & 4 != 0);
            }
            _ => {}
        }
        offset += 1 + length;
    }
    if dtd_offset != 0 {
        for dtd in block[dtd_offset..127].as_chunks::<DTD_SIZE>().0 {
            if dtd[..2] == [0, 0] {
                break;
            }
            modes.push(Timing::parse_dtd(dtd)?.mode()?);
        }
    }
    Some(hdr)
}

fn parse_displayid(
    block: &[u8; BLOCK_SIZE],
    modes: &mut Vec<MonitorMode>,
    preferred: &mut Option<MonitorMode>,
) -> Option<()> {
    if block[1] != DISPLAYID_V2 {
        return None;
    }
    let payload = usize::from(block[2]);
    let section = block.get(1..=5 + payload)?;
    if !checksum_ok(section) {
        return None;
    }
    let mut data = &block[5..5 + payload];
    while !data.is_empty() {
        let [tag, _, length, ..] = *data else {
            return None;
        };
        let body = data.get(3..3 + usize::from(length))?;
        if tag == TYPE7_TAG {
            if !body.len().is_multiple_of(TYPE7_SIZE) {
                return None;
            }
            for descriptor in body.as_chunks::<TYPE7_SIZE>().0 {
                let (timing, is_preferred) = Timing::parse_type7(descriptor)?;
                let mode = timing.mode()?;
                if is_preferred && preferred.is_none() {
                    *preferred = Some(mode);
                } else {
                    modes.push(mode);
                }
            }
        }
        data = &data[3 + body.len()..];
    }
    Some(())
}

/// The EDID and modes of one monitor, owned until the monitor is destroyed.
#[derive(Debug)]
pub(crate) struct Description {
    pub(crate) edid: Box<[u8]>,
    pub(crate) modes: Box<[MonitorMode]>,
    pub(crate) hdr: bool,
}

/// Build the description of a monitor in a catalog profile, with an optional
/// requested mode. Returns `None` when no exact timing exists for the request.
pub(crate) fn describe(
    profile: u32,
    identity: Identity,
    requested: Option<ModeRequest>,
) -> Option<Description> {
    let timing = match requested {
        Some(request) => Some(Timing::for_request(request)?),
        None => None,
    };
    let edid = build(profile, identity, timing.as_ref());
    let parsed = parse(&edid).expect("a generated EDID always parses");
    Some(Description {
        edid: edid.into_boxed_slice(),
        modes: parsed.modes.into_boxed_slice(),
        hdr: parsed.hdr,
    })
}

fn checksum(block: &mut [u8]) {
    let (last, data) = block.split_last_mut().expect("an EDID block is nonempty");
    *last = 0u8.wrapping_sub(data.iter().copied().fold(0, u8::wrapping_add));
}

fn checksum_ok(block: &[u8]) -> bool {
    block.iter().copied().fold(0, u8::wrapping_add) == 0
}

#[cfg(test)]
mod tests;
