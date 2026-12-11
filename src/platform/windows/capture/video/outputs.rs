//! The displays of the desktop: which exist, where they are and what they can show.
use super::*;

pub(super) struct Display {
    pub(super) name: String,
    pub(super) adapter: IDXGIAdapter1,
    pub(super) output: IDXGIOutput1,
    pub(super) rect: windows::Win32::Foundation::RECT,
}
pub(super) fn displays() -> Result<Vec<Display>> {
    // SAFETY: creates a factory; no pointers.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut displays = Vec::new();
    for i in 0.. {
        // SAFETY: enumerates adapters of the live factory by index.
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(e.into()),
        };
        if backend(&adapter).is_none() {
            continue;
        }
        for j in 0.. {
            // SAFETY: enumerates outputs of a live adapter by index.
            let output = match unsafe { adapter.EnumOutputs(j) } {
                Ok(o) => o,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(e.into()),
            };
            // SAFETY: the output is a live DXGI object and the call only reads it.
            let desc = unsafe { output.GetDesc()? };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            let name = String::from_utf16_lossy(
                &desc.DeviceName[..desc
                    .DeviceName
                    .iter()
                    .position(|v| *v == 0)
                    .unwrap_or(desc.DeviceName.len())],
            );
            let r = desc.DesktopCoordinates;
            displays.push(Display {
                name,
                adapter: adapter.clone(),
                output: output.cast()?,
                rect: r,
            });
        }
    }
    displays.sort_by_key(|d| (d.rect.left != 0 || d.rect.top != 0, d.name.clone()));
    Ok(displays)
}
pub fn names() -> Result<Vec<String>> {
    Ok(displays()?.into_iter().map(|d| d.name).collect())
}
/// Active outputs for the client's display menu. Ids are positions in `names()`.
pub fn display_list(current: Option<&str>) -> Vec<rustyshine_protocol::seam::DisplayInfo> {
    let Ok(list) = displays() else {
        return Vec::new();
    };
    list.iter()
        .enumerate()
        .map(|(index, display)| {
            let (width, height, hz) =
                super::super::display::current_mode(&display.name).unwrap_or((
                    (display.rect.right - display.rect.left) as u32,
                    (display.rect.bottom - display.rect.top) as u32,
                    0,
                ));
            rustyshine_protocol::seam::DisplayInfo {
                id: index as u32 + 1,
                name: format!(
                    "Экран {} · {}",
                    index + 1,
                    display.name.trim_start_matches(r"\\.\")
                ),
                width: width.min(u32::from(u16::MAX)) as u16,
                height: height.min(u32::from(u16::MAX)) as u16,
                hz: hz.min(u32::from(u16::MAX)) as u16,
                hdr: output_hdr(&display.output).is_ok(),
                active: current == Some(display.name.as_str()),
                virtual_display: false,
            }
        })
        .collect()
}
pub(in crate::platform::windows) fn stream_displays(
    current: Option<&str>,
    exclusive: bool,
) -> Vec<rustyshine_protocol::seam::DisplayInfo> {
    let mut displays = display_list(current);
    if exclusive {
        displays.retain(|display| display.active);
    }
    displays
}
/// The output name for a client display id from `display_list`.
pub fn display_by_id(id: u32) -> Option<String> {
    names().ok()?.into_iter().nth(id.checked_sub(1)? as usize)
}
/// Whether Windows renders this output in HDR10.
pub fn output_is_hdr(name: &str) -> bool {
    displays()
        .ok()
        .and_then(|list| list.into_iter().find(|d| d.name == name))
        .is_some_and(|d| output_hdr(&d.output).is_ok())
}
pub(super) fn output_hdr(output: &IDXGIOutput1) -> Result<HdrMetadata> {
    // SAFETY: The output and its advanced interface refer to the same attached monitor.
    let desc = unsafe { output.cast::<IDXGIOutput6>()?.GetDesc1()? };
    ensure!(
        desc.AttachedToDesktop.as_bool()
            && desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            && matches!(
                desc.Rotation,
                DXGI_MODE_ROTATION_UNSPECIFIED | DXGI_MODE_ROTATION_IDENTITY
            ),
        "Selected output is not an active, non-rotated HDR10 desktop"
    );
    Ok(HdrMetadata {
        // The encoder writes BT.2020/D65. The output's EDID may define a narrower gamut.
        display_primaries: [[35400, 14600], [8500, 39850], [6550, 2300]],
        white_point: [15635, 16450],
        max_display_luminance: desc.MaxLuminance.round() as u16,
        min_display_luminance: (desc.MinLuminance * 10000.).round() as u16,
        max_full_frame_luminance: desc.MaxFullFrameLuminance.round() as u16,
    })
}
pub fn bounds(name: &str) -> Result<windows::Win32::Foundation::RECT> {
    Ok(select(name)?.rect)
}
pub(super) fn select(name: &str) -> Result<Display> {
    displays()?
        .into_iter()
        .find(|d| name.is_empty() || d.name == name)
        .context("The selected active display was not found")
}
