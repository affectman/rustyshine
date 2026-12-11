use super::Config;
use crate::platform::windows::placement::Placement;
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::ColorSpace;
use std::mem::ManuallyDrop;
use windows::Win32::{Foundation::RECT, Graphics::Dxgi::Common::*};
use windows::{Win32::Graphics::Direct3D11::*, core::Interface};

pub(super) struct Converter {
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    formats: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    target: ID3D11VideoProcessorOutputView,
    pub(super) surface: ID3D11Texture2D,
    inputs: [Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>; 2],
}
impl Converter {
    pub(super) fn new(device: &ID3D11Device, c: &Config) -> Result<Self> {
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            let video: ID3D11VideoDevice = device.cast()?;
            let context: ID3D11VideoContext = device.GetImmediateContext()?.cast()?;
            let rate = DXGI_RATIONAL {
                Numerator: c.fps,
                Denominator: 1,
            };
            let formats =
                video.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: rate,
                    OutputFrameRate: rate,
                    InputWidth: c.sw,
                    InputHeight: c.sh,
                    OutputWidth: c.width,
                    OutputHeight: c.height,
                    Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
                })?;
            let processor = video.CreateVideoProcessor(&formats, 0)?;
            let mut surface = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: c.width,
                    Height: c.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut surface),
            )?;
            let surface = surface.context("NV12 texture")?;
            let mut target = None;
            video.CreateVideoProcessorOutputView(
                &surface,
                &formats,
                &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&mut target),
            )?;
            if c.matrix == ColorSpace::Rec2020 {
                let extended: ID3D11VideoProcessorEnumerator1 = formats.cast()?;
                let ctx: ID3D11VideoContext1 = context.cast()?;
                let rgb = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
                let yuv = if c.full {
                    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020
                } else {
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020
                };
                ensure!(
                    extended
                        .CheckVideoProcessorFormatConversion(
                            DXGI_FORMAT_B8G8R8A8_UNORM,
                            rgb,
                            DXGI_FORMAT_NV12,
                            yuv
                        )?
                        .as_bool(),
                    "BT.2020 SDR conversion unavailable"
                );
                ctx.VideoProcessorSetStreamColorSpace1(&processor, 0, rgb);
                ctx.VideoProcessorSetOutputColorSpace1(&processor, yuv);
            } else {
                // D3D11 packs YCbCr_Matrix at bit 2 and Nominal_Range at bits 4–5.
                let space = |full: bool| D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (u32::from(c.matrix == ColorSpace::Rec709) << 2)
                        | (((if full {
                            D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255
                        } else {
                            D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235
                        })
                        .0 as u32)
                            << 4),
                };
                context.VideoProcessorSetStreamColorSpace(&processor, 0, &space(true));
                context.VideoProcessorSetOutputColorSpace(&processor, &space(c.full));
            }
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // A screen of another shape keeps its proportions: the processor scales it into
            // this rectangle and fills the rest of the target with the background colour.
            let placed = Placement::fit((c.sw, c.sh), (c.width, c.height));
            if !placed.fills((c.width, c.height)) {
                let rect = RECT {
                    left: placed.x as i32,
                    top: placed.y as i32,
                    right: (placed.x + placed.width) as i32,
                    bottom: (placed.y + placed.height) as i32,
                };
                context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&rect));
                // In YCbCr: an RGB black comes out at code 0 even in studio range.
                context.VideoProcessorSetOutputBackgroundColor(
                    &processor,
                    true,
                    &D3D11_VIDEO_COLOR {
                        Anonymous: D3D11_VIDEO_COLOR_0 {
                            YCbCr: D3D11_VIDEO_COLOR_YCbCrA {
                                Y: if c.full { 0.0 } else { 16.0 / 255.0 },
                                Cb: 128.0 / 255.0,
                                Cr: 128.0 / 255.0,
                                A: 1.0,
                            },
                        },
                    },
                );
            }
            Ok(Self {
                video,
                context,
                formats,
                processor,
                target: target.context("NV12 output view")?,
                surface,
                inputs: Default::default(),
            })
        }
    }
    pub(super) fn draw(&mut self, input: &ID3D11Texture2D, overlay: bool) -> Result<()> {
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            let view = &mut self.inputs[usize::from(overlay)];
            if view.as_ref().is_none_or(|(texture, _)| texture != input) {
                let mut next = None;
                self.video.CreateVideoProcessorInputView(
                    input,
                    &self.formats,
                    &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    },
                    Some(&mut next),
                )?;
                *view = Some((input.clone(), next.context("D3D11 input view")?));
            }
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(view.as_ref().map(|(_, view)| view.clone())),
                ..Default::default()
            };
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                &self.target,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            Ok(result?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::shader_nv12::ShaderNv12;
    use super::*;
    use crate::platform::windows::capture::video::{
        EncoderOptions,
        native_tests::{readback, texture},
    };
    use rustyshine_protocol::seam::VideoFormat;
    use rustyshine_protocol::seam::{PassMode, VideoStreamContext};
    use windows::Win32::{Foundation::HMODULE, Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE};

    /// A 4:3 screen in a 16:9 stream keeps its proportions in both NV12 conversions: black
    /// bars at the sides, the picture between them, chroma neutral on the bars.
    #[test]
    #[ignore = "requires a Windows GPU with a D3D11 video processor"]
    fn screen_of_another_shape_keeps_its_proportions() -> Result<()> {
        let mut device = None;
        // SAFETY: the default hardware adapter, an owned COM pointer back.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        let device = device.context("D3D11 hardware device")?;
        let (sw, sh, width, height) = (160, 120, 128, 72);
        let desktop = texture(&device, sw, sh)?;
        // Red 200, green 50, blue 50 in BGRA.
        let pixels = [[50u8, 50, 200, 255]].repeat((sw * sh) as usize);
        // SAFETY: the pixels cover every row of the BGRA texture for the copy.
        unsafe {
            device.GetImmediateContext()?.UpdateSubresource(
                &desktop,
                0,
                None,
                pixels.as_ptr().cast(),
                sw * 4,
                0,
            );
        }
        let config = Config::for_stream(
            sw,
            sh,
            &VideoStreamContext {
                width,
                height,
                video_format: VideoFormat::Hevc,
                color_space: ColorSpace::Rec709,
                full_range: false,
                ..Default::default()
            },
            &EncoderOptions {
                preset: 3,
                passes: PassMode::Auto,
                spatial_aq: None,
                vbv_increase: 0,
            },
        )?;
        let placed = Placement::fit((sw, sh), (width, height));
        assert_eq!((placed.x, placed.width), (16, 96));

        let mut processor = Converter::new(&device, &config)?;
        processor.draw(&desktop, false)?;
        let mut shader = ShaderNv12::new(&device, &config)?.surface()?;
        shader.draw(&desktop, false)?;
        for (name, nv12) in [
            ("video processor", readback(&device, &processor.surface)?),
            ("shader", readback(&device, &shader.texture)?),
        ] {
            let (w, h) = (width as usize, height as usize);
            let luma = |x: usize, y: usize| nv12[y * w + x];
            let chroma = |x: usize, y: usize| {
                let at = w * h + y / 2 * w + x / 2 * 2;
                (nv12[at], nv12[at + 1])
            };
            let near = |value: u8, want: u8| value.abs_diff(want) <= 3;
            let (left, right) = (placed.x as usize, (placed.x + placed.width) as usize);
            for y in [0, h / 2, h - 1] {
                // Two pixels clear of each edge, where scaling filters may blend.
                for x in [0, left - 2, right + 2, w - 1] {
                    assert!(
                        near(luma(x, y), 16),
                        "{name}: bar luma at {x},{y}: {}, chroma {:?}",
                        luma(x, y),
                        chroma(x, y)
                    );
                    let (u, v) = chroma(x, y);
                    assert!(
                        near(u, 128) && near(v, 128),
                        "{name}: bar chroma at {x},{y}: {u},{v}"
                    );
                }
                // Rec.709 limited: 16 + 219 × (0.2126 × 200 + 0.7152 × 50 + 0.0722 × 50) / 255.
                for x in [left + 2, w / 2, right - 3] {
                    assert!(
                        near(luma(x, y), 86),
                        "{name}: picture luma at {x},{y}: {}",
                        luma(x, y)
                    );
                }
            }
        }
        Ok(())
    }
}
