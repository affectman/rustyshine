use super::super::video::stages::FrameStages;
use super::{Config, NvencPreset};
use crate::platform::hardware::EncoderKind;
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{
    AmfOptions, ColorSpace, PassMode, ReferenceFrame, ReferenceStamp, VideoFormat,
};
use std::ffi::CStr;
use windows::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        Graphics::Direct3D11::*,
        System::LibraryLoader::*,
    },
    core::{PCSTR, PCWSTR},
};
mod amf;
mod nvenc;
pub(crate) use nvenc::AsyncEncoder;
mod qsv;

struct Library(HMODULE);
impl Library {
    fn load(name: &str, application: bool) -> Result<Self> {
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        let mut flags = LOAD_LIBRARY_SEARCH_SYSTEM32;
        if application {
            flags |= LOAD_LIBRARY_SEARCH_APPLICATION_DIR;
        }
        Ok(Self(
            // SAFETY: the name is NUL-terminated and outlives the call; the module is freed by
            // `Library::drop`.
            unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, flags) }
                .with_context(|| name.to_owned())?,
        ))
    }
    fn symbol(&self, name: &CStr) -> Result<unsafe extern "system" fn() -> isize> {
        // SAFETY: the symbol name is a C string and the module stays loaded while `self` lives.
        unsafe { GetProcAddress(self.0, PCSTR(name.as_ptr().cast())) }
            .with_context(|| name.to_string_lossy().into_owned())
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: `Library` owns the module handle and frees it once.
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}

pub(super) trait Backend {
    /// Whether the encoder keeps several references, so that lost ones can be left out.
    fn keeps_references(&self) -> bool {
        false
    }
    fn invalidate_references(&mut self, _: ReferenceStamp) -> Result<bool> {
        Ok(false)
    }
    fn take_reference(&mut self) -> Option<ReferenceFrame> {
        None
    }
    fn bind(&mut self, _: &ID3D11Texture2D) -> Result<()> {
        Ok(())
    }
    fn frame(
        &mut self,
        texture: &ID3D11Texture2D,
        idr: bool,
        stages: Option<&mut FrameStages>,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<()>;
    fn timeout(&self, _: i32) -> Result<Option<i64>> {
        anyhow::bail!("AMF probe unavailable")
    }
    /// Change the target bitrate mid-stream. `Ok(false)`: the backend cannot.
    fn set_bitrate(&mut self, _kbps: u32) -> Result<bool> {
        Ok(false)
    }
}
pub(super) fn open(kind: EncoderKind, dev: &ID3D11Device, c: &Config) -> Result<Box<dyn Backend>> {
    ensure!(
        c.width > 0 && c.height > 0 && c.fps > 0,
        "Invalid encoder dimensions or rate"
    );
    match kind {
        EncoderKind::Amf => Ok(Box::new(amf::Amf::open(dev, c)?)),
        EncoderKind::QuickSync => {
            ensure!(c.format == VideoFormat::H264, "QSV supports H.264");
            Ok(Box::new(qsv::Qsv::open(dev, c)?))
        }
        EncoderKind::Nvenc => Ok(Box::new(nvenc::Nvenc::open(dev, c)?)),
    }
}
pub(super) fn nvenc_caps(
    kind: EncoderKind,
    dev: &ID3D11Device,
) -> Result<Option<crate::platform::hardware::NvencCaps>> {
    if kind != EncoderKind::Nvenc {
        return Ok(None);
    }
    nvenc::Nvenc::caps(dev).map(Some)
}
/// Whether an encoder opens with this configuration. AMF opens it without a word in
/// the log; the others say nothing when they open anyway.
pub(super) fn probe(kind: EncoderKind, dev: &ID3D11Device, c: &Config) -> Result<()> {
    match kind {
        EncoderKind::Amf => amf::Amf::probe(dev, c),
        _ => open(kind, dev, c).map(drop),
    }
}
/// The codecs an adapter encodes: bit 1 for H.264, 2 for HEVC, 4 for AV1.
pub(super) fn mask(kind: EncoderKind, dev: &ID3D11Device) -> Result<i32> {
    if kind == EncoderKind::Nvenc {
        return nvenc::Nvenc::mask(dev);
    }
    let config = |format| Config {
        sw: 1280,
        sh: 720,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate: 10_000_000,
        format,
        full: false,
        matrix: ColorSpace::Rec709,
        preset: NvencPreset::P3,
        passes: PassMode::Auto,
        aq: None,
        vbv: 0,
        many_references: false,
        fused_cursor: false,
        amf: AmfOptions::default(),
    };
    // Every hardware encoder here has H.264; without it the adapter has none.
    probe(kind, dev, &config(VideoFormat::H264))?;
    let has = |format: VideoFormat| {
        kind == EncoderKind::Amf
            && probe(kind, dev, &config(format))
                .inspect_err(|error| tracing::debug!("AMF {format:?} is unavailable: {error:#}"))
                .is_ok()
    };
    Ok(1 | if has(VideoFormat::Hevc) { 2 } else { 0 } | if has(VideoFormat::Av1) { 4 } else { 0 })
}
