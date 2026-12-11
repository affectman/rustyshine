use super::{Backend, Config, Library};
use crate::platform::windows::capture::video::stages::{FrameStages, Stage};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::ColorSpace;
use std::{
    ptr,
    time::{Duration, Instant},
};
use windows::{
    Win32::Graphics::{Direct3D11::*, Dxgi::Common::*},
    core::Interface,
};
#[allow(
    nonstandard_style,
    dead_code,
    clippy::all,
    clippy::undocumented_unsafe_blocks,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes
)]
mod sdk {
    include!(concat!(env!("OUT_DIR"), "/qsv.rs"));
}
use sdk::*;
fn check(status: mfxStatus, operation: &str) -> Result<()> {
    ensure!(status >= 0, "{operation}: oneVPL status {status}");
    Ok(())
}
macro_rules! dispatcher {
    ($($field:ident: $ty:ty = $symbol:literal),+ $(,)?) => {
        struct Dispatcher {
            $($field: $ty,)+
            _library: Library,
        }
        impl Dispatcher {
            fn load() -> Result<Self> {
                let library = Library::load("libvpl.dll", true)?;
                Ok(Self {
                    // SAFETY: each symbol is a libvpl export with the signature of its field, and
                    // the library stays loaded in `_library`.
                    $($field: unsafe {
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(
                            library.symbol($symbol)?,
                        )
                    },)+
                    _library: library,
                })
            }
        }
    }
}
dispatcher!(
    load: RsMFXLoad = c"MFXLoad",
    unload: RsMFXUnload = c"MFXUnload",
    config: RsMFXCreateConfig = c"MFXCreateConfig",
    filter: RsMFXSetConfigFilterProperty = c"MFXSetConfigFilterProperty",
    session: RsMFXCreateSession = c"MFXCreateSession",
    close: RsMFXClose = c"MFXClose",
    handle: RsMFXVideoCORE_SetHandle = c"MFXVideoCORE_SetHandle",
    init: RsMFXVideoENCODE_Init = c"MFXVideoENCODE_Init",
    finish: RsMFXVideoENCODE_Close = c"MFXVideoENCODE_Close",
    encode: RsMFXVideoENCODE_EncodeFrameAsync = c"MFXVideoENCODE_EncodeFrameAsync",
    sync: RsMFXVideoCORE_SyncOperation = c"MFXVideoCORE_SyncOperation",
    surface: RsMFXMemory_GetSurfaceForEncode = c"MFXMemory_GetSurfaceForEncode",
);
struct Session {
    api: Dispatcher,
    loader: mfxLoader,
    session: mfxSession,
    initialized: bool,
}
impl Session {
    fn close_encoder(&mut self) {
        if self.initialized {
            // SAFETY: the encoder was initialized on this open session.
            unsafe {
                (self.api.finish.unwrap())(self.session);
            }
            self.initialized = false;
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close_encoder();
        // SAFETY: the session and the loader belong to this dispatcher and are closed once, the
        // session first.
        unsafe {
            if !self.session.is_null() {
                (self.api.close.unwrap())(self.session);
            }
            (self.api.unload.unwrap())(self.loader);
        }
    }
}
struct Surface(*mut mfxFrameSurface1);
impl Surface {
    fn interface(&self) -> &mfxFrameSurfaceInterface {
        // SAFETY: the surface came from oneVPL with a non-null frame interface, checked before it
        // was wrapped.
        unsafe { &*(*self.0).__bindgen_anon_1.FrameInterface }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: a surface oneVPL handed out is released once through its own interface.
        unsafe {
            if let Some(release) = self.interface().Release {
                release(self.0);
            }
        }
    }
}
// Close the session before freeing descriptors or an input surface retained across a sync timeout.
pub(super) struct Qsv {
    session: Session,
    in_flight: Option<Surface>,
    staging: ID3D11Texture2D,
    context: ID3D11DeviceContext,
    bytes: Vec<u8>,
    stream: Box<mfxBitstream>,
    control: Box<mfxEncodeCtrl>,
    width: usize,
    height: usize,
}
impl Drop for Qsv {
    fn drop(&mut self) {
        self.session.close_encoder();
        // Release through the surface vtable while the dispatcher and session are still live.
        self.in_flight.take();
    }
}
impl Qsv {
    pub(super) fn open(dev: &ID3D11Device, c: &Config) -> Result<Self> {
        // SAFETY: oneVPL calls on the loader and session this creates, with configuration,
        // parameter and extension buffers that are locals living through each call.
        unsafe {
            let api = Dispatcher::load()?;
            let loader = (api.load.unwrap())();
            ensure!(!loader.is_null(), "Intel oneVPL loader");
            let mut s = Session {
                loader,
                api,
                session: ptr::null_mut(),
                initialized: false,
            };
            for (name, value) in [
                (c"mfxImplDescription.Impl", MFX_IMPL_TYPE_HARDWARE as u32),
                (c"mfxImplDescription.VendorID", 0x8086),
                (
                    c"mfxImplDescription.AccelerationMode",
                    MFX_ACCEL_MODE_VIA_D3D11 as u32,
                ),
            ] {
                let cfg = (s.api.config.unwrap())(loader);
                ensure!(!cfg.is_null(), "oneVPL config");
                let v = mfxVariant {
                    Type: MFX_VARIANT_TYPE_U32,
                    Data: mfxVariant_data { U32: value },
                    ..Default::default()
                };
                check(
                    (s.api.filter.unwrap())(cfg, name.as_ptr().cast(), v),
                    "hardware filter",
                )?;
            }
            check(
                (s.api.session.unwrap())(loader, 0, &mut s.session),
                "create session",
            )?;
            check(
                (s.api.handle.unwrap())(s.session, MFX_HANDLE_D3D11_DEVICE, dev.as_raw()),
                "set device",
            )?;
            let mut p = mfxVideoParam {
                AsyncDepth: 1,
                IOPattern: MFX_IOPATTERN_IN_SYSTEM_MEMORY as u16,
                ..Default::default()
            };
            let m = &mut p.__bindgen_anon_1.mfx;
            m.CodecId = MFX_CODEC_AVC as u32;
            m.BRCParamMultiplier = (1 + c.bitrate / 65_000_000) as u16;
            let rc = &mut m.__bindgen_anon_1.__bindgen_anon_1;
            rc.TargetUsage = MFX_TARGETUSAGE_BEST_SPEED as u16;
            rc.GopRefDist = 1;
            rc.NumRefFrame = 1;
            rc.RateControlMethod = MFX_RATECONTROL_CBR as u16;
            rc.__bindgen_anon_2.TargetKbps =
                (c.bitrate / 1000 / u32::from(m.BRCParamMultiplier)) as u16;
            let i = &mut m.FrameInfo;
            i.FourCC = MFX_FOURCC_NV12 as u32;
            i.ChromaFormat = MFX_CHROMAFORMAT_YUV420 as u16;
            i.PicStruct = MFX_PICSTRUCT_PROGRESSIVE as u16;
            let rect = &mut i.__bindgen_anon_1.__bindgen_anon_1;
            rect.Width = c.width.next_multiple_of(16).try_into()?;
            rect.Height = c.height.next_multiple_of(16).try_into()?;
            rect.CropW = c.width.try_into()?;
            rect.CropH = c.height.try_into()?;
            i.FrameRateExtN = c.fps;
            i.FrameRateExtD = 1;
            let prim = match c.matrix {
                ColorSpace::Rec601 => 6,
                ColorSpace::Rec709 => 1,
                ColorSpace::Rec2020 => 9,
            };
            let mut signal = mfxExtVideoSignalInfo {
                Header: mfxExtBuffer {
                    BufferId: MFX_EXTBUFF_VIDEO_SIGNAL_INFO as u32,
                    BufferSz: size_of::<mfxExtVideoSignalInfo>() as u32,
                },
                VideoFormat: 5,
                VideoFullRange: c.full.into(),
                ColourDescriptionPresent: 1,
                ColourPrimaries: prim,
                MatrixCoefficients: prim,
                TransferCharacteristics: if c.matrix == ColorSpace::Rec2020 {
                    14
                } else {
                    prim
                },
            };
            let mut ext = &mut signal.Header as *mut _;
            p.ExtParam = &mut ext;
            p.NumExtParam = 1;
            let status = (s.api.init.unwrap())(s.session, &mut p);
            s.initialized = status >= 0;
            check(status, "initialize encoder")?;
            ensure!(
                status != MFX_WRN_PARTIAL_ACCELERATION,
                "Partial Intel acceleration"
            );
            let mut staging = None;
            dev.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: c.width,
                    Height: c.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Format: DXGI_FORMAT_NV12,
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut staging),
            )?;
            Ok(Self {
                session: s,
                in_flight: None,
                staging: staging.context("QSV staging texture")?,
                context: dev.GetImmediateContext()?,
                width: c.width as usize,
                height: c.height as usize,
                bytes: vec![0; (c.width as usize * c.height as usize * 3).max(1024 * 1024)],
                stream: Box::default(),
                control: Box::default(),
            })
        }
    }
    fn transfer(&self, tex: &ID3D11Texture2D, s: &Surface) -> Result<()> {
        // SAFETY: the surface is mapped for writing before its planes are touched, each copy stays
        // within the pitch checked above, and the staging texture is unmapped before
        // returning.
        unsafe {
            let api = s.interface();
            let unmap = api.Unmap.context("oneVPL Unmap")?;
            check(
                api.Map.context("oneVPL Map")?(s.0, RS_MFX_MAP_WRITE as _),
                "map surface",
            )?;
            self.context.CopyResource(&self.staging, tex);
            let mut mapped = Default::default();
            let result = self
                .context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(anyhow::Error::from)
                .and_then(|()| {
                    let data = &(*s.0).Data;
                    let pitch = ((usize::from(data.PitchHigh)) << 16)
                        | usize::from(data.__bindgen_anon_2.Pitch);
                    let y = data.__bindgen_anon_3.Y;
                    let uv = data.__bindgen_anon_4.UV;
                    let src = mapped.pData.cast::<u8>();
                    let row = mapped.RowPitch as usize;
                    let valid = !src.is_null()
                        && !y.is_null()
                        && !uv.is_null()
                        && pitch >= self.width
                        && row >= self.width;
                    if valid {
                        for (plane, start, rows) in
                            [(y, 0, self.height), (uv, self.height, self.height / 2)]
                        {
                            for j in 0..rows {
                                ptr::copy_nonoverlapping(
                                    src.add((j + start) * row),
                                    plane.add(j * pitch),
                                    self.width,
                                );
                            }
                        }
                    }
                    self.context.Unmap(&self.staging, 0);
                    ensure!(valid, "Invalid mapped NV12 planes");
                    Ok(())
                });
            let status = unmap(s.0);
            result?;
            check(status, "unmap surface")
        }
    }
}
impl Backend for Qsv {
    fn frame(
        &mut self,
        tex: &ID3D11Texture2D,
        idr: bool,
        stages: Option<&mut FrameStages>,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<()> {
        // SAFETY: the surface, bitstream and control live in `self` until the sync point completes,
        // and the output slice stays within the bitstream buffer.
        FrameStages::measure(stages, Stage::Backend, || unsafe {
            ensure!(self.in_flight.is_none(), "QSV previous frame pending");
            let s = &self.session;
            let mut raw = ptr::null_mut();
            check(
                (s.api.surface.unwrap())(s.session, &mut raw),
                "input surface",
            )?;
            ensure!(
                !raw.is_null() && !(*raw).__bindgen_anon_1.FrameInterface.is_null(),
                "Invalid oneVPL surface"
            );
            let surf = Surface(raw);
            self.transfer(tex, &surf)?;
            *self.stream = mfxBitstream {
                Data: self.bytes.as_mut_ptr(),
                MaxLength: self.bytes.len().try_into()?,
                ..Default::default()
            };
            *self.control = mfxEncodeCtrl {
                FrameType: if idr {
                    (MFX_FRAMETYPE_I | MFX_FRAMETYPE_REF | MFX_FRAMETYPE_IDR) as u16
                } else {
                    0
                },
                ..Default::default()
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut point = ptr::null_mut();
            loop {
                let status = (s.api.encode.unwrap())(
                    s.session,
                    &mut *self.control,
                    raw,
                    &mut *self.stream,
                    &mut point,
                );
                if status != MFX_WRN_DEVICE_BUSY {
                    check(status, "submit frame")?;
                    break;
                }
                ensure!(Instant::now() < deadline, "Intel device busy");
                std::thread::sleep(Duration::from_millis(1));
            }
            ensure!(!point.is_null(), "Missing Intel sync point");
            self.in_flight = Some(surf);
            let status = (s.api.sync.unwrap())(s.session, point, 2000);
            ensure!(status == MFX_ERR_NONE, "QSV sync: {status}");
            self.in_flight = None;
            let bs = &self.stream;
            let start = bs.DataOffset as usize;
            let end = start
                .checked_add(bs.DataLength as usize)
                .context("QSV length")?;
            ensure!(end > start, "Empty QSV bitstream");
            out(
                self.bytes.get(start..end).context("QSV bitstream bounds")?,
                bs.FrameType & MFX_FRAMETYPE_IDR as u16 != 0,
            );
            Ok(())
        })
    }
}
