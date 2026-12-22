//! The control protocol of the Rustyshine gamepad driver and the HID reports
//! of its pads. The host builds input reports and reads output reports;
//! the driver checks them and hands them to Windows. See
//! `drivers/vgamepad/README.md`.

#[cfg(all(windows, feature = "client"))]
pub mod client;
pub mod ds4;
pub mod dualsense;
pub mod hid;
pub mod playstation;
pub mod xbox;

#[cfg(test)]
mod tests;

use playstation::{InputReport, Layout};

/// Bumped on any incompatible change to the messages below.
pub const PROTOCOL: u16 = 1;

/// `{1d5d2e82-e546-47b6-aec9-45f94d135c9d}`, the control interface.
pub const INTERFACE: (u32, u16, u16, [u8; 8]) = (
    0x1d5d_2e82,
    0xe546,
    0x47b6,
    [0xae, 0xc9, 0x45, 0xf9, 0x4d, 0x13, 0x5c, 0x9d],
);

/// `CTL_CODE(FILE_DEVICE_UNKNOWN, function, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS)`.
const fn control(function: u32) -> u32 {
    0x22 << 16 | 3 << 14 | function << 2
}
pub const QUERY: u32 = control(0x910);
pub const PLUG: u32 = control(0x911);
pub const UNPLUG: u32 = control(0x912);
pub const REPORT: u32 = control(0x913);
pub const FEEDBACK: u32 = control(0x914);

/// Pads alive at once on one machine. XInput itself serves four.
pub const MAX_PADS: usize = 16;
/// The longest input or output report any profile has.
pub const MAX_REPORT: usize = 64;

pub const QUERY_LEN: usize = 4;
pub const CAPABILITIES_LEN: usize = 16;
pub const PLUG_LEN: usize = 12;
pub const PAD_LEN: usize = 4;
pub const UNPLUG_LEN: usize = 4;
pub const REPORT_HEADER: usize = 6;
pub const FEEDBACK_REQUEST_LEN: usize = 4;
pub const FEEDBACK_LEN: usize = 4 + MAX_REPORT;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Profile {
    Xbox = 1,
    Ds4 = 2,
    DualSense = 3,
}

impl Profile {
    const ALL: [Self; 3] = [Self::Xbox, Self::Ds4, Self::DualSense];

    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|&profile| profile as u8 == value)
    }

    /// The profile's bit in `Capabilities::profiles`.
    pub fn bit(self) -> u8 {
        1 << self as u8
    }

    /// Where a PlayStation pad's input report keeps its controls.
    fn layout(self) -> Option<&'static Layout> {
        match self {
            Self::Xbox => None,
            Self::Ds4 => Some(&ds4::LAYOUT),
            Self::DualSense => Some(&dualsense::LAYOUT),
        }
    }

    pub fn input_len(self) -> usize {
        match self {
            Self::Xbox => xbox::INPUT_LEN,
            Self::Ds4 | Self::DualSense => playstation::INPUT_LEN,
        }
    }

    pub fn input_id(self) -> u8 {
        match self {
            Self::Xbox => xbox::INPUT_ID,
            Self::Ds4 | Self::DualSense => playstation::INPUT_ID,
        }
    }

    pub fn descriptor(self) -> &'static [u8] {
        match self {
            Self::Xbox => &xbox::DESCRIPTOR,
            Self::Ds4 => &ds4::DESCRIPTOR,
            Self::DualSense => &dualsense::DESCRIPTOR,
        }
    }

    /// Vendor, product and version the HID device reports.
    pub fn identity(self) -> (u16, u16, u16) {
        match self {
            Self::Xbox => (xbox::VENDOR, xbox::PRODUCT, xbox::VERSION),
            Self::Ds4 => (ds4::VENDOR, ds4::PRODUCT, ds4::VERSION),
            Self::DualSense => (dualsense::VENDOR, dualsense::PRODUCT, dualsense::VERSION),
        }
    }

    /// Hardware IDs of the HID device; see each profile.
    pub fn hardware_ids(self) -> &'static [&'static str] {
        match self {
            Self::Xbox => &xbox::HARDWARE_IDS,
            Self::Ds4 => &ds4::HARDWARE_IDS,
            Self::DualSense => &dualsense::HARDWARE_IDS,
        }
    }

    /// The neutral input report a new pad starts from.
    pub fn neutral(self) -> Vec<u8> {
        match self {
            Self::Xbox => xbox::Input::neutral().0.to_vec(),
            Self::Ds4 => ds4::Input::neutral().0.to_vec(),
            Self::DualSense => dualsense::Input::neutral().0.to_vec(),
        }
    }

    /// The bytes a reader must see change one by one. Reports equal here
    /// differ only in analog values, and a backlog may merge them.
    pub fn edges(self, report: &[u8]) -> [u8; 5] {
        match self.layout() {
            Some(layout) => playstation::edges(layout, report),
            None => {
                let [a, b, c, d] = xbox::edges(report);
                [a, b, c, d, 0]
            }
        }
    }

    /// Put the pad's own clock and report counter on an input report. The Xbox
    /// pad has neither.
    pub fn stamp(self, report: &mut [u8], count: u32, elapsed_us: u64) {
        match self {
            Self::Xbox => {}
            Self::Ds4 => ds4::stamp(report, count as u8 & 0x3f, ds4::ticks(elapsed_us)),
            Self::DualSense => dualsense::stamp(report, count, elapsed_us),
        }
    }

    /// The feature report `id` of a pad with this Bluetooth address, or `None`
    /// when the profile has none.
    pub fn feature(self, id: u8, address: [u8; 6]) -> Option<Vec<u8>> {
        match self {
            Self::Xbox => None,
            Self::Ds4 => ds4::feature(id, address),
            Self::DualSense => dualsense::feature(id, address),
        }
    }

    /// The report ID and the flags that say what an output report sets. Of two
    /// reports with the same parts the newer one tells everything; reports with
    /// different parts have to reach the host both, or a light bar colour would
    /// cost the trigger effect written a moment before it.
    pub fn output_parts(self, report: &[u8]) -> [u8; 4] {
        let byte = |at: usize| report.get(at).copied().unwrap_or(0);
        match self {
            Self::Xbox => [byte(0), 0, 0, 0],
            Self::Ds4 => [byte(0), byte(1), 0, 0],
            Self::DualSense => {
                let [first, second, third] = dualsense::output::FLAGS.map(byte);
                [byte(0), first, second, third]
            }
        }
    }
}

/// A D-pad direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hat {
    Up,
    UpRight,
    Right,
    DownRight,
    Down,
    DownLeft,
    Left,
    UpLeft,
    Neutral,
}

impl Hat {
    /// Opposite directions cancel, as on a physical D-pad.
    pub fn from_dpad(up: bool, down: bool, left: bool, right: bool) -> Self {
        let vertical = i8::from(down) - i8::from(up);
        let horizontal = i8::from(right) - i8::from(left);
        match (vertical, horizontal) {
            (-1, 0) => Self::Up,
            (-1, 1) => Self::UpRight,
            (0, 1) => Self::Right,
            (1, 1) => Self::DownRight,
            (1, 0) => Self::Down,
            (1, -1) => Self::DownLeft,
            (0, -1) => Self::Left,
            (-1, -1) => Self::UpLeft,
            _ => Self::Neutral,
        }
    }

    /// 0-7 clockwise from up, 8 when released.
    pub fn ds4(self) -> u8 {
        self as u8
    }

    /// 1-8 clockwise from up, 0 when released.
    pub fn xbox(self) -> u8 {
        (self as u8 + 1) % 9
    }
}

/// Why the driver refused a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Length,
    Version,
    Profile,
    Report,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn header(bytes: &[u8], length: usize) -> Result<(), Invalid> {
    if bytes.len() != length {
        return Err(Invalid::Length);
    }
    if u16_at(bytes, 0) != PROTOCOL {
        return Err(Invalid::Version);
    }
    Ok(())
}

pub fn query() -> [u8; QUERY_LEN] {
    let mut bytes = [0; QUERY_LEN];
    bytes[..2].copy_from_slice(&PROTOCOL.to_le_bytes());
    bytes
}

pub fn check_query(bytes: &[u8]) -> Result<(), Invalid> {
    header(bytes, QUERY_LEN)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub protocol: u16,
    pub max_pads: u8,
    pub free: u8,
    /// `Profile::bit` of every pad the driver can plug.
    pub profiles: u8,
    pub driver: [u16; 4],
}

impl Capabilities {
    /// The pads this version of the driver knows.
    pub fn all_profiles() -> u8 {
        Profile::ALL.into_iter().fold(0, |all, one| all | one.bit())
    }

    pub fn encode(&self) -> [u8; CAPABILITIES_LEN] {
        let mut bytes = [0; CAPABILITIES_LEN];
        bytes[..2].copy_from_slice(&self.protocol.to_le_bytes());
        bytes[4] = self.max_pads;
        bytes[5] = self.free;
        bytes[6] = self.profiles;
        for (i, part) in self.driver.iter().enumerate() {
            bytes[8 + 2 * i..10 + 2 * i].copy_from_slice(&part.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        (bytes.len() == CAPABILITIES_LEN).then(|| Self {
            protocol: u16_at(bytes, 0),
            max_pads: bytes[4],
            free: bytes[5],
            profiles: bytes[6],
            driver: std::array::from_fn(|i| u16_at(bytes, 8 + 2 * i)),
        })
    }
}

/// Plug a pad in. `client_index` is the client's controller number, kept
/// for diagnostics; `address` names the pad to Windows and to games, so the
/// same client and index should send the same address every time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plug {
    pub profile: Profile,
    pub client_index: u8,
    pub address: [u8; 6],
}

impl Plug {
    pub fn encode(&self) -> [u8; PLUG_LEN] {
        let mut bytes = [0; PLUG_LEN];
        bytes[..2].copy_from_slice(&PROTOCOL.to_le_bytes());
        bytes[2] = self.profile as u8;
        bytes[3] = self.client_index;
        bytes[4..10].copy_from_slice(&self.address);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Invalid> {
        header(bytes, PLUG_LEN)?;
        Ok(Self {
            profile: Profile::from_u8(bytes[2]).ok_or(Invalid::Profile)?,
            client_index: bytes[3],
            address: bytes[4..10].try_into().unwrap(),
        })
    }
}

/// The driver's name for a plugged pad, unique while it lives.
pub fn pad(id: u16) -> [u8; PAD_LEN] {
    let mut bytes = [0; PAD_LEN];
    bytes[..2].copy_from_slice(&id.to_le_bytes());
    bytes
}

pub fn decode_pad(bytes: &[u8]) -> Option<u16> {
    (bytes.len() == PAD_LEN).then(|| u16_at(bytes, 0))
}

pub fn unplug(pad: u16) -> [u8; UNPLUG_LEN] {
    let mut bytes = [0; UNPLUG_LEN];
    bytes[..2].copy_from_slice(&PROTOCOL.to_le_bytes());
    bytes[2..].copy_from_slice(&pad.to_le_bytes());
    bytes
}

pub fn decode_unplug(bytes: &[u8]) -> Result<u16, Invalid> {
    header(bytes, UNPLUG_LEN)?;
    Ok(u16_at(bytes, 2))
}

/// An input report for `pad`, complete and with its report ID.
pub fn report(pad: u16, report: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(REPORT_HEADER + report.len());
    bytes.extend_from_slice(&PROTOCOL.to_le_bytes());
    bytes.extend_from_slice(&pad.to_le_bytes());
    bytes.extend_from_slice(&(report.len() as u16).to_le_bytes());
    bytes.extend_from_slice(report);
    bytes
}

/// The pad and the report bytes. The driver checks them against the profile.
pub fn decode_report(bytes: &[u8]) -> Result<(u16, &[u8]), Invalid> {
    if bytes.len() < REPORT_HEADER || bytes.len() > REPORT_HEADER + MAX_REPORT {
        return Err(Invalid::Length);
    }
    header(&bytes[..2], 2)?;
    let length = usize::from(u16_at(bytes, 4));
    if bytes.len() != REPORT_HEADER + length {
        return Err(Invalid::Length);
    }
    Ok((u16_at(bytes, 2), &bytes[REPORT_HEADER..]))
}

/// A whole report of `profile` with its own report ID.
pub fn check_input(profile: Profile, report: &[u8]) -> Result<(), Invalid> {
    if report.len() != profile.input_len() || report[0] != profile.input_id() {
        return Err(Invalid::Report);
    }
    Ok(())
}

pub fn feedback_request() -> [u8; FEEDBACK_REQUEST_LEN] {
    query()
}

pub fn check_feedback_request(bytes: &[u8]) -> Result<(), Invalid> {
    header(bytes, FEEDBACK_REQUEST_LEN)
}

/// An output report a game wrote to `pad`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feedback {
    pub pad: u16,
    pub report: Vec<u8>,
}

impl Feedback {
    pub fn encode(&self) -> [u8; FEEDBACK_LEN] {
        let length = self.report.len().min(MAX_REPORT);
        let mut bytes = [0; FEEDBACK_LEN];
        bytes[..2].copy_from_slice(&self.pad.to_le_bytes());
        bytes[2..4].copy_from_slice(&(length as u16).to_le_bytes());
        bytes[4..4 + length].copy_from_slice(&self.report[..length]);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != FEEDBACK_LEN {
            return None;
        }
        let length = usize::from(u16_at(bytes, 2));
        (length <= MAX_REPORT).then(|| Self {
            pad: u16_at(bytes, 0),
            report: bytes[4..4 + length].to_vec(),
        })
    }
}
