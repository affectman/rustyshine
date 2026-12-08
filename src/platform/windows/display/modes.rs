//! Display modes: reading the current one and setting the one a stream asks for.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

pub(super) fn retry<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match f() {
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(120)),
            result => return result,
        }
    }
}
pub(super) fn mode(name: &str, index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let name = HSTRING::from(name);
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), index, &mut mode) }
        .as_bool()
        .then_some(mode)
}
pub fn current_mode(name: &str) -> Result<(u32, u32, u32)> {
    let m =
        mode(name, ENUM_CURRENT_SETTINGS).context("Windows does not report the display mode")?;
    Ok((m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency))
}
/// The largest resolution the output offers and its highest refresh rate.
pub fn mode_summary(name: &str) -> Option<(u32, u32, u32)> {
    let mut best: Option<(u32, u32, u32)> = None;
    for i in 0..4096 {
        let Some(m) = mode(name, ENUM_DISPLAY_SETTINGS_MODE(i)) else {
            break;
        };
        let candidate = (m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency);
        best = Some(match best {
            Some(b)
                if u64::from(b.0) * u64::from(b.1)
                    > u64::from(candidate.0) * u64::from(candidate.1) =>
            {
                b
            }
            Some(b) if (b.0, b.1) == (candidate.0, candidate.1) => (b.0, b.1, b.2.max(candidate.2)),
            _ => candidate,
        });
    }
    best
}
pub(super) fn set_mode(
    name: &str,
    s: &VideoStreamContext,
    check: fn() -> Result<()>,
) -> Result<()> {
    if current_mode(name)? == (s.width, s.height, s.fps) {
        return Ok(());
    }
    let mut best = 0;
    for i in 0.. {
        let Some(m) = mode(name, ENUM_DISPLAY_SETTINGS_MODE(i)) else {
            break;
        };
        if (m.dmPelsWidth, m.dmPelsHeight) != (s.width, s.height) {
            continue;
        }
        best = best.max(m.dmDisplayFrequency);
        if m.dmDisplayFrequency == s.fps {
            let name = HSTRING::from(name);
            check()?;
            let rc = unsafe {
                ChangeDisplaySettingsExW(
                    PCWSTR(name.as_ptr()),
                    Some(&m),
                    None,
                    CDS_FULLSCREEN,
                    None,
                )
            };
            ensure!(
                rc == DISP_CHANGE_SUCCESSFUL,
                "Windows rejected the video mode ({})",
                rc.0
            );
            return Ok(());
        }
    }
    ensure!(
        best > 0,
        "The display does not support {}×{}",
        s.width,
        s.height
    );
    bail!(
        "At {}×{} the display does not support {} Hz. The highest available rate is {best} Hz",
        s.width,
        s.height,
        s.fps
    )
}
