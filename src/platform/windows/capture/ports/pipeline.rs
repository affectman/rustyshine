use super::super::video::{
    EncoderOptions,
    stages::{FrameStages, Stage},
};
use super::{Config, backend, convert, cursor, shader_nv12};
use crate::platform::hardware::EncoderKind;
use anyhow::{Context, Result};
use rustyshine_protocol::seam::{
    EncodedFrame, HdrMetadata, ReferenceStamp, VideoFormat, VideoStreamContext,
};
use windows::{
    Win32::Graphics::{
        Direct3D11::*,
        Dxgi::{DXGI_OUTDUPL_POINTER_POSITION, DXGI_OUTDUPL_POINTER_SHAPE_INFO, IDXGIDevice},
    },
    core::Interface,
};
pub(in crate::platform::windows) struct Encoder {
    backend: Box<dyn backend::Backend>,
    converter: Conversion,
    overlay: cursor::Overlay,
    device: ID3D11Device,
    hdr_metadata: Option<HdrMetadata>,
}

enum Conversion {
    VideoProcessor(Box<convert::Converter>),
    P010(Box<shader_nv12::ShaderNv12Surface>),
}

impl Conversion {
    fn surface(&self) -> &ID3D11Texture2D {
        match self {
            Self::VideoProcessor(converter) => &converter.surface,
            Self::P010(converter) => &converter.texture,
        }
    }

    fn draw(&mut self, source: &ID3D11Texture2D, overlay: bool) -> Result<()> {
        match self {
            Self::VideoProcessor(converter) => converter.draw(source, overlay),
            Self::P010(converter) => converter.draw(source, overlay),
        }
    }
}
// SAFETY: the capture owner can move threads between calls. It always serializes access
// to the immediate context and the SDK session.
unsafe impl Send for Encoder {}
/// The encoder of the GPU a device was created on.
fn kind(device: &ID3D11Device) -> Result<EncoderKind> {
    // SAFETY: the device is alive; its adapter description is only read.
    let vendor = unsafe {
        device
            .cast::<IDXGIDevice>()?
            .GetAdapter()?
            .GetDesc()?
            .VendorId
    };
    EncoderKind::from_vendor(vendor).with_context(|| format!("Unsupported GPU vendor {vendor:#x}"))
}
impl Encoder {
    pub(in crate::platform::windows) fn mask(dev: &ID3D11Device) -> Result<i32> {
        backend::mask(kind(dev)?, dev)
    }
    /// Whether the encoder of this device opens for a stream, without the frame
    /// preparation in front of it.
    pub(in crate::platform::windows) fn probe(
        dev: &ID3D11Device,
        s: &VideoStreamContext,
        o: &EncoderOptions,
    ) -> Result<()> {
        let config = Config::for_stream(s.width, s.height, s, o)?;
        backend::probe(kind(dev)?, dev, &config)
    }
    pub(in crate::platform::windows) fn nvenc_caps(
        dev: &ID3D11Device,
    ) -> Result<Option<crate::platform::hardware::NvencCaps>> {
        backend::nvenc_caps(kind(dev)?, dev)
    }
    pub(in crate::platform::windows) fn new(
        dev: &ID3D11Device,
        sw: u32,
        sh: u32,
        s: &VideoStreamContext,
        o: &EncoderOptions,
    ) -> Result<Self> {
        let config = Config::for_stream(sw, sh, s, o)?;
        let mut backend = backend::open(kind(dev)?, dev, &config)?;
        let converter = if config.format == VideoFormat::HevcMain10 {
            Conversion::P010(Box::new(
                shader_nv12::ShaderNv12::new(dev, &config)?.surface()?,
            ))
        } else {
            Conversion::VideoProcessor(Box::new(convert::Converter::new(dev, &config)?))
        };
        backend.bind(converter.surface())?;
        Ok(Self {
            backend,
            converter,
            overlay: Default::default(),
            device: dev.clone(),
            hdr_metadata: None,
        })
    }
    pub(in crate::platform::windows) fn input_name(&self) -> &'static str {
        match self.converter {
            Conversion::P010(_) => "P010",
            Conversion::VideoProcessor(_) => "NV12",
        }
    }
    pub(in crate::platform::windows) fn set_hdr_metadata(&mut self, metadata: HdrMetadata) {
        self.hdr_metadata = Some(metadata);
    }
    pub(in crate::platform::windows) fn set_bitrate(&mut self, kbps: u32) -> Result<bool> {
        self.backend.set_bitrate(kbps)
    }
    pub(in crate::platform::windows) fn keeps_references(&self) -> bool {
        self.backend.keeps_references()
    }
    pub(in crate::platform::windows) fn invalidate_references(
        &mut self,
        first: ReferenceStamp,
    ) -> Result<bool> {
        self.backend.invalidate_references(first)
    }
    pub(in crate::platform::windows) fn timeout(
        &self,
        requested: Option<u8>,
    ) -> Result<Option<i64>> {
        self.backend.timeout(requested.map_or(-1, i32::from))
    }
    pub(in crate::platform::windows) fn paint_pointer(&mut self, paint: bool) {
        self.overlay.suppress(!paint);
    }
    pub(in crate::platform::windows) fn pointer(
        &mut self,
        p: Option<&DXGI_OUTDUPL_POINTER_POSITION>,
        s: &DXGI_OUTDUPL_POINTER_SHAPE_INFO,
        bytes: &[u8],
    ) -> Result<()> {
        self.overlay.pointer(
            &self.device,
            p.map(|p| ((p.Position.x, p.Position.y), p.Visible.as_bool())),
            cursor::PointerShape {
                kind: s.Type as i32,
                width: s.Width,
                height: s.Height,
                pitch: s.Pitch,
                bytes,
            },
        )
    }
    fn prepare<'a>(
        &'a mut self,
        texture: &'a ID3D11Texture2D,
        background_changed: bool,
        mut stages: Option<&mut FrameStages>,
    ) -> Result<(&'a ID3D11Texture2D, &'a ID3D11Texture2D)> {
        let source = FrameStages::measure(stages.as_deref_mut(), Stage::Cursor, || {
            self.overlay.draw(texture, background_changed)
        })?;
        FrameStages::measure(stages, Stage::Convert, || {
            self.converter
                .draw(source, source.as_raw() != texture.as_raw())
        })?;
        Ok((source, self.converter.surface()))
    }
    #[cfg(test)]
    pub(in crate::platform::windows) fn surfaces(
        &mut self,
        texture: &ID3D11Texture2D,
        background_changed: bool,
    ) -> Result<(ID3D11Texture2D, ID3D11Texture2D)> {
        let (composed, converted) = self.prepare(texture, background_changed, None)?;
        Ok((composed.clone(), converted.clone()))
    }
    pub(in crate::platform::windows) fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        changed: bool,
        idr: bool,
        frame: &mut EncodedFrame,
        mut stages: Option<&mut FrameStages>,
    ) -> Result<()> {
        if changed {
            self.prepare(texture, frame.desktop_updated, stages.as_deref_mut())?;
        }
        self.backend
            .frame(self.converter.surface(), idr, stages, &mut |bytes, key| {
                frame.data.extend_from_slice(bytes);
                frame.is_key_frame = key;
            })?;
        frame.reference = self.backend.take_reference();
        if frame.is_key_frame
            && let Some(metadata) = self.hdr_metadata
        {
            super::hdr_sei::insert_mastering_display(&mut frame.data, metadata);
        }
        Ok(())
    }
}
