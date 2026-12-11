//! Conversion into the render-target planes of an NV12 or P010 texture.
use super::{Config, cursor::FusedPointer};
use crate::platform::windows::placement::Placement;
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::seam::{ColorSpace, VideoFormat};
use windows::{
    Win32::Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Direct3D11::*, Dxgi::Common::*,
    },
    core::Interface,
};

const VERTEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_vertex.dxbc"));
const LUMA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_luma.dxbc"));
const CHROMA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_chroma.dxbc"));
const LUMA_CURSOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_luma_cursor.dxbc"));
const CHROMA_CURSOR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_chroma_cursor.dxbc"));
const HDR_LUMA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_hdr_luma.dxbc"));
const HDR_CHROMA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nv12_hdr_chroma.dxbc"));

#[derive(Clone)]
pub(super) struct ShaderNv12 {
    device: ID3D11Device3,
    context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    pixel: [ID3D11PixelShader; 2],
    fused_pixel: Option<[ID3D11PixelShader; 2]>,
    sampler: ID3D11SamplerState,
    params: ID3D11Buffer,
    viewports: [D3D11_VIEWPORT; 2],
    /// Black per plane for the bars around a screen of another shape; None when it fills.
    bars: Option<[[f32; 4]; 2]>,
    width: u32,
    height: u32,
    hdr: bool,
}

type InputView = (ID3D11Texture2D, ID3D11ShaderResourceView);

pub(super) struct ShaderNv12Surface {
    pipeline: ShaderNv12,
    pub(super) texture: ID3D11Texture2D,
    planes: [Option<ID3D11RenderTargetView>; 2],
    sources: [Option<InputView>; 2],
    cursor_params: Option<ID3D11Buffer>,
    uploaded_cursor_params: Option<[i32; 8]>,
}

impl ShaderNv12 {
    pub(super) fn new(device: &ID3D11Device, c: &Config) -> Result<Self> {
        Self::with_fused_cursor(
            device,
            c,
            c.fused_cursor || std::env::var("RUSTYSHINE_NV12_FUSED_CURSOR").as_deref() == Ok("1"),
        )
    }

    fn with_fused_cursor(device: &ID3D11Device, c: &Config, fused: bool) -> Result<Self> {
        ensure!(
            c.width.is_multiple_of(2) && c.height.is_multiple_of(2),
            "NV12 needs even dimensions"
        );
        let hdr = c.format == VideoFormat::HevcMain10;
        // The full-screen triangle covers the viewport, so a viewport on the screen's
        // rectangle scales it with its proportions kept; the bars are cleared per frame.
        let placed = Placement::fit((c.sw, c.sh), (c.width, c.height));
        let coefficients = if hdr {
            // Half a luma texel, in the picture's own coordinates.
            let mut params = [0.; 12];
            params[0] = 0.5 / placed.width as f32;
            params[1] = 0.5 / placed.height as f32;
            params
        } else {
            coefficients(c.matrix, c.full)?
        };
        let bars = (!placed.fills((c.width, c.height))).then(|| {
            let (y, uv) = if hdr {
                // P010 keeps 10 bits in the high bits: black is code 64, neutral chroma 512.
                (64.0 * 64.0 / 65535.0, 512.0 * 64.0 / 65535.0)
            } else {
                (coefficients[3], coefficients[7])
            };
            [[y, 0.0, 0.0, 0.0], [uv, uv, 0.0, 0.0]]
        });
        // SAFETY: the shader bytecode is static and the created shaders and buffers are owned by
        // `Self`.
        unsafe {
            let mut vertex = None;
            device.CreateVertexShader(VERTEX, None, Some(&mut vertex))?;
            let pixel = |bytecode: &[u8]| -> Result<_> {
                let mut shader = None;
                device.CreatePixelShader(bytecode, None, Some(&mut shader))?;
                shader.context("NV12 pixel shader")
            };
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            let mut params = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of_val(&coefficients) as u32,
                    Usage: D3D11_USAGE_IMMUTABLE,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: coefficients.as_ptr().cast(),
                    ..Default::default()
                }),
                Some(&mut params),
            )?;
            Ok(Self {
                device: device.cast::<ID3D11Device3>()?,
                context: device.GetImmediateContext()?,
                vertex: vertex.context("NV12 vertex shader")?,
                pixel: if hdr {
                    [pixel(HDR_LUMA)?, pixel(HDR_CHROMA)?]
                } else {
                    [pixel(LUMA)?, pixel(CHROMA)?]
                },
                fused_pixel: if fused && !hdr {
                    Some([pixel(LUMA_CURSOR)?, pixel(CHROMA_CURSOR)?])
                } else {
                    None
                },
                sampler: sampler.context("NV12 sampler")?,
                params: params.context("NV12 coefficients")?,
                viewports: [1, 2].map(|scale| D3D11_VIEWPORT {
                    TopLeftX: (placed.x / scale) as f32,
                    TopLeftY: (placed.y / scale) as f32,
                    Width: (placed.width / scale) as f32,
                    Height: (placed.height / scale) as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }),
                bars,
                width: c.width,
                height: c.height,
                hdr,
            })
        }
    }

    pub(super) fn surface(&self) -> Result<ShaderNv12Surface> {
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            let mut texture = None;
            self.device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: self.width,
                    Height: self.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: if self.hdr {
                        DXGI_FORMAT_P010
                    } else {
                        DXGI_FORMAT_NV12
                    },
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut texture),
            )?;
            let texture = texture.context("NV12 shader texture")?;
            let plane = |index, format| -> Result<_> {
                let mut view = None;
                self.device.CreateRenderTargetView1(
                    &texture,
                    Some(&D3D11_RENDER_TARGET_VIEW_DESC1 {
                        Format: format,
                        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC1_0 {
                            Texture2D: D3D11_TEX2D_RTV1 {
                                MipSlice: 0,
                                PlaneSlice: index,
                            },
                        },
                    }),
                    Some(&mut view),
                )?;
                Ok(Some(view.context("NV12 plane view")?.cast()?))
            };
            let planes = if self.hdr {
                [
                    plane(0, DXGI_FORMAT_R16_UNORM)?,
                    plane(1, DXGI_FORMAT_R16G16_UNORM)?,
                ]
            } else {
                [
                    plane(0, DXGI_FORMAT_R8_UNORM)?,
                    plane(1, DXGI_FORMAT_R8G8_UNORM)?,
                ]
            };
            let cursor_params = if self.fused_pixel.is_some() {
                let mut buffer = None;
                // SAFETY: the descriptor is initialized and buffer owns the returned COM object.
                self.device.CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: std::mem::size_of::<[i32; 8]>() as u32,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut buffer),
                )?;
                Some(buffer.context("NV12 fused pointer constants")?)
            } else {
                None
            };
            Ok(ShaderNv12Surface {
                pipeline: self.clone(),
                texture,
                planes,
                sources: Default::default(),
                cursor_params,
                uploaded_cursor_params: None,
            })
        }
    }
}

impl ShaderNv12Surface {
    pub(super) fn fused_source(&self, texture: &ID3D11Texture2D) -> Option<(u32, u32)> {
        self.cursor_params.as_ref()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the descriptor is writable for the complete call.
        unsafe { texture.GetDesc(&mut desc) };
        matches!(
            desc.Format,
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM
        )
        .then_some((desc.Width, desc.Height))
    }

    pub(super) fn draw(&mut self, texture: &ID3D11Texture2D, overlay: bool) -> Result<()> {
        self.draw_inner(texture, overlay, None)
    }

    pub(super) fn draw_fused(
        &mut self,
        texture: &ID3D11Texture2D,
        pointer: Option<FusedPointer<'_>>,
    ) -> Result<()> {
        self.draw_inner(texture, false, pointer)
    }

    fn draw_inner(
        &mut self,
        texture: &ID3D11Texture2D,
        overlay: bool,
        pointer: Option<FusedPointer<'_>>,
    ) -> Result<()> {
        let pipeline = &self.pipeline;
        // SAFETY: resources belong to this immediate context. The initialized POD constants
        // match the buffer's byte size and UpdateSubresource copies them before it returns.
        unsafe {
            let input = &mut self.sources[usize::from(overlay)];
            if input.as_ref().is_none_or(|(cached, _)| cached != texture) {
                let mut view = None;
                pipeline
                    .device
                    .CreateShaderResourceView(texture, None, Some(&mut view))?;
                *input = Some((texture.clone(), view.context("NV12 shader input view")?));
            }
            let ctx = &pipeline.context;
            let pixel = if let Some(pointer) = &pointer {
                let shaders = pipeline
                    .fused_pixel
                    .as_ref()
                    .context("NV12 fused pointer shaders")?;
                let buffer = self
                    .cursor_params
                    .as_ref()
                    .context("NV12 fused pointer buffer")?;
                if self.uploaded_cursor_params != Some(pointer.params) {
                    ctx.UpdateSubresource(buffer, 0, None, pointer.params.as_ptr().cast(), 0, 0);
                    self.uploaded_cursor_params = Some(pointer.params);
                }
                ctx.PSSetConstantBuffers(1, Some(&[Some(buffer.clone())]));
                ctx.PSSetShaderResources(1, Some(&[Some(pointer.view.clone())]));
                shaders
            } else {
                &pipeline.pixel
            };
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&pipeline.vertex, None);
            ctx.PSSetShaderResources(0, Some(&[input.as_ref().map(|(_, view)| view.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(pipeline.sampler.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(pipeline.params.clone())]));
            for (index, plane) in self.planes.iter().enumerate() {
                if let (Some(bars), Some(view)) = (&pipeline.bars, plane) {
                    ctx.ClearRenderTargetView(view, &bars[index]);
                }
                ctx.OMSetRenderTargets(Some(std::slice::from_ref(plane)), None);
                ctx.RSSetViewports(Some(std::slice::from_ref(&pipeline.viewports[index])));
                ctx.PSSetShader(&pixel[index], None);
                ctx.Draw(3, 0);
            }
            ctx.PSSetShaderResources(0, Some(&[None]));
            if pointer.is_some() {
                ctx.PSSetShaderResources(1, Some(&[None]));
                ctx.PSSetConstantBuffers(1, Some(&[None]));
            }
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

fn coefficients(matrix: ColorSpace, full: bool) -> Result<[f32; 12]> {
    let (kr, kb) = match matrix {
        ColorSpace::Rec601 => (0.299, 0.114),
        ColorSpace::Rec709 => (0.2126, 0.0722),
        ColorSpace::Rec2020 => {
            anyhow::bail!("The NV12 shader experiment supports BT.601 and BT.709")
        }
    };
    let kg = 1.0 - kr - kb;
    let (y, y_offset, uv) = if full {
        (1.0, 0.0, 1.0)
    } else {
        (219.0 / 255.0, 16.0 / 255.0, 224.0 / 255.0)
    };
    Ok([
        kr * y,
        kg * y,
        kb * y,
        y_offset,
        -kr * uv / (2.0 * (1.0 - kb)),
        -kg * uv / (2.0 * (1.0 - kb)),
        uv / 2.0,
        128.0 / 255.0,
        uv / 2.0,
        -kg * uv / (2.0 * (1.0 - kr)),
        -kb * uv / (2.0 * (1.0 - kr)),
        0.0,
    ])
}

#[cfg(test)]
mod tests {
    use super::super::cursor::{Overlay, PointerShape};
    use super::*;
    use crate::platform::windows::capture::video::{
        EncoderOptions,
        native_tests::{readback, texture},
    };
    use rustyshine_protocol::seam::VideoStreamContext;
    use windows::Win32::{Foundation::HMODULE, Graphics::Direct3D::D3D_DRIVER_TYPE_WARP};

    fn warp_device() -> Result<ID3D11Device> {
        let mut device = None;
        // SAFETY: select the software driver with no adapter and receive an owned COM pointer.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        device.context("D3D11 WARP device")
    }

    #[test]
    #[ignore = "requires a Windows graphics runtime with planar render-target support"]
    fn sdr_chroma_sits_on_the_left_luma_column() -> Result<()> {
        let device = warp_device()?;
        let (width, height) = (8u32, 4u32);
        // Red in even columns, blue in odd ones: each chroma pixel covers one of each.
        let desktop = texture(&device, width, height)?;
        let pixels = (0..width * height)
            .map(|index| {
                if index % 2 == 0 {
                    [0, 0, 255, 255]
                } else {
                    [255, 0, 0, 255]
                }
            })
            .collect::<Vec<[u8; 4]>>();
        // SAFETY: pixels describes all rows of the BGRA texture and is valid for the copy.
        unsafe {
            device.GetImmediateContext()?.UpdateSubresource(
                &desktop,
                0,
                None,
                pixels.as_ptr().cast(),
                width * 4,
                0,
            );
        }
        let options = EncoderOptions {
            preset: 3,
            passes: rustyshine_protocol::seam::PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        let config = Config::for_stream(
            width,
            height,
            &VideoStreamContext {
                width,
                height,
                video_format: VideoFormat::Hevc,
                ..Default::default()
            },
            &options,
        )?;
        let mut surface = ShaderNv12::new(&device, &config)?.surface()?;
        surface.draw(&desktop, false)?;
        let nv12 = readback(&device, &surface.texture)?;
        let k = coefficients(config.matrix, config.full)?;
        // Red alone (the R coefficients of Cb and Cr), not the mean of red and blue that
        // the block's center would give.
        let code = |coefficient: f32| ((coefficient + k[7]) * 255.0).round() as u8;
        let red = [code(k[4]), code(k[8])];
        let chroma = &nv12[(width * height) as usize..];
        for (index, uv) in chroma.as_chunks::<2>().0.iter().enumerate() {
            assert!(
                uv[0].abs_diff(red[0]) <= 1 && uv[1].abs_diff(red[1]) <= 1,
                "chroma pixel {index}: {uv:?}, red is {red:?}"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a Windows graphics runtime with planar render-target support"]
    fn fused_cursor_matches_separate_nv12_pass() -> Result<()> {
        let device = warp_device()?;
        let (width, height) = (32, 24);
        let desktop = texture(&device, width, height)?;
        let background = (0..width * height)
            .map(|index| {
                [
                    (index * 15 % 256) as u8,
                    (index * 57 % 256) as u8,
                    (index * 29 % 256) as u8,
                    255,
                ]
            })
            .collect::<Vec<_>>();
        // SAFETY: background describes all rows of the BGRA texture and is valid for the copy.
        unsafe {
            device.GetImmediateContext()?.UpdateSubresource(
                &desktop,
                0,
                None,
                background.as_ptr().cast(),
                width * 4,
                0,
            );
        }
        let options = EncoderOptions {
            preset: 3,
            passes: rustyshine_protocol::seam::PassMode::Auto,
            spatial_aq: None,
            vbv_increase: 0,
        };
        let opaque_and_transparent = [255, 0, 128, 0, 0, 255, 64, 255];
        let blends = [255, 0, 128, 160, 0, 255, 64, 200];
        let masks = [0b10000000, 0b11000000];
        for (output_width, output_height) in [(width, height), (24, 16)] {
            let config = Config::for_stream(
                width,
                height,
                &VideoStreamContext {
                    width: output_width,
                    height: output_height,
                    video_format: VideoFormat::Hevc,
                    ..Default::default()
                },
                &options,
            )?;
            let mut separate = ShaderNv12::with_fused_cursor(&device, &config, false)?.surface()?;
            let mut fused = ShaderNv12::with_fused_cursor(&device, &config, true)?.surface()?;
            assert_eq!(fused.fused_source(&desktop), Some((width, height)));
            let mut overlay = Overlay::default();
            for (kind, x, y, visible, suppress, bytes) in [
                (2, 7, 5, true, false, &blends[..]),
                (1, 7, 5, true, false, &masks[..]),
                (4, -1, 0, true, false, &opaque_and_transparent[..]),
                (4, width as i32 - 1, height as i32 - 1, true, false, &[][..]),
                (4, i32::MAX, 0, true, false, &[][..]),
                (4, 7, 5, false, false, &[][..]),
                (4, 7, 5, true, true, &[][..]),
            ] {
                overlay.suppress(suppress);
                overlay.pointer(
                    &device,
                    Some(((x, y), visible)),
                    PointerShape {
                        kind,
                        width: 2,
                        height: if kind == 1 { 2 } else { 1 },
                        pitch: if kind == 1 { 1 } else { 8 },
                        bytes,
                    },
                )?;
                let composed = overlay.draw(&desktop, false)?;
                separate.draw(composed, composed != &desktop)?;
                fused.draw_fused(&desktop, overlay.fused_pointer(width, height))?;
                let expected = readback(&device, &separate.texture)?;
                let actual = readback(&device, &fused.texture)?;
                assert_eq!(actual.len(), expected.len());
                for (index, (actual, expected)) in actual.into_iter().zip(expected).enumerate() {
                    // Hardware linear interpolators and shader ALU may round differently.
                    assert!(
                        actual.abs_diff(expected) <= 1,
                        "NV12 byte {index}, {output_width}x{output_height}, kind {kind}, cursor ({x}, {y}): {actual} vs {expected}"
                    );
                }
            }
        }
        Ok(())
    }
}
