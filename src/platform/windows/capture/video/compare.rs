use super::*;

const SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/frame_compare.dxbc"));

/// Compare the capture texture to a reference entirely on the GPU. Only a
/// single 32-bit result crosses back to the CPU. Padding threads read zero
/// outside both textures, including at odd desktop dimensions.
pub(super) struct FrameComparison {
    shader: ID3D11ComputeShader,
    reference: ID3D11Texture2D,
    inputs: [Option<ID3D11ShaderResourceView>; 2],
    result: ID3D11Texture2D,
    result_view: ID3D11UnorderedAccessView,
    readback: ID3D11Texture2D,
    groups: (u32, u32),
    has_reference: bool,
    next_probe: Instant,
}

impl FrameComparison {
    pub(super) fn new(
        device: &ID3D11Device,
        frame: &ID3D11Texture2D,
        now: Instant,
    ) -> Result<Self> {
        // SAFETY: D3D11 calls on COM interfaces this owns; the descriptors and out-parameters are
        // locals that outlive each call, and the created objects are taken by safe
        // wrappers.
        unsafe {
            let mut shader = None;
            device.CreateComputeShader(SHADER, None, Some(&mut shader))?;
            let mut desc = Default::default();
            frame.GetDesc(&mut desc);
            let make_texture = |desc: &D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D> {
                let mut out = None;
                device.CreateTexture2D(desc, None, Some(&mut out))?;
                out.context("Frame comparison texture")
            };
            desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            let reference = make_texture(&desc)?;
            let mut inputs = [None, None];
            device.CreateShaderResourceView(frame, None, Some(&mut inputs[0]))?;
            device.CreateShaderResourceView(&reference, None, Some(&mut inputs[1]))?;
            let groups = (desc.Width.div_ceil(16), desc.Height.div_ceil(16));
            desc.Width = 1;
            desc.Height = 1;
            desc.Format = DXGI_FORMAT_R32_UINT;
            desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS.0 as u32;
            let result = make_texture(&desc)?;
            let mut result_view = None;
            device.CreateUnorderedAccessView(&result, None, Some(&mut result_view))?;
            desc.BindFlags = 0;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            Ok(Self {
                shader: shader.context("Frame comparison shader")?,
                reference,
                inputs,
                result,
                result_view: result_view.context("Frame comparison output")?,
                readback: make_texture(&desc)?,
                groups,
                has_reference: false,
                next_probe: now,
            })
        }
    }

    pub(super) fn defer(&mut self, until: Instant) {
        self.has_reference = false;
        self.next_probe = until;
    }

    pub(super) fn changed(
        &mut self,
        ctx: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        now: Instant,
    ) -> Result<bool> {
        if now < self.next_probe {
            return Ok(true);
        }
        // SAFETY: the shader, views and textures belong to `self`; the readback is mapped for
        // reading before its first u32 is read and unmapped right after.
        unsafe {
            if !self.has_reference {
                ctx.CopyResource(&self.reference, frame);
                self.has_reference = true;
                return Ok(true);
            }
            ctx.ClearUnorderedAccessViewUint(&self.result_view, &[0; 4]);
            ctx.CSSetShader(&self.shader, None);
            ctx.CSSetShaderResources(0, Some(&self.inputs));
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(self.result_view.clone())), None);
            ctx.Dispatch(self.groups.0, self.groups.1, 1);
            ctx.CSSetShaderResources(0, Some(&[None, None]));
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            ctx.CSSetShader(None, None);
            ctx.CopyResource(&self.readback, &self.result);
            let mut data = Default::default();
            ctx.Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut data))?;
            let changed = *data.pData.cast::<u32>() != 0;
            ctx.Unmap(&self.readback, 0);
            if changed {
                // Moving footage needs no more GPU readbacks for the next second.
                self.defer(now + Duration::from_secs(1));
            }
            Ok(changed)
        }
    }
}
