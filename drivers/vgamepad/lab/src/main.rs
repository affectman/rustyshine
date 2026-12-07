//! Lab client of the Rustyshine gamepad driver. It plugs pads the way the host
//! does and checks them the way games see them: XInput for the Xbox pad, HID
//! reads, features and output reports for the DS4.
//!
//! pad query              driver version and free slots
//! pad hold xbox|ds4 [s]  plug one pad for manual tests (joy.cpl, SDL, Steam)
//! pad xbox               XInput check, rumble round trip and latency
//! pad ds4                HID check: features, 250 Hz clock, touch, rumble, lightbar
//! pad probe xbox|ds4     the game side of a labclient scenario streamed from another machine

mod probe;

use rustyshine_gamepad_wire::{
    Feedback, Hat, Plug, Profile,
    client::Control,
    ds4::{self, Contact},
    xbox,
};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    process::ExitCode,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
                CM_Get_Device_Interface_ListW,
            },
            HumanInterfaceDevice::{
                HIDD_ATTRIBUTES, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
                HidD_GetInputReport, HidD_SetOutputReport,
            },
        },
        Foundation::HANDLE,
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
        UI::Input::XboxController::{
            BATTERY_DEVTYPE_GAMEPAD, XINPUT_BATTERY_INFORMATION, XINPUT_STATE, XINPUT_VIBRATION,
            XInputGetBatteryInformation, XInputGetState, XInputSetState,
        },
    },
    core::{PCSTR, PCWSTR, w},
};

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["query"] => query(),
        ["hold", kind, rest @ ..] => hold(
            kind,
            rest.first().and_then(|s| s.parse().ok()).unwrap_or(60),
        ),
        ["xbox"] => check_xbox(),
        ["ds4"] => check_ds4(),
        ["probe", "xbox"] => probe::xbox(),
        ["probe", "ds4"] => probe::ds4(),
        _ => Err("usage: pad query | hold xbox|ds4 [seconds] | xbox | ds4 | probe xbox|ds4".into()),
    };
    match result {
        Ok(()) => {
            println!("PASS");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("FAIL: {error}");
            ExitCode::FAILURE
        }
    }
}

fn open() -> Result<Arc<Control>> {
    match Control::open() {
        Ok(Some(control)) => Ok(Arc::new(control)),
        Ok(None) => Err("the Rustyshine gamepad driver is not running".into()),
        Err(error) => Err(format!("open: {error}")),
    }
}

fn query() -> Result<()> {
    let capabilities = open()?.query().map_err(|e| format!("query: {e}"))?;
    println!("{capabilities:?}");
    Ok(())
}

fn plug(control: &Control, profile: Profile, index: u8) -> Result<u16> {
    let address = [0x02, 0x52, 0x53, 0x47, 0x50, index];
    control
        .plug(Plug {
            profile,
            client_index: index,
            address,
        })
        .map_err(|e| format!("plug {profile:?}: {e}"))
}

fn listen(
    control: &Arc<Control>,
) -> Result<(
    rustyshine_gamepad_wire::client::Listener,
    mpsc::Receiver<Feedback>,
)> {
    let (tx, rx) = mpsc::channel();
    let listener = control
        .listen(move |feedback| {
            let _ = tx.send(feedback);
        })
        .map_err(|e| format!("listen: {e}"))?;
    Ok((listener, rx))
}

fn hold(kind: &str, seconds: u64) -> Result<()> {
    let profile = match kind {
        "xbox" => Profile::Xbox,
        "ds4" => Profile::Ds4,
        _ => return Err(format!("unknown pad {kind}")),
    };
    let control = open()?;
    let pad = plug(&control, profile, 0)?;
    let (_listener, feedback) = listen(&control)?;
    println!("pad {pad:#06x} plugged for {seconds} s; the left stick circles slowly");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) {
        let angle = start.elapsed().as_secs_f32();
        let (x, y) = ((angle.cos() * 20000.) as i16, (angle.sin() * 20000.) as i16);
        let report = match profile {
            Profile::Xbox => {
                let mut report = xbox::Input::neutral();
                report.set_sticks([x, y, 0, 0]);
                report.0.to_vec()
            }
            Profile::Ds4 => {
                let mut report = ds4::Input::neutral();
                let byte = |v: i16| ((i32::from(v) + 32768) >> 8) as u8;
                report.set_sticks([byte(x), byte(y.saturating_neg()), 0x80, 0x80]);
                report.0.to_vec()
            }
        };
        control
            .report(pad, &report)
            .map_err(|e| format!("report: {e}"))?;
        while let Ok(feedback) = feedback.try_recv() {
            println!("output {:02x?}", feedback.report);
        }
        thread::sleep(Duration::from_millis(16));
    }
    Ok(())
}

fn wait_for<T>(what: &str, limit: Duration, mut probe: impl FnMut() -> Option<T>) -> Result<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = probe() {
            return Ok(value);
        }
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn xinput(slot: u32) -> Option<XINPUT_STATE> {
    let mut state = XINPUT_STATE::default();
    // SAFETY: a valid out pointer.
    (unsafe { XInputGetState(slot, &mut state) } == 0).then_some(state)
}

/// `XInputGetStateEx`, ordinal 100 of xinput1_4, which keeps the Guide button.
fn xinput_ex(slot: u32) -> Option<XINPUT_STATE> {
    // SAFETY: the library stays loaded for the process; ordinal 100 has XInputGetState's signature.
    unsafe {
        let library = LoadLibraryW(w!("xinput1_4.dll")).ok()?;
        let proc = GetProcAddress(library, PCSTR(100 as *const u8))?;
        let get: unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32 =
            std::mem::transmute(proc);
        let mut state = XINPUT_STATE::default();
        (get(slot, &mut state) == 0).then_some(state)
    }
}

fn check(
    name: &str,
    got: impl std::fmt::Debug,
    want: impl std::fmt::Debug,
    failures: &mut Vec<String>,
) {
    let ok = format!("{got:?}") == format!("{want:?}");
    println!(
        "{} {name}: {got:?} (want {want:?})",
        if ok { "ok  " } else { "FAIL" }
    );
    if !ok {
        failures.push(name.into());
    }
}

fn check_xbox() -> Result<()> {
    let before: BTreeSet<u32> = (0..4).filter(|&slot| xinput(slot).is_some()).collect();
    let control = open()?;
    let (_listener, feedback) = listen(&control)?;
    let plugged = Instant::now();
    let pad = plug(&control, Profile::Xbox, 1)?;
    let marker = [11079, -18721, -7123, 24517];
    let mut report = xbox::Input::neutral();
    report.set_sticks(marker);
    report.set_triggers(125, 255);
    report.set_buttons(
        Hat::Up,
        xbox::button::A | xbox::button::LB | xbox::button::MENU | xbox::button::VIEW,
        false,
    );
    // XInput may take a moment to see the pad; keep its state current meanwhile.
    let slot = wait_for("the pad in XInput", Duration::from_secs(10), || {
        control.report(pad, &report.0).ok()?;
        (0..4)
            .filter(|slot| !before.contains(slot))
            .find(|&slot| xinput(slot).is_some_and(|s| s.Gamepad.sThumbLX == marker[0]))
    })?;
    println!("XInput slot {slot} after {:?}", plugged.elapsed());
    let state = xinput(slot).ok_or("slot vanished")?;
    let g = state.Gamepad;
    let mut failures = Vec::new();
    check(
        "sticks",
        [g.sThumbLX, g.sThumbLY, g.sThumbRX, g.sThumbRY],
        marker,
        &mut failures,
    );
    check(
        "triggers",
        [g.bLeftTrigger, g.bRightTrigger],
        [125u8, 255],
        &mut failures,
    );
    check(
        "buttons",
        g.wButtons.0,
        0x1000u16 | 0x0100 | 0x0010 | 0x0020 | 0x0001,
        &mut failures,
    );

    report.set_buttons(Hat::Neutral, xbox::button::GUIDE | xbox::button::Y, false);
    control.report(pad, &report.0).map_err(|e| e.to_string())?;
    let guide = wait_for("Guide in XInputGetStateEx", Duration::from_secs(2), || {
        xinput_ex(slot).filter(|s| s.Gamepad.wButtons.0 & 0x8000 != 0)
    });
    match guide {
        Ok(state) => check(
            "guide (Ex)",
            state.Gamepad.wButtons.0,
            0x8000u16 | 0x0400,
            &mut failures,
        ),
        Err(error) => {
            println!("FAIL guide: {error}");
            failures.push("guide".into());
        }
    }

    let mut battery = XINPUT_BATTERY_INFORMATION::default();
    // SAFETY: a valid out pointer.
    let rc = unsafe { XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut battery) };
    println!(
        "info battery: rc {rc}, type {}, level {}",
        battery.BatteryType.0, battery.BatteryLevel.0
    );

    for (strong, weak) in [(0xaaaau16, 0x5555u16), (0, 0)] {
        let vibration = XINPUT_VIBRATION {
            wLeftMotorSpeed: strong,
            wRightMotorSpeed: weak,
        };
        // SAFETY: a valid in pointer.
        let rc = unsafe { XInputSetState(slot, &vibration) };
        if rc != 0 {
            failures.push(format!("XInputSetState {rc}"));
            continue;
        }
        let got = wait_for("rumble feedback", Duration::from_secs(2), || {
            feedback
                .try_recv()
                .ok()
                .and_then(|f| xbox::parse_output(&f.report))
        });
        match got {
            Ok(output) => {
                let want = (strong as u32 * 100 / 65535) as u8;
                let ok = output.strong.abs_diff(want) <= 1
                    && output.weak.abs_diff((weak as u32 * 100 / 65535) as u8) <= 1;
                println!(
                    "{} rumble {strong:#06x}/{weak:#06x} -> {output:?}",
                    if ok { "ok  " } else { "FAIL" }
                );
                if !ok {
                    failures.push("rumble".into());
                }
            }
            Err(error) => {
                println!("FAIL rumble: {error}");
                failures.push("rumble".into());
            }
        }
    }

    let mut samples = Vec::new();
    for i in 0..400i16 {
        let mut next = xbox::Input::neutral();
        next.set_sticks([1000 + i, 0, 0, 0]);
        let sent = Instant::now();
        control.report(pad, &next.0).map_err(|e| e.to_string())?;
        loop {
            if xinput(slot).is_some_and(|s| s.Gamepad.sThumbLX == 1000 + i) {
                samples.push(sent.elapsed());
                break;
            }
            if sent.elapsed() > Duration::from_millis(500) {
                failures.push("latency sample lost".into());
                break;
            }
        }
    }
    samples.sort();
    if !samples.is_empty() {
        let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize];
        println!(
            "info report -> XInputGetState: p50 {:?}, p99 {:?}, max {:?}",
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }

    let unplugged = Instant::now();
    control.unplug(pad).map_err(|e| format!("unplug: {e}"))?;
    wait_for("XInput slot to empty", Duration::from_secs(5), || {
        xinput(slot).is_none().then_some(())
    })?;
    println!("info unplugged in {:?}", unplugged.elapsed());
    finish(failures)
}

fn finish(failures: Vec<String>) -> Result<()> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join(", "))
    }
}

fn hid_paths() -> Vec<OsString> {
    // SAFETY: plain value returned through an out pointer.
    let guid = unsafe { HidD_GetHidGuid() };
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut size = 0;
    // SAFETY: valid pointers; null asks for every device.
    unsafe { CM_Get_Device_Interface_List_SizeW(&mut size, &guid, PCWSTR::null(), flags) };
    let mut list = vec![0u16; size.max(1) as usize];
    // SAFETY: the buffer has the reported capacity.
    unsafe { CM_Get_Device_Interface_ListW(&guid, PCWSTR::null(), &mut list, flags) };
    list.split(|&c| c == 0)
        .filter(|path| !path.is_empty())
        .map(OsString::from_wide)
        .collect()
}

fn ds4_paths() -> BTreeSet<OsString> {
    hid_paths()
        .into_iter()
        .filter(|path| {
            // Attributes need no access, so even a pad a game holds exclusively answers.
            let Ok(file) = OpenOptions::new().access_mode(0).share_mode(3).open(path) else {
                return false;
            };
            let mut attributes = HIDD_ATTRIBUTES {
                Size: size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            // SAFETY: an open HID handle and a sized out structure.
            let read = unsafe { HidD_GetAttributes(HANDLE(file.as_raw_handle()), &mut attributes) };
            read && (attributes.VendorID, attributes.ProductID) == (ds4::VENDOR, ds4::PRODUCT)
        })
        .collect()
}

fn feature(file: &File, id: u8, length: usize) -> Option<Vec<u8>> {
    let mut report = vec![0u8; length];
    report[0] = id;
    // SAFETY: an open HID handle and a buffer of the stated length.
    unsafe {
        HidD_GetFeature(
            HANDLE(file.as_raw_handle()),
            report.as_mut_ptr().cast(),
            length as u32,
        )
    }
    .then_some(report)
}

fn check_ds4() -> Result<()> {
    let before = ds4_paths();
    let control = open()?;
    let (_listener, feedback) = listen(&control)?;
    let pad = plug(&control, Profile::Ds4, 2)?;
    let path = wait_for("the DS4 HID device", Duration::from_secs(10), || {
        ds4_paths().difference(&before).next().cloned()
    })?;
    println!("HID {}", path.to_string_lossy());
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(3)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let mut failures = Vec::new();
    for (id, length) in [(0x02, 37), (0x12, 16), (0x81, 7), (0xa3, 49)] {
        match feature(&file, id, length) {
            Some(report) => println!("ok   feature {id:#04x}: {:02x?}", &report[..length.min(16)]),
            None => {
                println!("FAIL feature {id:#04x}");
                failures.push(format!("feature {id:#04x}"));
            }
        }
    }
    if let Some(pairing) = feature(&file, 0x12, 16) {
        // The pad sends its address least significant byte first.
        check(
            "address",
            &pairing[1..7],
            [2u8, 0x50, 0x47, 0x53, 0x52, 0x02],
            &mut failures,
        );
    }

    let mut reader = file.try_clone().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<(Instant, [u8; 64])>();
    thread::spawn(move || {
        let mut packet = [0u8; 64];
        while reader.read_exact(&mut packet).is_ok() && tx.send((Instant::now(), packet)).is_ok() {}
    });
    let window = Instant::now();
    let mut reports = Vec::new();
    while window.elapsed() < Duration::from_secs(2) {
        if let Ok(item) = rx.recv_timeout(Duration::from_millis(100)) {
            reports.push(item);
        }
    }
    let rate = reports.len() as f64 / 2.0;
    let steps: Vec<u16> = reports
        .windows(2)
        .map(|w| {
            let t = |p: &[u8; 64]| u16::from_le_bytes([p[10], p[11]]);
            t(&w[1].1).wrapping_sub(t(&w[0].1))
        })
        .collect();
    let counters_ok = reports
        .windows(2)
        .all(|w| (w[1].1[7] >> 2) == ((w[0].1[7] >> 2) + 1) & 63);
    let mut gaps: Vec<Duration> = reports.windows(2).map(|w| w[1].0 - w[0].0).collect();
    gaps.sort();
    println!(
        "info {} reports in 2 s ({rate:.0}/s), clock steps {:?}..{:?}, gap p50 {:?} p99 {:?}",
        reports.len(),
        steps.iter().min(),
        steps.iter().max(),
        gaps.get(gaps.len() / 2),
        gaps.get(gaps.len() * 99 / 100)
    );
    check(
        "rate 240-260/s",
        (240.0..=260.0).contains(&rate),
        true,
        &mut failures,
    );
    check("counter +1 per report", counters_ok, true, &mut failures);

    let mut state = ds4::Input::neutral();
    state.set_buttons(Hat::Right, ds4::button::CROSS | ds4::button::L1);
    state.set_special(ds4::special::PS);
    state.set_gyro([8839, -8886, 8893]);
    state.set_accel([7808, -8116, 7482]);
    state.set_touch(
        1,
        [
            Some(Contact {
                tracking: 5,
                x: 1919,
                y: 942,
            }),
            None,
        ],
    );
    control.report(pad, &state.0).map_err(|e| e.to_string())?;
    let seen = wait_for("the pressed state", Duration::from_secs(2), || {
        rx.try_recv().ok().filter(|(_, p)| p[5] & 0x20 != 0)
    });
    match seen {
        Ok((_, p)) => {
            let got = ds4::Input(p);
            check(
                "buttons",
                (got.hat(), got.buttons(), got.special()),
                (2u8, ds4::button::CROSS | ds4::button::L1, 1u8),
                &mut failures,
            );
            check(
                "motion",
                got.motion(),
                [8839i16, -8886, 8893, 7808, -8116, 7482],
                &mut failures,
            );
            check(
                "touch",
                got.contact(0),
                Some(Contact {
                    tracking: 5,
                    x: 1919,
                    y: 942,
                }),
                &mut failures,
            );
        }
        Err(error) => {
            println!("FAIL {error}");
            failures.push("input".into());
        }
    }
    let mut input = [0u8; 64];
    input[0] = 1;
    // SAFETY: an open HID handle and a full-size buffer.
    let polled =
        unsafe { HidD_GetInputReport(HANDLE(file.as_raw_handle()), input.as_mut_ptr().cast(), 64) };
    check(
        "HidD_GetInputReport",
        polled && input[5] & 0x20 != 0,
        true,
        &mut failures,
    );

    let mut command = [0u8; 32];
    command[..11].copy_from_slice(&[5, 0x07, 0x04, 0, 61, 147, 10, 20, 30, 0, 0]);
    let mut writer = file.try_clone().map_err(|e| e.to_string())?;
    writer
        .write_all(&command)
        .map_err(|e| format!("WriteFile: {e}"))?;
    expect_output(
        &feedback,
        Some((147, 61)),
        Some([10, 20, 30]),
        "WriteFile",
        &mut failures,
    );
    command[..11].copy_from_slice(&[5, 0x01, 0x04, 0, 0, 0, 0, 0, 0, 0, 0]);
    // VHF routes only WriteFile to the driver; a real pad also takes SET_REPORT.
    // SAFETY: an open HID handle and the report buffer.
    let sent = unsafe {
        HidD_SetOutputReport(
            HANDLE(file.as_raw_handle()),
            command.as_mut_ptr().cast(),
            32,
        )
    };
    println!(
        "info HidD_SetOutputReport: {}",
        if sent {
            "accepted"
        } else {
            "not supported by VHF"
        }
    );
    writer
        .write_all(&command)
        .map_err(|e| format!("WriteFile: {e}"))?;
    expect_output(
        &feedback,
        Some((0, 0)),
        None,
        "WriteFile stop",
        &mut failures,
    );

    drop(file);
    control.unplug(pad).map_err(|e| format!("unplug: {e}"))?;
    wait_for("the DS4 to leave", Duration::from_secs(5), || {
        (!ds4_paths().contains(&path)).then_some(())
    })?;
    finish(failures)
}

fn expect_output(
    feedback: &mpsc::Receiver<Feedback>,
    rumble: Option<(u8, u8)>,
    lightbar: Option<[u8; 3]>,
    via: &str,
    failures: &mut Vec<String>,
) {
    // GameInput writes its own reports when a DS4 arrives; wait for ours.
    let got = wait_for(via, Duration::from_secs(2), || {
        let report = feedback.try_recv().ok()?.report;
        let output = ds4::parse_output(&report)?;
        let ours = (output.rumble, output.lightbar) == (rumble, lightbar);
        if !ours {
            println!("info output from another writer: {report:02x?}");
        }
        ours.then_some(output)
    });
    match got {
        Ok(output) => check(
            via,
            (output.rumble, output.lightbar),
            (rumble, lightbar),
            failures,
        ),
        Err(error) => {
            println!("FAIL {error}");
            failures.push(via.into());
        }
    }
}
