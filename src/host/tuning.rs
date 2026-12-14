//! Presets for the panel's simple mode and the host's recommendation.
//!
//! A preset is a set of values for fields that already exist in `settings.json`
//! and `devices.json`. Nothing new is stored: the panel derives which preset is
//! active by comparing values. A manual edit therefore turns the label into
//! "custom" by itself, and an older host reads the files unchanged.
use crate::platform::hardware::{EncoderKind, HardwareReport, LinkKind, host_link};
use crate::settings::{DeviceProfile, Settings};
use rustyshine_protocol::seam::{
    AmfOptions, AmfQuality, NvencInput, NvencNv12, NvencOptions, PassMode,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    Games,
    Balance,
    Quality,
    Text,
    Wifi,
}

const ORDER: [PresetId; 5] = [
    PresetId::Games,
    PresetId::Balance,
    PresetId::Quality,
    PresetId::Text,
    PresetId::Wifi,
];

/// The fields a preset owns. Input permissions, audio, displays, clipboard and
/// the encoder choice stay as the owner set them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TuningFields {
    pub bitrate_limit_mbps: u16,
    pub fec_percent: u8,
    pub adaptive_bitrate: bool,
    pub nvenc: NvencOptions,
    pub nvenc_input: NvencInput,
    pub nvenc_nv12: NvencNv12,
    #[serde(default)]
    pub amf: AmfOptions,
}

impl TuningFields {
    pub fn of(settings: &Settings) -> Self {
        Self {
            bitrate_limit_mbps: settings.stream.bitrate_limit_mbps,
            fec_percent: settings.stream.fec_percent,
            adaptive_bitrate: settings.extensions.adaptive_bitrate,
            nvenc: settings.stream.nvenc,
            nvenc_input: settings.nvenc_input,
            nvenc_nv12: settings.nvenc_nv12,
            amf: settings.amf,
        }
    }
    /// What a device actually streams with: its overrides over the host values.
    pub fn for_device(host: &Settings, device: &DeviceProfile) -> Self {
        let host = Self::of(host);
        Self {
            bitrate_limit_mbps: device.bitrate_limit_mbps.unwrap_or(host.bitrate_limit_mbps),
            fec_percent: device.fec_percent.unwrap_or(host.fec_percent),
            adaptive_bitrate: device.adaptive_bitrate.unwrap_or(host.adaptive_bitrate),
            nvenc: device.nvenc.unwrap_or(host.nvenc),
            nvenc_input: device.nvenc_input.unwrap_or(host.nvenc_input),
            nvenc_nv12: device.nvenc_nv12.unwrap_or(host.nvenc_nv12),
            amf: device.amf.unwrap_or(host.amf),
        }
    }
    /// P3 is the default when no preset is stored.
    fn preset(&self) -> u8 {
        self.nvenc.preset.unwrap_or(3)
    }
    /// Whether two sets of values stream the same way on a host of this family: the
    /// fields of an encoder the host does not use are not compared.
    fn same(&self, other: &Self, family: Family) -> bool {
        let base = self.bitrate_limit_mbps == other.bitrate_limit_mbps
            && self.fec_percent == other.fec_percent
            && self.adaptive_bitrate == other.adaptive_bitrate;
        base && match family {
            Family::Nvenc => {
                self.preset() == other.preset()
                    && self.nvenc.passes == other.nvenc.passes
                    && self.nvenc.spatial_aq == other.nvenc.spatial_aq
                    && self.nvenc.vbv_increase == other.nvenc.vbv_increase
                    && self.nvenc_input == other.nvenc_input
                    && self.nvenc_nv12 == other.nvenc_nv12
            }
            Family::Amf => self.amf == other.amf,
            Family::Other => true,
        }
    }
}

/// Whose encoder choices the presets of a host write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Nvenc,
    Amf,
    /// Quick Sync, the encoders of macOS and Linux, or none: nothing to tune.
    Other,
}

impl Default for TuningFields {
    fn default() -> Self {
        Self::of(&Settings::default())
    }
}

/// A Russian template with named arguments. The panel translates the template
/// and substitutes `{name}`, as it does for its own strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Text {
    pub text: &'static str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<&'static str, String>,
}

impl Text {
    fn plain(text: &'static str) -> Self {
        Self {
            text,
            args: BTreeMap::new(),
        }
    }
    fn with(text: &'static str, args: &[(&'static str, String)]) -> Self {
        Self {
            text,
            args: args.iter().cloned().collect(),
        }
    }
}

/// What the encoder test concluded, reduced to the choices presets need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestSummary {
    /// p95 of HEVC 1440p120 at P3, the target mode, in microseconds.
    pub p3_p95_us: Option<u32>,
    /// A faster preset for games when P3 does not fit comfortably.
    pub games: Option<(u8, NvencNv12)>,
    /// The highest quality that still fits half the frame budget.
    pub quality: Option<QualityChoice>,
    /// The same for AMD AMF: its quality preset and adaptive quantization.
    #[serde(default)]
    pub amf_quality: Option<AmfOptions>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityChoice {
    pub preset: u8,
    pub passes: PassMode,
    pub spatial_aq: bool,
    pub vbv_increase: u16,
}

/// The 1440p120 frame budget the presets are measured against.
pub const FRAME_BUDGET_US: u32 = 8_333;

#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub os: String,
    pub encoders: Vec<String>,
    pub windows_encoder: String,
    pub nvenc_bgra: bool,
    /// The fastest physical display: name and refresh rate.
    pub max_display: Option<(String, u32)>,
    /// The link Moonlight reaches the host through.
    pub host_link: Option<(LinkKind, Option<u64>)>,
    pub test: Option<TestSummary>,
}

impl Inputs {
    pub fn new(
        capabilities: &crate::platform::Capabilities,
        settings: &Settings,
        report: Option<&HardwareReport>,
        test: Option<TestSummary>,
    ) -> Self {
        let max_display = report.and_then(|r| {
            r.displays
                .iter()
                .filter(|d| !d.virtual_display)
                .max_by_key(|d| d.max_hz)
                .filter(|d| d.max_hz > 0)
                .map(|d| (display_name(&d.name), d.max_hz))
        });
        Self {
            os: capabilities.os.clone(),
            encoders: capabilities.encoders.clone(),
            windows_encoder: settings.stream.windows_encoder.clone(),
            nvenc_bgra: capabilities.nvenc_bgra,
            max_display,
            host_link: report
                .and_then(host_link)
                .map(|link| (link.kind, link.link_mbps)),
            test,
        }
    }
    /// The encoder streams of this host run on: the one the setting names, or the
    /// one the host picks itself when the choice is left to it. Its settings are
    /// the only ones that take effect.
    pub fn family(&self) -> Family {
        if self.os != "Windows" {
            return Family::Other;
        }
        let has = |kind: EncoderKind| self.encoders.iter().any(|e| e == kind.name());
        match EncoderKind::from_name(&self.windows_encoder) {
            Some(EncoderKind::Nvenc) if has(EncoderKind::Nvenc) => Family::Nvenc,
            Some(EncoderKind::Amf) if has(EncoderKind::Amf) => Family::Amf,
            Some(_) => Family::Other,
            // Left to the host, which prefers the discrete card.
            None if has(EncoderKind::Nvenc) => Family::Nvenc,
            None if has(EncoderKind::Amf) => Family::Amf,
            None => Family::Other,
        }
    }
}

/// "DELL S2721DGF (\\.\DISPLAY1)" reads better without the device path.
fn display_name(name: &str) -> String {
    match name.rsplit_once(" (\\\\.\\") {
        Some((label, _)) => label.to_owned(),
        None => name.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Host,
    Device,
}

#[derive(Clone, Debug, Serialize)]
pub struct Preset {
    pub id: PresetId,
    pub name: &'static str,
    pub summary: &'static str,
    pub fields: TuningFields,
    /// The NVENC fields belong to the preset only on an NVENC host.
    pub nvenc: bool,
    /// The AMF fields belong to the preset only on an AMF host.
    pub amf: bool,
    /// Device scope: turn on idle saving as well.
    pub desktop_idle: bool,
    pub available: bool,
    pub unavailable_reason: Option<&'static str>,
    /// Values derived from the encoder test rather than the defaults.
    pub measured: bool,
    pub notes: Vec<Text>,
}

fn wifi_ceiling(link: Option<(LinkKind, Option<u64>)>) -> u16 {
    match link {
        Some((LinkKind::Wifi, Some(mbps))) => {
            let tenth = (mbps / 10) as u16;
            ((tenth + 2) / 5 * 5).clamp(20, 60)
        }
        _ => 40,
    }
}

/// Which encoder a preset needs to mean anything.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Needs {
    /// Works with any encoder: it changes the network side only.
    Nothing,
    /// An encoder the host can tune: NVENC or AMF.
    Tunable,
    /// The NVENC paths no other encoder has.
    Nvenc,
}

pub fn catalog(inputs: &Inputs, scope: Scope) -> Vec<Preset> {
    let family = inputs.family();
    let (nvenc, amf) = (family == Family::Nvenc, family == Family::Amf);
    let base = TuningFields::default();
    let test = inputs.test;
    ORDER
        .into_iter()
        .map(|id| {
            let mut fields = base;
            let mut notes = Vec::new();
            let mut measured = false;
            let mut desktop_idle = false;
            let (name, summary, needs) = match id {
                PresetId::Balance => (
                    "Баланс",
                    "Настройки по умолчанию: битрейт выбирает клиент, кодировщик работает в обычном режиме.",
                    Needs::Nothing,
                ),
                PresetId::Games => {
                    fields.nvenc_nv12 = NvencNv12::Shader;
                    fields.amf.quality = Some(AmfQuality::Speed);
                    if let Some((preset, path)) = test.and_then(|t| t.games) {
                        fields.nvenc.preset = Some(preset);
                        fields.nvenc_nv12 = path;
                        measured = true;
                    }
                    (
                        "Игры",
                        if amf {
                            "Самый быстрый режим кодировщика AMD: на кадр уходит меньше всего времени."
                        } else {
                            "Самая быстрая подготовка кадра: NV12 готовит шейдер, кодирование идёт параллельно с захватом."
                        },
                        Needs::Tunable,
                    )
                }
                PresetId::Quality => {
                    let choice = test.and_then(|t| t.quality).unwrap_or(QualityChoice {
                        preset: 4,
                        passes: PassMode::Auto,
                        spatial_aq: true,
                        vbv_increase: 50,
                    });
                    fields.nvenc = NvencOptions {
                        preset: Some(choice.preset),
                        passes: choice.passes,
                        spatial_aq: Some(choice.spatial_aq),
                        vbv_increase: choice.vbv_increase,
                    };
                    fields.nvenc_nv12 = NvencNv12::AsyncVideoProcessor;
                    fields.amf = test.and_then(|t| t.amf_quality).unwrap_or(AmfOptions {
                        quality: Some(AmfQuality::Quality),
                        vbaq: Some(true),
                    });
                    measured = test.is_some_and(|t| {
                        if amf {
                            t.amf_quality.is_some()
                        } else {
                            t.quality.is_some()
                        }
                    });
                    if !amf {
                        notes.push(Text::plain(
                            "Цвет 4:4:4 недоступен: он работает только на пресете P3.",
                        ));
                    }
                    (
                        "Качество",
                        if amf {
                            "Тщательный режим кодировщика AMD и адаптивное квантование: чище картинка при том же битрейте, больше времени на кадр."
                        } else {
                            "Более тщательное кодирование и адаптивное квантование: чище картинка при том же битрейте, чуть больше задержка."
                        },
                        Needs::Tunable,
                    )
                }
                PresetId::Text => {
                    fields.nvenc_input = NvencInput::Bgra;
                    fields.nvenc_nv12 = NvencNv12::Shader;
                    desktop_idle = scope == Scope::Device;
                    notes.push(Text::plain(
                        "Чёткий текст в 4:4:4 включается, если клиент запросит HEVC 4:4:4.",
                    ));
                    (
                        "Текст и работа",
                        "Кадры без перевода в NV12: резкий текст и интерфейс. Подходит для работы за рабочим столом.",
                        Needs::Nvenc,
                    )
                }
                PresetId::Wifi => {
                    fields.bitrate_limit_mbps = wifi_ceiling(inputs.host_link);
                    fields.fec_percent = 40;
                    notes.push(Text::plain(
                        "Подстройка битрейта на лету работает с клиентом Rustylight.",
                    ));
                    (
                        "Wi‑Fi",
                        "Потолок битрейта и больше коррекции ошибок: поток переживает помехи и потери пакетов.",
                        Needs::Nothing,
                    )
                }
            };
            let too_slow = test
                .and_then(|t| t.p3_p95_us)
                .is_some_and(|p95| p95 > FRAME_BUDGET_US);
            // The test climbed AMD's quality modes and none left room in the frame.
            let no_amf_quality = amf && test.is_some_and(|t| t.amf_quality.is_none());
            let unavailable_reason = match needs {
                Needs::Nvenc if !nvenc => Some("Нужен кодировщик NVIDIA NVENC"),
                Needs::Tunable if !(nvenc || amf) => {
                    Some("Нужен кодировщик NVIDIA NVENC или AMD AMF")
                }
                _ if id == PresetId::Text && !inputs.nvenc_bgra => {
                    Some("Драйвер не поддерживает вход BGRA для NVENC")
                }
                _ if id == PresetId::Quality && no_amf_quality => {
                    Some("Режимы качества кодировщика AMD не укладываются в кадр на этой видеокарте")
                }
                _ if id == PresetId::Quality && too_slow => {
                    Some("Кодировщик не укладывается в кадр даже на P3")
                }
                _ => None,
            };
            Preset {
                id,
                name,
                summary,
                fields,
                nvenc,
                amf,
                desktop_idle,
                available: unavailable_reason.is_none(),
                unavailable_reason,
                measured,
                notes,
            }
        })
        .collect()
}

impl Preset {
    /// The encoder whose fields this preset writes.
    fn family(&self) -> Family {
        match (self.nvenc, self.amf) {
            (true, _) => Family::Nvenc,
            (_, true) => Family::Amf,
            _ => Family::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Current {
    pub id: PresetId,
    /// False when the values only resemble the preset ("Качество · изменено").
    pub exact: bool,
}

pub fn detect(fields: &TuningFields, catalog: &[Preset]) -> Option<Current> {
    let available = || catalog.iter().filter(|p| p.available);
    if let Some(preset) = available().find(|p| p.fields.same(fields, p.family())) {
        return Some(Current {
            id: preset.id,
            exact: true,
        });
    }
    // What the values resemble, by the encoder the host streams on.
    let (thorough, fast) = match catalog.first().map_or(Family::Other, Preset::family) {
        Family::Nvenc => (
            fields.nvenc.spatial_aq == Some(true) || fields.preset() >= 4,
            matches!(
                fields.nvenc_nv12,
                NvencNv12::Shader | NvencNv12::AsyncVideoProcessor
            ) && fields.preset() <= 3,
        ),
        Family::Amf => (
            fields.amf.quality == Some(AmfQuality::Quality) || fields.amf.vbaq == Some(true),
            fields.amf.quality == Some(AmfQuality::Speed),
        ),
        Family::Other => (false, false),
    };
    let nvenc = catalog.first().is_some_and(|p| p.nvenc);
    let nearest = if nvenc && fields.nvenc_input == NvencInput::Bgra {
        Some(PresetId::Text)
    } else if fields.fec_percent >= 30 && fields.bitrate_limit_mbps > 0 {
        Some(PresetId::Wifi)
    } else if thorough {
        Some(PresetId::Quality)
    } else if fast {
        Some(PresetId::Games)
    } else {
        None
    };
    nearest
        .filter(|id| available().any(|p| p.id == *id))
        .map(|id| Current { id, exact: false })
}

pub fn recommend(inputs: &Inputs, catalog: &[Preset]) -> (PresetId, Vec<Text>) {
    let available = |id| catalog.iter().any(|p| p.id == id && p.available);
    if inputs.encoders.is_empty() {
        return (
            PresetId::Balance,
            vec![Text::plain(
                "Аппаратный кодировщик не найден: кодирование идёт программно.",
            )],
        );
    }
    if let Some((LinkKind::Wifi, speed)) = inputs.host_link {
        let reason = match speed {
            Some(mbps) => Text::with(
                "Компьютер подключён по Wi‑Fi ({speed} Мбит/с).",
                &[("speed", mbps.to_string())],
            ),
            None => Text::plain("Компьютер подключён по Wi‑Fi."),
        };
        return (PresetId::Wifi, vec![reason]);
    }
    if inputs.family() == Family::Other {
        return (
            PresetId::Balance,
            vec![Text::with(
                "Кодировщик {encoder}: настройки NVENC к нему не относятся.",
                &[("encoder", inputs.encoders.join(", "))],
            )],
        );
    }
    let mut reasons = Vec::new();
    if let Some(p95) = inputs.test.and_then(|t| t.p3_p95_us) {
        let budget = FRAME_BUDGET_US;
        if p95 * 4 > budget * 3 && available(PresetId::Games) {
            return (
                PresetId::Games,
                vec![Text::with(
                    "Кодирование 1440p120 занимает {p95} мс из {budget} мс на кадр.",
                    &[("p95", ms(p95)), ("budget", ms(budget))],
                )],
            );
        }
        reasons.push(Text::with(
            "Кодирование 1440p120 занимает {p95} мс из {budget} мс на кадр.",
            &[("p95", ms(p95)), ("budget", ms(budget))],
        ));
    }
    if let Some((display, hz)) = &inputs.max_display
        && *hz >= 100
        && available(PresetId::Games)
    {
        reasons.insert(
            0,
            Text::with(
                "Экран {display} работает на {hz} Гц: для игр важна каждая миллисекунда.",
                &[("display", display.clone()), ("hz", hz.to_string())],
            ),
        );
        return (PresetId::Games, reasons);
    }
    reasons.insert(
        0,
        Text::plain("Обычный монитор и проводная сеть: настройки по умолчанию подходят."),
    );
    (PresetId::Balance, reasons)
}

fn ms(us: u32) -> String {
    format!("{:.1}", f64::from(us) / 1000.0).replace('.', ",")
}

pub fn find(catalog: &[Preset], id: PresetId) -> anyhow::Result<&Preset> {
    let preset = catalog
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown preset"))?;
    anyhow::ensure!(
        preset.available,
        preset
            .unavailable_reason
            .unwrap_or("The preset is unavailable")
    );
    Ok(preset)
}

pub fn apply_host(settings: &mut Settings, preset: &Preset) {
    let f = preset.fields;
    settings.stream.bitrate_limit_mbps = f.bitrate_limit_mbps;
    settings.stream.fec_percent = f.fec_percent;
    settings.extensions.adaptive_bitrate = f.adaptive_bitrate;
    if preset.nvenc {
        settings.stream.nvenc = f.nvenc;
        settings.nvenc_input = f.nvenc_input;
        settings.nvenc_nv12 = f.nvenc_nv12;
    }
    if preset.amf {
        settings.amf = f.amf;
    }
}

/// A device either follows the host or pins a preset as its own overrides.
pub fn apply_device(old: &DeviceProfile, preset: Option<&Preset>) -> DeviceProfile {
    let mut next = old.clone();
    match preset {
        None => {
            next.bitrate_limit_mbps = None;
            next.fec_percent = None;
            next.adaptive_bitrate = None;
            next.nvenc = None;
            next.nvenc_input = None;
            next.nvenc_nv12 = None;
            next.amf = None;
        }
        Some(preset) => {
            let f = preset.fields;
            next.bitrate_limit_mbps = Some(f.bitrate_limit_mbps);
            next.fec_percent = Some(f.fec_percent);
            next.adaptive_bitrate = Some(f.adaptive_bitrate);
            if preset.nvenc {
                next.nvenc = Some(f.nvenc);
                next.nvenc_input = Some(f.nvenc_input);
                next.nvenc_nv12 = Some(f.nvenc_nv12);
            }
            if preset.amf {
                next.amf = Some(f.amf);
            }
            if preset.desktop_idle {
                next.desktop_idle = true;
            }
        }
    }
    next
}

/// Whether a device sets any of the fields presets own.
pub fn device_pins(profile: &DeviceProfile) -> bool {
    profile.bitrate_limit_mbps.is_some()
        || profile.fec_percent.is_some()
        || profile.adaptive_bitrate.is_some()
        || profile.nvenc.is_some()
        || profile.nvenc_input.is_some()
        || profile.nvenc_nv12.is_some()
        || profile.amf.is_some()
}

/// The `tuning` part of `/state`.
pub fn view(
    inputs: &Inputs,
    settings: &Settings,
    devices: &BTreeMap<String, DeviceProfile>,
) -> serde_json::Value {
    let host = catalog(inputs, Scope::Host);
    let device = catalog(inputs, Scope::Device);
    let fields = TuningFields::of(settings);
    let (recommended, reasons) = recommend(inputs, &host);
    let devices: BTreeMap<_, _> = devices
        .iter()
        .map(|(fp, profile)| {
            let effective = TuningFields::for_device(settings, profile);
            let current = if device_pins(profile) {
                serde_json::to_value(detect(&effective, &device)).unwrap_or_default()
            } else {
                serde_json::json!("inherit")
            };
            (
                fp.clone(),
                serde_json::json!({"current": current, "fields": effective}),
            )
        })
        .collect();
    serde_json::json!({
        "presets": host,
        "device_presets": device,
        "measured": inputs.test.is_some(),
        "host": {
            "current": detect(&fields, &host),
            "recommended": recommended,
            "reasons": reasons,
            "fields": fields,
        },
        "devices": devices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::hardware::{MonitorInfo, NetworkAdapter};

    fn nvidia() -> Inputs {
        Inputs {
            os: "Windows".into(),
            encoders: vec!["NVENC".into()],
            windows_encoder: "auto".into(),
            nvenc_bgra: true,
            ..Default::default()
        }
    }
    fn amd() -> Inputs {
        Inputs {
            encoders: vec!["AMF".into()],
            ..nvidia()
        }
    }
    fn fixtures() -> Vec<Inputs> {
        vec![
            nvidia(),
            Inputs {
                nvenc_bgra: false,
                ..nvidia()
            },
            amd(),
            Inputs {
                encoders: vec!["Quick Sync".into()],
                ..nvidia()
            },
            Inputs {
                encoders: vec![],
                ..nvidia()
            },
            Inputs {
                os: "macOS".into(),
                encoders: vec!["VideoToolbox".into()],
                ..nvidia()
            },
            Inputs {
                windows_encoder: "AMF".into(),
                encoders: vec!["NVENC".into(), "AMF".into()],
                ..nvidia()
            },
            Inputs {
                test: Some(TestSummary {
                    p3_p95_us: Some(2_100),
                    games: Some((1, NvencNv12::AsyncVideoProcessor)),
                    quality: Some(QualityChoice {
                        preset: 6,
                        passes: PassMode::Quarter,
                        spatial_aq: true,
                        vbv_increase: 100,
                    }),
                    amf_quality: None,
                }),
                host_link: Some((LinkKind::Wifi, Some(866))),
                ..nvidia()
            },
            Inputs {
                test: Some(TestSummary {
                    p3_p95_us: Some(3_000),
                    amf_quality: Some(AmfOptions {
                        quality: Some(AmfQuality::Balanced),
                        vbaq: Some(true),
                    }),
                    ..Default::default()
                }),
                ..amd()
            },
        ]
    }

    #[test]
    fn a_fresh_install_reads_as_balance() {
        for inputs in [nvidia(), amd()] {
            let host = catalog(&inputs, Scope::Host);
            assert_eq!(
                detect(&TuningFields::of(&Settings::default()), &host),
                Some(Current {
                    id: PresetId::Balance,
                    exact: true
                })
            );
        }
    }

    #[test]
    fn every_available_preset_validates_and_is_detected_after_applying() {
        for inputs in fixtures() {
            for scope in [Scope::Host, Scope::Device] {
                let presets = catalog(&inputs, scope);
                for preset in presets.iter().filter(|p| p.available) {
                    let mut settings = Settings::default();
                    apply_host(&mut settings, preset);
                    settings.stream.validate().unwrap();
                    assert_eq!(
                        detect(&TuningFields::of(&settings), &presets).map(|c| c.id),
                        Some(preset.id),
                        "{:?} on {:?}",
                        preset.id,
                        inputs.encoders
                    );
                    let device = apply_device(&DeviceProfile::default(), Some(preset));
                    let mut profiles = crate::settings::Profiles::default();
                    profiles.insert("fp".into(), device.clone()).unwrap();
                    let json = serde_json::to_string(&profiles.devices).unwrap();
                    let back: BTreeMap<String, DeviceProfile> =
                        serde_json::from_str(&json).unwrap();
                    assert_eq!(back["fp"], device);
                    assert_eq!(
                        detect(
                            &TuningFields::for_device(&Settings::default(), &device),
                            &presets
                        )
                        .map(|c| c.id),
                        Some(preset.id)
                    );
                }
            }
        }
    }

    #[test]
    fn available_presets_differ_from_each_other() {
        for inputs in fixtures() {
            for scope in [Scope::Host, Scope::Device] {
                let presets: Vec<_> = catalog(&inputs, scope)
                    .into_iter()
                    .filter(|p| p.available)
                    .collect();
                for (i, a) in presets.iter().enumerate() {
                    for b in &presets[i + 1..] {
                        assert!(
                            !a.fields.same(&b.fields, a.family()),
                            "{:?} and {:?} match on {:?}",
                            a.id,
                            b.id,
                            inputs.encoders
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bgra_and_the_nv12_shader_only_ever_run_at_p3() {
        // The encoder opens these paths only at P3 (stream_encoder.rs).
        for inputs in fixtures() {
            for preset in catalog(&inputs, Scope::Host) {
                let f = preset.fields;
                if f.nvenc_input == NvencInput::Bgra || f.nvenc_nv12 == NvencNv12::Shader {
                    assert_eq!(f.preset(), 3, "{:?}", preset.id);
                }
            }
        }
    }

    #[test]
    fn non_nvenc_hosts_keep_their_nvenc_values() {
        let presets = catalog(&amd(), Scope::Host);
        assert!(!presets.iter().any(|p| p.nvenc));
        let mut settings = Settings::default();
        settings.stream.nvenc.preset = Some(6);
        settings.nvenc_nv12 = NvencNv12::Shader;
        for id in [PresetId::Wifi, PresetId::Games, PresetId::Quality] {
            apply_host(&mut settings, find(&presets, id).unwrap());
            assert_eq!(settings.stream.nvenc.preset, Some(6));
            assert_eq!(settings.nvenc_nv12, NvencNv12::Shader);
        }
        assert_eq!(settings.stream.fec_percent, 20);
        // Only NVENC has the BGRA input the text preset is about.
        assert!(find(&presets, PresetId::Text).is_err());
        let intel = catalog(
            &Inputs {
                encoders: vec!["Quick Sync".into()],
                ..nvidia()
            },
            Scope::Host,
        );
        assert!(!intel.iter().any(|p| p.nvenc || p.amf));
        assert!(find(&intel, PresetId::Games).is_err());
        assert!(find(&intel, PresetId::Wifi).is_ok());
    }

    #[test]
    fn an_amd_host_tunes_amf_and_leaves_it_alone_elsewhere() {
        let presets = catalog(&amd(), Scope::Host);
        assert!(presets.iter().all(|p| p.amf));
        let mut settings = Settings::default();
        apply_host(&mut settings, find(&presets, PresetId::Games).unwrap());
        assert_eq!(settings.amf.quality, Some(AmfQuality::Speed));
        assert_eq!(settings.amf.vbaq, None);
        apply_host(&mut settings, find(&presets, PresetId::Quality).unwrap());
        assert_eq!(
            settings.amf,
            AmfOptions {
                quality: Some(AmfQuality::Quality),
                vbaq: Some(true)
            }
        );
        // A change by hand still reads as the nearest preset.
        settings.amf.vbaq = Some(false);
        assert_eq!(
            detect(&TuningFields::of(&settings), &presets),
            Some(Current {
                id: PresetId::Quality,
                exact: false
            })
        );
        apply_host(&mut settings, find(&presets, PresetId::Balance).unwrap());
        assert!(settings.amf.is_default());
        // An NVENC host does not touch what the owner set for AMF.
        let mut other = Settings {
            amf: AmfOptions {
                quality: Some(AmfQuality::Quality),
                vbaq: None,
            },
            ..Default::default()
        };
        let nvenc = catalog(&nvidia(), Scope::Host);
        apply_host(&mut other, find(&nvenc, PresetId::Games).unwrap());
        assert_eq!(other.amf.quality, Some(AmfQuality::Quality));
        // The encoder the setting names decides, and the discrete card wins a tie.
        let both = Inputs {
            encoders: vec!["NVENC".into(), "AMF".into()],
            ..nvidia()
        };
        assert_eq!(both.family(), Family::Nvenc);
        assert_eq!(
            Inputs {
                windows_encoder: "AMF".into(),
                ..both
            }
            .family(),
            Family::Amf
        );
    }

    #[test]
    fn a_measured_amd_host_gets_the_quality_it_can_afford() {
        let measured = fixtures().pop().unwrap();
        let presets = catalog(&measured, Scope::Host);
        let quality = find(&presets, PresetId::Quality).unwrap();
        assert!(quality.measured);
        assert_eq!(quality.fields.amf.quality, Some(AmfQuality::Balanced));
        // The integrated Radeon of the development PC, 2026-12-05: 1440p120 just fits
        // the frame in the driver's mode and no quality mode leaves room.
        let slow = Inputs {
            test: Some(TestSummary {
                p3_p95_us: Some(8_143),
                ..Default::default()
            }),
            ..amd()
        };
        let presets = catalog(&slow, Scope::Host);
        assert!(find(&presets, PresetId::Quality).is_err());
        assert!(find(&presets, PresetId::Games).is_ok());
        assert_eq!(recommend(&slow, &presets).0, PresetId::Games);
        // Without a test the preset is offered with its defaults.
        assert!(find(&catalog(&amd(), Scope::Host), PresetId::Quality).is_ok());
    }

    #[test]
    fn following_the_host_clears_only_the_preset_fields() {
        let device = DeviceProfile {
            name: "MacBook".into(),
            desktop_idle: true,
            clipboard: Some(true),
            windows_encoder: Some("NVENC".into()),
            ..apply_device(
                &DeviceProfile::default(),
                Some(find(&catalog(&nvidia(), Scope::Device), PresetId::Games).unwrap()),
            )
        };
        assert!(device_pins(&device));
        let back = apply_device(&device, None);
        assert!(!device_pins(&back));
        assert_eq!(back.name, "MacBook");
        assert!(back.desktop_idle);
        assert_eq!(back.clipboard, Some(true));
        assert_eq!(back.windows_encoder.as_deref(), Some("NVENC"));
    }

    #[test]
    fn manual_changes_read_as_a_modified_preset_or_custom() {
        let presets = catalog(&nvidia(), Scope::Host);
        let mut settings = Settings::default();
        apply_host(&mut settings, find(&presets, PresetId::Quality).unwrap());
        settings.stream.nvenc.vbv_increase = 200;
        assert_eq!(
            detect(&TuningFields::of(&settings), &presets),
            Some(Current {
                id: PresetId::Quality,
                exact: false
            })
        );
        let mut custom = Settings::default();
        custom.stream.fec_percent = 5;
        assert_eq!(detect(&TuningFields::of(&custom), &presets), None);
    }

    #[test]
    fn the_recommendation_follows_the_hardware() {
        let presets = |i: &Inputs| catalog(i, Scope::Host);
        let check = |inputs: Inputs, expected: PresetId| {
            let (id, reasons) = recommend(&inputs, &presets(&inputs));
            assert_eq!(id, expected, "{reasons:?}");
            assert!(!reasons.is_empty());
        };
        check(
            Inputs {
                encoders: vec![],
                ..nvidia()
            },
            PresetId::Balance,
        );
        check(
            Inputs {
                host_link: Some((LinkKind::Wifi, Some(433))),
                ..nvidia()
            },
            PresetId::Wifi,
        );
        check(amd(), PresetId::Balance);
        check(
            Inputs {
                max_display: Some(("DELL S2721DGF".into(), 165)),
                ..nvidia()
            },
            PresetId::Games,
        );
        check(
            Inputs {
                max_display: Some(("LG HDR 4K".into(), 60)),
                ..nvidia()
            },
            PresetId::Balance,
        );
        check(
            Inputs {
                max_display: Some(("LG HDR 4K".into(), 60)),
                test: Some(TestSummary {
                    p3_p95_us: Some(7_000),
                    ..Default::default()
                }),
                ..nvidia()
            },
            PresetId::Games,
        );
    }

    #[test]
    fn measured_values_replace_the_defaults() {
        // The measured NVENC host: the measured AMD one comes last.
        let inputs = fixtures().into_iter().rev().nth(1).unwrap();
        let presets = catalog(&inputs, Scope::Host);
        let games = find(&presets, PresetId::Games).unwrap();
        assert!(games.measured);
        assert_eq!(games.fields.nvenc.preset, Some(1));
        assert_eq!(games.fields.nvenc_nv12, NvencNv12::AsyncVideoProcessor);
        let quality = find(&presets, PresetId::Quality).unwrap();
        assert_eq!(quality.fields.nvenc.preset, Some(6));
        assert_eq!(quality.fields.nvenc.passes, PassMode::Quarter);
        assert_eq!(
            find(&presets, PresetId::Wifi)
                .unwrap()
                .fields
                .bitrate_limit_mbps,
            60
        );
    }

    #[test]
    fn wifi_ceiling_follows_the_host_link() {
        assert_eq!(wifi_ceiling(None), 40);
        assert_eq!(wifi_ceiling(Some((LinkKind::Ethernet, Some(1000)))), 40);
        assert_eq!(wifi_ceiling(Some((LinkKind::Wifi, Some(866)))), 60);
        assert_eq!(wifi_ceiling(Some((LinkKind::Wifi, Some(300)))), 30);
        assert_eq!(wifi_ceiling(Some((LinkKind::Wifi, Some(144)))), 20);
    }

    #[test]
    fn inputs_read_the_fastest_physical_display_and_the_bind_link() {
        let report = HardwareReport {
            displays: vec![
                MonitorInfo {
                    name: "DELL S2721DGF (\\\\.\\DISPLAY1)".into(),
                    max_hz: 165,
                    ..Default::default()
                },
                MonitorInfo {
                    name: "SudoVDA".into(),
                    max_hz: 240,
                    virtual_display: true,
                    ..Default::default()
                },
            ],
            network: vec![NetworkAdapter {
                kind: LinkKind::Ethernet,
                up: true,
                carries_bind: true,
                link_mbps: Some(2500),
                ..Default::default()
            }],
            ..Default::default()
        };
        let caps = crate::platform::Capabilities {
            os: "Windows".into(),
            encoders: vec!["NVENC".into()],
            ..Default::default()
        };
        let inputs = Inputs::new(&caps, &Settings::default(), Some(&report), None);
        assert_eq!(inputs.max_display, Some(("DELL S2721DGF".into(), 165)));
        assert_eq!(inputs.host_link, Some((LinkKind::Ethernet, Some(2500))));
    }

    #[test]
    fn every_text_the_host_sends_has_an_english_translation() {
        let english = crate::panel::catalog::english_by_russian();
        let mut texts = Vec::new();
        for inputs in fixtures() {
            for scope in [Scope::Host, Scope::Device] {
                for preset in catalog(&inputs, scope) {
                    texts.extend([preset.name, preset.summary]);
                    texts.extend(preset.unavailable_reason);
                    texts.extend(preset.notes.iter().map(|n| n.text));
                }
            }
            let host = catalog(&inputs, Scope::Host);
            texts.extend(recommend(&inputs, &host).1.iter().map(|r| r.text));
        }
        for inputs in [
            Inputs {
                host_link: Some((LinkKind::Wifi, None)),
                ..nvidia()
            },
            Inputs {
                max_display: Some(("X".into(), 144)),
                test: Some(TestSummary {
                    p3_p95_us: Some(2_000),
                    ..Default::default()
                }),
                ..nvidia()
            },
            Inputs {
                test: Some(TestSummary {
                    p3_p95_us: Some(7_000),
                    ..Default::default()
                }),
                ..nvidia()
            },
            Inputs {
                test: Some(TestSummary {
                    p3_p95_us: Some(9_000),
                    ..Default::default()
                }),
                ..nvidia()
            },
            // An AMD card whose test found no quality mode that fits the frame.
            Inputs {
                test: Some(TestSummary {
                    p3_p95_us: Some(8_000),
                    ..Default::default()
                }),
                ..amd()
            },
        ] {
            texts.extend(
                recommend(&inputs, &catalog(&inputs, Scope::Host))
                    .1
                    .iter()
                    .map(|r| r.text),
            );
            texts.extend(
                catalog(&inputs, Scope::Host)
                    .iter()
                    .filter_map(|p| p.unavailable_reason),
            );
        }
        texts.sort_unstable();
        texts.dedup();
        let missing: Vec<_> = texts
            .into_iter()
            .filter(|t| !english.contains_key(*t))
            .collect();
        assert!(
            missing.is_empty(),
            "Add to ui/src/shared/i18n (ru.json and the other catalogs): {missing:#?}"
        );
    }
}
