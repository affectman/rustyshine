/// Windows speaker ordering is FL, FR, FC, LFE, BL, BR, SL, SR.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum AudioLayout {
    #[default]
    Stereo,
    Surround51,
    Surround71,
}

impl AudioLayout {
    pub fn from_channels(channels: u32) -> Option<Self> {
        match channels {
            2 => Some(Self::Stereo),
            6 => Some(Self::Surround51),
            8 => Some(Self::Surround71),
            _ => None,
        }
    }

    pub const fn channels(self) -> usize {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }

    pub const fn mask(self) -> u32 {
        match self {
            Self::Stereo => 0x03,
            Self::Surround51 => 0x3f,
            Self::Surround71 => 0x63f,
        }
    }

    pub(crate) const fn canonical_sdp(self) -> Option<&'static str> {
        match self {
            Self::Stereo => None,
            Self::Surround51 => Some("642012345"),
            Self::Surround71 => Some("85301234567"),
        }
    }

    pub(crate) fn opus_parameters(self, canonical: bool) -> (u8, u8, &'static [u8]) {
        match (self, canonical) {
            (Self::Stereo, _) => (1, 1, &[0, 1]),
            (Self::Surround51, false) => (4, 2, &[0, 1, 4, 5, 2, 3]),
            (Self::Surround71, false) => (5, 3, &[0, 1, 6, 7, 2, 3, 4, 5]),
            (Self::Surround51, true) => (4, 2, &[0, 1, 2, 3, 4, 5]),
            (Self::Surround71, true) => (5, 3, &[0, 1, 2, 3, 4, 5, 6, 7]),
        }
    }

    pub(crate) fn fallback_sdp(self) -> Option<&'static str> {
        // Moonlight rotates the legacy map to move LFE from the last index to index 3.
        match self {
            Self::Stereo => None,
            Self::Surround51 => Some("642014235"),
            Self::Surround71 => Some("85301623457"),
        }
    }
}
