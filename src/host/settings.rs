use super::lenient;
use crate::platform::{Os, Platform, hardware::EncoderKind};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::config::ApplicationConfig;
use rustyshine_protocol::seam::{
    AmfOptions, EncoderExperiments, InputEvent, NvencInput, NvencNv12, NvencOptions,
};
use rustyshine_protocol::server::StreamExperiments;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    pub display: String,
    pub games: Vec<Game>,
    #[serde(default)]
    pub audio_output: String,
    #[serde(default)]
    pub stream: StreamSettings,
    // Keep the preference outside the strict stream object so older hosts can read the file.
    #[serde(default, skip_serializing_if = "NvencInput::is_default")]
    pub nvenc_input: NvencInput,
    /// NV12 preparation for NVENC, also the fallback when BGRA cannot open.
    #[serde(default, skip_serializing_if = "NvencNv12::is_default")]
    pub nvenc_nv12: NvencNv12,
    /// What the owner chose for AMD's encoder. Outside the strict stream object for
    /// the same reason as `nvenc_input`.
    #[serde(default, skip_serializing_if = "AmfOptions::is_default")]
    pub amf: AmfOptions,
    /// Experimental: offer AV1 to clients when AMD's encoder has it. A field of its
    /// own, not part of `amf`: presets replace that set, and a device's own set
    /// replaces the host's. Older hosts ignore it, so a rollback reads the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub amf_av1: bool,
    #[serde(default, skip_serializing_if = "ExtensionSettings::is_default")]
    pub extensions: ExtensionSettings,
    #[serde(default, skip_serializing_if = "ExperimentSettings::is_default")]
    pub experiments: ExperimentSettings,
    /// The panel's first-run wizard is finished or skipped. Files written before
    /// the wizard existed lack it; the host decides at startup, see `onboarding_default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboarding_done: Option<bool>,
    /// The owner turned off the daily look for a newer release. Off by default, so a
    /// file without it checks, and an older host reading it ignores the field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_update_check: bool,
}

/// An install that already had settings, a paired device or a device profile is
/// not new: its owner set the host up without the wizard.
pub fn onboarding_default(settings_existed: bool, paired: bool, profiles: bool) -> bool {
    settings_existed || paired || profiles
}

/// Stream features still being measured. They used to need an environment variable,
/// which the network service and the console worker did not share; the settings reach
/// both. The variables still turn them on for lab runs.
///
/// Reference invalidation, segmented send, the fused cursor, capture on composition and
/// the monitor on the sign-in screen are on unless switched off (see `Default`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExperimentSettings {
    /// After a loss NVENC goes on from a frame the client still has, if the client's
    /// decoder takes part, instead of sending a keyframe.
    pub reference_invalidation: bool,
    /// Spread each video frame's datagrams over a short window.
    pub video_pacing: bool,
    /// Draw the cursor inside the NV12 shader pass.
    pub fused_cursor: bool,
    /// Relative GPU scheduling priority of the capture device, −7…7.
    pub gpu_priority: Option<i8>,
    /// MMCSS for the capture loop and high priority for the send threads.
    pub realtime_threads: bool,
    /// UDP segmentation offload for the video datagrams of a frame.
    pub segmented_send: bool,
    /// Capture just after each desktop composition instead of at the clock's own phase.
    pub present_phase: bool,
    /// Encode each desktop update as it arrives, no faster than the stream's frame rate,
    /// instead of waiting for the next tick.
    pub encode_on_arrival: bool,
    /// Mark the stream's video and audio datagrams with a priority class (DSCP) when
    /// the client asks, so that a Wi-Fi access point sends them from its video and
    /// voice queues.
    pub traffic_priority: bool,
    /// The stream's monitor appears on a Windows sign-in screen that the console
    /// leaves at sign-in, as after closing RDP or a reboot, and stays while Windows
    /// moves the console to the owner's session. Off, such a screen is streamed as
    /// Windows shows it and the monitor comes with the desktop.
    pub sign_in_monitor: bool,
}
impl Default for ExperimentSettings {
    /// - `reference_invalidation`: every frame after a loss decodes to the same picture as
    ///   without it (H.264 and HEVC, 2026-12-22), and a burst of losses costs no keyframes.
    ///   The switch is for a decoder that says it takes part and then does not cope.
    /// - `segmented_send`: a frame's datagrams leave in a few writes (USO on Windows,
    ///   GSO on Linux), half the send time per frame; a system that refuses falls back
    ///   to one datagram per write.
    /// - `fused_cursor`: on the NV12 shader path the cursor is drawn in the conversion
    ///   pass instead of on a full copy of the frame; the output matches pixel for pixel.
    /// - `present_phase`: on a TV at 4K60 (2026-12-10, off / on / off) a desktop update
    ///   waited 4–11 ms for the capture with it off and under 1 ms with it on, and the TV
    ///   showed nearly every frame instead of dropping 10–16 a second.
    /// - `sign_in_monitor`: a console without a monitor can show the sign-in screen with
    ///   no display at all, and the session then comes back without one. With the
    ///   stream's monitor already there the owner's desktop opens on it at once.
    fn default() -> Self {
        Self {
            reference_invalidation: true,
            video_pacing: false,
            fused_cursor: true,
            gpu_priority: None,
            realtime_threads: false,
            segmented_send: true,
            present_phase: true,
            encode_on_arrival: false,
            traffic_priority: false,
            sign_in_monitor: true,
        }
    }
}
impl ExperimentSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.gpu_priority.is_none_or(|p| (-7..=7).contains(&p)),
            SettingFieldError::new("gpu_priority", "GPU priority must be from -7 to 7")
        );
        Ok(())
    }
    /// What the console worker's encoder needs.
    pub fn encoder(&self) -> EncoderExperiments {
        EncoderExperiments {
            fused_cursor: self.fused_cursor,
            gpu_priority: self.gpu_priority,
            realtime_threads: self.realtime_threads,
            present_phase: self.present_phase,
            encode_on_arrival: self.encode_on_arrival,
        }
    }
    /// What the network service's protocol needs.
    pub fn stream(&self) -> StreamExperiments {
        StreamExperiments {
            reference_invalidation: self.reference_invalidation,
            video_pacing: self.video_pacing,
            realtime_threads: self.realtime_threads,
            segmented_send: self.segmented_send,
            traffic_priority: self.traffic_priority,
        }
    }
}

/// Rustylight features beyond GameStream. Moonlight never sees them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExtensionSettings {
    pub adaptive_bitrate: bool,
    /// Off by default: the host clipboard can hold passwords.
    pub clipboard: bool,
    pub latency_probe: bool,
    pub session_takeover: bool,
    pub display_select: bool,
    /// A paired device may restart this computer: the way back to a desktop that can
    /// no longer be reached. The sign-in screen offers the same to anyone who sees it.
    pub remote_restart: bool,
    /// A paired device may put this computer to sleep, and wake it with Wake-on-LAN.
    pub remote_sleep: bool,
    /// Output device that plays the client's microphone; empty disables it.
    pub microphone_output: String,
    // Only an explicit device opt-out disables the legacy file transfer offer.
    #[serde(skip)]
    disable_binary_clipboard: bool,
}
impl Default for ExtensionSettings {
    fn default() -> Self {
        Self {
            adaptive_bitrate: true,
            clipboard: false,
            latency_probe: true,
            session_takeover: true,
            display_select: true,
            remote_restart: true,
            remote_sleep: true,
            microphone_output: String::new(),
            disable_binary_clipboard: false,
        }
    }
}
impl ExtensionSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    /// The `rustyshine_protocol::extensions` bits this host offers.
    pub fn mask(&self) -> u32 {
        use rustyshine_protocol::extensions::*;
        if !Os::EXTENSIONS {
            return 0;
        }
        [
            (self.adaptive_bitrate, ADAPTIVE_BITRATE),
            (!self.disable_binary_clipboard, BINARY_CLIPBOARD),
            (self.clipboard, CLIPBOARD),
            (self.latency_probe, LATENCY_PROBE),
            (self.session_takeover, SESSION_TAKEOVER),
            (self.display_select, DISPLAY_SELECT),
            (self.remote_restart && Os::REMOTE_RESTART, REMOTE_RESTART),
            (
                self.remote_sleep && Os::REMOTE_SLEEP && Os::can_sleep(),
                REMOTE_SLEEP,
            ),
            (!self.microphone_output.is_empty(), MICROPHONE),
            // A client that asks for it draws a smoother pointer than the stream can.
            (Os::CLIENT_CURSOR, CLIENT_CURSOR),
            // A paired device may control the whole computer; a bounded report next to
            // the logs asks nothing more of the host.
            (true, CLIENT_REPORTS),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |mask, (_, bit)| mask | bit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamSettings {
    pub bitrate_limit_mbps: u16,
    pub fec_percent: u8,
    pub keyboard: bool,
    pub mouse: bool,
    pub gamepad: bool,
    pub linux_encoder: String,
    pub windows_encoder: String,
    pub nvenc: NvencOptions,
}
impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            bitrate_limit_mbps: 0,
            fec_percent: 20,
            keyboard: true,
            mouse: true,
            gamepad: true,
            linux_encoder: "auto".into(),
            windows_encoder: "auto".into(),
            nvenc: NvencOptions::default(),
        }
    }
}
impl StreamSettings {
    /// Merge only the submitted fields while holding the settings lock.
    pub fn updated(&self, patch: serde_json::Value) -> Result<Self> {
        let fields = patch.as_object().context("Expected stream settings")?;
        let mut current = serde_json::to_value(self)?;
        current.as_object_mut().unwrap().extend(fields.clone());
        let stream: Self = serde_json::from_value(current)?;
        stream.validate()?;
        Ok(stream)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.bitrate_limit_mbps <= 250,
            SettingFieldError::new("bitrate_limit_mbps", "Bitrate limit must be 0–250 Mbps")
        );
        ensure!(
            self.fec_percent <= 100,
            SettingFieldError::new("fec_percent", "Video FEC must be 0–100%")
        );
        ensure!(
            self.nvenc.preset.is_none_or(|v| (1..=7).contains(&v)),
            SettingFieldError::new("nvenc.preset", "The NVENC preset must be between P1 and P7")
        );
        ensure!(
            self.nvenc.vbv_increase <= 400,
            SettingFieldError::new("nvenc.vbv_increase", "VBV increase must be 0–400%")
        );
        ensure!(
            self.windows_encoder == "auto"
                || EncoderKind::from_name(&self.windows_encoder).is_some(),
            SettingFieldError::new("windows_encoder", "Unrecognized Windows encoder")
        );
        ensure!(
            matches!(
                self.linux_encoder.as_str(),
                "auto" | "vah264lpenc" | "vah264enc" | "nvh264enc" | "openh264enc"
            ),
            SettingFieldError::new("linux_encoder", "Unknown Linux encoder")
        );
        Ok(())
    }
    fn for_device(&self, device: &DeviceProfile) -> Self {
        Self {
            keyboard: device.keyboard.unwrap_or(self.keyboard),
            mouse: device.mouse.unwrap_or(self.mouse),
            gamepad: device.gamepad.unwrap_or(self.gamepad),
            bitrate_limit_mbps: device.bitrate_limit_mbps.unwrap_or(self.bitrate_limit_mbps),
            fec_percent: device.fec_percent.unwrap_or(self.fec_percent),
            windows_encoder: device
                .windows_encoder
                .as_ref()
                .unwrap_or(&self.windows_encoder)
                .clone(),
            nvenc: device.nvenc.unwrap_or(self.nvenc),
            ..self.clone()
        }
    }
    pub fn allows(&self, event: &InputEvent) -> bool {
        use InputEvent::*;
        match event {
            KeyDown { .. } | KeyUp { .. } | Text { .. } => self.keyboard,
            MouseMoveRelative { .. }
            | MouseMoveAbsolute { .. }
            | MouseButtonDown { .. }
            | MouseButtonUp { .. }
            | ScrollVertical { .. }
            | ScrollHorizontal { .. }
            | Pen { .. }
            | Touch { .. }
            | RefreshPointers => self.mouse,
            GamepadArrival { .. }
            | GamepadUpdate(_)
            | GamepadMotion { .. }
            | GamepadTouch { .. }
            | GamepadBattery { .. }
            | GamepadDisconnected { .. } => self.gamepad,
        }
    }
}
/// The gamepad games see for a device's controllers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VirtualGamepad {
    /// The one closest to the controller in the player's hands.
    #[default]
    Auto,
    Xbox,
    Ds4,
    DualSense,
}

/// `force_xbox` held a boolean: always an Xbox pad, or the closest one.
fn gamepad_or_checkbox<'de, D: Deserializer<'de>>(value: D) -> Result<VirtualGamepad, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Checkbox(bool),
        Choice(VirtualGamepad),
    }
    Ok(match Stored::deserialize(value)? {
        Stored::Checkbox(false) => VirtualGamepad::Auto,
        Stored::Checkbox(true) => VirtualGamepad::Xbox,
        Stored::Choice(choice) => choice,
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DeviceProfile {
    pub display: String,
    pub name: String,
    /// A Rustyshine virtual monitor in the client's mode for the length of the stream.
    /// Profiles from before Rustyshine had its own driver also name a
    /// `virtual_monitor_backend`; that field is ignored.
    pub virtual_monitor: bool,
    pub exclusive: bool,
    pub match_mode: bool,
    /// Which gamepad games see. Profiles from before the choice hold the checkbox it
    /// replaced.
    #[serde(alias = "force_xbox", deserialize_with = "gamepad_or_checkbox")]
    pub virtual_gamepad: VirtualGamepad,
    pub desktop_idle: bool,
    /// Lock the computer when this device's stream ends, as a remote desktop does: the
    /// desktop is not left open on the monitors of a room the owner is not in. The next
    /// stream opens on the lock screen.
    pub lock_after_stream: bool,
    pub audio_output: Option<String>,
    pub keyboard: Option<bool>,
    pub mouse: Option<bool>,
    pub gamepad: Option<bool>,
    pub bitrate_limit_mbps: Option<u16>,
    pub fec_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nvenc: Option<NvencOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nvenc_input: Option<NvencInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nvenc_nv12: Option<NvencNv12>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amf: Option<AmfOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adaptive_bitrate: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub microphone_output: Option<String>,
}

impl DeviceProfile {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.name.chars().count() <= 64 && !self.name.chars().any(char::is_control),
            "Use a device name of up to 64 characters"
        );
        Settings::default().for_device(self).stream.validate()
    }

    pub fn session_overrides(&self) -> Vec<&'static str> {
        [
            (self.windows_encoder.is_some(), "windows_encoder"),
            (self.nvenc.is_some(), "nvenc"),
            (self.nvenc_input.is_some(), "nvenc_input"),
            (self.nvenc_nv12.is_some(), "nvenc_nv12"),
            (self.amf.is_some(), "amf"),
            (self.adaptive_bitrate.is_some(), "adaptive_bitrate"),
            (self.clipboard.is_some(), "clipboard"),
            (self.microphone_output.is_some(), "microphone_output"),
        ]
        .into_iter()
        .filter_map(|(overridden, field)| overridden.then_some(field))
        .collect()
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SettingFieldError {
    pub field: String,
    pub message: String,
}

impl SettingFieldError {
    pub fn new(field: &str, message: &str) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SettingFieldError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for SettingFieldError {}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Profiles {
    #[serde(flatten)]
    pub devices: BTreeMap<String, DeviceProfile>,
    // Preserve unreadable entries when the owner edits a different device.
    #[serde(flatten)]
    malformed: BTreeMap<String, serde_json::Value>,
    #[serde(skip)]
    pub errors: BTreeMap<String, String>,
}

impl Profiles {
    pub fn for_session(&self, id: &str) -> Result<DeviceProfile> {
        if let Some(error) = self.errors.get(id) {
            anyhow::bail!("Device profile {id}: {error}");
        }
        Ok(self.devices.get(id).cloned().unwrap_or_default())
    }

    pub fn insert(&mut self, id: String, profile: DeviceProfile) -> Result<()> {
        profile.validate()?;
        self.malformed.remove(&id);
        self.errors.remove(&id);
        self.devices.insert(id, profile);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) {
        self.devices.remove(id);
        self.malformed.remove(id);
        self.errors.remove(id);
    }
}

pub fn load_profiles(path: &Path) -> Result<Profiles> {
    let mut profiles = Profiles::default();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(profiles),
        Err(e) => return Err(e.into()),
    };
    let entries: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&bytes)
        .with_context(|| format!("Invalid device profiles in {}", path.display()))?;
    for (id, mut value) in entries {
        // A profile reads unknown fields as nothing; its NVENC set refuses them.
        let dropped = lenient::forget::<NvencOptions>(&mut value, &["nvenc"]);
        if !dropped.is_empty() {
            tracing::warn!(
                device = %id,
                "The profile was written by a newer Rustyshine; these settings have no effect: {}",
                dropped.join(", ")
            );
        }
        let error = match DeviceProfile::deserialize(&value) {
            Ok(profile) => {
                let error = profile.validate().err();
                profiles.devices.insert(id.clone(), profile);
                error
            }
            Err(error) => {
                profiles.malformed.insert(id.clone(), value);
                Some(error.into())
            }
        };
        if let Some(error) = error {
            tracing::warn!(device = %id, "Invalid device profile: {error}");
            profiles.errors.insert(id, error.to_string());
        }
    }
    Ok(profiles)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub name: String,
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_directory: Option<PathBuf>,
    /// Run with the owner's administrator rights, for a game whose file asks for them.
    /// Windows only. Left out when false: the approval of a command is a digest of
    /// this record, and approvals made before the field existed stay valid.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elevated: bool,
    /// Command lines run before the game starts. Windows only. Left out when there are
    /// none, for the same reason as `elevated`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    /// Command lines run after the device that played the game has left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

/// How many commands a game may have on each side, and how long each may be.
const GAME_COMMANDS: usize = 10;
const GAME_COMMAND_LENGTH: usize = 2048;

impl Game {
    pub(crate) fn validate_changes(&self, previous: Option<&Self>) -> Result<()> {
        if previous.is_none_or(|old| old.executable != self.executable) {
            ensure!(
                self.executable.is_absolute()
                    && self.executable.is_file()
                    && self
                        .executable
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
                "Enter the full path to an existing .exe"
            );
        }
        if let Some(dir) = &self.working_directory
            && previous.is_none_or(|old| old.working_directory.as_ref() != Some(dir))
        {
            ensure!(
                dir.is_absolute() && dir.is_dir(),
                "Enter the full path to an existing working directory"
            );
        }
        ensure!(
            self.args.iter().all(|arg| !arg.contains('\0')),
            "The argument contains a null character"
        );
        ensure!(
            !self.elevated || cfg!(windows),
            "Running a game as administrator is available on Windows only"
        );
        let unchanged: Vec<&String> = previous
            .map(|old| old.before.iter().chain(&old.after).collect())
            .unwrap_or_default();
        for commands in [&self.before, &self.after] {
            ensure!(
                commands.len() <= GAME_COMMANDS,
                "Up to {GAME_COMMANDS} commands can run before a game and up to {GAME_COMMANDS} after it"
            );
            for line in commands.iter().filter(|line| !unchanged.contains(line)) {
                Self::validate_command(line)?;
            }
        }
        Ok(())
    }

    fn validate_command(line: &str) -> Result<()> {
        ensure!(
            line.len() <= GAME_COMMAND_LENGTH && !line.contains(['\0', '\r', '\n']),
            "The command is too long or has a line break in it"
        );
        #[cfg(windows)]
        let starts_a_program = super::commands::split(line).is_some();
        #[cfg(not(windows))]
        let starts_a_program = false;
        ensure!(
            starts_a_program,
            "The command does not start with a program of this PC: {line}"
        );
        Ok(())
    }
}
impl Settings {
    pub fn for_device(&self, device: &DeviceProfile) -> Self {
        let mut effective = self.clone();
        if !device.display.is_empty() {
            effective.display.clone_from(&device.display);
        }
        if let Some(endpoint) = &device.audio_output {
            effective.audio_output.clone_from(endpoint);
        }
        effective.stream = self.stream.for_device(device);
        effective.nvenc_input = device.nvenc_input.unwrap_or(self.nvenc_input);
        effective.nvenc_nv12 = device.nvenc_nv12.unwrap_or(self.nvenc_nv12);
        effective.amf = device.amf.unwrap_or(self.amf);
        effective.extensions.adaptive_bitrate = device
            .adaptive_bitrate
            .unwrap_or(self.extensions.adaptive_bitrate);
        effective.extensions.clipboard = device.clipboard.unwrap_or(self.extensions.clipboard);
        effective.extensions.disable_binary_clipboard = device.clipboard == Some(false);
        if let Some(endpoint) = &device.microphone_output {
            effective.extensions.microphone_output.clone_from(endpoint);
        }
        effective
    }

    pub fn apply_stream_patch(&mut self, mut patch: serde_json::Value) -> Result<()> {
        let fields = patch.as_object_mut().context("Expected stream settings")?;
        let input: Option<NvencInput> = fields
            .remove("nvenc_input")
            .map(serde_json::from_value)
            .transpose()?;
        let nv12: Option<NvencNv12> = fields
            .remove("nvenc_nv12")
            .map(serde_json::from_value)
            .transpose()?;
        let amf = fields.remove("amf").map(amf_from_panel).transpose()?;
        let amf_av1: Option<bool> = fields
            .remove("amf_av1")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| SettingFieldError::new("amf_av1", "Expected yes or no"))?;
        let stream = self.stream.updated(patch)?;
        self.stream = stream;
        if let Some(input) = input {
            self.nvenc_input = input;
        }
        if let Some(nv12) = nv12 {
            self.nvenc_nv12 = nv12;
        }
        if let Some(amf) = amf {
            self.amf = amf;
        }
        if let Some(amf_av1) = amf_av1 {
            self.amf_av1 = amf_av1;
        }
        Ok(())
    }

    /// Writes settings.json with the sections a release may give new defaults (`stream`,
    /// `experiments`, `extensions`) reduced to the values that differ from this release's
    /// defaults. Each of them reads a missing field as its default (`#[serde(default)]` on
    /// the struct), and so do the releases before this one. `amf` stays whole: a set of AMF
    /// options replaces another as a unit.
    /// A value the owner never changed is then absent from the file, and the next release's
    /// default reaches it. Written in full, a section kept the defaults of the release that
    /// first saved it: `present_phase` became the default on 2026-12-10 and still had to be
    /// switched on by hand where an experiment had been saved before.
    pub fn save(&self, path: &Path) -> Result<()> {
        save_json(path, &self.stored()?)
    }

    /// The file's form of these settings, see `save`.
    pub fn stored(&self) -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(self)?;
        // From the sections themselves: `Settings` leaves a section at its defaults out.
        let defaults = [
            ("stream", serde_json::to_value(StreamSettings::default())?),
            (
                "experiments",
                serde_json::to_value(ExperimentSettings::default())?,
            ),
            (
                "extensions",
                serde_json::to_value(ExtensionSettings::default())?,
            ),
        ];
        let fields = value
            .as_object_mut()
            .context("Settings are a JSON object")?;
        for (section, default) in &defaults {
            let Some(stored) = fields.get_mut(*section) else {
                continue;
            };
            drop_defaults(stored, default);
            if stored.as_object().is_some_and(serde_json::Map::is_empty) {
                fields.remove(*section);
            }
        }
        Ok(value)
    }

    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                let mut file: serde_json::Value = serde_json::from_slice(&bytes)?;
                let dropped = [
                    lenient::forget::<StreamSettings>(&mut file, &["stream"]),
                    lenient::forget::<NvencOptions>(&mut file, &["stream", "nvenc"]),
                    lenient::forget::<ExperimentSettings>(&mut file, &["experiments"]),
                    lenient::forget::<ExtensionSettings>(&mut file, &["extensions"]),
                ]
                .concat();
                if !dropped.is_empty() {
                    tracing::warn!(
                        "settings.json was written by a newer Rustyshine. These settings are unknown to this version, have no effect and are lost on the next save: {}",
                        dropped.join(", ")
                    );
                }
                let mut settings: Self = serde_json::from_value(file)?;
                settings.stream.validate()?;
                // An experiment edited by hand out of range must not stop the host.
                if let Err(error) = settings.experiments.validate() {
                    tracing::warn!("Experiments were reset: {error:#}");
                    settings.experiments = ExperimentSettings::default();
                }
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn apps(&self) -> Vec<ApplicationConfig> {
        std::iter::once("Desktop")
            .chain(
                self.games
                    .iter()
                    .filter(|_| Os::GAMES)
                    .map(|g| g.name.as_str()),
            )
            .map(|title| ApplicationConfig {
                title: title.into(),
            })
            .collect()
    }
    fn validate_names(&self) -> Result<()> {
        let mut names = std::collections::HashSet::from([String::from("desktop")]);
        let mut ids = std::collections::HashSet::new();
        ensure!(
            self.apps().iter().all(|app| ids.insert(app.id())),
            "This game ID is already in use. Change the name"
        );
        ensure!(self.games.len() <= 100, "Too many games");
        for g in &self.games {
            ensure!(
                !g.name.trim().is_empty()
                    && g.name.len() <= 128
                    && names.insert(g.name.trim().to_lowercase()),
                "Game name is empty or already in use"
            );
        }
        Ok(())
    }
    pub fn replace_games(&mut self, games: Vec<Game>) -> Result<()> {
        for game in &games {
            let old = self.games.iter().find(|g| g.name == game.name);
            game.validate_changes(old)?;
        }
        self.games = games;
        self.validate_names()
    }
    pub fn edit_game(&mut self, original: Option<&Game>, game: Game) -> Result<()> {
        game.validate_changes(original)?;
        if let Some(old) = original {
            let index = self.game_index(old)?;
            self.games[index] = game;
        } else {
            self.games.push(game);
        }
        self.validate_names()
    }
    pub fn remove_game(&mut self, game: &Game) -> Result<()> {
        let index = self.game_index(game)?;
        self.games.remove(index);
        Ok(())
    }
    fn game_index(&self, game: &Game) -> Result<usize> {
        self.games
            .iter()
            .position(|old| old == game)
            .context("This entry changed. Reopen it to edit")
    }
}
/// AMF choices as the panel sends them. A file may carry fields a newer host wrote;
/// a request may not: an unknown name there is a mistake, and it is refused.
pub(crate) fn amf_from_panel(value: serde_json::Value) -> Result<AmfOptions> {
    let known = ["quality", "vbaq"];
    let fields = value.as_object().context("Expected AMF settings")?;
    if let Some(unknown) = fields.keys().find(|name| !known.contains(&name.as_str())) {
        return Err(SettingFieldError::new(
            &format!("amf.{unknown}"),
            "Неизвестная настройка AMD AMF",
        )
        .into());
    }
    serde_path_to_error::deserialize(value).map_err(|error| {
        SettingFieldError::new(
            &format!("amf.{}", error.path()),
            "Недопустимое значение настройки AMD AMF",
        )
        .into()
    })
}

/// Removes from `stored` every field equal to the same field of `default`, nested objects
/// field by field; an object left empty goes too.
fn drop_defaults(stored: &mut serde_json::Value, default: &serde_json::Value) {
    let (Some(fields), Some(defaults)) = (stored.as_object_mut(), default.as_object()) else {
        return;
    };
    fields.retain(|name, value| {
        let Some(default) = defaults.get(name) else {
            return true;
        };
        if value.is_object() && default.is_object() {
            drop_defaults(value, default);
            !value.as_object().is_some_and(serde_json::Map::is_empty)
        } else {
            value != default
        }
    });
}

pub fn save_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("settings directory")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&serde_json::to_vec_pretty(value)?)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only what the owner changed reaches the file, so the next release's defaults reach
    /// the rest; the file reads back as the same settings.
    #[test]
    fn a_saved_file_holds_only_what_differs_from_the_defaults() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        let mut settings = Settings {
            display: "screen A".into(),
            ..Settings::default()
        };
        settings.experiments.realtime_threads = true;
        settings.stream.fec_percent = 35;
        settings.stream.nvenc.preset = Some(5);
        settings.save(&path)?;

        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(
            saved["experiments"],
            serde_json::json!({"realtime_threads": true})
        );
        assert_eq!(
            saved["stream"],
            serde_json::json!({"fec_percent": 35, "nvenc": {"preset": 5}})
        );
        assert!(saved.get("extensions").is_none());
        assert_eq!(saved["display"], "screen A");
        assert_eq!(saved["games"], serde_json::json!([]));

        let loaded = Settings::load(&path)?;
        assert_eq!(
            serde_json::to_value(&loaded)?,
            serde_json::to_value(&settings)?
        );
        Ok(())
    }

    /// A file an older release wrote in full: values at today's defaults leave it on the
    /// next save, the owner's own choices stay.
    #[test]
    fn a_full_section_of_an_older_file_shrinks_to_its_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        let mut experiments = serde_json::to_value(ExperimentSettings::default())?;
        experiments["video_pacing"] = true.into();
        let mut extensions = serde_json::to_value(ExtensionSettings::default())?;
        extensions["clipboard"] = true.into();
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "display": "", "games": [],
                "stream": serde_json::to_value(StreamSettings::default())?,
                "experiments": experiments,
                "extensions": extensions,
            }))?,
        )?;
        Settings::load(&path)?.save(&path)?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert!(saved.get("stream").is_none());
        assert_eq!(
            saved["experiments"],
            serde_json::json!({"video_pacing": true})
        );
        assert_eq!(saved["extensions"], serde_json::json!({"clipboard": true}));
        Ok(())
    }

    #[test]
    fn defaults_go_field_by_field_and_leave_no_empty_objects() {
        let mut stored = serde_json::json!({
            "same": 1, "changed": 2, "only_here": 3,
            "nested": {"same": true, "changed": "b"},
            "all_default": {"a": null, "b": [1]},
        });
        let default = serde_json::json!({
            "same": 1, "changed": 1,
            "nested": {"same": true, "changed": "a"},
            "all_default": {"a": null, "b": [1]},
        });
        drop_defaults(&mut stored, &default);
        assert_eq!(
            stored,
            serde_json::json!({"changed": 2, "only_here": 3, "nested": {"changed": "b"}})
        );
    }

    /// What a rollback meets: files of a newer version, with fields this one lacks in
    /// the sections that refuse unknown names. They load, and the known values stay.
    #[test]
    fn files_of_a_newer_version_load_without_their_new_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let settings = dir.path().join("settings.json");
        fs::write(
            &settings,
            r#"{
                "display": "", "games": [],
                "stream": {"fec_percent": 35, "future_stream": 1,
                           "nvenc": {"preset": 5, "future_nvenc": true}},
                "experiments": {"video_pacing": true, "future_experiment": true},
                "extensions": {"clipboard": true, "future_extension": "x"},
                "future_top_level": {"anything": 1}
            }"#,
        )?;
        // The sections themselves still refuse the names, as the panel needs.
        assert!(
            serde_json::from_slice::<Settings>(&fs::read(&settings)?).is_err(),
            "the fixture must hold fields the strict sections refuse"
        );
        let loaded = Settings::load(&settings)?;
        assert_eq!(loaded.stream.fec_percent, 35);
        assert_eq!(loaded.stream.nvenc.preset, Some(5));
        assert!(loaded.experiments.video_pacing);
        assert!(loaded.extensions.clipboard);

        let devices = dir.path().join("devices.json");
        fs::write(
            &devices,
            r#"{"tv": {"name": "TV", "nvenc": {"preset": 2, "future_nvenc": 1}, "future": 1}}"#,
        )?;
        let profiles = load_profiles(&devices)?;
        assert!(profiles.errors.is_empty(), "{:?}", profiles.errors);
        assert_eq!(profiles.devices["tv"].nvenc.unwrap().preset, Some(2));
        Ok(())
    }

    #[test]
    fn legacy_catalog_is_preserved_and_profiles_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        fs::write(&settings, br#"{"display":"screen A","games":[]}"#).unwrap();
        let profiles = dir.path().join("devices.json");
        let mut data = load_profiles(&profiles).unwrap();
        assert!(data.devices.is_empty());
        data.insert(
            "client-one".into(),
            DeviceProfile {
                virtual_monitor: true,
                exclusive: true,
                virtual_gamepad: VirtualGamepad::DualSense,
                name: "MacBook".into(),
                ..Default::default()
            },
        )
        .unwrap();
        data.insert(
            "client-two".into(),
            DeviceProfile {
                display: "screen B".into(),
                ..Default::default()
            },
        )
        .unwrap();
        save_json(&profiles, &data).unwrap();
        assert_eq!(load_profiles(&profiles).unwrap(), data);
        assert_eq!(Settings::load(&settings).unwrap().display, "screen A");
        assert!(!DeviceProfile::default().virtual_monitor);
        let legacy: DeviceProfile = serde_json::from_str(r#"{"name":"MacBook"}"#).unwrap();
        assert_eq!(legacy.virtual_gamepad, VirtualGamepad::Auto);
        assert!(!legacy.desktop_idle);
        // The checkbox of older hosts becomes the choice it stood for.
        for (checkbox, choice) in [(false, VirtualGamepad::Auto), (true, VirtualGamepad::Xbox)] {
            let former: DeviceProfile =
                serde_json::from_str(&format!(r#"{{"force_xbox":{checkbox}}}"#)).unwrap();
            assert_eq!(former.virtual_gamepad, choice);
            let saved = serde_json::to_value(&former).unwrap();
            assert_eq!(saved.get("force_xbox"), None);
            assert_eq!(
                serde_json::from_value::<DeviceProfile>(saved).unwrap(),
                former
            );
        }
        for (name, choice) in [
            ("auto", VirtualGamepad::Auto),
            ("xbox", VirtualGamepad::Xbox),
            ("ds4", VirtualGamepad::Ds4),
            ("dualsense", VirtualGamepad::DualSense),
        ] {
            let chosen: DeviceProfile =
                serde_json::from_str(&format!(r#"{{"virtual_gamepad":"{name}"}}"#)).unwrap();
            assert_eq!(chosen.virtual_gamepad, choice);
        }
        // Both former drivers now mean the Rustyshine monitor; the field is not written back.
        for backend in ["sudovda", "rustyshine"] {
            let former: DeviceProfile = serde_json::from_str(&format!(
                r#"{{"virtual_monitor":true,"exclusive":true,"virtual_monitor_backend":"{backend}"}}"#
            ))
            .unwrap();
            assert!(former.virtual_monitor && former.exclusive);
            assert!(
                !serde_json::to_string(&former)
                    .unwrap()
                    .contains("virtual_monitor_backend")
            );
        }
    }

    #[test]
    fn invalid_device_is_isolated_and_survives_unrelated_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("devices.json");
        let invalid = serde_json::json!({"name":"Office", "fec_percent":101, "keyboard":false});
        let malformed = serde_json::json!({"mouse":"bad value"});
        save_json(
            &path,
            &serde_json::json!({"old":{"name":"Mac"}, "range":invalid, "type":malformed}),
        )?;
        let mut profiles = load_profiles(&path)?;
        assert_eq!(profiles.for_session("old")?.name, "Mac");
        assert!(
            profiles
                .for_session("range")
                .unwrap_err()
                .to_string()
                .contains("Video FEC")
        );
        assert!(profiles.for_session("type").is_err());
        assert_eq!(profiles.devices["range"].keyboard, Some(false));
        assert!(
            profiles
                .insert("range".into(), serde_json::from_value(invalid)?)
                .is_err()
        );
        profiles.insert("other".into(), DeviceProfile::default())?;
        save_json(&path, &profiles)?;
        let mut reloaded = load_profiles(&path)?;
        assert_eq!(reloaded.malformed["type"], malformed);
        assert_eq!(reloaded.errors, profiles.errors);
        let mut repaired = reloaded.devices["range"].clone();
        repaired.fec_percent = Some(20);
        reloaded.insert("range".into(), repaired)?;
        assert_eq!(reloaded.for_session("range")?.keyboard, Some(false));
        reloaded.remove("type");
        save_json(&path, &reloaded)?;
        assert_eq!(load_profiles(&path)?, reloaded);
        Ok(())
    }

    #[test]
    fn missing_legacy_game_does_not_block_other_catalog_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "display": "disconnected", "games": [{"name":"Old", "executable": dir.path().join("removed.exe")}]
        }))?;
        let old = settings.games[0].clone();
        assert!(
            old.args.is_empty()
                && old.working_directory.is_none()
                && settings.audio_output.is_empty()
        );
        let game = Game {
            name: "New".into(),
            executable: dir.path().join("New.exe"),
            args: vec!["one argument with spaces".into()],
            working_directory: Some(dir.path().into()),
            ..Default::default()
        };
        fs::write(&game.executable, [])?;
        settings.edit_game(None, game.clone())?;
        let mut edited = old.clone();
        edited.name = "Renamed".into();
        settings.edit_game(Some(&old), edited.clone())?;
        assert!(settings.remove_game(&old).is_err());
        let games = settings.games.clone();
        settings.replace_games(games)?;
        settings.remove_game(&edited)?;
        assert_eq!(settings.games, [game]);
        Ok(())
    }

    #[test]
    fn device_without_overrides_matches_global() -> Result<()> {
        let host: Settings = serde_json::from_value(serde_json::json!({
            "display": "studio", "games": [], "audio_output": "speakers",
            "stream": {"windows_encoder": "NVENC", "keyboard": false},
            "nvenc_input": "bgra", "nvenc_nv12": "shader",
            "extensions": {"adaptive_bitrate": false, "clipboard": true}
        }))?;
        assert_eq!(
            serde_json::to_value(host.for_device(&DeviceProfile::default()))?,
            serde_json::to_value(host)?
        );
        Ok(())
    }

    #[test]
    fn device_overrides_encoder_nvenc_group_and_nv12_path() -> Result<()> {
        let host = Settings {
            stream: StreamSettings {
                nvenc: NvencOptions {
                    preset: Some(5),
                    spatial_aq: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let device: DeviceProfile = serde_json::from_value(serde_json::json!({
            "windows_encoder": "NVENC", "nvenc": {"vbv_increase": 12},
            "nvenc_input": "bgra", "nvenc_nv12": "shader"
        }))?;
        let effective = host.for_device(&device);
        assert_eq!(effective.stream.windows_encoder, "NVENC");
        assert_eq!(
            effective.stream.nvenc,
            NvencOptions {
                vbv_increase: 12,
                ..Default::default()
            }
        );
        assert_eq!(effective.nvenc_input, NvencInput::Bgra);
        assert_eq!(effective.nvenc_nv12, NvencNv12::Shader);
        Ok(())
    }

    #[test]
    fn device_extension_overrides_change_mask_both_ways() {
        use rustyshine_protocol::extensions::{ADAPTIVE_BITRATE, BINARY_CLIPBOARD, CLIPBOARD};
        let mut host = Settings::default();
        let mut device = DeviceProfile {
            clipboard: Some(true),
            adaptive_bitrate: Some(false),
            ..Default::default()
        };
        let mask = host.for_device(&device).extensions.mask();
        assert_eq!(mask & ADAPTIVE_BITRATE, 0);
        if cfg!(windows) {
            assert_eq!(
                mask & (CLIPBOARD | BINARY_CLIPBOARD),
                CLIPBOARD | BINARY_CLIPBOARD
            );
            assert_eq!(
                host.extensions.mask() & (CLIPBOARD | BINARY_CLIPBOARD),
                BINARY_CLIPBOARD
            );
        }
        host.extensions.clipboard = true;
        host.extensions.adaptive_bitrate = false;
        device.clipboard = Some(false);
        device.adaptive_bitrate = Some(true);
        let effective = host.for_device(&device).extensions;
        assert!(!effective.clipboard && effective.adaptive_bitrate);
        assert_eq!(effective.mask() & (CLIPBOARD | BINARY_CLIPBOARD), 0);
        if cfg!(windows) {
            assert_ne!(effective.mask() & ADAPTIVE_BITRATE, 0);
        }
    }

    #[test]
    fn device_microphone_empty_string_disables_microphone() {
        let mut host = Settings::default();
        host.extensions.microphone_output = "speakers".into();
        let device = DeviceProfile {
            microphone_output: Some(String::new()),
            ..Default::default()
        };
        let extensions = host.for_device(&device).extensions;
        assert!(extensions.microphone_output.is_empty());
        assert_eq!(
            extensions.mask() & rustyshine_protocol::extensions::MICROPHONE,
            0
        );
    }

    #[test]
    fn legacy_devices_json_loads_without_new_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("devices.json");
        fs::write(
            &path,
            br#"{"legacy":{"name":"TV","bitrate_limit_mbps":24}}"#,
        )?;
        let profile = load_profiles(&path)?.for_session("legacy")?;
        assert_eq!(
            profile,
            DeviceProfile {
                name: "TV".into(),
                bitrate_limit_mbps: Some(24),
                ..Default::default()
            }
        );
        Ok(())
    }

    #[test]
    fn unset_overrides_are_not_serialized() -> Result<()> {
        let json = serde_json::to_value(DeviceProfile::default())?;
        for field in [
            "windows_encoder",
            "nvenc",
            "nvenc_input",
            "nvenc_nv12",
            "adaptive_bitrate",
            "clipboard",
            "microphone_output",
        ] {
            assert!(json.get(field).is_none(), "unexpected field {field}");
        }
        Ok(())
    }

    #[test]
    fn invalid_device_preset_is_reported_for_that_device_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("devices.json");
        fs::write(&path, br#"{"bad":{"nvenc":{"preset":8}},"bad_type":{"nvenc_input":"p010"},"ok":{"nvenc":{"preset":3}}}"#)?;
        let mut profiles = load_profiles(&path)?;
        assert!(profiles.errors["bad"].contains("P1"));
        assert!(profiles.for_session("bad").is_err());
        assert!(profiles.for_session("bad_type").is_err());
        let mut ok = profiles.for_session("ok")?;
        assert_eq!(ok.nvenc.unwrap().preset, Some(3));
        ok.name = "MacBook".into();
        profiles.insert("ok".into(), ok)?;
        save_json(&path, &profiles)?;
        assert_eq!(load_profiles(&path)?, profiles);
        Ok(())
    }

    #[test]
    fn stream_sections_merge_and_legacy_devices_inherit() -> Result<()> {
        use serde_json::json;
        let host = StreamSettings::default()
            .updated(json!({"keyboard":false,"fec_percent":33}))?
            .updated(json!({"bitrate_limit_mbps":18}))?;
        let mut device: DeviceProfile = serde_json::from_value(json!({"name":"Old client"}))?;
        assert_eq!(host.for_device(&device), host);
        device.fec_percent = Some(0);
        device.keyboard = Some(true);
        let effective = host.for_device(&device);
        assert_eq!(effective.fec_percent, 0);
        assert_eq!(effective.bitrate_limit_mbps, 18);
        assert!(effective.allows(&InputEvent::KeyDown { keycode: 42 }));
        assert!(!host.allows(&InputEvent::KeyDown { keycode: 42 }));
        assert!(host.updated(json!({"fec_percent":101})).is_err());
        assert!(host.updated(json!({"unknown":true})).is_err());
        Ok(())
    }

    #[test]
    fn nvenc_input_is_optional_and_survives_other_stream_edits() -> Result<()> {
        use serde_json::json;

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            br#"{"display":"","games":[],"stream":{"nvenc":{"preset":3}}}"#,
        )?;
        let mut settings = Settings::load(&path)?;
        assert_eq!(settings.nvenc_input, NvencInput::Nv12);
        assert!(
            serde_json::to_value(&settings)?
                .get("nvenc_input")
                .is_none()
        );

        settings.apply_stream_patch(json!({"nvenc_input":"bgra"}))?;
        settings.apply_stream_patch(json!({"fec_percent":33}))?;
        assert!(
            settings
                .apply_stream_patch(json!({"nvenc_input":"p010"}))
                .is_err()
        );
        assert!(
            settings
                .apply_stream_patch(json!({"nvenc_input":"nv12","fec_percent":101}))
                .is_err()
        );
        save_json(&path, &settings)?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(saved["nvenc_input"], "bgra");
        assert!(saved["stream"].get("nvenc_input").is_none());
        let mut settings = Settings::load(&path)?;
        assert_eq!(settings.nvenc_input, NvencInput::Bgra);
        assert_eq!(settings.stream.nvenc.preset, Some(3));
        assert_eq!(settings.stream.fec_percent, 33);
        settings.apply_stream_patch(json!({"nvenc_input":"nv12"}))?;
        assert_eq!(settings.nvenc_input, NvencInput::Nv12);
        Ok(())
    }

    #[test]
    fn nvenc_nv12_path_is_optional_and_validated() -> Result<()> {
        use serde_json::json;

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        fs::write(&path, br#"{"display":"","games":[]}"#)?;
        let mut settings = Settings::load(&path)?;
        assert_eq!(settings.nvenc_nv12, NvencNv12::VideoProcessor);
        assert!(serde_json::to_value(&settings)?.get("nvenc_nv12").is_none());

        settings.apply_stream_patch(json!({"nvenc_nv12":"shader"}))?;
        assert!(
            settings
                .apply_stream_patch(json!({"nvenc_nv12":"compute"}))
                .is_err()
        );
        assert!(
            settings
                .apply_stream_patch(json!({"nvenc_nv12":"video-processor","fec_percent":101}))
                .is_err()
        );
        assert_eq!(settings.nvenc_nv12, NvencNv12::Shader);
        save_json(&path, &settings)?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(saved["nvenc_nv12"], "shader");
        let mut settings = Settings::load(&path)?;
        assert_eq!(settings.nvenc_nv12, NvencNv12::Shader);
        settings.apply_stream_patch(json!({"nvenc_nv12":"async-video-processor"}))?;
        assert_eq!(settings.nvenc_nv12, NvencNv12::AsyncVideoProcessor);
        Ok(())
    }

    #[test]
    fn new_executable_and_working_directory_must_exist() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let game = Game {
            name: "Game".into(),
            executable: dir.path().join("game.exe"),
            working_directory: Some(dir.path().join("missing")),
            ..Default::default()
        };
        let mut settings = Settings::default();
        assert!(settings.edit_game(None, game.clone()).is_err());
        fs::write(&game.executable, [])?;
        assert!(settings.edit_game(None, game).is_err());
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn a_new_command_around_a_game_starts_a_program_that_is_there() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let tool = dir.path().join("tool.exe");
        let game = Game {
            name: "Game".into(),
            executable: dir.path().join("game.exe"),
            ..Default::default()
        };
        for file in [&tool, &game.executable] {
            fs::write(file, [])?;
        }
        let with = |before: &[String], after: &[String]| Game {
            before: before.to_vec(),
            after: after.to_vec(),
            ..game.clone()
        };
        let line = format!("{} on", tool.display());
        let mut settings = Settings::default();
        for refused in ["tool.exe on", "nothing-of-this-name", "cmd /c a\nb"] {
            let refused = [refused.to_owned()];
            assert!(settings.edit_game(None, with(&refused, &[])).is_err());
            assert!(settings.edit_game(None, with(&[], &refused)).is_err());
        }
        let many = vec!["cmd /c exit 0".to_owned(); GAME_COMMANDS + 1];
        assert!(settings.edit_game(None, with(&many, &[])).is_err());
        assert!(settings.edit_game(None, with(&[], &many[1..])).is_ok());
        settings.games.clear();
        let saved = with(std::slice::from_ref(&line), &many[..1]);
        settings.edit_game(None, saved.clone())?;
        // A tool that went away does not get in the way of other changes to the game.
        fs::remove_file(&tool)?;
        let mut renamed = saved.clone();
        renamed.name = "Renamed".into();
        settings.edit_game(Some(&saved), renamed)?;
        assert!(settings.edit_game(None, saved).is_err());
        Ok(())
    }
}
