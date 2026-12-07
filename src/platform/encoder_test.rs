//! The offscreen encoder test behind the panel's "Проверить кодирование".
//!
//! A child process encodes a synthetic moving picture on the GPU, without
//! touching displays. This module holds what every OS shares: the step plan,
//! the results and what presets derive from them.
use super::hardware::EncoderKind;
use crate::host::tuning::{FRAME_BUDGET_US, QualityChoice, TestSummary};
use rustyshine_protocol::seam::{AmfOptions, AmfQuality, NvencNv12, PassMode, VideoFormat};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Bump when the plan or the scene changes, so stored results go stale.
pub const BENCH_VERSION: u32 = 1;
/// The whole test stays inside this, then stops planning new steps.
pub const BUDGET: Duration = Duration::from_secs(55);
/// Half the 1440p120 frame: the encoder leaves room for capture and send.
pub const COMFORTABLE_US: u32 = FRAME_BUDGET_US / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncodePath {
    /// The synchronous encoder with the video processor, timed back to back.
    Sync,
    /// The NV12 shader, submitted asynchronously at the stream's pace.
    Shader,
    /// The video processor with asynchronous submission, at the stream's pace.
    AsyncVideoProcessor,
    /// BGRA straight into NVENC, at the stream's pace.
    Bgra,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSpec {
    pub codec: VideoFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub preset: u8,
    pub passes: PassMode,
    /// Adaptive quantization: spatial AQ on NVENC, VBAQ on AMF.
    pub spatial_aq: bool,
    pub path: EncodePath,
    pub frames: u16,
    /// The quality preset of AMD AMF. None on every other encoder, and on AMF for
    /// the preset the driver picks itself; `preset` means nothing there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amf: Option<AmfQuality>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub spec: StepSpec,
    pub p50_us: u32,
    pub p95_us: u32,
    pub max_us: u32,
    pub fps: f32,
    pub mean_bytes: u32,
    /// The input the encoder really opened ("NV12", "NV12-shader", "BGRA"…).
    pub opened: String,
    pub error: Option<String>,
}

impl StepResult {
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.p95_us > 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterIdentity {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver: String,
}

impl AdapterIdentity {
    pub fn fingerprint(&self) -> String {
        let text = format!(
            "{}|{:04x}:{:04x}|{}|{BENCH_VERSION}",
            self.name, self.vendor_id, self.device_id, self.driver
        );
        let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        hex::encode(&digest.as_ref()[..12])
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TestOutcome {
    pub version: u32,
    pub adapter: AdapterIdentity,
    pub steps: Vec<StepResult>,
    /// Every planned stage ran before the time budget ended.
    pub complete: bool,
    pub duration_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TestCommand {
    Start,
    Cancel,
    Status,
}

/// Messages from the test process to the host, one per line of progress.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TestEvent {
    Started {
        adapter: AdapterIdentity,
        total: u16,
    },
    Step {
        done: u16,
        total: u16,
        label: String,
    },
    Result(StepResult),
    Finished(TestOutcome),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestState {
    #[default]
    Idle,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    pub done: u16,
    pub total: u16,
    pub label: String,
}

/// The live state of the test, as `/state.hardware_test` shows it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TestSnapshot {
    /// Changes with every run, so a finished outcome is stored once.
    pub run: u64,
    pub state: TestState,
    pub progress: Option<Progress>,
    pub elapsed_ms: u32,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TestOutcome>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlannerCaps {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    pub yuv444: bool,
    pub bgra: bool,
    pub asynchronous: bool,
    /// The encoder is AMD AMF: its ladder is the quality preset, not P1–P7.
    pub amf: bool,
}

const fn spec(codec: VideoFormat, width: u32, height: u32, fps: u32, preset: u8) -> StepSpec {
    let bitrate_kbps = match (codec, height, fps) {
        (VideoFormat::H264, 1080, 60) => 20_000,
        (VideoFormat::Av1, _, _) => 50_000,
        (_, 2160, _) => 80_000,
        _ => 62_000,
    };
    StepSpec {
        codec,
        width,
        height,
        fps,
        bitrate_kbps,
        preset,
        passes: PassMode::Auto,
        spatial_aq: false,
        path: EncodePath::Sync,
        frames: if fps >= 120 { 120 } else { 90 },
        amf: None,
    }
}

/// The target mode on AMD AMF, 1440p120 in its best codec, at a quality preset.
fn amf_target(codec: VideoFormat, quality: Option<AmfQuality>) -> StepSpec {
    StepSpec {
        amf: quality,
        ..spec(codec, 2560, 1440, 120, 3)
    }
}

/// The codec the AMF target mode is measured in.
fn amf_codec(hevc: bool) -> VideoFormat {
    if hevc {
        VideoFormat::Hevc
    } else {
        VideoFormat::H264
    }
}

const AMF_LADDER: [AmfQuality; 3] = [AmfQuality::Speed, AmfQuality::Balanced, AmfQuality::Quality];

/// The highest AMF quality preset whose encode fits half the frame.
fn amf_comfortable(done: &[StepResult], codec: VideoFormat) -> Option<AmfQuality> {
    AMF_LADDER.into_iter().rev().find(|quality| {
        done.iter().any(|r| {
            r.ok() && r.spec == amf_target(codec, Some(*quality)) && r.p95_us <= COMFORTABLE_US
        })
    })
}

/// The plan for AMD AMF: the target mode as the driver sets it up, then its three
/// quality presets and adaptive quantization, then the other modes.
fn amf_plan(caps: &PlannerCaps, done: &[StepResult]) -> Vec<StepSpec> {
    let codec = amf_codec(caps.hevc);
    let mut steps = vec![amf_target(codec, None)];
    if caps.h264 {
        steps.push(spec(VideoFormat::H264, 1920, 1080, 60, 3));
    }
    // Climbing stops at the first preset over budget.
    for (i, quality) in AMF_LADDER.into_iter().enumerate() {
        let previous_over = i > 0
            && done.iter().any(|r| {
                r.spec == amf_target(codec, Some(AMF_LADDER[i - 1]))
                    && (!r.ok() || r.p95_us > FRAME_BUDGET_US)
            });
        if previous_over {
            break;
        }
        steps.push(amf_target(codec, Some(quality)));
    }
    if let Some(quality) = amf_comfortable(done, codec) {
        steps.push(StepSpec {
            spatial_aq: true,
            ..amf_target(codec, Some(quality))
        });
    }
    steps.push(spec(codec, 3840, 2160, 60, 3));
    if caps.hevc && caps.h264 {
        steps.push(spec(VideoFormat::H264, 2560, 1440, 120, 3));
    }
    if caps.av1 {
        steps.push(spec(VideoFormat::Av1, 2560, 1440, 120, 3));
    }
    steps
}

/// The target mode, HEVC 1440p120, at a preset.
fn target(preset: u8) -> StepSpec {
    spec(VideoFormat::Hevc, 2560, 1440, 120, preset)
}

fn paced(mut step: StepSpec, path: EncodePath) -> StepSpec {
    step.path = path;
    step.frames = 240;
    step
}

/// The highest preset whose back-to-back encode fits half the frame.
pub fn comfortable_preset(done: &[StepResult]) -> Option<u8> {
    done.iter()
        .filter(|r| {
            r.ok()
                && r.spec.codec == VideoFormat::Hevc
                && r.spec.height == 1440
                && r.spec.path == EncodePath::Sync
                && r.spec.passes == PassMode::Auto
                && !r.spec.spatial_aq
                && r.p95_us <= COMFORTABLE_US
        })
        .map(|r| r.spec.preset)
        .max()
}

/// The full plan in order. Later stages depend on what earlier ones measured,
/// so the plan is recomputed after every step.
pub fn plan(caps: &PlannerCaps, done: &[StepResult]) -> Vec<StepSpec> {
    let mut steps = Vec::new();
    if !caps.hevc && !caps.h264 {
        return steps;
    }
    if caps.amf {
        return amf_plan(caps, done);
    }
    if caps.hevc {
        // A: the target mode as each path runs it.
        steps.push(target(3));
        if caps.asynchronous {
            steps.push(paced(target(3), EncodePath::Shader));
            steps.push(paced(target(3), EncodePath::AsyncVideoProcessor));
        }
    }
    if caps.h264 {
        steps.push(spec(VideoFormat::H264, 1920, 1080, 60, 3));
    }
    if caps.hevc {
        // B: the preset ladder. Climbing stops at the first preset over budget.
        steps.push(target(1));
        steps.push(target(2));
        for preset in 4..=7 {
            let previous_over = done
                .iter()
                .any(|r| r.spec == target(preset - 1) && (!r.ok() || r.p95_us > FRAME_BUDGET_US));
            if previous_over {
                break;
            }
            steps.push(target(preset));
        }
        // C: quality knobs at the highest comfortable preset.
        if let Some(pq) = comfortable_preset(done) {
            let base = target(pq);
            steps.push(StepSpec {
                spatial_aq: true,
                ..base
            });
            let quarter = StepSpec {
                passes: PassMode::Quarter,
                ..base
            };
            steps.push(quarter);
            if done
                .iter()
                .any(|r| r.spec == quarter && r.ok() && r.p95_us <= COMFORTABLE_US)
            {
                steps.push(StepSpec {
                    passes: PassMode::Full,
                    ..base
                });
            }
        }
        // E: text paths.
        if caps.bgra && caps.asynchronous {
            steps.push(paced(target(3), EncodePath::Bgra));
        }
        if caps.yuv444 && caps.asynchronous {
            steps.push(paced(
                spec(VideoFormat::Hevc444, 2560, 1440, 120, 3),
                EncodePath::Bgra,
            ));
        }
        // F: other modes.
        steps.push(spec(VideoFormat::Hevc, 3840, 2160, 60, 3));
    }
    if caps.av1 {
        steps.push(spec(VideoFormat::Av1, 2560, 1440, 120, 3));
    }
    if caps.h264 {
        steps.push(spec(VideoFormat::H264, 2560, 1440, 120, 3));
    }
    steps
}

/// The next step to run, or None when the plan is done or the time is up.
pub fn next_step(caps: &PlannerCaps, done: &[StepResult], elapsed: Duration) -> Option<StepSpec> {
    if elapsed >= BUDGET {
        return None;
    }
    plan(caps, done)
        .into_iter()
        .find(|step| !done.iter().any(|r| r.spec == *step))
}

/// What a step measures, for the progress line. `amf`: the test runs on AMD AMF,
/// where a step without a quality preset uses the driver's own.
pub fn label(step: &StepSpec, amf: bool) -> String {
    let codec = match step.codec {
        VideoFormat::H264 => "H.264",
        VideoFormat::Hevc => "HEVC",
        VideoFormat::HevcMain10 => "HEVC 10-bit",
        VideoFormat::Hevc444 => "HEVC 4:4:4",
        VideoFormat::Av1 => "AV1",
    };
    let mut text = format!("{codec} {}p{}", step.height, step.fps);
    match step.amf {
        Some(AmfQuality::Speed) => text.push_str(" · AMF speed"),
        Some(AmfQuality::Balanced) => text.push_str(" · AMF balanced"),
        Some(AmfQuality::Quality) => text.push_str(" · AMF quality"),
        None if amf => text.push_str(" · AMF"),
        None => text.push_str(&format!(" · P{}", step.preset)),
    }
    match step.path {
        EncodePath::Sync => {}
        EncodePath::Shader => text.push_str(" · NV12-shader"),
        EncodePath::AsyncVideoProcessor => text.push_str(" · async"),
        EncodePath::Bgra => text.push_str(" · BGRA"),
    }
    if step.spatial_aq {
        text.push_str(" · AQ");
    }
    match step.passes {
        PassMode::Quarter => text.push_str(" · 2 passes ¼"),
        PassMode::Full => text.push_str(" · 2 passes"),
        _ => {}
    }
    text
}

fn find<'a>(outcome: &'a TestOutcome, step: &StepSpec) -> Option<&'a StepResult> {
    outcome.steps.iter().find(|r| r.spec == *step && r.ok())
}

/// Whether a test ran on AMD AMF.
fn on_amf(outcome: &TestOutcome) -> bool {
    EncoderKind::from_vendor(outcome.adapter.vendor_id) == Some(EncoderKind::Amf)
}

/// The codec an AMF test measured its target mode in.
fn amf_outcome_codec(outcome: &TestOutcome) -> VideoFormat {
    amf_codec(
        outcome
            .steps
            .iter()
            .any(|r| r.spec == amf_target(VideoFormat::Hevc, None)),
    )
}

fn summarize_amf(outcome: &TestOutcome) -> TestSummary {
    let codec = amf_outcome_codec(outcome);
    let quality = amf_comfortable(&outcome.steps, codec)
        // The fastest preset is what the games preset already uses.
        .filter(|quality| *quality != AmfQuality::Speed)
        .map(|quality| AmfOptions {
            quality: Some(quality),
            vbaq: find(
                outcome,
                &StepSpec {
                    spatial_aq: true,
                    ..amf_target(codec, Some(quality))
                },
            )
            .is_some_and(|r| r.p95_us <= COMFORTABLE_US)
            .then_some(true),
        });
    TestSummary {
        p3_p95_us: find(outcome, &amf_target(codec, None)).map(|r| r.p95_us),
        amf_quality: quality,
        ..Default::default()
    }
}

/// What presets take from a finished test.
pub fn summarize(outcome: &TestOutcome) -> TestSummary {
    if on_amf(outcome) {
        return summarize_amf(outcome);
    }
    let p3 = find(outcome, &target(3)).map(|r| r.p95_us);
    let shader = find(outcome, &paced(target(3), EncodePath::Shader)).map(|r| r.p95_us);
    let games_p95 = shader.or(p3);
    // Games keep P3 and the shader unless P3 is clearly too slow and a faster
    // preset helps by at least 15%.
    // Among the faster presets, the best one that fits half the frame; when
    // none fits, simply the fastest.
    let games = match (games_p95, p3) {
        (Some(current), Some(p3)) if current > COMFORTABLE_US => {
            let faster: Vec<(u8, u32)> = [1u8, 2]
                .into_iter()
                .filter_map(|preset| find(outcome, &target(preset)).map(|r| (preset, r.p95_us)))
                .filter(|(_, p95)| u64::from(*p95) * 100 <= u64::from(p3) * 85)
                .collect();
            faster
                .iter()
                .filter(|(_, p95)| *p95 <= COMFORTABLE_US)
                .max_by_key(|(preset, _)| *preset)
                .or_else(|| faster.iter().min_by_key(|(_, p95)| *p95))
                .map(|(preset, _)| (*preset, NvencNv12::AsyncVideoProcessor))
        }
        _ => None,
    };
    let comfortable =
        |step: StepSpec| find(outcome, &step).is_some_and(|r| r.p95_us <= COMFORTABLE_US);
    let quality = comfortable_preset(&outcome.steps).map(|pq| {
        if pq <= 3 {
            // P3 itself leaves little room: quality adds only adaptive
            // quantization, which costs almost nothing, and no extra passes.
            return QualityChoice {
                preset: 3,
                passes: PassMode::Auto,
                spatial_aq: true,
                vbv_increase: 50,
            };
        }
        let base = target(pq);
        let passes = if comfortable(StepSpec {
            passes: PassMode::Full,
            ..base
        }) {
            PassMode::Full
        } else if comfortable(StepSpec {
            passes: PassMode::Quarter,
            ..base
        }) {
            PassMode::Quarter
        } else {
            PassMode::Auto
        };
        let aq = comfortable(StepSpec {
            spatial_aq: true,
            ..base
        });
        QualityChoice {
            preset: pq,
            passes,
            spatial_aq: aq,
            vbv_increase: if aq { 100 } else { 50 },
        }
    });
    TestSummary {
        p3_p95_us: p3,
        games,
        quality,
        amf_quality: None,
    }
}

/// One line of the panel's result table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TestRow {
    pub label: String,
    pub detail: String,
    pub p95_us: u32,
    pub budget_us: u32,
}

fn amf_rows(outcome: &TestOutcome) -> Vec<TestRow> {
    let codec = amf_outcome_codec(outcome);
    let name = |codec: VideoFormat| {
        if codec == VideoFormat::Hevc {
            "HEVC"
        } else {
            "H.264"
        }
    };
    let row = |label: String, detail: &str, step: StepSpec| {
        find(outcome, &step).map(|r| TestRow {
            label,
            detail: detail.into(),
            p95_us: r.p95_us,
            budget_us: 1_000_000 / r.spec.fps.max(1),
        })
    };
    let target = format!("1440p120 · {}", name(codec));
    [
        row(
            target.clone(),
            "AMF, режим драйвера",
            amf_target(codec, None),
        ),
        row(
            format!("{target} · speed"),
            "AMF, быстрый режим",
            amf_target(codec, Some(AmfQuality::Speed)),
        ),
        row(
            format!("{target} · quality"),
            "AMF, тщательный режим",
            amf_target(codec, Some(AmfQuality::Quality)),
        ),
        row(
            "1080p60 · H.264".into(),
            "AMF, режим драйвера",
            spec(VideoFormat::H264, 1920, 1080, 60, 3),
        ),
        row(
            format!("2160p60 · {}", name(codec)),
            "AMF, режим драйвера",
            spec(codec, 3840, 2160, 60, 3),
        ),
        (codec != VideoFormat::H264)
            .then(|| {
                row(
                    "1440p120 · H.264".into(),
                    "AMF, режим драйвера",
                    spec(VideoFormat::H264, 2560, 1440, 120, 3),
                )
            })
            .flatten(),
        row(
            "1440p120 · AV1".into(),
            "AMF, режим драйвера",
            spec(VideoFormat::Av1, 2560, 1440, 120, 3),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn rows(outcome: &TestOutcome) -> Vec<TestRow> {
    if on_amf(outcome) {
        return amf_rows(outcome);
    }
    let row = |label: &str, detail: &str, result: Option<&StepResult>| {
        result.map(|r| TestRow {
            label: label.into(),
            detail: detail.into(),
            p95_us: r.p95_us,
            budget_us: 1_000_000 / r.spec.fps.max(1),
        })
    };
    let shader = find(outcome, &paced(target(3), EncodePath::Shader));
    [
        match shader {
            Some(r) => row("1440p120 · HEVC", "P3, шейдер NV12", Some(r)),
            None => row("1440p120 · HEVC", "P3", find(outcome, &target(3))),
        },
        row(
            "1440p120 · HEVC 4:4:4",
            "P3, BGRA",
            find(
                outcome,
                &paced(
                    spec(VideoFormat::Hevc444, 2560, 1440, 120, 3),
                    EncodePath::Bgra,
                ),
            ),
        ),
        row(
            "1080p60 · H.264",
            "P3",
            find(outcome, &spec(VideoFormat::H264, 1920, 1080, 60, 3)),
        ),
        row(
            "1440p120 · H.264",
            "P3",
            find(outcome, &spec(VideoFormat::H264, 2560, 1440, 120, 3)),
        ),
        row(
            "2160p60 · HEVC",
            "P3",
            find(outcome, &spec(VideoFormat::Hevc, 3840, 2160, 60, 3)),
        ),
        row(
            "1440p120 · AV1",
            "P3",
            find(outcome, &spec(VideoFormat::Av1, 2560, 1440, 120, 3)),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Why the test cannot start right now, if it cannot.
pub fn unavailable_reason(os: &str, encoders: &[String], streaming: bool) -> Option<&'static str> {
    if os != "Windows" {
        Some("Проверка кодирования пока доступна только в Windows")
    } else if !encoders
        .iter()
        .any(|e| e == EncoderKind::Nvenc.name() || e == EncoderKind::Amf.name())
    {
        Some("Проверка кодирования доступна для NVIDIA NVENC и AMD AMF")
    } else if streaming {
        Some("Идёт трансляция: проверка заняла бы тот же кодировщик")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> PlannerCaps {
        PlannerCaps {
            h264: true,
            hevc: true,
            av1: false,
            yuv444: true,
            bgra: true,
            asynchronous: true,
            amf: false,
        }
    }

    fn radeon(hevc: bool) -> PlannerCaps {
        PlannerCaps {
            h264: true,
            hevc,
            amf: true,
            ..Default::default()
        }
    }

    /// An outcome as a Radeon reports it: the vendor id selects the AMF reading.
    fn on_radeon(steps: Vec<StepResult>) -> TestOutcome {
        TestOutcome {
            adapter: AdapterIdentity {
                vendor_id: crate::platform::hardware::AMD,
                ..Default::default()
            },
            steps,
            ..Default::default()
        }
    }

    #[test]
    fn a_radeon_climbs_its_quality_presets_instead_of_p1_to_p7() {
        // The driver's mode is the fast one; balanced fits half the frame, quality does not.
        let p95 = |s: &StepSpec| match (s.amf, s.spatial_aq, s.height) {
            (_, _, 2160) => 9_000,
            (_, _, 1080) => 1_800,
            (Some(AmfQuality::Quality), ..) => 6_900,
            (Some(AmfQuality::Balanced), true, _) => 4_000,
            (Some(AmfQuality::Balanced), ..) => 3_700,
            _ => 3_100,
        };
        let done = simulate(&radeon(false), |s| (p95(s), Duration::from_secs(1)));
        assert!(done.iter().all(|r| r.spec.codec == VideoFormat::H264));
        let target = |quality| amf_target(VideoFormat::H264, quality);
        assert_eq!(
            done[0].spec,
            target(None),
            "the driver's own mode runs first"
        );
        let ladder: Vec<_> = done
            .iter()
            .filter(|r| r.spec.height == 1440 && !r.spec.spatial_aq)
            .filter_map(|r| r.spec.amf)
            .collect();
        assert_eq!(ladder, AMF_LADDER);
        let outcome = on_radeon(done);
        let summary = summarize(&outcome);
        assert_eq!(summary.p3_p95_us, Some(3_100));
        assert_eq!((summary.games, summary.quality), (None, None));
        assert_eq!(
            summary.amf_quality,
            Some(AmfOptions {
                quality: Some(AmfQuality::Balanced),
                vbaq: Some(true),
            })
        );
        let rows = rows(&outcome);
        assert_eq!(rows[0].label, "1440p120 · H.264");
        assert_eq!(rows[0].detail, "AMF, режим драйвера");
        assert!(rows.iter().all(|r| !r.detail.contains("P3")));
        assert_eq!(label(&target(None), true), "H.264 1440p120 · AMF");
        assert_eq!(
            label(&target(Some(AmfQuality::Speed)), true),
            "H.264 1440p120 · AMF speed"
        );
    }

    #[test]
    fn a_slow_radeon_stops_climbing_and_keeps_no_quality_choice() {
        // An integrated GPU: even the fastest preset misses 1440p120.
        let done = simulate(&radeon(false), |s| {
            let p95 = if s.height == 1080 { 5_900 } else { 8_700 };
            (p95, Duration::from_secs(1))
        });
        let target = |quality| amf_target(VideoFormat::H264, Some(quality));
        assert!(done.iter().any(|r| r.spec == target(AmfQuality::Speed)));
        assert!(!done.iter().any(|r| r.spec == target(AmfQuality::Balanced)));
        let summary = summarize(&on_radeon(done));
        assert_eq!(summary.amf_quality, None);
        assert!(summary.p3_p95_us.is_some_and(|p95| p95 > FRAME_BUDGET_US));
    }

    #[test]
    fn a_radeon_with_hevc_is_measured_in_hevc() {
        let done = simulate(&radeon(true), |s| (ladder(s), Duration::from_secs(1)));
        assert_eq!(done[0].spec, amf_target(VideoFormat::Hevc, None));
        assert!(
            done.iter()
                .any(|r| r.spec == spec(VideoFormat::H264, 2560, 1440, 120, 3))
        );
        assert_eq!(rows(&on_radeon(done))[0].label, "1440p120 · HEVC");
    }

    fn result(step: StepSpec, p95: u32) -> StepResult {
        StepResult {
            spec: step,
            p50_us: p95 * 7 / 10,
            p95_us: p95,
            max_us: p95 * 2,
            fps: step.fps as f32,
            mean_bytes: 60_000,
            opened: "NV12".into(),
            error: None,
        }
    }

    /// Runs the planner against a model of the GPU: p95 by step.
    fn simulate(
        caps: &PlannerCaps,
        time: impl Fn(&StepSpec) -> (u32, Duration),
    ) -> Vec<StepResult> {
        let mut done = Vec::new();
        let mut elapsed = Duration::ZERO;
        while let Some(step) = next_step(caps, &done, elapsed) {
            let (p95, cost) = time(&step);
            elapsed += cost;
            done.push(result(step, p95));
        }
        done
    }

    fn ladder(step: &StepSpec) -> u32 {
        let base = match step.preset {
            1 => 1_700,
            2 => 1_800,
            3 => 2_000,
            4 => 2_900,
            5 => 3_900,
            6 => 6_500,
            _ => 9_500,
        };
        let aq = if step.spatial_aq { 300 } else { 0 };
        let passes = match step.passes {
            PassMode::Quarter => 500,
            PassMode::Full => 1_400,
            _ => 0,
        };
        let scale = u64::from(step.width) * u64::from(step.height) / (2560 * 1440);
        ((base + aq + passes) as u64 * scale.max(1)) as u32
    }

    #[test]
    fn the_ladder_stops_after_the_first_preset_over_budget() {
        let done = simulate(&caps(), |s| (ladder(s), Duration::from_secs(2)));
        let presets: Vec<_> = done
            .iter()
            .filter(|r| {
                r.spec.codec == VideoFormat::Hevc
                    && r.spec.height == 1440
                    && r.spec.path == EncodePath::Sync
                    && r.spec.passes == PassMode::Auto
                    && !r.spec.spatial_aq
            })
            .map(|r| r.spec.preset)
            .collect();
        assert_eq!(presets, [3, 1, 2, 4, 5, 6, 7]);
        // P7 (9.5 ms) is over budget, nothing above it: P6 at 6.5 ms was the last under.
        assert!(done.iter().any(|r| r.spec == target(7)));
        let summary = summarize(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        assert_eq!(summary.p3_p95_us, Some(2_000));
        assert_eq!(summary.games, None);
        let quality = summary.quality.unwrap();
        assert_eq!(quality.preset, 5);
        // At P5 neither AQ (4.2 ms) nor a quarter pass (4.4 ms) fits half the frame.
        assert_eq!(quality.passes, PassMode::Auto);
        assert!(!quality.spatial_aq);
        assert_eq!(quality.vbv_increase, 50);
    }

    #[test]
    fn a_slow_gpu_skips_the_climb_and_prefers_a_faster_games_preset() {
        let done = simulate(&caps(), |s| {
            let p95 = match (s.preset, s.path) {
                (1, _) => 3_800,
                (2, _) => 4_500,
                (3, EncodePath::Shader) => 5_200,
                (3, _) => 5_000,
                _ => 9_000,
            };
            (p95, Duration::from_secs(2))
        });
        assert!(
            !done.iter().any(|r| r.spec == target(5)),
            "climbing stopped at P4"
        );
        let summary = summarize(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        assert_eq!(summary.games, Some((1, NvencNv12::AsyncVideoProcessor)));
        assert_eq!(
            summary.quality.unwrap().preset,
            3,
            "only P1 is comfortable; quality stays at P3"
        );
    }

    #[test]
    fn rtx_3080_ti_measurements_choose_p1_for_games() {
        // p95 from the encoder test on a reference RTX 3080 Ti PC, driver 621.35, 2026-11-30.
        let p95 = |s: &StepSpec| match (s.preset, s.path, s.spatial_aq, s.passes) {
            (3, EncodePath::Shader, _, _) => 5_820,
            (3, EncodePath::AsyncVideoProcessor, _, _) => 6_356,
            (3, EncodePath::Bgra, _, _) => 5_793,
            (1, _, true, _) => 3_485,
            (1, _, _, PassMode::Quarter) => 3_601,
            (1, _, _, PassMode::Full) => 4_415,
            (1, ..) => 3_467,
            (2, ..) => 5_015,
            (3, ..) => 6_299,
            (4, ..) => 6_057,
            _ => 7_350,
        };
        let done = simulate(&caps(), |s| (p95(s), Duration::from_secs(1)));
        let summary = summarize(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        assert_eq!(summary.p3_p95_us, Some(6_299));
        assert_eq!(summary.games, Some((1, NvencNv12::AsyncVideoProcessor)));
        let quality = summary.quality.unwrap();
        assert_eq!(
            (quality.preset, quality.passes, quality.spatial_aq),
            (3, PassMode::Auto, true)
        );
    }

    #[test]
    fn the_time_budget_cuts_off_late_stages() {
        let done = simulate(&caps(), |s| (ladder(s), Duration::from_secs(9)));
        assert!(done.len() <= 7);
        assert_eq!(done[0].spec, target(3), "the target mode always runs first");
    }

    #[test]
    fn missing_codecs_are_not_planned() {
        let h264_only = PlannerCaps {
            hevc: false,
            yuv444: false,
            bgra: false,
            ..caps()
        };
        let done = simulate(&h264_only, |s| (ladder(s), Duration::from_secs(1)));
        assert!(done.iter().all(|r| r.spec.codec == VideoFormat::H264));
        assert_eq!(done.len(), 2);
        assert!(plan(&PlannerCaps::default(), &[]).is_empty());
    }

    #[test]
    fn rows_show_the_paths_the_presets_use() {
        let done = simulate(&caps(), |s| (ladder(s), Duration::from_secs(1)));
        let rows = rows(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        assert_eq!(rows[0].label, "1440p120 · HEVC");
        assert_eq!(rows[0].detail, "P3, шейдер NV12");
        assert_eq!(rows[0].budget_us, 8_333);
        assert!(
            rows.iter()
                .any(|r| r.label == "2160p60 · HEVC" && r.budget_us == 16_666)
        );
    }

    #[test]
    fn the_fingerprint_follows_gpu_and_driver() {
        let a = AdapterIdentity {
            name: "NVIDIA GeForce RTX 3080 Ti".into(),
            vendor_id: 0x10de,
            device_id: 0x2208,
            driver: "566.36".into(),
        };
        let b = AdapterIdentity {
            driver: "572.16".into(),
            ..a.clone()
        };
        assert_eq!(a.fingerprint(), a.clone().fingerprint());
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
