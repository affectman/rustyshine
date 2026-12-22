//! GPUs and monitors for the hardware passport.
use super::{
    Encoder, EncoderKind, backend, cached_codecs, displays, output_hdr, preferred_encoder_adapter,
};
use crate::platform::hardware::{GpuInfo, MonitorInfo, NvencCaps, vendor_name};
use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::D3D_DRIVER_TYPE_UNKNOWN, Direct3D11::*, Dxgi::*},
    },
    core::Interface,
};

fn luid(desc: &DXGI_ADAPTER_DESC1) -> u64 {
    (u64::from(desc.AdapterLuid.HighPart as u32) << 32) | u64::from(desc.AdapterLuid.LowPart)
}

fn text(chars: &[u16]) -> String {
    String::from_utf16_lossy(&chars[..chars.iter().position(|c| *c == 0).unwrap_or(chars.len())])
        .trim()
        .to_owned()
}

/// The user-mode driver version as Windows reports it, e.g. 32.0.15.6636.
fn driver_version(adapter: &IDXGIAdapter1) -> Option<[u16; 4]> {
    // SAFETY: the GUID is a static interface id; the call only reads the adapter.
    let raw = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
    Some([
        (raw >> 48) as u16,
        (raw >> 32) as u16,
        (raw >> 16) as u16,
        raw as u16,
    ])
}

/// The adapter's driver as its vendor writes it.
pub(super) fn driver(adapter: &IDXGIAdapter1) -> Option<String> {
    // SAFETY: the adapter is a live DXGI object and the call only reads it.
    let desc = unsafe { adapter.GetDesc1() }.ok()?;
    driver_version(adapter).map(|v| driver_name(desc.VendorId, v))
}

/// The driver version an owner would recognize: NVIDIA's by arithmetic, AMD's as
/// its software shows it with the Windows version next to it.
fn driver_name(vendor_id: u32, version: [u16; 4]) -> String {
    let label = driver_label(vendor_id, version);
    if vendor_id == crate::platform::hardware::AMD
        && let Some(adrenalin) = crate::platform::windows::hardware::radeon_software(&label)
    {
        return format!("{adrenalin} ({label})");
    }
    label
}

/// NVIDIA's own numbering is the last five digits of the Windows version:
/// 32.0.15.6636 is 566.36.
pub(crate) fn driver_label(vendor_id: u32, version: [u16; 4]) -> String {
    if vendor_id == crate::platform::hardware::NVIDIA {
        let n = u32::from(version[2] % 10) * 10_000 + u32::from(version[3]);
        format!("{}.{:02}", n / 100, n % 100)
    } else {
        format!(
            "{}.{}.{}.{}",
            version[0], version[1], version[2], version[3]
        )
    }
}

pub(super) fn device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> {
    let mut device = None;
    // SAFETY: the adapter outlives the call and the out pointer is initialized.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.context("D3D11")
}

/// NVENC capabilities change only with the GPU or its driver.
fn nvenc_caps(adapter: &IDXGIAdapter1, id: u64, driver: Option<[u16; 4]>) -> Option<NvencCaps> {
    type Key = (u64, Option<[u16; 4]>);
    static CACHE: LazyLock<Mutex<HashMap<Key, Option<NvencCaps>>>> =
        LazyLock::new(Default::default);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry((id, driver))
        .or_insert_with(|| {
            device(adapter)
                .and_then(|d| Encoder::nvenc_caps(&d))
                .inspect_err(|e| tracing::debug!("NVENC capabilities: {e:#}"))
                .ok()
                .flatten()
        })
        .clone()
}

pub(crate) fn gpus(diagnostics: &mut Vec<String>) -> Vec<GpuInfo> {
    // SAFETY: creates a factory; no pointers.
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(e) => {
            diagnostics.push(format!("DXGI: {e}"));
            return Vec::new();
        }
    };
    let preferred = preferred_encoder_adapter("auto", None)
        .ok()
        // SAFETY: the adapter is a live DXGI object and the call only reads it.
        .and_then(|a| unsafe { a.GetDesc1() }.ok())
        .map(|d| luid(&d));
    let mut list = Vec::new();
    for i in 0..16 {
        // SAFETY: enumerates adapters of the live factory by index.
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => {
                diagnostics.push(format!("DXGI: {e}"));
                break;
            }
        };
        // SAFETY: the adapter is a live DXGI object and the call only reads it.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let id = luid(&desc);
        let version = driver_version(&adapter);
        // An RDP session can list the same GPU under a second LUID.
        let name = text(&desc.Description);
        if let Some(seen) = list.iter_mut().find(|g: &&mut GpuInfo| {
            g.name == name && g.device_id == desc.DeviceId && g.vendor_id == desc.VendorId
        }) {
            seen.preferred |= preferred == Some(id);
            continue;
        }
        let encoder = backend(&adapter);
        let codecs = if encoder.is_some() {
            // What the GPU can encode, experiments included: the passport describes it.
            cached_codecs(&adapter, true).unwrap_or_default()
        } else {
            Vec::new()
        };
        list.push(GpuInfo {
            name,
            vendor: vendor_name(desc.VendorId),
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            vram_mb: (desc.DedicatedVideoMemory / (1024 * 1024)) as u64,
            driver: version.map(|v| driver_name(desc.VendorId, v)),
            nvenc: (encoder == Some(EncoderKind::Nvenc))
                .then(|| nvenc_caps(&adapter, id, version))
                .flatten(),
            encoder: encoder.map(|kind| kind.name().to_owned()),
            preferred: preferred == Some(id),
            codecs,
        });
    }
    list
}

pub(crate) fn monitors(diagnostics: &mut Vec<String>) -> Vec<MonitorInfo> {
    let list = match displays() {
        Ok(list) => list,
        Err(e) => {
            diagnostics.push(format!("Не удалось получить экраны: {e:#}"));
            return Vec::new();
        }
    };
    let monitors =
        super::super::display::describe_monitors(list.iter().map(|d| d.name.clone()).collect());
    list.into_iter()
        .zip(monitors)
        .map(|(display, monitor)| {
            let (width, height, hz) =
                super::super::display::current_mode(&display.name).unwrap_or((
                    (display.rect.right - display.rect.left) as u32,
                    (display.rect.bottom - display.rect.top) as u32,
                    0,
                ));
            let (native_width, native_height, max_hz) =
                super::super::display::mode_summary(&display.name).unwrap_or((width, height, hz));
            let virtual_display = ["SudoVDA", "SudoMaker", "Rustyshine", "RSV"]
                .iter()
                .any(|marker| monitor.name.contains(marker));
            MonitorInfo {
                // SAFETY: the adapter is a live DXGI object and the call only reads it.
                gpu: unsafe { display.adapter.GetDesc1() }
                    .ok()
                    .map(|d| text(&d.Description)),
                primary: display.rect.left == 0 && display.rect.top == 0,
                width,
                height,
                hz,
                native_width,
                native_height,
                max_hz: max_hz.max(hz),
                hdr: output_hdr(&display.output).is_ok(),
                virtual_display,
                name: monitor.name,
                id: monitor.id,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_driver_versions_read_like_the_control_panel() {
        assert_eq!(driver_label(0x10de, [32, 0, 15, 6636]), "566.36");
        assert_eq!(driver_label(0x10de, [32, 0, 15, 6094]), "560.94");
        assert_eq!(driver_label(0x10de, [31, 0, 15, 3713]), "537.13");
        assert_eq!(
            driver_label(0x1002, [31, 0, 24027, 1012]),
            "31.0.24027.1012"
        );
    }
}
