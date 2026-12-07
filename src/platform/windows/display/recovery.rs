#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// The display layout from before a stream changed it.
#[derive(Clone, Serialize, Deserialize)]
pub(in crate::platform::windows) struct Journal {
    version: u32,
    original: Topology,
    pub(super) monitor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    devices: Option<Vec<PathIdentity>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PathIdentity {
    source_adapter: String,
    target_adapter: String,
    monitor: MonitorIdentity,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum MonitorIdentity {
    Interface(String),
    // Some fixed or forced outputs have no monitor interface. Only reuse the same
    // numbered connector on the same adapter.
    Connector {
        technology: i32,
        instance: u32,
        id: u32,
    },
}

fn device_path(buffer: &[u16]) -> Result<String> {
    Ok(
        String::from_utf16(&buffer[..buffer.iter().position(|&v| v == 0).unwrap_or(buffer.len())])?
            .to_ascii_lowercase(),
    )
}

fn adapter_path(adapter: LUID) -> Result<String> {
    let mut info = DISPLAYCONFIG_ADAPTER_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            size: size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
            adapterId: adapter,
            id: 0,
        },
        ..Default::default()
    };
    win_result(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) })?;
    let name = device_path(&info.adapterDevicePath)?;
    ensure!(!name.is_empty(), "Пустое имя адаптера дисплея");
    Ok(name)
}

impl PathIdentity {
    fn read(path: &DISPLAYCONFIG_PATH_INFO) -> Result<Self> {
        let target = &path.targetInfo;
        let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: target.adapterId,
                id: target.id,
            },
            ..Default::default()
        };
        win_result(unsafe { DisplayConfigGetDeviceInfo(&mut info.header) })?;
        let name = device_path(&info.monitorDevicePath)?;
        let monitor = if name.is_empty() {
            MonitorIdentity::Connector {
                technology: target.outputTechnology.0,
                instance: info.connectorInstance,
                id: target.id,
            }
        } else {
            MonitorIdentity::Interface(name)
        };
        let source_adapter = adapter_path(path.sourceInfo.adapterId)?;
        let target_adapter = if path.sourceInfo.adapterId == target.adapterId {
            source_adapter.clone()
        } else {
            adapter_path(target.adapterId)?
        };
        Ok(Self {
            source_adapter,
            target_adapter,
            monitor,
        })
    }
}

impl Journal {
    /// The layout before a physical display changes mode.
    pub(super) fn capture() -> Result<Self> {
        Self::capture_with(None)
    }

    fn capture_with(monitor: Option<uuid::Uuid>) -> Result<Self> {
        let original = Topology::read()?;
        let devices = original
            .arrays()?
            .0
            .iter()
            .map(PathIdentity::read)
            .collect::<Result<Vec<_>>>();
        // Drivers without device-name support can still restore their original in-boot CCD records.
        let devices = devices
            .inspect_err(|e| tracing::warn!("Идентификация дисплеев: {e:#}"))
            .ok();
        Ok(Self {
            version: if devices.is_some() { 2 } else { 1 },
            devices,
            original,
            monitor: monitor.map(|id| id.to_string()),
        })
    }

    pub(super) fn capture_rustyshine(client: uuid::Uuid) -> Result<Self> {
        let mut journal = Self::capture_with(Some(client))?;
        journal.version = 3;
        Ok(journal)
    }

    pub(super) fn is_rustyshine(&self) -> bool {
        self.version == 3
    }

    pub(super) fn validate(&self) -> Result<()> {
        let (paths, _) = self.original.arrays()?;
        match (self.version, &self.devices) {
            (1, None) => {}
            (2, Some(devices)) if devices.len() == paths.len() => {}
            (3, devices)
                if self.monitor.is_some()
                    && devices
                        .as_ref()
                        .is_none_or(|list| list.len() == paths.len()) => {}
            _ => bail!("Неизвестная версия или повреждённый журнал экранов"),
        }
        Ok(())
    }

    pub(super) fn original_output_active(&self, live: &Topology) -> Result<bool> {
        let (saved, _) = self.original.arrays()?;
        let (active, _) = live.arrays()?;
        Ok(active.iter().any(|path| match &self.devices {
            Some(devices) => PathIdentity::read(path).is_ok_and(|id| devices.contains(&id)),
            None => saved.iter().any(|old| {
                old.targetInfo.adapterId == path.targetInfo.adapterId
                    && old.targetInfo.id == path.targetInfo.id
                    && old.targetInfo.outputTechnology == path.targetInfo.outputTechnology
            }),
        }))
    }

    pub(super) fn has_safe_partial_layout(&self) -> Result<bool> {
        if self.devices.is_none() {
            return Ok(false);
        }
        let active = Topology::read()?;
        let available = Topology::query(QDC_ALL_PATHS)?;
        let active = active
            .arrays()?
            .0
            .iter()
            .map(PathIdentity::read)
            .collect::<Result<Vec<_>>>()?;
        let available = available
            .arrays()?
            .0
            .iter()
            .filter(|p| p.targetInfo.targetAvailable.as_bool())
            .map(PathIdentity::read)
            .collect::<Result<Vec<_>>>()?;
        Ok(self.partial_layout_available(&active, &available))
    }

    fn partial_layout_available(
        &self,
        active: &[PathIdentity],
        available: &[PathIdentity],
    ) -> bool {
        self.devices.as_ref().is_some_and(|saved| {
            active.iter().any(|id| saved.contains(id))
                && active.iter().all(|id| available.contains(id))
                && saved
                    .iter()
                    .filter(|id| available.contains(id))
                    .all(|id| active.contains(id))
                && saved.iter().any(|id| !available.contains(id))
        })
    }

    /// The layout comes back by itself once the stream's monitor departs: there was no
    /// display, or only the path Windows forces on a console without a monitor.
    pub(super) fn leaves_nothing_to_restore(&self) -> Result<bool> {
        let (paths, modes) = self.original.arrays()?;
        // The journal saw no monitor on the output, only its connector.
        let monitorless = matches!(
            self.devices.as_deref(),
            Some([PathIdentity {
                monitor: MonitorIdentity::Connector { .. },
                ..
            }])
        );
        Ok(paths.is_empty()
            || (self.monitor.is_some() && system_fallback_path(paths, modes, monitorless)))
    }

    pub(super) fn restore_layout(&self) -> Result<()> {
        if self.leaves_nothing_to_restore()? {
            return Ok(());
        }
        let (paths, modes) = self.original.arrays()?;
        let Some(devices) = &self.devices else {
            // v1 has no hardware names. If Windows already restored the entire CCD
            // layout after boot, there is nothing to apply. Never rewrite v1 IDs by guesswork.
            if let Ok(live) = Topology::read()
                && canonical_layout(&live)? == canonical_layout(&self.original)?
            {
                return Ok(());
            }
            return apply(paths, modes);
        };
        if paths
            .iter()
            .zip(devices)
            .all(|(p, id)| PathIdentity::read(p).as_ref().ok() == Some(id))
        {
            return apply(paths, modes);
        }
        // A reboot or adapter restart can change even the LUID of an unchanged physical display.
        // Include inactive paths because an exclusive stream may have disabled the physical outputs.
        let available = Topology::query(QDC_ALL_PATHS)?;
        let candidates: Vec<_> = available
            .arrays()?
            .0
            .iter()
            .filter(|p| p.targetInfo.targetAvailable.as_bool())
            .filter_map(|p| PathIdentity::read(p).ok().map(|id| (p, id)))
            .collect();
        let restored = rebind(&self.original, devices, &candidates)?;
        let (paths, modes) = restored.arrays()?;
        apply(paths, modes)
    }
}

fn canonical_layout(topology: &Topology) -> Result<Topology> {
    let mut layout = topology.clone();
    let (paths, modes) = layout.arrays_mut()?;
    let mut adapters = BTreeMap::new();
    for id in paths
        .iter_mut()
        .flat_map(|p| [&mut p.sourceInfo.adapterId, &mut p.targetInfo.adapterId])
        .chain(modes.iter_mut().map(|m| &mut m.adapterId))
    {
        let next = adapters.len() as u32;
        *id = LUID {
            LowPart: *adapters.entry((id.HighPart, id.LowPart)).or_insert(next),
            HighPart: 0,
        };
    }
    Ok(layout)
}

fn rebind(
    original: &Topology,
    devices: &[PathIdentity],
    candidates: &[(&DISPLAYCONFIG_PATH_INFO, PathIdentity)],
) -> Result<Topology> {
    let (saved, _) = original.arrays()?;
    ensure!(saved.len() == devices.len(), "Неполный журнал экранов");
    let mut layout = original.clone();
    let (paths, modes) = layout.arrays_mut()?;
    let mut assigned_targets = BTreeSet::new();
    for (p, identity) in paths.iter_mut().zip(devices) {
        // Preserve the source number on its physical adapter, including clone groups.
        let mut matching = candidates
            .iter()
            .filter(|(live, id)| id == identity && live.sourceInfo.id == p.sourceInfo.id)
            .map(|(live, _)| live);
        let live = matching
            .next()
            .context("Исходный монитор или его выход недоступен")?;
        ensure!(
            matching.next().is_none(),
            "Неоднозначная привязка исходного монитора"
        );
        p.sourceInfo.adapterId = live.sourceInfo.adapterId;
        p.targetInfo.adapterId = live.targetInfo.adapterId;
        p.targetInfo.id = live.targetInfo.id;
        ensure!(
            assigned_targets.insert((
                p.targetInfo.adapterId.HighPart,
                p.targetInfo.adapterId.LowPart,
                p.targetInfo.id
            )),
            "Два сохранённых дисплея сопоставлены одному выходу"
        );
    }
    for mode in modes {
        let source = mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
        ensure!(
            source || mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
            "Неизвестный тип режима CCD"
        );
        let (adapter, id) = saved
            .iter()
            .zip(paths.iter())
            .find_map(|(old, new)| {
                if source {
                    (old.sourceInfo.adapterId == mode.adapterId && old.sourceInfo.id == mode.id)
                        .then_some((new.sourceInfo.adapterId, new.sourceInfo.id))
                } else {
                    (old.targetInfo.adapterId == mode.adapterId && old.targetInfo.id == mode.id)
                        .then_some((new.targetInfo.adapterId, new.targetInfo.id))
                }
            })
            .context("В журнале нет выхода для режима экрана")?;
        mode.adapterId = adapter;
        mode.id = id;
    }
    Ok(layout)
}

#[cfg(test)]
mod tests;
