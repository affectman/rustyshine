//! Windows GPU capture and hardware encoding.
use anyhow::Result;
use rustyshine_protocol::seam::{AmfOptions, ColorSpace, PassMode, VideoFormat};

mod backend;
pub(in crate::platform::windows) use backend::AsyncEncoder;
mod convert;
mod cursor;
mod hdr_sei;
mod pipeline;
mod shader_nv12;
pub(in crate::platform::windows) use pipeline::Encoder;

struct Config {
    sw: u32,
    sh: u32,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    format: VideoFormat,
    full: bool,
    matrix: ColorSpace,
    preset: NvencPreset,
    passes: PassMode,
    aq: Option<bool>,
    vbv: u32,
    /// Keep the references a client's loss report may invalidate (see `EncoderExperiments`).
    reference_invalidation: bool,
    /// Draw the cursor inside the NV12 shader pass.
    fused_cursor: bool,
    /// What the owner chose for AMD's encoder. The fields above it that name NVENC
    /// (`preset`, `passes`, `aq`, `vbv`) are that encoder's counterpart.
    amf: AmfOptions,
}

#[derive(Clone, Copy)]
enum NvencPreset {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
}

impl TryFrom<u32> for NvencPreset {
    type Error = anyhow::Error;

    fn try_from(value: u32) -> Result<Self> {
        match value {
            1 => Ok(Self::P1),
            2 => Ok(Self::P2),
            3 => Ok(Self::P3),
            4 => Ok(Self::P4),
            5 => Ok(Self::P5),
            6 => Ok(Self::P6),
            7 => Ok(Self::P7),
            _ => anyhow::bail!("Invalid NVENC preset {value}"),
        }
    }
}

impl Config {
    fn for_stream(
        sw: u32,
        sh: u32,
        s: &rustyshine_protocol::seam::VideoStreamContext,
        o: &super::video::EncoderOptions,
    ) -> Result<Self> {
        Ok(Self {
            sw,
            sh,
            width: s.width,
            height: s.height,
            fps: s.fps,
            bitrate: s.bitrate.try_into()?,
            format: s.video_format,
            full: s.full_range,
            matrix: s.color_space,
            preset: o.preset.try_into()?,
            passes: o.passes,
            aq: o.spatial_aq,
            vbv: o.vbv_increase,
            reference_invalidation: s.experiments.reference_invalidation,
            fused_cursor: s.experiments.fused_cursor,
            amf: s.amf,
        })
    }
}
