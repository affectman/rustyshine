//! The display topology of Windows as CCD reports it: reading it, changing it and
//! naming its outputs.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "LUID")]
#[allow(non_snake_case)]
struct AdapterId {
    LowPart: u32,
    HighPart: i32,
}

/// A CCD target: the output a virtual monitor appears on.
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Target {
    #[serde(with = "AdapterId")]
    pub adapter: LUID,
    pub id: u32,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Topology {
    // Zero-initialized, 8-byte-aligned buffers populated by QueryDisplayConfig.
    // The stable Win32 CCD ABI contains integer fields and inline unions, no pointers.
    pub(super) path_count: usize,
    pub(super) mode_count: usize,
    pub(super) paths: Vec<u64>,
    pub(super) modes: Vec<u64>,
}
/// How long the layout must stay the same before a stream changes it.
const AT_REST: Duration = Duration::from_millis(750);

/// The layout `watch_layout` last saw and since when it has been the same.
static WATCHED: Mutex<Option<(Topology, Instant)>> = Mutex::new(None);

/// Look at the layout, every few seconds while the host runs. A stream that starts on
/// displays at rest then knows that they are and does not watch them for `AT_REST` itself.
pub(in crate::platform::windows) fn watch_layout() {
    let now = super::super::check_session().and_then(|()| Topology::read());
    let mut watched = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
    *watched = now.ok().map(|now| unchanged(watched.take(), now));
}

/// The layout as it is now, and since when it has been that.
pub(super) fn unchanged(seen: Option<(Topology, Instant)>, now: Topology) -> (Topology, Instant) {
    seen.filter(|(layout, _)| *layout == now)
        .unwrap_or_else(|| (now, Instant::now()))
}

pub(super) fn words<T>(count: usize) -> usize {
    (count * size_of::<T>()).div_ceil(8)
}
pub(super) fn win_result(rc: i32) -> Result<()> {
    if rc != 0 {
        return Err(std::io::Error::from_raw_os_error(rc).into());
    }
    Ok(())
}
impl Topology {
    pub(super) fn read() -> Result<Self> {
        Self::query(QDC_ONLY_ACTIVE_PATHS)
    }
    /// The layout of a console that shows no display.
    pub(super) fn empty() -> Self {
        Self {
            path_count: 0,
            mode_count: 0,
            paths: Vec::new(),
            modes: Vec::new(),
        }
    }
    pub(super) fn wait_until_stable() -> Result<()> {
        // Good for one wait only: whoever waits is about to change the layout.
        let mut seen = WATCHED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        retry(|| {
            let before = seen.take();
            let now = super::super::check_session().and_then(|()| Self::read())?;
            let (layout, since) = unchanged(before, now);
            seen = Some((layout, since));
            ensure!(since.elapsed() >= AT_REST, "Windows is switching displays");
            Ok(())
        })
    }
    pub(super) fn query(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<Self> {
        for _ in 0..8 {
            let (mut pc, mut mc) = (0, 0);
            let sizes = unsafe { GetDisplayConfigBufferSizes(flags, &mut pc, &mut mc) };
            // A console without a monitor can have no path at all. QueryDisplayConfig
            // rejects empty buffers with ERROR_INVALID_PARAMETER, so the empty layout
            // is reported here: it is a layout, not a failure.
            if sizes == ERROR_INVALID_PARAMETER || (sizes == ERROR_SUCCESS && pc == 0) {
                return Ok(Self::empty());
            }
            sizes.ok().context("GetDisplayConfigBufferSizes")?;
            let mut paths = vec![0u64; words::<DISPLAYCONFIG_PATH_INFO>(pc as usize)];
            let mut modes = vec![0u64; words::<DISPLAYCONFIG_MODE_INFO>(mc as usize)];
            let rc = unsafe {
                QueryDisplayConfig(
                    flags,
                    &mut pc,
                    paths.as_mut_ptr().cast(),
                    &mut mc,
                    modes.as_mut_ptr().cast(),
                    None,
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            rc.ok()
                .with_context(|| format!("QueryDisplayConfig, {pc} paths, {mc} modes"))?;
            paths.truncate(words::<DISPLAYCONFIG_PATH_INFO>(pc as usize));
            modes.truncate(words::<DISPLAYCONFIG_MODE_INFO>(mc as usize));
            return Ok(Self {
                path_count: pc as usize,
                mode_count: mc as usize,
                paths,
                modes,
            });
        }
        bail!("The display configuration keeps changing")
    }
    pub(super) fn arrays(
        &self,
    ) -> Result<(&[DISPLAYCONFIG_PATH_INFO], &[DISPLAYCONFIG_MODE_INFO])> {
        ensure!(
            self.path_count <= 1024
                && self.mode_count <= 4096
                && self.paths.len() == words::<DISPLAYCONFIG_PATH_INFO>(self.path_count)
                && self.modes.len() == words::<DISPLAYCONFIG_MODE_INFO>(self.mode_count),
            "The display configuration snapshot is damaged"
        );
        Ok(unsafe {
            (
                slice::from_raw_parts(self.paths.as_ptr().cast(), self.path_count),
                slice::from_raw_parts(self.modes.as_ptr().cast(), self.mode_count),
            )
        })
    }
    pub(super) fn arrays_mut(
        &mut self,
    ) -> Result<(
        &mut [DISPLAYCONFIG_PATH_INFO],
        &mut [DISPLAYCONFIG_MODE_INFO],
    )> {
        self.arrays()?;
        // Both buffers own aligned, length-checked Win32 records, as in arrays().
        Ok(unsafe {
            (
                slice::from_raw_parts_mut(self.paths.as_mut_ptr().cast(), self.path_count),
                slice::from_raw_parts_mut(self.modes.as_mut_ptr().cast(), self.mode_count),
            )
        })
    }
    pub(super) fn find(&self, target: Target) -> Result<&DISPLAYCONFIG_PATH_INFO> {
        self.arrays()?
            .0
            .iter()
            .find(|p| p.targetInfo.adapterId == target.adapter && p.targetInfo.id == target.id)
            .context("The new virtual display is not active in Windows yet")
    }
    /// The target's source sits at the desktop origin.
    pub(super) fn is_primary(&self, target: Target) -> Result<bool> {
        let path = self.find(target)?;
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let source = self
            .arrays()?
            .1
            .get(index)
            .context("The virtual display mode is unknown")?;
        ensure!(
            source.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            "Invalid display mode"
        );
        let position = unsafe { source.Anonymous.sourceMode.position };
        Ok(position.x == 0 && position.y == 0)
    }
    pub(super) fn activate(target: Target, check: fn() -> Result<()>) -> Result<String> {
        let active = Self::read()?;
        let (paths, modes) = active.arrays()?;
        let matches = |p: &DISPLAYCONFIG_PATH_INFO| {
            p.targetInfo.adapterId == target.adapter && p.targetInfo.id == target.id
        };
        let others: Vec<_> = paths.iter().copied().filter(|p| !matches(p)).collect();
        let independent = |p: &DISPLAYCONFIG_PATH_INFO| {
            !others.iter().any(|other| {
                other.sourceInfo.adapterId == p.sourceInfo.adapterId
                    && other.sourceInfo.id == p.sourceInfo.id
            })
        };
        if let Some(path) = paths.iter().find(|p| matches(p) && independent(p)) {
            return name_of(path.sourceInfo.adapterId, path.sourceInfo.id);
        }
        // Windows may remember a disconnected or mirrored target. Activate only
        // its unused source, preserving the other paths, including clone groups.
        let all = Self::query(QDC_ALL_PATHS)?;
        let mut path = *all
            .arrays()?
            .0
            .iter()
            .find(|p| matches(p) && p.targetInfo.targetAvailable.as_bool() && independent(p))
            .context("Windows has not given the virtual display its own output yet")?;
        path.flags = DISPLAYCONFIG_PATH_ACTIVE;
        path.sourceInfo.Anonymous.modeInfoIdx = u32::MAX;
        path.targetInfo.Anonymous.modeInfoIdx = u32::MAX;
        let mut extended = others;
        extended.push(path);
        check()?;
        win_result(unsafe {
            SetDisplayConfig(
                Some(&extended),
                // A console without a display has no modes to pass along.
                (!modes.is_empty()).then_some(modes),
                SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_APPLY | SDC_ALLOW_CHANGES,
            )
        })
        .context("Windows could not extend the desktop")?;
        virtual_name(target)
    }
    pub(super) fn prioritize(
        &self,
        target: Target,
        exclusive: bool,
        check: fn() -> Result<()>,
    ) -> Result<()> {
        let selected = self.find(target)?;
        let (paths, modes) = self.arrays()?;
        let mut modes = modes.to_vec();
        let index = unsafe { selected.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let source = modes
            .get(index)
            .context("The virtual display mode is unknown")?;
        ensure!(
            source.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            "Invalid display mode"
        );
        // A cloned source could expose a physical desktop; never use it as a virtual session.
        ensure!(
            !paths
                .iter()
                .any(|p| (p.targetInfo.adapterId != selected.targetInfo.adapterId
                    || p.targetInfo.id != selected.targetInfo.id)
                    && p.sourceInfo.adapterId == selected.sourceInfo.adapterId
                    && p.sourceInfo.id == selected.sourceInfo.id),
            "Windows duplicates the display. Turn on the extended desktop"
        );
        let origin = unsafe { source.Anonymous.sourceMode.position };
        for m in &mut modes {
            if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                let position = unsafe { &mut m.Anonymous.sourceMode.position };
                position.x -= origin.x;
                position.y -= origin.y;
            }
        }
        let mut chosen = vec![*selected];
        if !exclusive {
            chosen.extend(paths.iter().filter(|p| {
                p.targetInfo.adapterId != target.adapter || p.targetInfo.id != target.id
            }));
        }
        apply_checked(&chosen, &modes, check)
    }
}
/// The displays of this session in one line, for the log: what Windows reports
/// about the layout before any reading of it, each active path, and the size GDI
/// draws at. A console without a display still has a GDI surface.
pub(in crate::platform::windows) fn describe_displays() -> String {
    let (mut pc, mut mc) = (0, 0);
    // SAFETY: both counters are writable for the call.
    let sizes = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut pc, &mut mc) };
    let layout = if sizes != ERROR_SUCCESS {
        format!("GetDisplayConfigBufferSizes error {}", sizes.0)
    } else if pc == 0 {
        "no active path".to_owned()
    } else {
        match Topology::read() {
            Ok(layout) => layout.describe(),
            Err(error) => format!("{pc} paths, unreadable: {error:#}"),
        }
    };
    let gdi = crate::platform::windows::capture::gdi::primary_bounds().map_or_else(
        |_| "none".to_owned(),
        |r| format!("{}×{}", r.right, r.bottom),
    );
    format!("{layout}; GDI {gdi}")
}
impl Topology {
    fn describe(&self) -> String {
        let Ok((paths, modes)) = self.arrays() else {
            return "damaged layout".to_owned();
        };
        let outputs: Vec<_> = paths
            .iter()
            .map(|path| {
                let name = name_of(path.sourceInfo.adapterId, path.sourceInfo.id)
                    .unwrap_or_else(|_| "?".to_owned());
                let target = &path.targetInfo;
                let monitorless = monitor_device_path(path).is_some_and(|name| name.is_empty());
                let kind = if system_fallback_path(slice::from_ref(path), modes, monitorless) {
                    "system fallback"
                } else if physical_output(path) {
                    "physical"
                } else {
                    "other"
                };
                // The raw values tell a monitor of ours from a path Windows made up.
                format!(
                    "{name} {kind} (technology {:#x}, flags {:#x})",
                    target.outputTechnology.0, target.statusFlags
                )
            })
            .collect();
        format!("{} active: {}", paths.len(), outputs.join(", "))
    }
}
/// The lone path Windows forces by itself on a console without a monitor. Windows
/// refuses such a path when asked to apply it, and makes it again once a stream's
/// monitor leaves. Three kinds are known: the fallback of a PC with no display at all,
/// which has no signal rates; what stays of an indirect display's monitor after it
/// left: its target, still in the monitor's last mode; and an output of the video card
/// that Windows turned on with no monitor on it, in a standard mode (after an RDP
/// session, 1024×768 at 60 Hz on a DisplayPort of the RTX). By its records alone a
/// forced direct output may have a display wired to it, so it counts only when
/// `monitorless` says Windows sees no monitor there. A display that Windows does not
/// see gains nothing from a journal either: once the stream's monitor leaves, Windows
/// forces an output of its own choosing and refuses this one.
pub(super) fn system_fallback_path(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    monitorless: bool,
) -> bool {
    let [path] = paths else { return false };
    let target = &path.targetInfo;
    if target.statusFlags & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM == 0 {
        return false;
    }
    let Some(mode) = modes.get(unsafe { target.Anonymous.modeInfoIdx } as usize) else {
        return false;
    };
    if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
        || mode.adapterId != target.adapterId
        || mode.id != target.id
    {
        return false;
    }
    match target.outputTechnology {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL => true,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER => {
            let signal = unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo };
            const D3DKMDT_FREQUENCY_NOTSPECIFIED: u32 = u32::MAX - 1;
            [signal.hSyncFreq, signal.vSyncFreq].iter().all(|rate| {
                rate.Numerator == D3DKMDT_FREQUENCY_NOTSPECIFIED
                    && rate.Denominator == D3DKMDT_FREQUENCY_NOTSPECIFIED
            })
        }
        technology => monitorless && direct_output(technology),
    }
}
pub(super) fn apply(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Result<()> {
    apply_checked(paths, modes, super::super::check_session)
}
pub(super) fn apply_checked(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    check: fn() -> Result<()>,
) -> Result<()> {
    check()?;
    let flags = SDC_USE_SUPPLIED_DISPLAY_CONFIG;
    win_result(unsafe { SetDisplayConfig(Some(paths), Some(modes), flags | SDC_VALIDATE) })
        .context("Windows rejected the display configuration")?;
    check()?;
    win_result(unsafe { SetDisplayConfig(Some(paths), Some(modes), flags | SDC_APPLY) })
        .context("Windows did not apply the display configuration")
}
pub(super) fn name_of(adapter: LUID, id: u32) -> Result<String> {
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: adapter,
            id,
        },
        ..Default::default()
    };
    win_result(unsafe { DisplayConfigGetDeviceInfo(&mut source.header) })?;
    let name = &source.viewGdiDeviceName;
    Ok(String::from_utf16(
        &name[..name.iter().position(|x| *x == 0).unwrap_or(name.len())],
    )?)
}
/// Turn on Windows HDR (advanced color) for an output. A virtual monitor is
/// removed at the end of the stream, so the change needs no journal entry.
pub(super) fn enable_advanced_color(target: Target) -> Result<()> {
    let mut state = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
            size: size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>() as u32,
            adapterId: target.adapter,
            id: target.id,
        },
        ..Default::default()
    };
    state.Anonymous.value = 1;
    win_result(unsafe { DisplayConfigSetDeviceInfo(&state.header) })
        .context("Windows did not turn on HDR on the virtual monitor")
}
/// The monitors on the active displays with these names. A display whose monitor Windows
/// does not describe is known by its own name.
pub fn describe_monitors(outputs: Vec<String>) -> Vec<DeviceOption> {
    let layout = Topology::read().unwrap_or_else(|_| Topology::empty());
    let paths = layout.arrays().map_or(&[][..], |(paths, _)| paths);
    let monitor = |output: &str| {
        let path = paths.iter().find(|path| {
            name_of(path.sourceInfo.adapterId, path.sourceInfo.id).is_ok_and(|n| n == output)
        })?;
        target_name(path)
    };
    outputs
        .into_iter()
        .map(|output| {
            let (id, label) = monitor(&output)
                .map(|info| {
                    (
                        text(&info.monitorDevicePath),
                        text(&info.monitorFriendlyDeviceName),
                    )
                })
                .unwrap_or_default();
            DeviceOption {
                id: if id.is_empty() { output.clone() } else { id },
                name: if label.is_empty() {
                    output.clone()
                } else {
                    format!("{label} ({output})")
                },
                output,
            }
        })
        .collect()
}
/// The name Windows gives now to the display a setting names, or the setting itself when
/// no active display fits it.
pub fn current_output(saved: &str, outputs: Vec<String>) -> String {
    if saved.is_empty() {
        return String::new();
    }
    let displays = describe_monitors(outputs);
    find_display(&displays, saved)
        .or_else(|| find_same_model(&displays, saved))
        .map_or_else(|| saved.to_owned(), |d| d.output.clone())
}
pub fn capture_target(name: &str) -> Result<Target> {
    let layout = Topology::read()?;
    for p in layout.arrays()?.0 {
        if name_of(p.sourceInfo.adapterId, p.sourceInfo.id)? == name {
            return Ok(Target {
                adapter: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            });
        }
    }
    bail!("The selected display is no longer active")
}
pub(super) fn virtual_name(target: Target) -> Result<String> {
    let layout = Topology::read()?;
    let source = layout.find(target)?.sourceInfo;
    name_of(source.adapterId, source.id)
}
/// Whether a monitor device path names one of Rustyshine's virtual monitors,
/// for example `\\?\DISPLAY#RSV0002#5&1a2b3c&0&UID261#{e6f07b5f-…}`.
pub fn rustyshine_monitor_path(path: &str) -> bool {
    let path = path.to_ascii_uppercase();
    path.contains("#RSV0001#") || path.contains("#RSV0002#")
}
/// A physical display is active on this path. Rustyshine's monitors present as
/// DisplayPort, so their device path decides; an unreadable one proves nothing.
pub(super) fn physical_output(path: &DISPLAYCONFIG_PATH_INFO) -> bool {
    direct_output(path.targetInfo.outputTechnology)
        && monitor_device_path(path)
            .is_some_and(|name| !name.is_empty() && !rustyshine_monitor_path(&name))
}
/// The device path of the monitor on this path's output, empty when Windows sees no
/// monitor there, and `None` when Windows does not answer.
fn monitor_device_path(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    target_name(path).map(|info| text(&info.monitorDevicePath))
}
/// What Windows knows about the monitor on this path's output.
fn target_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<DISPLAYCONFIG_TARGET_DEVICE_NAME> {
    let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: the header describes this structure and its size.
    win_result(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) }).ok()?;
    Some(info)
}
fn text(chars: &[u16]) -> String {
    String::from_utf16_lossy(&chars[..chars.iter().position(|x| *x == 0).unwrap_or(chars.len())])
}
pub(super) fn direct_output(technology: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
    matches!(
        technology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EXTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
    )
}
pub(super) fn extend_desktop() -> Result<()> {
    win_result(unsafe { SetDisplayConfig(None, None, SDC_TOPOLOGY_EXTEND | SDC_APPLY) })
        .context("Windows could not turn on the extended desktop")
}
