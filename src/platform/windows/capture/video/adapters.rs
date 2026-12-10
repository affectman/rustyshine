//! The GPUs that can encode, and which codecs a display's adapter offers.
use super::*;

/// The encoder of the GPU behind an adapter, when the host has one for its vendor.
pub(super) fn backend(adapter: &IDXGIAdapter1) -> Option<EncoderKind> {
    // SAFETY: the adapter is a live DXGI object and the call only reads it.
    EncoderKind::from_vendor(unsafe { adapter.GetDesc1() }.ok()?.VendorId)
}
pub(super) fn adapters() -> Result<Vec<IDXGIAdapter1>> {
    // SAFETY: creates a factory; no pointers.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    // SAFETY: enumerates adapters of the live factory by index.
    encoder_adapters(|i| unsafe { factory.EnumAdapters1(i) })
}
pub(super) fn encoder_adapters(
    mut get: impl FnMut(u32) -> windows::core::Result<IDXGIAdapter1>,
) -> Result<Vec<IDXGIAdapter1>> {
    let mut list = Vec::new();
    for i in 0.. {
        match get(i) {
            Ok(a) if backend(&a).is_some() => list.push(a),
            Ok(_) => (),
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(list)
}
/// Whether an adapter fits the encoder a setting names. An empty name and `auto`
/// accept every adapter the host can encode on.
pub(super) fn matches_choice(adapter: &IDXGIAdapter1, kind: &str) -> bool {
    kind.is_empty()
        || kind == "auto"
        || backend(adapter).is_some_and(|encoder| encoder.name() == kind)
}
pub fn choose_display(name: &str, kind: &str) -> Result<String> {
    displays()?
        .into_iter()
        .find(|d| (name.is_empty() || d.name == name) && matches_choice(&d.adapter, kind))
        .map(|d| d.name)
        .context("No active display on the selected encoder adapter")
}
pub(super) fn fallback_adapter(kind: &str) -> Result<IDXGIAdapter1> {
    adapters()?
        .into_iter()
        .find(|a| matches_choice(a, kind) && cached_probe(a).is_ok_and(|v| !v.is_empty()))
        .context("Selected encoder adapter unavailable")
}
pub(in crate::platform::windows) fn preferred_encoder_adapter(
    kind: &str,
    format: Option<VideoFormat>,
) -> Result<IDXGIAdapter1> {
    // Winlogon GDI and a new virtual output can use an encoder independently of the current output.
    // SAFETY: creates a factory; no pointers.
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory1()? };
    // SAFETY: enumerates adapters of the live factory by index.
    encoder_adapters(|i| unsafe {
        factory.EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
    })?
    .into_iter()
    .find(|a| {
        matches_choice(a, kind)
            && cached_probe(a).is_ok_and(|v| !v.is_empty() && format.is_none_or(|f| v.contains(&f)))
    })
    .context("No compatible hardware encoder")
}
/// The codecs a display's adapter offers clients. xperimental adds those only an
/// experiment offers: AV1 on AMD.
pub fn supported_codecs(display: Option<&str>, kind: &str, experimental: bool) -> Vec<VideoFormat> {
    let mut hdr_active = false;
    let mut formats = match display {
        Some(name) => {
            let selected = displays().ok().and_then(|outputs| {
                outputs.into_iter().find(|display| {
                    (name.is_empty() || display.name == name)
                        && matches_choice(&display.adapter, kind)
                })
            });
            match selected {
                Some(display) => {
                    hdr_active = output_hdr(&display.output).is_ok();
                    Ok(display.adapter)
                }
                None => fallback_adapter(kind),
            }
        }
        None => preferred_encoder_adapter(kind, None),
    }
    .and_then(|a| cached_codecs(&a, experimental))
    .unwrap_or_default();
    if !hdr_active {
        formats.retain(|&format| format != VideoFormat::HevcMain10);
    }
    formats
}
/// Codecs for a profile on a new virtual monitor. HDR10 is offered when the
/// encoder has Main10 and the driver offers HDR monitors, because the host turns
/// on HDR for that monitor itself.
pub fn virtual_codecs(kind: &str, experimental: bool) -> Vec<VideoFormat> {
    let mut formats = supported_codecs(None, kind, experimental);
    if !formats.contains(&VideoFormat::HevcMain10)
        && super::super::display::lease::hdr_supported()
        && preferred_encoder_adapter(kind, Some(VideoFormat::HevcMain10)).is_ok()
    {
        formats.push(VideoFormat::HevcMain10);
    }
    formats
}
pub fn inventory() -> Result<Vec<String>> {
    let mut names = Vec::new();
    for adapter in adapters()? {
        if let Some(kind) = backend(&adapter)
            && cached_probe(&adapter).is_ok_and(|v| !v.is_empty())
            && !names.iter().any(|n| n == kind.name())
        {
            names.push(kind.name().to_owned());
        }
    }
    Ok(names)
}
