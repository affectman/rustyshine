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
/// The display a stream captures: the chosen one, or the first on the encoder's
/// adapter when none is chosen.
pub fn choose_display(name: &str, kind: &str) -> Result<String> {
    let displays = displays()?;
    let name = &output_named(&displays, name);
    let outputs: Vec<_> = displays
        .into_iter()
        .map(|d| {
            let encodes = matches_choice(&d.adapter, kind);
            (d.name, encodes)
        })
        .collect();
    let (chosen, fallback) = pick_display(&outputs, name)?;
    if fallback {
        // A monitor that was switched off, or a Rustyshine monitor chosen while its
        // stream ran. The setting stays: the screen may come back.
        tracing::warn!("The selected display {name} is not active; capturing {chosen}");
    }
    Ok(chosen)
}

/// The name Windows gives now to the display a setting names.
fn output_named(displays: &[Display], saved: &str) -> String {
    let names = displays.iter().map(|d| d.name.clone()).collect();
    super::super::display::current_output(saved, names)
}

/// Pick among active displays, each with whether its adapter can encode. A chosen
/// display that is not active falls back to the automatic choice, reported as `true`.
/// One that is active on another adapter stays an error: the owner chose both.
fn pick_display(outputs: &[(String, bool)], name: &str) -> Result<(String, bool)> {
    let find = |name: &str| {
        outputs
            .iter()
            .find(|(display, encodes)| *encodes && (name.is_empty() || display == name))
            .map(|(display, _)| display.clone())
    };
    if let Some(display) = find(name) {
        return Ok((display, false));
    }
    let gone = !name.is_empty() && !outputs.iter().any(|(display, _)| display == name);
    if gone && let Some(display) = find("") {
        return Ok((display, true));
    }
    anyhow::bail!("No active display on the selected encoder adapter")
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
                let name = output_named(&outputs, name);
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

#[cfg(test)]
mod tests {
    use super::pick_display;

    #[test]
    fn a_chosen_display_that_is_gone_falls_back_to_the_automatic_choice() {
        let outputs = [
            (r"\.\DISPLAY1".to_owned(), true),
            (r"\.\DISPLAY2".to_owned(), true),
            (r"\.\DISPLAY3".to_owned(), false),
        ];
        let pick = |name: &str| pick_display(&outputs, name).ok();
        assert_eq!(pick(""), Some((r"\.\DISPLAY1".into(), false)));
        assert_eq!(pick(r"\.\DISPLAY2"), Some((r"\.\DISPLAY2".into(), false)));
        // A Rustyshine monitor chosen while its stream ran, gone with the stream.
        assert_eq!(pick(r"\.\DISPLAY6"), Some((r"\.\DISPLAY1".into(), true)));
        // Active, but on an adapter that cannot encode: the owner chose both.
        assert_eq!(pick(r"\.\DISPLAY3"), None);
        assert!(pick_display(&[], r"\.\DISPLAY6").is_err());
    }
}
