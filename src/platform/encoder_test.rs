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
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, text.as_bytes());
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
    let mut text = format!("{} {}p{}", codec_name(step.codec), step.height, step.fps);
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

/// Which table of the panel a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowGroup {
    /// The resolutions and codecs a client may ask for, on the paths presets use.
    Modes,
    /// The target mode at each NVENC preset P1–P7, or in each AMD quality mode.
    Presets,
    /// The target mode on each way the frame reaches NVENC.
    Paths,
    /// Adaptive quantization and two passes.
    Options,
}

/// What a measured time means for streaming at that frame rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// p95 within 80% of the frame: the frame rate holds, with time left for
    /// capture, sending and a busy moment.
    Fits,
    /// p95 within the frame, but with little to spare.
    Tight,
    /// p95 longer than the frame: the stream drops frames.
    Over,
    /// The step did not run to the end.
    Failed,
}

impl Verdict {
    /// Presets ask for more, half the frame ([`COMFORTABLE_US`]): they spend the
    /// headroom on latency or quality. This only says whether a mode streams.
    fn of(result: &StepResult, budget_us: u32) -> Self {
        if !result.ok() {
            Self::Failed
        } else if u64::from(result.p95_us) * 5 <= u64::from(budget_us) * 4 {
            Self::Fits
        } else if result.p95_us <= budget_us {
            Self::Tight
        } else {
            Self::Over
        }
    }
}

/// One line of the panel's result tables.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TestRow {
    pub group: RowGroup,
    /// Russian, or language-neutral like "1440p120 · HEVC": the panel translates it.
    pub label: String,
    pub detail: String,
    pub p95_us: u32,
    pub budget_us: u32,
    pub verdict: Verdict,
    /// Why the step failed, in the host's English.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn codec_name(codec: VideoFormat) -> &'static str {
    match codec {
        VideoFormat::H264 => "H.264",
        VideoFormat::Hevc => "HEVC",
        VideoFormat::HevcMain10 => "HEVC 10-bit",
        VideoFormat::Hevc444 => "HEVC 4:4:4",
        VideoFormat::Av1 => "AV1",
    }
}

/// "1440p120 · HEVC".
fn mode_name(step: &StepSpec) -> String {
    format!("{}p{} · {}", step.height, step.fps, codec_name(step.codec))
}

/// The target mode first, then 4K and 1080p; HEVC before AV1 and H.264.
fn mode_order(step: &StepSpec) -> u8 {
    let resolution = match (step.height, step.fps) {
        (1440, 120) => 0,
        (2160, _) => 1,
        (1080, _) => 2,
        _ => 3,
    };
    let codec = match step.codec {
        VideoFormat::Hevc => 0,
        VideoFormat::HevcMain10 => 1,
        VideoFormat::Hevc444 => 2,
        VideoFormat::Av1 => 3,
        VideoFormat::H264 => 4,
    };
    resolution * 10 + codec
}

/// Where a measured step shows up: the group, its place there, label and detail.
/// A step that answers two questions shows up twice: P3 through the video
/// processor is both a rung of the preset ladder and a frame preparation path.
type Placement = (RowGroup, u8, String, String);

fn nvenc_placements(outcome: &TestOutcome, step: &StepSpec) -> Vec<Placement> {
    use RowGroup::*;
    let mode = mode_name(step);
    let in_target = step.codec == VideoFormat::Hevc && (step.height, step.fps) == (1440, 120);
    if !in_target {
        let detail = match (step.path, step.preset) {
            (EncodePath::Bgra, 3) => "P3, BGRA".to_owned(),
            (EncodePath::Shader, 3) => "P3, шейдер NV12".to_owned(),
            (_, preset) => format!("P{preset}"),
        };
        return vec![(Modes, mode_order(step), mode, detail)];
    }
    let at = format!("{mode} · P{}", step.preset);
    if step.spatial_aq || step.passes != PassMode::Auto {
        let (order, name) = match (step.spatial_aq, step.passes) {
            (true, _) => (0, "Адаптивное квантование"),
            (_, PassMode::Quarter) => (1, "Два прохода, ¼ разрешения"),
            _ => (2, "Два прохода, полное разрешение"),
        };
        return vec![(Options, order, name.into(), at)];
    }
    let (order, name) = match step.path {
        EncodePath::Sync => (0, "Видеопроцессор"),
        EncodePath::Shader => (1, "Шейдер NV12"),
        EncodePath::AsyncVideoProcessor => (2, "Видеопроцессор, асинхронно"),
        EncodePath::Bgra => (3, "BGRA без перевода в NV12"),
    };
    let mut placed = Vec::new();
    if step.path == EncodePath::Sync {
        placed.push((
            Presets,
            step.preset,
            format!("P{}", step.preset),
            mode.clone(),
        ));
    }
    // The paths are compared at P3, the only preset the shader and BGRA open at.
    if step.path != EncodePath::Sync || step.preset == 3 {
        placed.push((Paths, order, name.into(), at));
    }
    // The target mode as the games preset streams it: the NV12 shader, or the
    // video processor on a GPU that cannot encode asynchronously.
    let shader = paced(target(3), EncodePath::Shader);
    let streamed = match step.path {
        _ if step.preset != 3 => None,
        EncodePath::Shader => Some("P3, шейдер NV12"),
        EncodePath::Sync if !outcome.steps.iter().any(|r| r.spec == shader) => Some("P3"),
        _ => None,
    };
    if let Some(detail) = streamed {
        placed.push((Modes, mode_order(step), mode, detail.into()));
    }
    placed
}

fn amf_placements(codec: VideoFormat, step: &StepSpec) -> Vec<Placement> {
    use RowGroup::*;
    let mode = mode_name(step);
    let in_target = step.codec == codec && (step.height, step.fps) == (1440, 120);
    if !in_target {
        return vec![(Modes, mode_order(step), mode, "AMF, режим драйвера".into())];
    }
    let (order, name, short) = match step.amf {
        None => (0, "Режим драйвера", "AMF"),
        Some(AmfQuality::Speed) => (1, "Быстрый режим", "AMF speed"),
        Some(AmfQuality::Balanced) => (2, "Сбалансированный режим", "AMF balanced"),
        Some(AmfQuality::Quality) => (3, "Тщательный режим", "AMF quality"),
    };
    if step.spatial_aq {
        return vec![(
            Options,
            order,
            "Адаптивное квантование".into(),
            format!("{mode} · {short}"),
        )];
    }
    let mut placed = vec![(Presets, order, name.into(), mode.clone())];
    if step.amf.is_none() {
        placed.push((Modes, mode_order(step), mode, "AMF, режим драйвера".into()));
    }
    placed
}

/// Every step the test ran, failed ones too, grouped for the panel.
pub fn rows(outcome: &TestOutcome) -> Vec<TestRow> {
    let amf = on_amf(outcome).then(|| amf_outcome_codec(outcome));
    let mut placed: Vec<(RowGroup, u8, TestRow)> = Vec::new();
    for result in &outcome.steps {
        let placements = match amf {
            Some(codec) => amf_placements(codec, &result.spec),
            None => nvenc_placements(outcome, &result.spec),
        };
        let budget_us = 1_000_000 / result.spec.fps.max(1);
        for (group, order, label, detail) in placements {
            let row = TestRow {
                group,
                label,
                detail,
                p95_us: result.p95_us,
                budget_us,
                verdict: Verdict::of(result, budget_us),
                error: result.error.clone(),
            };
            placed.push((group, order, row));
        }
    }
    // A stable sort keeps a repeated step in the order it ran.
    placed.sort_by_key(|(group, order, _)| (*group, *order));
    placed.into_iter().map(|(_, _, row)| row).collect()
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
        let done = simulate(&caps(), |s| (rtx_3080_ti(s), Duration::from_secs(1)));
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

    /// p95 from the encoder test on a reference RTX 3080 Ti PC, driver 621.35,
    /// 2026-11-30; 4K and 1080p from the owner's run on 2026-12-08.
    fn rtx_3080_ti(s: &StepSpec) -> u32 {
        match (s.preset, s.path, s.spatial_aq, s.passes) {
            (3, EncodePath::Shader, _, _) => 5_820,
            (3, EncodePath::AsyncVideoProcessor, _, _) => 6_356,
            (3, EncodePath::Bgra, _, _) => 5_793,
            (1, _, true, _) => 3_485,
            (1, _, _, PassMode::Quarter) => 3_601,
            (1, _, _, PassMode::Full) => 4_415,
            (1, ..) => 3_467,
            (2, ..) => 5_015,
            (3, ..) if s.height == 2160 => 11_800,
            (3, ..) if s.height == 1080 => 3_200,
            (3, ..) => 6_299,
            (4, ..) => 6_057,
            _ => 7_350,
        }
    }

    #[test]
    fn every_step_the_test_ran_shows_up() {
        let done = simulate(&caps(), |s| (rtx_3080_ti(s), Duration::from_secs(1)));
        assert_eq!(done.len(), 17);
        let rows = rows(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        let table: Vec<_> = rows
            .iter()
            .map(|r| (r.group, r.label.as_str(), r.detail.as_str(), r.verdict))
            .collect();
        use {RowGroup::*, Verdict::*};
        let target = "1440p120 · HEVC";
        let (p1, p3) = ("1440p120 · HEVC · P1", "1440p120 · HEVC · P3");
        assert_eq!(
            table,
            [
                (Modes, target, "P3, шейдер NV12", Fits),
                (Modes, "1440p120 · HEVC 4:4:4", "P3, BGRA", Fits),
                (Modes, "1440p120 · H.264", "P3", Fits),
                (Modes, "2160p60 · HEVC", "P3", Fits),
                (Modes, "1080p60 · H.264", "P3", Fits),
                (Presets, "P1", target, Fits),
                (Presets, "P2", target, Fits),
                (Presets, "P3", target, Fits),
                (Presets, "P4", target, Fits),
                (Presets, "P5", target, Tight),
                (Presets, "P6", target, Tight),
                (Presets, "P7", target, Tight),
                (Paths, "Видеопроцессор", p3, Fits),
                (Paths, "Шейдер NV12", p3, Fits),
                (Paths, "Видеопроцессор, асинхронно", p3, Fits),
                (Paths, "BGRA без перевода в NV12", p3, Fits),
                (Options, "Адаптивное квантование", p1, Fits),
                (Options, "Два прохода, ¼ разрешения", p1, Fits),
                (Options, "Два прохода, полное разрешение", p1, Fits),
            ]
        );
    }

    #[test]
    fn a_mode_fits_while_it_leaves_a_fifth_of_the_frame() {
        let verdict = |p95: u32| Verdict::of(&result(target(3), p95), 8_333);
        assert_eq!(verdict(4_100), Verdict::Fits);
        assert_eq!(verdict(6_666), Verdict::Fits);
        assert_eq!(verdict(6_667), Verdict::Tight);
        assert_eq!(verdict(8_333), Verdict::Tight);
        assert_eq!(verdict(8_334), Verdict::Over);
        // The owner's RTX 3080 Ti, 2026-12-08: 4K60 at 11.8 ms of 16.7 streams fine.
        assert_eq!(
            Verdict::of(
                &result(spec(VideoFormat::Hevc, 3840, 2160, 60, 3), 11_800),
                16_666
            ),
            Verdict::Fits
        );
    }

    #[test]
    fn a_failed_step_shows_up_with_its_error() {
        let mut done = simulate(&caps(), |s| (ladder(s), Duration::from_secs(1)));
        let av1 = spec(VideoFormat::Av1, 2560, 1440, 120, 3);
        done.push(StepResult {
            error: Some("Open the AV1 encoder: unsupported".into()),
            ..result(av1, 0)
        });
        let rows = rows(&TestOutcome {
            steps: done,
            ..Default::default()
        });
        let failed = rows.iter().find(|r| r.label == "1440p120 · AV1").unwrap();
        assert_eq!(
            (failed.group, failed.verdict),
            (RowGroup::Modes, Verdict::Failed)
        );
        assert_eq!(
            failed.error.as_deref(),
            Some("Open the AV1 encoder: unsupported")
        );
        assert!(
            rows.iter()
                .filter(|r| r.verdict != Verdict::Failed)
                .all(|r| r.error.is_none())
        );
    }

    #[test]
    fn a_radeon_shows_its_quality_modes_and_vbaq() {
        let done = simulate(&radeon(true), |s| (ladder(s), Duration::from_secs(1)));
        let rows = rows(&on_radeon(done));
        let labels = |group| {
            rows.iter()
                .filter(|r| r.group == group)
                .map(|r| r.label.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(RowGroup::Modes),
            [
                "1440p120 · HEVC",
                "1440p120 · H.264",
                "2160p60 · HEVC",
                "1080p60 · H.264"
            ]
        );
        assert_eq!(
            labels(RowGroup::Presets),
            [
                "Режим драйвера",
                "Быстрый режим",
                "Сбалансированный режим",
                "Тщательный режим"
            ]
        );
        assert_eq!(labels(RowGroup::Options), ["Адаптивное квантование"]);
        assert!(labels(RowGroup::Paths).is_empty());
    }

    #[test]
    fn every_text_of_the_tables_has_an_english_translation() {
        let english: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../ui/src/shared/i18n/en.json")).unwrap();
        let nvenc = simulate(
            &PlannerCaps {
                av1: true,
                ..caps()
            },
            |s| (rtx_3080_ti(s), Duration::from_secs(1)),
        );
        let mut texts: Vec<String> = rows(&TestOutcome {
            steps: nvenc,
            ..Default::default()
        })
        .into_iter()
        .chain(rows(&on_radeon(simulate(&radeon(true), |s| {
            (ladder(s), Duration::from_secs(1))
        }))))
        .flat_map(|r| [r.label, r.detail])
        .filter(|text| text.chars().any(|c| ('\u{0400}'..='\u{04ff}').contains(&c)))
        .collect();
        texts.sort_unstable();
        texts.dedup();
        let missing: Vec<_> = texts.iter().filter(|t| !english.contains_key(*t)).collect();
        assert!(missing.is_empty(), "Add to en.json: {missing:#?}");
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
