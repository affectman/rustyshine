use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Direct3D11::*, Dxgi::Common::*,
};

const VERTEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cursor_vertex.dxbc"));
const PIXEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cursor_pixel.dxbc"));
#[derive(Default)]
pub(super) struct Overlay {
    x: i32,
    y: i32,
    visible: bool,
    // GDI startup frames already contain the cursor. Keep the latest DXGI shape
    // and skip the overlay until Desktop Duplication is the picture source.
    suppress: bool,
    shape: Option<Shape>,
    draw: Option<Resources>,
}
struct Shape {
    kind: i32,
    width: u32,
    height: u32,
    view: ID3D11ShaderResourceView,
}
struct Resources {
    input: ID3D11Texture2D,
    background: ID3D11ShaderResourceView,
    previous_pointer: Option<D3D11_BOX>,
    gpu: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    params: ID3D11Buffer,
    uploaded_params: Option<[i32; 4]>,
}
fn pixels(kind: i32, w: u32, h: u32, pitch: u32, bytes: &[u8]) -> Result<(Vec<u8>, u32)> {
    ensure!(
        (1..=2048).contains(&w) && (1..=4096).contains(&h) && matches!(kind, 1 | 2 | 4),
        "Invalid cursor dimensions or type"
    );
    ensure!(
        u64::from(pitch) * u64::from(h) <= bytes.len() as u64
            && pitch >= if kind == 1 { w.div_ceil(8) } else { w * 4 },
        "Invalid cursor pitch"
    );
    let height = if kind == 1 { h / 2 } else { h };
    ensure!(height > 0, "Empty pointer mask");
    let mut pixels = vec![0; (w * height * 4) as usize];
    for (y, row) in pixels.chunks_exact_mut(w as usize * 4).enumerate() {
        let start = y * pitch as usize;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if kind == 1 {
                let bit = 0x80 >> (x % 8);
                let alpha = bytes[start + x / 8] & bit != 0;
                let xor = bytes[start + height as usize * pitch as usize + x / 8] & bit != 0;
                pixel.fill(if xor { 255 } else { 0 });
                pixel[3] = if alpha { 255 } else { 0 };
            } else {
                let src = &bytes[start + x * 4..][..4];
                pixel.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            }
        }
    }
    Ok((pixels, height))
}
impl Resources {
    fn new(input: &ID3D11Texture2D) -> Result<Self> {
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            let device = input.GetDevice()?;
            let gpu = device.GetImmediateContext()?;
            let mut desc = Default::default();
            input.GetDesc(&mut desc);
            let mut background = None;
            device.CreateShaderResourceView(input, None, Some(&mut background))?;
            // The NV12 shader and the HDR conversion read the composed frame.
            desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.context("cursor target texture")?;
            let mut target = None;
            device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
            let mut vs = None;
            device.CreateVertexShader(VERTEX, None, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(PIXEL, None, Some(&mut ps))?;
            let mut params = None;
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut params),
            )?;
            Ok(Self {
                input: input.clone(),
                background: background.context("cursor background view")?,
                previous_pointer: None,
                gpu,
                texture,
                target: target.context("cursor target")?,
                vs: vs.context("vertex shader")?,
                ps: ps.context("pixel shader")?,
                params: params.context("cursor constants")?,
                uploaded_params: None,
            })
        }
    }
}
pub(super) struct PointerShape<'a> {
    pub(super) kind: i32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pitch: u32,
    pub(super) bytes: &'a [u8],
}

pub(super) struct FusedPointer<'a> {
    pub(super) view: &'a ID3D11ShaderResourceView,
    pub(super) params: [i32; 8],
}

fn clipped_pointer(
    (x, y): (i32, i32),
    (width, height): (u32, u32),
    (source_width, source_height): (u32, u32),
) -> Option<(i32, i32, i32, i32)> {
    let (left, top) = (x.max(0), y.max(0));
    let (right, bottom) = (
        x.saturating_add(width as i32).min(source_width as i32),
        y.saturating_add(height as i32).min(source_height as i32),
    );
    (right > left && bottom > top).then_some((left, top, right, bottom))
}

impl Overlay {
    pub(super) fn suppress(&mut self, suppress: bool) {
        // While suppressed the composed copy is not kept up to date: the first frame with
        // the pointer again copies the whole desktop instead of one pointer rectangle.
        if self.suppress != suppress
            && let Some(resources) = &mut self.draw
        {
            resources.previous_pointer = None;
        }
        self.suppress = suppress;
    }

    pub(super) fn fused_pointer(&self, width: u32, height: u32) -> Option<FusedPointer<'_>> {
        let shape = self
            .shape
            .as_ref()
            .filter(|_| self.visible && !self.suppress)?;
        clipped_pointer(
            (self.x, self.y),
            (shape.width, shape.height),
            (width, height),
        )?;
        Some(FusedPointer {
            view: &shape.view,
            params: [
                self.x,
                self.y,
                shape.width as i32,
                shape.height as i32,
                shape.kind,
                width as i32,
                height as i32,
                0,
            ],
        })
    }

    /// `position` and visibility come with a mouse update only. DXGI also reports a new
    /// shape without one, the hourglass or a text beam over a field, and its position
    /// then means nothing: the pointer stays where it was.
    pub(super) fn pointer(
        &mut self,
        device: &ID3D11Device,
        position: Option<((i32, i32), bool)>,
        shape: PointerShape<'_>,
    ) -> Result<()> {
        self.place(position);
        if !shape.bytes.is_empty() {
            self.update(
                device,
                shape.kind,
                shape.width,
                shape.height,
                shape.pitch,
                shape.bytes,
            )?;
        }
        Ok(())
    }
    fn place(&mut self, position: Option<((i32, i32), bool)>) {
        if let Some(((x, y), visible)) = position {
            self.x = x;
            self.y = y;
            self.visible = visible;
        }
    }
    fn update(
        &mut self,
        dev: &ID3D11Device,
        kind: i32,
        w: u32,
        h: u32,
        pitch: u32,
        bytes: &[u8],
    ) -> Result<()> {
        // SAFETY: the initial data points at `pixels`, which outlives CreateTexture2D, with the row
        // pitch it was built with.
        unsafe {
            let (pixels, height) = pixels(kind, w, h, pitch, bytes)?;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: height,
                ArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UINT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(),
                SysMemPitch: w * 4,
                ..Default::default()
            };
            let mut texture = None;
            dev.CreateTexture2D(&desc, Some(&data), Some(&mut texture))?;
            let mut view = None;
            dev.CreateShaderResourceView(
                &texture.context("pointer texture")?,
                None,
                Some(&mut view),
            )?;
            self.shape = Some(Shape {
                kind,
                width: w,
                height,
                view: view.context("pointer view")?,
            });
            Ok(())
        }
    }
    pub(super) fn draw<'a>(
        &'a mut self,
        input: &'a ID3D11Texture2D,
        background_changed: bool,
    ) -> Result<&'a ID3D11Texture2D> {
        if self.suppress {
            return Ok(input);
        }
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            if background_changed && let Some(r) = &mut self.draw {
                r.previous_pointer = None;
            }
            let Some(shape) = self.shape.as_ref().filter(|_| self.visible) else {
                return Ok(input);
            };
            let mut desc = Default::default();
            input.GetDesc(&mut desc);
            let Some((left, top, right, bottom)) = clipped_pointer(
                (self.x, self.y),
                (shape.width, shape.height),
                (desc.Width, desc.Height),
            ) else {
                return Ok(input);
            };
            if self.draw.as_ref().is_none_or(|r| r.input != *input) {
                self.draw = Some(Resources::new(input)?);
            }
            let r = self.draw.as_mut().unwrap();
            let gpu = &r.gpu;
            // A pointer-only update leaves the rest of the composed desktop intact.
            if let Some(old) = r.previous_pointer {
                gpu.CopySubresourceRegion(
                    &r.texture,
                    0,
                    old.left,
                    old.top,
                    0,
                    input,
                    0,
                    Some(&old),
                );
            } else {
                gpu.CopyResource(&r.texture, input);
            }
            let params = [
                self.x,
                self.y,
                shape.kind,
                i32::from(desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT),
            ];
            if r.uploaded_params != Some(params) {
                gpu.UpdateSubresource(&r.params, 0, None, params.as_ptr().cast(), 0, 0);
                r.uploaded_params = Some(params);
            }
            gpu.OMSetRenderTargets(Some(&[Some(r.target.clone())]), None);
            gpu.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: left as f32,
                TopLeftY: top as f32,
                Width: (right - left) as f32,
                Height: (bottom - top) as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            gpu.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            gpu.VSSetShader(&r.vs, None);
            gpu.PSSetShader(&r.ps, None);
            gpu.PSSetConstantBuffers(0, Some(&[Some(r.params.clone())]));
            gpu.PSSetShaderResources(
                0,
                Some(&[Some(r.background.clone()), Some(shape.view.clone())]),
            );
            gpu.Draw(3, 0);
            gpu.PSSetShaderResources(0, Some(&[None, None]));
            gpu.OMSetRenderTargets(None, None);
            r.previous_pointer = Some(D3D11_BOX {
                left: left as u32,
                top: top as u32,
                right: right as u32,
                bottom: bottom as u32,
                front: 0,
                back: 1,
            });
            Ok(&r.texture)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Overlay, clipped_pointer, pixels};
    #[test]
    fn decodes_mask_planes_and_channel_order() {
        assert_eq!(
            pixels(1, 2, 2, 1, &[0x80, 0x40]).unwrap().0,
            [0, 0, 0, 255, 255, 255, 255, 0]
        );
        assert_eq!(pixels(4, 1, 1, 4, &[1, 2, 3, 4]).unwrap().0, [3, 2, 1, 4]);
    }
    #[test]
    fn rejects_truncated_cursor_rows() {
        assert!(pixels(2, 2, 1, 7, &[0; 8]).is_err());
        assert!(pixels(1, 8, 2, 1, &[0]).is_err());
    }

    #[test]
    fn a_shape_without_a_mouse_update_keeps_the_pointer_where_it_was() {
        let mut overlay = Overlay::default();
        overlay.place(Some(((7, 5), true)));
        overlay.place(None);
        assert_eq!((overlay.x, overlay.y, overlay.visible), (7, 5, true));
        overlay.place(Some(((9, 1), false)));
        assert_eq!((overlay.x, overlay.y, overlay.visible), (9, 1, false));
    }

    #[test]
    fn clips_cursor_at_source_boundary() {
        assert_eq!(
            clipped_pointer((-2, 4), (4, 6), (10, 8)),
            Some((0, 4, 2, 8))
        );
        assert_eq!(clipped_pointer((10, 0), (4, 6), (10, 8)), None);
        assert_eq!(clipped_pointer((i32::MIN, 0), (4, 6), (10, 8)), None);
        assert_eq!(clipped_pointer((i32::MAX, 0), (4, 6), (10, 8)), None);
    }
}
