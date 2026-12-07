use super::*;

fn luid(low: u32) -> LUID {
    LUID {
        LowPart: low,
        HighPart: 0,
    }
}

// Two cloned monitors on one source. The order of the mode array differs from the
// path order, as permitted by CCD.
fn cloned_layout(adapter: u32, first: u32, second: u32) -> Result<Topology> {
    let mut layout = Topology {
        path_count: 2,
        mode_count: 3,
        paths: vec![0; words::<DISPLAYCONFIG_PATH_INFO>(2)],
        modes: vec![0; words::<DISPLAYCONFIG_MODE_INFO>(3)],
    };
    let (paths, modes) = layout.arrays_mut()?;
    for (index, target) in [first, second].into_iter().enumerate() {
        let p = &mut paths[index];
        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
        p.sourceInfo.adapterId = luid(adapter);
        p.sourceInfo.id = 0;
        p.sourceInfo.Anonymous.modeInfoIdx = 2;
        p.targetInfo.adapterId = luid(adapter);
        p.targetInfo.id = target;
        p.targetInfo.Anonymous.modeInfoIdx = 1 - index as u32;
        modes[1 - index].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
        modes[1 - index].adapterId = luid(adapter);
        modes[1 - index].id = target;
    }
    modes[2].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    modes[2].adapterId = luid(adapter);
    modes[2].Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
        width: 1920,
        height: 1080,
        ..Default::default()
    };
    Ok(layout)
}

fn device(name: &str) -> PathIdentity {
    PathIdentity {
        source_adapter: "gpu".into(),
        target_adapter: "gpu".into(),
        monitor: MonitorIdentity::Interface(name.into()),
    }
}

#[test]
fn rebinds_paths_and_modes_by_device_and_preserves_clone_groups() -> Result<()> {
    let old = cloned_layout(17, 5, 9)?;
    let new = cloned_layout(98, 12, 10)?;
    let (p, _) = new.arrays()?;
    let devices = [device("left"), device("right")];
    let candidates = [(&p[1], device("right")), (&p[0], device("left"))];
    assert!(rebind(&old, &devices, &candidates)? == new);
    assert!(rebind(&old, &devices, &candidates[..1]).is_err());
    let ambiguous = [(&p[0], device("left")), (&p[1], device("left"))];
    assert!(rebind(&old, &devices, &ambiguous).is_err());
    let collapsed = [device("left"), device("left")];
    assert!(rebind(&old, &collapsed, &candidates).is_err());
    Ok(())
}

#[test]
fn legacy_comparison_ignores_only_adapter_renumbering() -> Result<()> {
    let old = canonical_layout(&cloned_layout(1, 5, 9)?)?;
    let mut live = cloned_layout(312, 5, 9)?;
    assert!(canonical_layout(&live)? == old);
    live.arrays_mut()?.1[2].Anonymous.sourceMode.position.x = 40;
    assert!(canonical_layout(&live)? != old);
    let mut split = cloned_layout(312, 5, 9)?;
    split.arrays_mut()?.0[1].sourceInfo.adapterId = luid(77);
    assert!(canonical_layout(&split)? != old);
    assert!(canonical_layout(&cloned_layout(312, 9, 5)?)? != old);
    Ok(())
}

#[test]
fn journal_version_and_path_count_must_agree() -> Result<()> {
    let mut journal = Journal {
        version: 1,
        original: cloned_layout(42, 5, 9)?,
        monitor: None,
        devices: None,
    };
    let encoded = serde_json::to_value(&journal)?;
    assert!(encoded.get("devices").is_none());
    serde_json::from_value::<Journal>(encoded)?.validate()?;
    journal.version = 2;
    assert!(journal.validate().is_err());
    journal.devices = Some(vec![device("single")]);
    assert!(journal.validate().is_err());
    journal.devices = Some(vec![device("left"), device("right")]);
    journal.validate()?;
    assert!(!journal.is_rustyshine());
    journal.version = 3;
    assert!(journal.validate().is_err());
    journal.monitor = Some("e3e79b1a-16fa-4f88-abc9-39db4d671837".into());
    journal.validate()?;
    let decoded: Journal = serde_json::from_slice(&serde_json::to_vec(&journal)?)?;
    assert!(decoded.is_rustyshine());
    decoded.validate()?;
    journal.devices = None;
    journal.validate()?;
    Ok(())
}

#[test]
fn a_console_without_a_display_leaves_a_journal_with_nothing_to_restore() -> Result<()> {
    // The stream's monitor was the only display, so its departure is the restore.
    let journal = Journal {
        version: 3,
        original: Topology::empty(),
        monitor: Some("e3e79b1a-16fa-4f88-abc9-39db4d671837".into()),
        devices: Some(Vec::new()),
    };
    let decoded: Journal = serde_json::from_slice(&serde_json::to_vec(&journal)?)?;
    decoded.validate()?;
    assert!(decoded.is_rustyshine());
    decoded.restore_layout()?;
    assert!(!decoded.original_output_active(&Topology::empty())?);
    Ok(())
}

#[test]
fn the_forced_target_of_a_departed_monitor_leaves_nothing_to_restore() -> Result<()> {
    // The journal of a PC without a monitor, written when a stream began on the desktop
    // a stream at 2560×1600 and 120 Hz had left: Windows kept the target of the
    // Rustyshine monitor forced, in that mode, and refused it when asked to apply it.
    let journal: Journal = serde_json::from_str(
        r#"{
        "version":3,
        "original":{
            "path_count":1,"mode_count":2,
            "paths":[153403,4294967296,658860868108289,1103806595072,68719476736,4294967297,4294967416,4294967297,4294967313],
            "modes":[1103806595074,153403,538560000,4295171296,4294967416,6871947676160,7301444405840,4295033087,1,153403,6871947676160,4,0,0,0,0]
        },
        "monitor":"4b0376ed-9d02-8ba2-9e94-4d786c3636cd",
        "devices":[{
            "source_adapter":"\\\\?\\root#display#0001#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            "target_adapter":"\\\\?\\root#display#0001#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            "monitor":{"Connector":{"technology":16,"instance":1,"id":257}}
        }]
    }"#,
    )?;
    journal.validate()?;
    let (paths, modes) = journal.original.arrays()?;
    let target = paths[0].targetInfo;
    assert_eq!(
        target.outputTechnology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
    );
    // SAFETY: the first mode of this journal is a target mode (`infoType` 2), the member read.
    let signal = unsafe { modes[0].Anonymous.targetMode.targetVideoSignalInfo };
    assert_eq!(
        (signal.activeSize.cx, signal.activeSize.cy),
        (2560, 1600),
        "the forced target keeps the mode of the monitor that left"
    );
    assert_eq!(signal.vSyncFreq.Numerator, 120);
    // An indirect output needs no word about its monitor.
    assert!(system_fallback_path(paths, modes, false));
    // Nothing is asked of Windows: it would refuse.
    journal.restore_layout()?;

    // With a monitor on it the same target is not forced, and is a layout to restore.
    let mut attached = paths[0];
    attached.targetInfo.statusFlags &= !DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM;
    assert!(!system_fallback_path(&[attached], modes, true));
    // A forced output of a video card may have a display wired to it, unless Windows
    // sees no monitor there.
    let mut wired = paths[0];
    wired.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL;
    assert!(!system_fallback_path(&[wired], modes, false));
    assert!(system_fallback_path(&[wired], modes, true));
    Ok(())
}

#[test]
fn a_forced_output_of_the_video_card_without_a_monitor_leaves_nothing_to_restore() -> Result<()> {
    // The journal a test PC wrote on 6 December 2026. After an RDP session the sign-in
    // screen of this PC without a monitor had a DisplayPort output of the RTX that Windows
    // had turned on by itself at 1024×768 and 60 Hz, and the stream that signed in took it
    // as the layout to restore. Once the stream's monitor left, Windows refused it (error
    // 1610) and every later stream on the desktop failed before its first frame.
    let journal: Journal = serde_json::from_str(
        r#"{
        "version":3,
        "original":{
            "path_count":1,"mode_count":2,
            "paths":[91553,4294967296,393217140850689,18704582574080,42949672960,4294967297,4294967356004,4294967297,4294967313],
            "modes":[18704582574082,91553,65000000,5772501045824,4294967356004,3298534884352,3461743641920,4294967297,1,91553,3298534884352,4,0,0,0,0]
        },
        "monitor":"4b0376ed-9d02-8ba2-9e94-4d786c3636cd",
        "devices":[{
            "source_adapter":"\\\\?\\pci#ven_10de&dev_2208&subsys_88021043&rev_a1#4&1babdf5b&0&0009#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            "target_adapter":"\\\\?\\pci#ven_10de&dev_2208&subsys_88021043&rev_a1#4&1babdf5b&0&0009#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}",
            "monitor":{"Connector":{"technology":10,"instance":1,"id":4355}}
        }]
    }"#,
    )?;
    journal.validate()?;
    let (paths, modes) = journal.original.arrays()?;
    let target = paths[0].targetInfo;
    assert_eq!(
        target.outputTechnology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
    );
    assert_ne!(
        target.statusFlags & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_SYSTEM,
        0
    );
    let signal = unsafe { modes[0].Anonymous.targetMode.targetVideoSignalInfo };
    assert_eq!((signal.activeSize.cx, signal.activeSize.cy), (1024, 768));
    // The records alone do not tell it from a display wired to the card; the journal
    // does: Windows saw only the connector, no monitor. restore_layout is not called
    // here: on the PC that wrote the journal a wrong answer would reach SetDisplayConfig.
    assert!(!system_fallback_path(paths, modes, false));
    assert!(journal.leaves_nothing_to_restore()?);

    // The same output with a monitor on it is a layout to restore.
    let mut seen = journal.clone();
    for device in seen.devices.iter_mut().flatten() {
        device.monitor =
            MonitorIdentity::Interface(r"\\?\display#gsm5b09#5&2b1f3d&0&uid4355#".into());
    }
    assert!(!seen.leaves_nothing_to_restore()?);
    // So is the output of a journal without device names, and of a physical display
    // whose mode a stream changed.
    let unnamed = Journal {
        devices: None,
        ..journal.clone()
    };
    assert!(!unnamed.leaves_nothing_to_restore()?);
    let mode_change = Journal {
        version: 2,
        monitor: None,
        ..journal
    };
    assert!(!mode_change.leaves_nothing_to_restore()?);
    Ok(())
}

#[test]
fn partial_idle_restore_requires_a_known_active_and_an_unavailable_saved_output() -> Result<()> {
    let journal = Journal {
        version: 3,
        original: cloned_layout(42, 5, 9)?,
        monitor: Some(uuid::Uuid::new_v4().to_string()),
        devices: Some(vec![device("left"), device("right")]),
    };
    assert!(journal.partial_layout_available(&[device("left")], &[device("left")]));
    assert!(
        !journal.partial_layout_available(&[device("left")], &[device("left"), device("right")])
    );
    assert!(!journal.partial_layout_available(&[device("other")], &[device("other")]));
    assert!(!journal.partial_layout_available(&[device("left")], &[]));
    assert!(
        !journal.partial_layout_available(&[device("left"), device("right")], &[device("left")])
    );
    let three_saved = Journal {
        devices: Some(vec![device("left"), device("right"), device("missing")]),
        ..journal
    };
    assert!(
        !three_saved
            .partial_layout_available(&[device("left")], &[device("left"), device("right")])
    );
    assert!(three_saved.partial_layout_available(
        &[device("left"), device("right")],
        &[device("left"), device("right")]
    ));
    Ok(())
}
