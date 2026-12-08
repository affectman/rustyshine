//! AMD AMF: an H.264 or HEVC encoder on the Direct3D 11 device of the capture.
//!
//! The runtime, `amfrt64.dll`, comes with the Radeon driver. Its C interfaces are
//! structs that begin with a pointer to a table of functions; `call!` goes through
//! that table (`sys`). The two codecs differ in the names of their properties and in
//! a few enumerations (`codec`), and in the level they declare (`level`).
//!
//! One picture goes in and its bitstream comes out before the next one is drawn, so
//! the capture's device context is never used by two threads of this process at once.
//! The runtime has threads of its own on the same device: `open` turns on the
//! device's multithread protection for them.
//!
//! HEVC Main10 takes the P010 surface the HDR shader draws. Its mastering display
//! metadata is written into the key frames by the pipeline, as for NVENC.
mod codec;
mod level;
mod sys;

use super::{Backend, Config, Library};
use crate::platform::windows::capture::video::stages::{FrameStages, Stage};
use anyhow::{Context, Result, ensure};
use codec::{Aq, Codec, LOW_LATENCY, Range};
use rustyshine_protocol::seam::{ColorSpace, VideoFormat};
use std::{
    ptr,
    time::{Duration, Instant},
};
use sys::*;
use windows::{
    Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D},
    core::Interface,
};

/// How long the encoder may take to return the picture it was given.
const OUTPUT_DEADLINE: Duration = Duration::from_secs(2);

/// The runtime version as the driver's release notes write it.
fn runtime_version(version: u64) -> String {
    format!(
        "{}.{}.{}.{}",
        version >> 48,
        (version >> 32) & 0xffff,
        (version >> 16) & 0xffff,
        version & 0xffff
    )
}

/// The colour description of the stream: primaries and transfer characteristics in
/// the numbering of H.273, as NVENC writes them.
fn colors(matrix: ColorSpace, hdr: bool) -> (i64, i64) {
    match matrix {
        ColorSpace::Rec601 => (6, 6),
        ColorSpace::Rec709 => (1, 1),
        // PQ for HDR10; the BT.2020 curve of SDR is BT.709's.
        ColorSpace::Rec2020 => (9, if hdr { 16 } else { 1 }),
    }
}

/// `AMF_VIDEO_CONVERTER_COLOR_PROFILE_ENUM` (`components/ColorSpace.h`). The profile carries
/// the range too: a driver that takes the range from it would otherwise describe full-range
/// pixels as limited, and the client would crush the shadows and clip the highlights.
/// `FullRangeColor` and `NominalRange` still go to drivers that read those instead.
fn color_profile(matrix: ColorSpace, full: bool) -> i64 {
    match (matrix, full) {
        (ColorSpace::Rec601, false) => 0,
        (ColorSpace::Rec709, false) => 1,
        (ColorSpace::Rec2020, false) => 2,
        (ColorSpace::Rec601, true) => 3,
        (ColorSpace::Rec709, true) => 7,
        (ColorSpace::Rec2020, true) => 8,
    }
}

/// The runtime draws on the capture's device from its own threads.
fn protect_device(device: &ID3D11Device) -> Result<()> {
    // SAFETY: the device is alive; its immediate context is reference counted.
    let threading: ID3D11Multithread = unsafe { device.GetImmediateContext()? }.cast()?;
    // SAFETY: turns on the lock Direct3D takes around each call on this context.
    let _previous = unsafe { threading.SetMultithreadProtected(true) };
    Ok(())
}

pub(super) struct Amf {
    encoder: Option<Owned<AMFComponent>>,
    context: Owned<AMFContext>,
    codec: &'static Codec,
    fps: i64,
    index: i64,
    /// `QueryOutput` itself waits for the picture, instead of polling every millisecond.
    blocking_query: bool,
    _library: Library,
}
impl Drop for Amf {
    fn drop(&mut self) {
        self.close();
        let p = self.context.raw();
        // SAFETY: the context is alive until its `Owned` drops after this body.
        if let Some(terminate) = unsafe { (*(*p).pVtbl).Terminate } {
            // SAFETY: the encoder that used the context was terminated above.
            unsafe { terminate(p) };
        }
    }
}
impl Amf {
    pub(super) fn open(dev: &ID3D11Device, c: &Config) -> Result<Self> {
        Self::start(dev, c, true)
    }

    /// Open an encoder only to learn that the adapter has one, and close it. The
    /// hardware passport asks each time it is read, so the log hears nothing of it:
    /// a line per answer would read like a stream that started.
    pub(super) fn probe(dev: &ID3D11Device, c: &Config) -> Result<()> {
        Self::start(dev, c, false).map(drop)
    }

    fn start(dev: &ID3D11Device, c: &Config, announce: bool) -> Result<Self> {
        let codec =
            Codec::of(c.format).with_context(|| format!("AMF does not encode {:?}", c.format))?;
        let library = Library::load("amfrt64.dll", false)?;
        // SAFETY: the export has the signature the SDK declares for this name.
        let init: AMFInit_Fn = unsafe { std::mem::transmute(library.symbol(c"AMFInit")?) };
        // SAFETY: as above.
        let query: AMFQueryVersion_Fn =
            unsafe { std::mem::transmute(library.symbol(c"AMFQueryVersion")?) };
        let (init, query) = (init.context("AMFInit")?, query.context("AMFQueryVersion")?);
        let mut runtime = 0;
        // SAFETY: an output parameter on the stack.
        check(unsafe { query(&mut runtime) }, "version")?;
        let mut factory = ptr::null_mut();
        check(
            // SAFETY: the version is one the runtime reported or older; an output parameter.
            unsafe { init(runtime.min(RS_AMF_VERSION), &mut factory) },
            "init",
        )?;
        ensure!(!factory.is_null(), "Empty AMF factory");
        let mut context = ptr::null_mut();
        checked!(factory, CreateContext, &mut context)?;
        let mut this = Self {
            context: Owned::new(context)?,
            encoder: None,
            codec,
            fps: c.fps.into(),
            index: 0,
            blocking_query: false,
            _library: library,
        };
        protect_device(dev)?;
        checked!(context, InitDX11, dev.as_raw(), AMF_DX11_0)?;
        // A driver that refuses the profile, the level or the key frame policy still
        // encodes with its own: the stream it made before this host named them.
        if let Err(error) = this.create(factory, c, true) {
            if announce {
                tracing::warn!(
                    "AMF refused the explicit {} stream description, using the driver's own: {error:#}",
                    codec.label
                );
            }
            this.close();
            this.create(factory, c, false)?;
        }
        // Wait inside QueryOutput for up to 10 ms at a time where the driver can.
        this.blocking_query = this.timeout(10).ok().flatten().is_some_and(|ms| ms > 0);
        if announce {
            this.report(runtime, c);
        }
        Ok(this)
    }

    /// Create and start the encoder. `explicit` names the profile, the level and the
    /// key frame policy instead of leaving them to the driver. HEVC Main10 names its
    /// profile and bit depth either way: without them there is no Main10.
    fn create(&mut self, factory: *mut AMFFactory, c: &Config, explicit: bool) -> Result<()> {
        let codec = self.codec;
        let hdr = c.format == VideoFormat::HevcMain10;
        let mut enc = ptr::null_mut();
        checked!(
            factory,
            CreateComponent,
            self.context.raw(),
            codec.component.as_ptr(),
            &mut enc
        )?;
        self.encoder = Some(Owned::new(enc)?);
        self.set(codec.usage, number(codec.ultra_low_latency))?;
        if hdr {
            self.set(
                codec.profile,
                number(AMF_VIDEO_ENCODER_HEVC_PROFILE_MAIN_10.into()),
            )?;
            self.set(
                codec.bit_depth.context("A bit depth for Main10")?,
                number(10),
            )?;
        }
        self.set(
            codec.frame_size,
            variant(
                AMF_VARIANT_SIZE,
                AMFVariantStruct__bindgen_ty_1 {
                    sizeValue: AMFSize {
                        width: c.width as i32,
                        height: c.height as i32,
                    },
                },
            ),
        )?;
        self.set(
            codec.frame_rate,
            variant(
                AMF_VARIANT_RATE,
                AMFVariantStruct__bindgen_ty_1 {
                    rateValue: AMFRate { num: c.fps, den: 1 },
                },
            ),
        )?;
        self.set(codec.rate_control, number(codec.cbr))?;
        self.set(codec.target_bitrate, number(c.bitrate.into()))?;
        self.set(codec.max_references, number(1))?;
        match codec.range {
            Range::Flag(property) => self.set(property, boolean(c.full))?,
            Range::Nominal(property) => self.set(property, number(c.full.into()))?,
        }
        let (primaries, transfer) = colors(c.matrix, hdr);
        self.set(codec.color_profile, number(color_profile(c.matrix, c.full)))?;
        self.set(codec.color_primaries, number(primaries))?;
        self.set(codec.color_transfer, number(transfer))?;
        // Extras an older driver may lack: a VBV of one frame, as NVENC uses, and the
        // driver's internal low-latency mode. A refusal keeps the driver's default.
        let mut extras = vec![
            (codec.vbv_size, number(self.frame_bits(c.bitrate.into()))),
            (LOW_LATENCY, boolean(true)),
        ];
        if explicit {
            extras.extend(self.description(c));
        }
        if let Some(quality) = c.amf.quality {
            extras.push((codec.quality_preset, number(codec.quality(quality))));
        }
        if let Some(vbaq) = c.amf.vbaq {
            extras.push(match codec.aq {
                Aq::Flag(property) => (property, boolean(vbaq)),
                Aq::Mode(property) => (property, number(vbaq.into())),
            });
        }
        if let Some((property, any_size)) = codec.alignment {
            extras.push((property, number(any_size)));
        }
        for (property, value) in extras {
            if !self.offer(property, value)? {
                tracing::debug!("AMF left {} at its default", property.label);
            }
        }
        let surface = if hdr {
            AMF_SURFACE_P010
        } else {
            AMF_SURFACE_NV12
        };
        checked!(enc, Init, surface, c.width as i32, c.height as i32)
    }

    /// What the host names instead of the driver: the profile, the level and the
    /// key frame policy.
    fn description(&self, c: &Config) -> Vec<(Property, AMFVariantStruct)> {
        let codec = self.codec;
        let (profile, wanted) = match c.format {
            VideoFormat::H264 => (
                Some(AMF_VIDEO_ENCODER_PROFILE_HIGH.into()),
                Some(level::h264(c.width, c.height, c.fps, c.bitrate)),
            ),
            // Main10 has named its profile already.
            VideoFormat::HevcMain10 => (None, Some(level::hevc(c.width, c.height, c.fps))),
            VideoFormat::Hevc => (
                Some(AMF_VIDEO_ENCODER_HEVC_PROFILE_MAIN.into()),
                Some(level::hevc(c.width, c.height, c.fps)),
            ),
            // AV1 has one profile for 8-bit 4:2:0, and its level is the driver's.
            _ => (Some(AMF_VIDEO_ENCODER_AV1_PROFILE_MAIN.into()), None),
        };
        let mut description: Vec<_> = profile
            .map(|profile| (codec.profile, number(profile)))
            .into_iter()
            .collect();
        if let (Some(property), Some(wanted)) = (codec.level, wanted) {
            let level = match self.capability(codec.cap_max_level) {
                Some(most) if most < wanted => {
                    tracing::warn!(
                        "AMF declares {} level {most} at most; {}×{} at {} frames a second needs {wanted}",
                        codec.label,
                        c.width,
                        c.height,
                        c.fps
                    );
                    most
                }
                _ => wanted,
            };
            description.push((property, number(level)));
        }
        if let Some(tier) = codec.tier {
            description.push((tier, number(AMF_VIDEO_ENCODER_HEVC_TIER_MAIN.into())));
        }
        description.extend([
            // A key frame only when the host asks: a periodic one is a burst of bits
            // the one-frame VBV has no room for. The Radeon driver this was written
            // against already behaves so for H.264; the period is a per-usage
            // default, which another driver may set differently.
            (codec.key_frames.0, number(codec.key_frames.1)),
            // Under pressure the encoder lowers quality instead of repeating the
            // previous picture.
            (codec.skip_frames, boolean(false)),
        ]);
        description
    }

    /// Stop the encoder and give it back. The context stays for another one.
    fn close(&mut self) {
        if let Some(encoder) = self.encoder.take() {
            let p = encoder.raw();
            // SAFETY: the encoder is alive until `encoder` drops at the end of this block.
            if let Some(terminate) = unsafe { (*(*p).pVtbl).Terminate } {
                // SAFETY: nothing else uses the encoder: this value owned it.
                unsafe { terminate(p) };
            }
        }
    }

    fn enc(&self) -> Result<*mut AMFComponent> {
        Ok(self
            .encoder
            .as_ref()
            .context("The AMF encoder is closed")?
            .raw())
    }

    /// One frame's share of a second of bitstream.
    fn frame_bits(&self, bitrate: i64) -> i64 {
        bitrate / self.fps.max(1)
    }

    /// Set a property the encoder cannot work without.
    fn set(&self, property: Property, value: AMFVariantStruct) -> Result<()> {
        check(
            call!(self.enc()?, SetProperty, property.name.as_ptr(), value),
            property.label,
        )
    }

    /// Set a property the driver may not know. False: it kept its own value.
    fn offer(&self, property: Property, value: AMFVariantStruct) -> Result<bool> {
        Ok(call!(self.enc()?, SetProperty, property.name.as_ptr(), value) == AMF_OK)
    }

    /// The value the encoder holds for an integer or boolean property.
    fn read(&self, property: Property) -> Option<i64> {
        self.property(property).ok().flatten()
    }
    fn property(&self, property: Property) -> Result<Option<i64>> {
        let mut value = AMFVariantStruct::default();
        let status = call!(self.enc()?, GetProperty, property.name.as_ptr(), &mut value);
        Ok((status == AMF_OK).then(|| scalar(&value)).flatten())
    }

    /// An integer or boolean capability of the encoder, when the driver reports it.
    fn capability(&self, property: Property) -> Option<i64> {
        self.declared(property).ok().flatten()
    }
    fn declared(&self, property: Property) -> Result<Option<i64>> {
        let mut caps = ptr::null_mut();
        if call!(self.enc()?, GetCaps, &mut caps) != AMF_OK || caps.is_null() {
            return Ok(None);
        }
        let caps = Owned::new(caps)?;
        let mut value = AMFVariantStruct::default();
        let status = call!(caps.raw(), GetProperty, property.name.as_ptr(), &mut value);
        Ok((status == AMF_OK).then(|| scalar(&value)).flatten())
    }

    /// One line in the log with what the encoder ended up with: the first thing a
    /// report from someone else's computer has to show.
    fn report(&self, runtime: u64, c: &Config) {
        let codec = self.codec;
        tracing::info!(
            runtime = %runtime_version(runtime),
            profile = ?self.read(codec.profile),
            level = ?codec.level.and_then(|level| self.read(level)),
            tier = ?codec.tier.and_then(|tier| self.read(tier)),
            bit_depth = ?codec.bit_depth.and_then(|depth| self.read(depth)),
            key_frames = ?self.read(codec.key_frames.0),
            skip_frames = ?self.read(codec.skip_frames),
            enforce_hrd = ?self.read(codec.enforce_hrd),
            quality_preset = ?self.read(codec.quality_preset),
            aq = ?self.read(codec.aq.property()),
            vbv_bits = ?self.read(codec.vbv_size),
            max_level = ?self.capability(codec.cap_max_level),
            instances = ?self.capability(codec.cap_instances),
            blocking_query = self.blocking_query,
            "AMF {} encoder opened: {}×{} at {} frames a second, {} kbit/s",
            codec.label,
            c.width,
            c.height,
            c.fps,
            c.bitrate / 1000
        );
    }

    /// Wrap the converted frame for the encoder and stamp its place in the stream.
    fn surface(&mut self, tex: &ID3D11Texture2D) -> Result<Owned<AMFSurface>> {
        let mut surface = ptr::null_mut();
        checked!(
            self.context.raw(),
            CreateSurfaceFromDX11Native,
            tex.as_raw(),
            &mut surface,
            ptr::null_mut()
        )?;
        let surface = Owned::new(surface)?;
        call!(surface.raw(), SetPts, self.index * 10_000_000 / self.fps);
        call!(surface.raw(), SetDuration, 10_000_000 / self.fps);
        self.index += 1;
        Ok(surface)
    }

    /// Ask for this picture as a key frame with its parameter sets.
    fn key_frame(&self, surface: &Owned<AMFSurface>) -> Result<()> {
        let p = surface.raw();
        let codec = self.codec;
        let picture = (codec.force_picture, number(codec.idr_picture));
        let headers = codec.headers.iter().map(|header| (*header, boolean(true)));
        for (property, value) in std::iter::once(picture).chain(headers) {
            check(
                call!(p, SetProperty, property.name.as_ptr(), value),
                property.label,
            )?;
        }
        Ok(())
    }

    /// Take every bitstream the encoder still holds and return how many there were.
    fn drain(&self) -> Result<usize> {
        let enc = self.enc()?;
        let mut dropped = 0;
        // The input queue holds 16 pictures by default: this bound is far above it.
        for _ in 0..256 {
            let mut raw = ptr::null_mut();
            let status = call!(enc, QueryOutput, &mut raw);
            if raw.is_null() {
                break;
            }
            drop(Owned::<AMFData>::new(raw)?);
            dropped += 1;
            if status != AMF_OK {
                break;
            }
        }
        Ok(dropped)
    }

    /// Wait for the bitstream of the picture just submitted.
    fn output(&self, deadline: Instant) -> Result<Owned<AMFData>> {
        let enc = self.enc()?;
        loop {
            let mut raw = ptr::null_mut();
            let status = call!(enc, QueryOutput, &mut raw);
            ensure!(
                matches!(status, AMF_OK | AMF_REPEAT | AMF_NEED_MORE_INPUT),
                "AMF QueryOutput: {} ({status})",
                result_name(status)
            );
            if !raw.is_null() {
                return Owned::new(raw);
            }
            ensure!(
                Instant::now() < deadline,
                "AMF output timeout ({})",
                result_name(status)
            );
            if !self.blocking_query {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Hand the bitstream of one picture to the caller.
    fn deliver(&self, data: &Owned<AMFData>, out: &mut dyn FnMut(&[u8], bool)) -> Result<()> {
        // IID of AMFBuffer.
        const BUFFER: AMFGuid = AMFGuid {
            data1: 0xb04b7248,
            data2: 0xb6f0,
            data3: 0x4321,
            data41: 0xb6,
            data42: 0x91,
            data43: 0xba,
            data44: 0xa4,
            data45: 0x74,
            data46: 0x0f,
            data47: 0x9f,
            data48: 0xcb,
        };
        let mut raw = ptr::null_mut();
        checked!(data.raw(), QueryInterface, &BUFFER, &mut raw)?;
        let buffer = Owned::<AMFBuffer>::new(raw.cast())?;
        let size = call!(buffer.raw(), GetSize);
        let bytes = call!(buffer.raw(), GetNative);
        ensure!(
            !bytes.is_null() && size > 0 && size <= u32::MAX as usize,
            "Invalid AMF bitstream"
        );
        let mut kind = AMFVariantStruct::default();
        checked!(
            data.raw(),
            GetProperty,
            self.codec.output_type.name.as_ptr(),
            &mut kind
        )?;
        ensure!(kind.type_ == AMF_VARIANT_INT64, "AMF picture type");
        // SAFETY: the buffer holds `size` bytes at `bytes` until `buffer` drops below.
        let bitstream = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), size) };
        // SAFETY: the type tag checked above names this member.
        let picture = unsafe { kind.__bindgen_anon_1.int64Value };
        out(bitstream, picture == self.codec.idr_output);
        Ok(())
    }
}

impl Backend for Amf {
    fn timeout(&self, requested: i32) -> Result<Option<i64>> {
        ensure!((-1..=20).contains(&requested), "Invalid AMF query timeout");
        let codec = self.codec;
        let supported = codec
            .cap_query_timeout
            .is_some_and(|property| self.capability(property) == Some(1));
        if !supported {
            return Ok(None);
        }
        if requested >= 0 {
            self.set(codec.query_timeout, number(requested.into()))?;
        }
        let actual = self.read(codec.query_timeout);
        ensure!(actual.is_some(), "AMF timeout property type");
        Ok(actual)
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<bool> {
        let bits = i64::from(kbps) * 1000;
        if !self.offer(self.codec.target_bitrate, number(bits))? {
            return Ok(false);
        }
        // The VBV stays one frame long at the new rate.
        let vbv = self.codec.vbv_size;
        if !self.offer(vbv, number(self.frame_bits(bits)))? {
            tracing::debug!("AMF left {} at its value", vbv.label);
        }
        Ok(true)
    }

    fn frame(
        &mut self,
        tex: &ID3D11Texture2D,
        idr: bool,
        stages: Option<&mut FrameStages>,
        out: &mut dyn FnMut(&[u8], bool),
    ) -> Result<()> {
        FrameStages::measure(stages, Stage::Backend, || {
            let deadline = Instant::now() + OUTPUT_DEADLINE;
            let surface = self.surface(tex)?;
            if idr {
                self.key_frame(&surface)?;
            }
            let enc = self.enc()?;
            let mut status = call!(enc, SubmitInput, surface.raw().cast());
            if status == AMF_INPUT_FULL {
                // The encoder still holds pictures whose bitstream nobody collected.
                // That bitstream is stale: drop it and start again from a key frame.
                let dropped = self.drain()?;
                tracing::warn!(
                    dropped,
                    "AMF input queue was full: its backlog is dropped, the stream restarts from a key frame"
                );
                self.key_frame(&surface)?;
                status = call!(enc, SubmitInput, surface.raw().cast());
            }
            check(status, "SubmitInput")?;
            let data = self.output(deadline)?;
            self.deliver(&data, out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_versions_read_like_the_release_notes() {
        assert_eq!(
            runtime_version((1 << 48) | (4 << 32) | (36 << 16)),
            "1.4.36.0"
        );
    }

    #[test]
    fn full_range_picks_the_full_colour_profiles() {
        for (matrix, limited, full) in [
            (ColorSpace::Rec601, 0, 3),
            (ColorSpace::Rec709, 1, 7),
            (ColorSpace::Rec2020, 2, 8),
        ] {
            assert_eq!(color_profile(matrix, false), limited);
            assert_eq!(color_profile(matrix, true), full);
        }
    }

    #[test]
    fn colours_are_described_as_nvenc_describes_them() {
        assert_eq!(colors(ColorSpace::Rec709, false), (1, 1));
        assert_eq!(colors(ColorSpace::Rec601, false), (6, 6));
        assert_eq!(colors(ColorSpace::Rec2020, false), (9, 1));
        assert_eq!(colors(ColorSpace::Rec2020, true), (9, 16));
    }
}
