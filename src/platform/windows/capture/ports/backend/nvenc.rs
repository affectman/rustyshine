use super::{Backend, Config, Library, NvencPreset};
use crate::platform::windows::capture::video::stages::{FrameStages, Stage};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{
    ColorSpace, PassMode, ReferenceFrame, ReferenceStamp, VideoFormat,
};
use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::Graphics::Direct3D11::*,
    core::{GUID, Interface},
};
#[allow(
    nonstandard_style,
    dead_code,
    unused_imports,
    clippy::all,
    clippy::undocumented_unsafe_blocks,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes
)]
mod sdk {
    include!(concat!(env!("OUT_DIR"), "/nvenc.rs"));
}
use sdk::*;
const NV_ENC_CODEC_H264_GUID: GUID = GUID::from_u128(0x6bc827624e634ca4aa851e50f321f6bf);
const NV_ENC_CODEC_HEVC_GUID: GUID = GUID::from_u128(0x790cdc8845224d7b9425bda9975f7603);
const NV_ENC_HEVC_PROFILE_FREXT_GUID: GUID = GUID::from_u128(0x51ec32b51b4c453c9cbdb616bd621341);
const NV_ENC_HEVC_PROFILE_MAIN10_GUID: GUID = GUID::from_u128(0xfa4d2b6c3a5b411a80180a3f5e3c9be5);
const NV_ENC_CODEC_AV1_GUID: GUID = GUID::from_u128(0x0a3522890aa74759862d5d15cd16d254);
const NV_ENC_AV1_PROFILE_MAIN_GUID: GUID = GUID::from_u128(0x5f2a39f5f14e4f959a9eb76d568fcf97);
const NV_ENC_PRESET_P1_GUID: GUID = GUID::from_u128(0xfc0a8d3e45f84cf880c7298871590ebf);
const NV_ENC_PRESET_P2_GUID: GUID = GUID::from_u128(0xf581cfb888d6438193f0df13f9c27dab);
const NV_ENC_PRESET_P3_GUID: GUID = GUID::from_u128(0x368501103a07441f94d53670631f91f6);
const NV_ENC_PRESET_P4_GUID: GUID = GUID::from_u128(0x90a7b826df064862b9d2cd6d73a08681);
const NV_ENC_PRESET_P5_GUID: GUID = GUID::from_u128(0x21c6e6b4297a4cba998fb6cbde72ade3);
const NV_ENC_PRESET_P6_GUID: GUID = GUID::from_u128(0x8e75c27962994ab683020b215a335cf5);
const NV_ENC_PRESET_P7_GUID: GUID = GUID::from_u128(0x84848c126f714c13931b53e283f57974);
fn guid(id: GUID) -> _GUID {
    _GUID {
        Data1: id.data1,
        Data2: id.data2,
        Data3: id.data3,
        Data4: id.data4,
    }
}
fn matches(a: &_GUID, b: GUID) -> bool {
    a.Data1 == b.data1 && a.Data2 == b.data2 && a.Data3 == b.data3 && a.Data4 == b.data4
}
fn check(status: NVENCSTATUS, op: &str) -> Result<()> {
    ensure!(status == NV_ENC_SUCCESS, "{op}: NVENC status {status}");
    Ok(())
}

const SDK_MAJOR: u32 = NVENCAPI_VERSION & 0x00ff_ffff;
const SDK_MINOR: u32 = NVENCAPI_VERSION >> 24;
const DRIVER_API_REQUIRED: u32 = (SDK_MAJOR << 4) | SDK_MINOR;

fn check_api_version(max: u32) -> Result<()> {
    ensure!(
        max >= DRIVER_API_REQUIRED,
        "NVIDIA driver supports NVENC SDK {}.{}; this build requires {}.{}",
        max >> 4,
        max & 0xf,
        SDK_MAJOR,
        SDK_MINOR,
    );
    Ok(())
}

#[derive(Debug)]
struct UnexpectedBufferedFrame;

impl std::fmt::Display for UnexpectedBufferedFrame {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("NVENC buffered a frame in the zero-delay configuration")
    }
}

impl std::error::Error for UnexpectedBufferedFrame {}
macro_rules! nv {
    ($state:expr, $name:ident $(, $arg:expr)* $(,)?) => {{
        let call = $state.api.$name.context(stringify!($name))?;
        // SAFETY: the entry point comes from the function list of this session, which is open, and
        // each caller passes the arguments that entry point declares.
        check(unsafe { call($state.session $(, $arg)*) }, stringify!($name))
    }};
}
mod asynchronous;
pub(crate) use asynchronous::AsyncEncoder;
pub(super) struct Nvenc {
    api: NV_ENCODE_API_FUNCTION_LIST,
    session: *mut c_void,
    registered: *mut c_void,
    output: *mut c_void,
    surface: Option<ID3D11Texture2D>,
    size: (u32, u32),
    format: VideoFormat,
    /// The applied configuration, kept for nvEncReconfigureEncoder. `init.encodeConfig`
    /// points into the box, so the box must not move out of this struct.
    config: Option<Box<NV_ENC_CONFIG>>,
    init: NV_ENC_INITIALIZE_PARAMS,
    vbv: u32,
    references: Option<ReferenceState>,
    output_reference: Option<ReferenceFrame>,
    _library: Library,
}

const REFERENCE_FRAMES: u64 = 5;
// Fail closed if the driver does not round-trip the opaque submission timestamp.
static INVALID_REFERENCE_TIMESTAMPS: AtomicBool = AtomicBool::new(false);

struct ReferenceState {
    encoder: u128,
    submitted: u64,
    recovery_floor: u64,
    recovered: bool,
}

impl ReferenceState {
    fn newest_to_invalidate(&self, requested: ReferenceStamp) -> Option<u64> {
        let count = self
            .submitted
            .checked_sub(requested.timestamp)?
            .checked_add(1)?;
        (requested.encoder == self.encoder
            && requested.timestamp > self.recovery_floor
            && count < REFERENCE_FRAMES)
            .then_some(self.submitted)
    }

    fn submitted_frame(&mut self, idr: bool) -> ReferenceFrame {
        self.submitted += 1;
        let recovered = std::mem::take(&mut self.recovered) && !idr;
        if idr || recovered {
            self.recovery_floor = self.submitted;
        }
        ReferenceFrame {
            stamp: ReferenceStamp {
                encoder: self.encoder,
                timestamp: self.submitted,
            },
            recovered,
        }
    }
}
impl Drop for Nvenc {
    fn drop(&mut self) {
        // SAFETY: the bitstream buffer, the registered resource and the session were created by
        // this session and are released once, in reverse order.
        unsafe {
            if !self.output.is_null()
                && let Some(f) = self.api.nvEncDestroyBitstreamBuffer
            {
                f(self.session, self.output);
            }
            if !self.registered.is_null()
                && let Some(f) = self.api.nvEncUnregisterResource
            {
                f(self.session, self.registered);
            }
            if !self.session.is_null()
                && let Some(f) = self.api.nvEncDestroyEncoder
            {
                f(self.session);
            }
        }
    }
}
impl Nvenc {
    fn session(dev: &ID3D11Device) -> Result<Self> {
        let library = Library::load("nvEncodeAPI64.dll", false)?;
        let maximum: unsafe extern "system" fn(*mut u32) -> NVENCSTATUS = unsafe {
            // SAFETY: the vendor export has this WINAPI signature in nvEncodeAPI.h.
            std::mem::transmute(library.symbol(c"NvEncodeAPIGetMaxSupportedVersion")?)
        };
        let mut supported = 0;
        check(
            // SAFETY: the driver writes one version number to this initialized u32.
            unsafe { maximum(&mut supported) },
            "NvEncodeAPIGetMaxSupportedVersion",
        )?;
        check_api_version(supported)?;
        let create: unsafe extern "system" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS =
            // SAFETY: the vendor export has this WINAPI signature in nvEncodeAPI.h.
            unsafe { std::mem::transmute(library.symbol(c"NvEncodeAPICreateInstance")?) };
        let mut api = NV_ENCODE_API_FUNCTION_LIST {
            version: RS_NV_ENCODE_API_FUNCTION_LIST as u32,
            ..Default::default()
        };
        // SAFETY: the driver fills the function list whose version field is set.
        check(unsafe { create(&mut api) }, "NvEncodeAPICreateInstance")?;
        let mut state = Self {
            api,
            session: ptr::null_mut(),
            registered: ptr::null_mut(),
            output: ptr::null_mut(),
            surface: None,
            size: (0, 0),
            format: VideoFormat::H264,
            config: None,
            init: Default::default(),
            vbv: 0,
            references: None,
            output_reference: None,
            _library: library,
        };
        let mut open = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
            version: RS_NV_OPEN_ENCODE_SESSION_EX_PARAMS as u32,
            device: dev.as_raw(),
            deviceType: NV_ENC_DEVICE_TYPE_DIRECTX,
            apiVersion: NVENCAPI_VERSION,
            ..Default::default()
        };
        let call = state
            .api
            .nvEncOpenEncodeSessionEx
            .context("nvEncOpenEncodeSessionEx")?;
        check(
            // SAFETY: the open parameters and the session out-pointer live through the call.
            unsafe { call(&mut open, &mut state.session) },
            "open NVENC session",
        )?;
        Ok(state)
    }
    /// The codecs the driver offers in this session.
    fn codec_guids(&self) -> Result<Vec<_GUID>> {
        let mut n = 0;
        nv!(self, nvEncGetEncodeGUIDCount, &mut n)?;
        ensure!((1..=256).contains(&n), "Invalid NVENC codec count");
        let mut ids = vec![_GUID::default(); n as usize];
        nv!(self, nvEncGetEncodeGUIDs, ids.as_mut_ptr(), n, &mut n)?;
        ensure!(n as usize <= ids.len(), "NVENC codec count changed");
        ids.truncate(n as usize);
        Ok(ids)
    }
    pub(super) fn mask(dev: &ID3D11Device) -> Result<i32> {
        let ids = Self::session(dev)?.codec_guids()?;
        Ok(
            i32::from(ids.iter().any(|g| matches(g, NV_ENC_CODEC_H264_GUID)))
                | (i32::from(ids.iter().any(|g| matches(g, NV_ENC_CODEC_HEVC_GUID))) << 1)
                | (i32::from(ids.iter().any(|g| matches(g, NV_ENC_CODEC_AV1_GUID))) << 2),
        )
    }
    /// What the driver reports per codec. Only a session is opened, no encoder,
    /// so this is cheap enough for the panel's hardware passport.
    pub(super) fn caps(dev: &ID3D11Device) -> Result<crate::platform::hardware::NvencCaps> {
        use crate::platform::hardware::{NvencCaps, NvencCodecCaps};
        let s = Self::session(dev)?;
        let ids = s.codec_guids()?;
        let mut caps = NvencCaps::default();
        for (id, codec) in [
            (NV_ENC_CODEC_H264_GUID, VideoFormat::H264),
            (NV_ENC_CODEC_HEVC_GUID, VideoFormat::Hevc),
            (NV_ENC_CODEC_AV1_GUID, VideoFormat::Av1),
        ] {
            if !ids.iter().any(|g| matches(g, id)) {
                continue;
            }
            let query = |cap| s.capability(guid(id), cap).unwrap_or(0);
            if caps.engines.is_none() {
                caps.engines = u32::try_from(query(NV_ENC_CAPS_NUM_ENCODER_ENGINES))
                    .ok()
                    .filter(|&n| n > 0);
            }
            caps.codecs.push(NvencCodecCaps {
                codec,
                max_width: u32::try_from(query(NV_ENC_CAPS_WIDTH_MAX)).unwrap_or(0),
                max_height: u32::try_from(query(NV_ENC_CAPS_HEIGHT_MAX)).unwrap_or(0),
                bit10: query(NV_ENC_CAPS_SUPPORT_10BIT_ENCODE) != 0,
                yuv444: query(NV_ENC_CAPS_SUPPORT_YUV444_ENCODE) != 0,
                async_encode: query(NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT) != 0,
                ref_invalidation: query(NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION) != 0,
            });
        }
        Ok(caps)
    }
    pub(super) fn open(dev: &ID3D11Device, c: &Config) -> Result<Self> {
        ensure!(
            c.format != VideoFormat::Hevc444,
            "HEVC 4:4:4 requires the BGRA encoder path"
        );
        Self::configured(dev, c, false)
    }

    fn configured(dev: &ID3D11Device, c: &Config, asynchronous: bool) -> Result<Self> {
        Self::configure(
            dev,
            c,
            asynchronous,
            c.many_references && !INVALID_REFERENCE_TIMESTAMPS.load(Ordering::Relaxed),
        )
    }

    fn configure(
        dev: &ID3D11Device,
        c: &Config,
        asynchronous: bool,
        allow_rfi: bool,
    ) -> Result<Self> {
        let mut s = Self::session(dev)?;
        s.size = (c.width, c.height);
        s.format = c.format;
        let codec = guid(match c.format {
            VideoFormat::H264 => NV_ENC_CODEC_H264_GUID,
            VideoFormat::Hevc | VideoFormat::HevcMain10 | VideoFormat::Hevc444 => {
                NV_ENC_CODEC_HEVC_GUID
            }
            VideoFormat::Av1 => NV_ENC_CODEC_AV1_GUID,
        });
        let rfi = allow_rfi
            && matches!(
                c.format,
                VideoFormat::H264 | VideoFormat::Hevc | VideoFormat::HevcMain10
            )
            && s.api.nvEncInvalidateRefFrames.is_some()
            && [
                NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION,
                NV_ENC_CAPS_SUPPORT_MULTIPLE_REF_FRAMES,
            ]
            .into_iter()
            .all(|cap| s.capability(codec, cap).is_ok_and(|value| value != 0));
        if asynchronous {
            ensure!(
                s.capability(codec, NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT)? != 0,
                "Driver does not support asynchronous NVENC"
            );
        }
        if c.format == VideoFormat::Hevc444 {
            ensure!(
                s.capability(codec, NV_ENC_CAPS_SUPPORT_YUV444_ENCODE)? != 0,
                "Driver does not support HEVC 4:4:4"
            );
        }
        let hdr = c.format == VideoFormat::HevcMain10;
        if hdr {
            ensure!(
                c.matrix == ColorSpace::Rec2020 && !c.full,
                "HDR10 requires limited-range BT.2020"
            );
            ensure!(
                s.capability(codec, NV_ENC_CAPS_SUPPORT_10BIT_ENCODE)? != 0,
                "Driver does not support HEVC Main10"
            );
        }
        ensure!(c.vbv <= 400, "Invalid NVENC VBV increase");
        let preset_id = guid(match c.preset {
            NvencPreset::P1 => NV_ENC_PRESET_P1_GUID,
            NvencPreset::P2 => NV_ENC_PRESET_P2_GUID,
            NvencPreset::P3 => NV_ENC_PRESET_P3_GUID,
            NvencPreset::P4 => NV_ENC_PRESET_P4_GUID,
            NvencPreset::P5 => NV_ENC_PRESET_P5_GUID,
            NvencPreset::P6 => NV_ENC_PRESET_P6_GUID,
            NvencPreset::P7 => NV_ENC_PRESET_P7_GUID,
        });
        let mut preset = NV_ENC_PRESET_CONFIG {
            version: RS_NV_PRESET_CONFIG as u32,
            ..Default::default()
        };
        preset.presetCfg.version = RS_NV_CONFIG as u32;
        nv!(
            s,
            nvEncGetEncodePresetConfigEx,
            codec,
            preset_id,
            NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            &mut preset
        )?;
        let cfg = &mut preset.presetCfg;
        cfg.gopLength = NVENC_INFINITE_GOPLENGTH;
        cfg.frameIntervalP = 1;
        rate_control(&mut cfg.rcParams, c);
        let colors = color_description(c.matrix, hdr);
        match c.format {
            VideoFormat::Av1 => configure_av1(cfg, c, colors),
            VideoFormat::H264 => configure_h264(cfg, c, colors, rfi),
            VideoFormat::Hevc | VideoFormat::HevcMain10 | VideoFormat::Hevc444 => {
                configure_hevc(cfg, c, colors, rfi);
            }
        }
        let mut config = Box::new(*cfg);
        let mut init = NV_ENC_INITIALIZE_PARAMS {
            version: RS_NV_INITIALIZE_PARAMS as u32,
            encodeGUID: codec,
            presetGUID: preset_id,
            encodeWidth: c.width,
            encodeHeight: c.height,
            darWidth: c.width,
            darHeight: c.height,
            frameRateNum: c.fps,
            frameRateDen: 1,
            enablePTD: 1,
            enableEncodeAsync: asynchronous.into(),
            encodeConfig: &mut *config,
            tuningInfo: NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            ..Default::default()
        };
        if let Err(error) = nv!(s, nvEncInitializeEncoder, &mut init) {
            if rfi {
                tracing::warn!(%error, "NVENC reference frame initialization failed, using IDR");
                drop(s);
                return Self::configure(dev, c, asynchronous, false);
            }
            return Err(error);
        }
        s.config = Some(config);
        s.init = init;
        s.vbv = c.vbv;
        s.references = rfi.then(|| ReferenceState {
            encoder: uuid::Uuid::new_v4().as_u128(),
            submitted: 0,
            recovery_floor: 0,
            recovered: false,
        });
        Ok(s)
    }

    fn capability(&self, codec: _GUID, cap: NV_ENC_CAPS) -> Result<i32> {
        let mut caps = NV_ENC_CAPS_PARAM {
            version: RS_NV_CAPS as u32,
            capsToQuery: cap,
            ..Default::default()
        };
        let mut supported = 0;
        nv!(self, nvEncGetEncodeCaps, codec, &mut caps, &mut supported)?;
        Ok(supported)
    }

    fn keeps_references(&self) -> bool {
        self.references.is_some()
    }

    fn invalidation_end(&self, first: ReferenceStamp) -> Option<u64> {
        self.references.as_ref()?.newest_to_invalidate(first)
    }

    fn invalidate_references(&mut self, first: ReferenceStamp) -> Result<bool> {
        let Some(last) = self.invalidation_end(first) else {
            return Ok(false);
        };
        let invalidate = self
            .api
            .nvEncInvalidateRefFrames
            .context("nvEncInvalidateRefFrames")?;
        for timestamp in first.timestamp..=last {
            // SAFETY: The session is live and only called by its serialized capture
            // owner. The timestamps were submitted on this session, after its last recovery.
            let status = unsafe { invalidate(self.session, timestamp) };
            check(status, "nvEncInvalidateRefFrames")?;
        }
        if let Some(references) = &mut self.references {
            references.recovered = true;
        }
        Ok(true)
    }

    fn next_reference(&mut self, idr: bool) -> Option<ReferenceFrame> {
        self.references
            .as_mut()
            .map(|state| state.submitted_frame(idr))
    }

    fn complete_reference(&mut self, frame: Option<ReferenceFrame>, idr: bool) {
        if idr && let Some((state, frame)) = self.references.as_mut().zip(frame) {
            state.recovery_floor = state.recovery_floor.max(frame.stamp.timestamp);
        }
    }

    /// Retarget CBR without resetting rate control or forcing an IDR.
    pub(super) fn set_bitrate(&mut self, kbps: u32) -> Result<()> {
        let config = self.config.as_mut().context("NVENC is not initialized")?;
        let bitrate = kbps.saturating_mul(1000);
        let fps = self.init.frameRateNum.max(1);
        let rc = &mut config.rcParams;
        rc.averageBitRate = bitrate;
        rc.maxBitRate = bitrate;
        rc.vbvBufferSize = (u64::from(bitrate / fps) * u64::from(100 + self.vbv) / 100) as u32;
        rc.vbvInitialDelay = rc.vbvBufferSize;
        self.init.encodeConfig = &mut **config;
        let mut params = NV_ENC_RECONFIGURE_PARAMS {
            version: RS_NV_RECONFIGURE_PARAMS as u32,
            reInitEncodeParams: self.init,
            ..Default::default()
        };
        params.set_resetEncoder(0);
        params.set_forceIDR(0);
        nv!(self, nvEncReconfigureEncoder, &mut params)
    }
}
/// The VUI colour description of a stream: primaries, transfer and matrix.
type Colors = (
    NV_ENC_VUI_COLOR_PRIMARIES,
    NV_ENC_VUI_TRANSFER_CHARACTERISTIC,
    NV_ENC_VUI_MATRIX_COEFFS,
);

/// Constant bitrate with a buffer of one frame, grown by the configured share, and
/// nothing that delays a frame.
fn rate_control(rc: &mut NV_ENC_RC_PARAMS, c: &Config) {
    rc.rateControlMode = NV_ENC_PARAMS_RC_CBR;
    rc.averageBitRate = c.bitrate;
    rc.maxBitRate = c.bitrate;
    match c.passes {
        PassMode::Auto => {}
        PassMode::Single => rc.multiPass = NV_ENC_MULTI_PASS_DISABLED,
        PassMode::Quarter => rc.multiPass = NV_ENC_TWO_PASS_QUARTER_RESOLUTION,
        PassMode::Full => rc.multiPass = NV_ENC_TWO_PASS_FULL_RESOLUTION,
    }
    if let Some(enabled) = c.aq {
        rc.set_enableAQ(u32::from(enabled));
    }
    rc.vbvBufferSize = (u64::from(c.bitrate / c.fps) * u64::from(100 + c.vbv) / 100) as u32;
    rc.vbvInitialDelay = rc.vbvBufferSize;
    rc.set_enableLookahead(0);
    rc.set_zeroReorderDelay(1);
}

fn color_description(matrix: ColorSpace, hdr: bool) -> Colors {
    match matrix {
        ColorSpace::Rec601 => (
            NV_ENC_VUI_COLOR_PRIMARIES_SMPTE170M,
            NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE170M,
            NV_ENC_VUI_MATRIX_COEFFS_SMPTE170M,
        ),
        ColorSpace::Rec2020 => (
            NV_ENC_VUI_COLOR_PRIMARIES_BT2020,
            if hdr {
                NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE2084
            } else {
                NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709
            },
            NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL,
        ),
        ColorSpace::Rec709 => (
            NV_ENC_VUI_COLOR_PRIMARIES_BT709,
            NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709,
            NV_ENC_VUI_MATRIX_COEFFS_BT709,
        ),
    }
}

fn configure_av1(cfg: &mut NV_ENC_CONFIG, c: &Config, (primaries, transfer, matrix): Colors) {
    cfg.profileGUID = guid(NV_ENC_AV1_PROFILE_MAIN_GUID);
    // SAFETY: The preset was fetched for the AV1 GUID, so its codec union holds AV1.
    let av1 = unsafe { &mut cfg.encodeCodecConfig.av1Config };
    av1.set_outputAnnexBFormat(0);
    av1.set_disableSeqHdr(0);
    av1.set_repeatSeqHdr(1);
    av1.set_chromaFormatIDC(1);
    av1.inputBitDepth = NV_ENC_BIT_DEPTH_8;
    av1.outputBitDepth = NV_ENC_BIT_DEPTH_8;
    av1.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    av1.colorPrimaries = primaries;
    av1.transferCharacteristics = transfer;
    av1.matrixCoefficients = matrix;
    av1.colorRange = u32::from(c.full);
    av1.chromaSamplePosition = 1;
}

fn configure_hevc(cfg: &mut NV_ENC_CONFIG, c: &Config, colors: Colors, rfi: bool) {
    let hdr = c.format == VideoFormat::HevcMain10;
    if c.format == VideoFormat::Hevc444 {
        cfg.profileGUID = guid(NV_ENC_HEVC_PROFILE_FREXT_GUID);
    }
    if hdr {
        cfg.profileGUID = guid(NV_ENC_HEVC_PROFILE_MAIN10_GUID);
    }
    // SAFETY: The preset was fetched for the HEVC GUID, so its codec union holds HEVC.
    let h = unsafe { &mut cfg.encodeCodecConfig.hevcConfig };
    h.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    h.maxNumRefFramesInDPB = 1;
    h.numRefL0 = NV_ENC_NUM_REF_FRAMES_1;
    h.set_repeatSPSPPS(1);
    if rfi {
        h.maxNumRefFramesInDPB = REFERENCE_FRAMES as u32;
        h.numRefL0 = NV_ENC_NUM_REF_FRAMES_1;
    }
    if c.format == VideoFormat::Hevc444 {
        h.set_chromaFormatIDC(3);
        h.inputBitDepth = NV_ENC_BIT_DEPTH_8;
        h.outputBitDepth = NV_ENC_BIT_DEPTH_8;
    }
    if hdr {
        h.set_chromaFormatIDC(1);
        h.inputBitDepth = NV_ENC_BIT_DEPTH_10;
        h.outputBitDepth = NV_ENC_BIT_DEPTH_10;
    }
    describe_colors(&mut h.hevcVUIParameters, c, colors);
}

fn configure_h264(cfg: &mut NV_ENC_CONFIG, c: &Config, colors: Colors, rfi: bool) {
    // SAFETY: The preset was fetched for the H.264 GUID, so its codec union holds H.264.
    let h = unsafe { &mut cfg.encodeCodecConfig.h264Config };
    h.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    h.maxNumRefFrames = if rfi { REFERENCE_FRAMES as u32 } else { 1 };
    h.numRefL0 = NV_ENC_NUM_REF_FRAMES_1;
    h.set_repeatSPSPPS(1);
    describe_colors(&mut h.h264VUIParameters, c, colors);
}

/// H.264 and HEVC carry the colour description in the same VUI structure.
fn describe_colors(
    vui: &mut NV_ENC_CONFIG_H264_VUI_PARAMETERS,
    c: &Config,
    (primaries, transfer, matrix): Colors,
) {
    vui.videoSignalTypePresentFlag = 1;
    vui.colourDescriptionPresentFlag = 1;
    vui.videoFullRangeFlag = c.full.into();
    (
        vui.colourPrimaries,
        vui.transferCharacteristics,
        vui.colourMatrix,
    ) = (primaries, transfer, matrix);
}

struct DriverGuard<F: FnOnce() -> Result<()>>(Option<F>);
impl<F: FnOnce() -> Result<()>> DriverGuard<F> {
    fn release(mut self) -> Result<()> {
        self.0.take().unwrap()()
    }
}
impl<F: FnOnce() -> Result<()>> Drop for DriverGuard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            let _ = f();
        }
    }
}
impl Nvenc {
    fn register(&self, texture: &ID3D11Texture2D) -> Result<*mut c_void> {
        self.register_format(
            texture,
            if self.format == VideoFormat::HevcMain10 {
                NV_ENC_BUFFER_FORMAT_YUV420_10BIT
            } else {
                NV_ENC_BUFFER_FORMAT_NV12
            },
        )
    }

    fn register_format(
        &self,
        texture: &ID3D11Texture2D,
        format: NV_ENC_BUFFER_FORMAT,
    ) -> Result<*mut c_void> {
        let mut reg = NV_ENC_REGISTER_RESOURCE {
            version: RS_NV_REGISTER_RESOURCE as u32,
            resourceType: NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
            resourceToRegister: texture.as_raw(),
            width: self.size.0,
            height: self.size.1,
            bufferFormat: format,
            ..Default::default()
        };
        nv!(self, nvEncRegisterResource, &mut reg)?;
        Ok(reg.registeredResource)
    }
    fn output_buffer(&self) -> Result<*mut c_void> {
        let mut output = NV_ENC_CREATE_BITSTREAM_BUFFER {
            version: RS_NV_CREATE_BITSTREAM_BUFFER as u32,
            ..Default::default()
        };
        nv!(self, nvEncCreateBitstreamBuffer, &mut output)?;
        Ok(output.bitstreamBuffer)
    }
    fn map(
        &self,
        registered: *mut c_void,
        stages: Option<&mut FrameStages>,
    ) -> Result<NV_ENC_MAP_INPUT_RESOURCE> {
        let mut map = NV_ENC_MAP_INPUT_RESOURCE {
            version: RS_NV_MAP_INPUT_RESOURCE as u32,
            registeredResource: registered,
            ..Default::default()
        };
        FrameStages::measure(stages, Stage::NvMap, || {
            nv!(self, nvEncMapInputResource, &mut map)
        })?;
        Ok(map)
    }
    fn submit(
        &self,
        map: &NV_ENC_MAP_INPUT_RESOURCE,
        output: *mut c_void,
        event: *mut c_void,
        idr: bool,
        reference: Option<ReferenceFrame>,
        stages: Option<&mut FrameStages>,
    ) -> Result<()> {
        let mut pic = NV_ENC_PIC_PARAMS {
            version: RS_NV_PIC_PARAMS as u32,
            completionEvent: event,
            inputWidth: self.size.0,
            inputHeight: self.size.1,
            inputBuffer: map.mappedResource,
            bufferFmt: map.mappedBufferFmt,
            outputBitstream: output,
            inputTimeStamp: reference.map_or(0, |frame| frame.stamp.timestamp),
            pictureStruct: NV_ENC_PIC_STRUCT_FRAME,
            encodePicFlags: match (idr, self.format) {
                (true, VideoFormat::Av1) => NV_ENC_PIC_FLAG_FORCEIDR as u32,
                (true, _) => (NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS) as u32,
                (false, _) => 0,
            },
            ..Default::default()
        };
        FrameStages::measure(stages, Stage::NvSubmit, || {
            let encode = self.api.nvEncEncodePicture.context("nvEncEncodePicture")?;
            // SAFETY: the picture parameters point at the mapped input and the output buffer of
            // this session, alive until the frame is read.
            let status = unsafe { encode(self.session, &mut pic) };
            if !event.is_null() && status == NV_ENC_ERR_NEED_MORE_INPUT {
                return Err(UnexpectedBufferedFrame.into());
            }
            check(status, "nvEncEncodePicture")
        })
    }
    fn read_output(
        &self,
        output: *mut c_void,
        reference: Option<ReferenceFrame>,
        mut stages: Option<&mut FrameStages>,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<bool> {
        let mut lock = NV_ENC_LOCK_BITSTREAM {
            version: RS_NV_LOCK_BITSTREAM as u32,
            outputBitstream: output,
            ..Default::default()
        };
        FrameStages::measure(stages.as_deref_mut(), Stage::NvLock, || {
            nv!(self, nvEncLockBitstream, &mut lock)
        })?;
        let locked = DriverGuard(Some(|| nv!(self, nvEncUnlockBitstream, output)));
        ensure!(
            !lock.bitstreamBufferPtr.is_null() && lock.bitstreamSizeInBytes > 0,
            "Empty NVENC bitstream"
        );
        if reference.is_some_and(|frame| lock.outputTimeStamp != frame.stamp.timestamp) {
            INVALID_REFERENCE_TIMESTAMPS.store(true, Ordering::Relaxed);
            anyhow::bail!("NVENC returned the wrong reference frame timestamp");
        }
        let idr = lock.pictureType == NV_ENC_PIC_TYPE_IDR;
        FrameStages::measure(stages.as_deref_mut(), Stage::BitstreamCopy, || {
            out(
                // SAFETY: the locked bitstream is valid for `bitstreamSizeInBytes` until it is
                // unlocked below.
                unsafe {
                    std::slice::from_raw_parts(
                        lock.bitstreamBufferPtr.cast(),
                        lock.bitstreamSizeInBytes as usize,
                    )
                },
                idr,
            )
        });
        FrameStages::measure(stages, Stage::NvUnlock, || locked.release())?;
        Ok(idr)
    }
}

impl Backend for Nvenc {
    fn keeps_references(&self) -> bool {
        Nvenc::keeps_references(self)
    }
    fn invalidate_references(&mut self, first: ReferenceStamp) -> Result<bool> {
        Nvenc::invalidate_references(self, first)
    }
    fn take_reference(&mut self) -> Option<ReferenceFrame> {
        self.output_reference.take()
    }
    fn set_bitrate(&mut self, kbps: u32) -> Result<bool> {
        Nvenc::set_bitrate(self, kbps).map(|()| true)
    }
    fn bind(&mut self, texture: &ID3D11Texture2D) -> Result<()> {
        self.registered = self.register(texture)?;
        self.surface = Some(texture.clone());
        self.output = self.output_buffer()?;
        Ok(())
    }
    fn frame(
        &mut self,
        _: &ID3D11Texture2D,
        idr: bool,
        mut stages: Option<&mut FrameStages>,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<()> {
        let reference = self.next_reference(idr);
        let map = self.map(self.registered, stages.as_deref_mut())?;
        let mapping = DriverGuard(Some(|| {
            nv!(self, nvEncUnmapInputResource, map.mappedResource)
        }));
        self.submit(
            &map,
            self.output,
            ptr::null_mut(),
            idr,
            reference,
            stages.as_deref_mut(),
        )?;
        let idr = self.read_output(self.output, reference, stages.as_deref_mut(), out)?;
        FrameStages::measure(stages, Stage::NvUnmap, || mapping.release())?;
        self.complete_reference(reference, idr);
        self.output_reference = reference;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfi_leaves_a_recent_reference_and_rejects_a_stale_encoder() {
        let mut sequence = ReferenceState {
            encoder: 99,
            submitted: 0,
            recovery_floor: 0,
            recovered: false,
        };
        let key = sequence.submitted_frame(true).stamp;
        let old = sequence.submitted_frame(false).stamp;
        let target = sequence.submitted_frame(false).stamp;
        for _ in 0..3 {
            sequence.submitted_frame(false);
        }
        assert_eq!(sequence.newest_to_invalidate(target), Some(6));
        assert_eq!(sequence.newest_to_invalidate(old), None);
        assert_eq!(sequence.newest_to_invalidate(key), None);
        assert_eq!(
            sequence.newest_to_invalidate(ReferenceStamp {
                encoder: 23,
                ..target
            }),
            None
        );
        assert_eq!(
            sequence.newest_to_invalidate(ReferenceStamp {
                timestamp: 7,
                ..target
            }),
            None
        );

        sequence.recovered = true;
        assert!(sequence.submitted_frame(false).recovered);
        assert_eq!(sequence.newest_to_invalidate(target), None);
        sequence.recovered = true;
        assert!(!sequence.submitted_frame(true).recovered);
        assert!(!sequence.submitted_frame(false).recovered);
    }

    #[test]
    fn driver_sdk_probe_compares_the_wire_major_and_minor_fields() {
        assert!(check_api_version(DRIVER_API_REQUIRED).is_ok());
        assert!(check_api_version(DRIVER_API_REQUIRED + 1).is_ok());
        let old = DRIVER_API_REQUIRED - 1;
        let error = check_api_version(old).unwrap_err().to_string();
        assert!(error.contains("this build requires"));
        assert!(error.contains(&format!("{}.{}", old >> 4, old & 0xf)));
    }
}
