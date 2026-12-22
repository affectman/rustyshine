//! Windows collectors for the hardware passport.
use super::{capture::video, display::lease as display_lease, service};
use crate::platform::hardware::{
    Firewall, HardwareReport, LinkKind, NetworkAdapter, SystemInfo, VirtualDisplays,
};

/// The full report. In service mode the network service runs in session 0
/// without the owner's displays, so GPUs and monitors come from the console
/// worker; the service adds the system and network parts it sees itself.
pub(crate) fn read_hardware() -> HardwareReport {
    if service::network() {
        let mut report = service::console_hardware().unwrap_or_else(|| {
            let mut report = local_devices();
            report.displays.clear();
            report
                .diagnostics
                .push("The displays of the physical console are unavailable right now".into());
            report
        });
        report.system = system();
        report.network = network();
        return report;
    }
    let mut report = local_devices();
    report.system = system();
    report.network = network();
    report
}

/// GPUs, monitors and virtual display drivers as this process sees them.
pub(crate) fn local_devices() -> HardwareReport {
    let mut diagnostics = Vec::new();
    let gpus = video::inventory::gpus(&mut diagnostics);
    let displays = video::inventory::monitors(&mut diagnostics);
    let mut report = HardwareReport {
        gpus,
        displays,
        virtual_displays: {
            let driver = super::setup::display_driver_status();
            VirtualDisplays {
                installed: display_lease::interface().is_ok_and(|path| path.is_some()),
                hdr: display_lease::hdr_supported(),
                version: driver.version,
                problem: if driver.present { driver.problem } else { 0 },
            }
        },
        firewall: firewall(),
        diagnostics,
        ..Default::default()
    };
    let notes = weaker_gpu_notes(&report);
    report.diagnostics.extend(notes);
    report
}

/// What the firewall does with connections to this executable: the services, their
/// capture worker and a host its owner started all run the same file.
fn firewall() -> Option<Firewall> {
    let exe = std::env::current_exe().ok()?;
    super::firewall::state(&exe)
        .inspect_err(|error| tracing::debug!("The firewall did not say what it does: {error:#}"))
        .ok()
}

/// Where Steam and the Epic Games Launcher keep their libraries, what Battle.net, GOG
/// and Ubisoft Connect installed, and where Sunshine and Apollo keep their apps. All are read from the machine's part of
/// the registry, from ProgramData and from Program Files, which the services can read too.
pub(crate) fn game_sources() -> crate::host::library::Sources {
    let steam = registry_string(r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath")
        .or_else(|| registry_string(r"SOFTWARE\Valve\Steam", "InstallPath"))
        .map(std::path::PathBuf::from)
        .filter(|path| path.join("steam.exe").is_file());
    let epic = std::env::var_os("ProgramData")
        .map(|data| std::path::PathBuf::from(data).join(r"Epic\EpicGamesLauncher\Data\Manifests"))
        .filter(|path| path.is_dir());
    let gamestream = std::env::var_os("ProgramFiles")
        .map(std::path::PathBuf::from)
        .into_iter()
        .flat_map(|programs| {
            [
                ("sunshine", programs.join("Sunshine")),
                ("apollo", programs.join("Apollo")),
            ]
        })
        .filter(|(_, folder)| folder.join("config").join("apps.json").is_file())
        .collect();
    crate::host::library::Sources {
        steam,
        epic,
        battle_net: battle_net_programs(),
        gog: gog_programs(),
        ubisoft: ubisoft_programs(),
        gamestream,
    }
}

/// The games of Battle.net in Windows' list of installed programs, its launcher left out.
fn battle_net_programs() -> Vec<crate::host::library::Installed> {
    const PROGRAMS: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    registry_subkeys(PROGRAMS)
        .into_iter()
        .filter_map(|program| {
            let key = format!(r"{PROGRAMS}\{program}");
            let uninstall = registry_string(&key, "UninstallString")?;
            let game = uninstall.contains("Blizzard Uninstaller.exe")
                && !uninstall.contains("--uid=battle.net");
            game.then_some(())?;
            Some(crate::host::library::Installed {
                name: registry_string(&key, "DisplayName")?,
                folder: registry_string(&key, "InstallLocation")?.into(),
                executable: registry_string(&key, "DisplayIcon")?.into(),
            })
        })
        .collect()
}

/// The games GOG lists: the number of each and its folder.
fn gog_programs() -> Vec<(String, std::path::PathBuf)> {
    const GAMES: &str = r"SOFTWARE\WOW6432Node\GOG.com\Games";
    registry_subkeys(GAMES)
        .into_iter()
        .filter_map(|id| {
            let folder = registry_string(&format!(r"{GAMES}\{id}"), "path")?;
            Some((id, folder.into()))
        })
        .collect()
}

/// Ubisoft Connect and the games it lists. Their folders are written with forward slashes.
fn ubisoft_programs() -> Option<crate::host::library::Ubisoft> {
    const LAUNCHER: &str = r"SOFTWARE\WOW6432Node\Ubisoft\Launcher";
    let folder = std::path::PathBuf::from(registry_string(LAUNCHER, "InstallDir")?);
    // Earlier versions have only upc.exe.
    let executable = ["UbisoftConnect.exe", "upc.exe"]
        .map(|name| folder.join(name))
        .into_iter()
        .find(|path| path.is_file())?;
    let installs = format!(r"{LAUNCHER}\Installs");
    let games = registry_subkeys(&installs)
        .into_iter()
        .filter_map(|id| {
            let folder = registry_string(&format!(r"{installs}\{id}"), "InstallDir")?;
            Some((id, folder.replace('/', r"\").into()))
        })
        .collect();
    Some(crate::host::library::Ubisoft { executable, games })
}

/// The names of the keys directly under a key of the machine's part of the registry.
fn registry_subkeys(key: &str) -> Vec<String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    };
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let mut opened: HKEY = null_mut();
    // SAFETY: the name is NUL-terminated; the handle is closed below.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_READ, &mut opened) } != 0 {
        return Vec::new();
    }
    let names = (0..)
        .map_while(|index| {
            // The name of a key has at most 255 characters.
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            // SAFETY: the buffer holds `length` characters; the rest is not asked for.
            let rc = unsafe {
                RegEnumKeyExW(
                    opened,
                    index,
                    name.as_mut_ptr(),
                    &mut length,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            (rc == 0).then(|| String::from_utf16_lossy(&name[..length as usize]))
        })
        .collect();
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(opened) };
    names
}

fn registry_string(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let mut buffer = [0u16; 256];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: both names are NUL-terminated and the buffer size is passed in bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (rc == 0).then(|| {
        let chars = (size as usize / 2).min(buffer.len());
        String::from_utf16_lossy(&buffer[..chars])
            .trim_end_matches('\0')
            .trim()
            .to_owned()
    })
}

/// The version AMD's own software shows for a Radeon driver ("26.5.1"), found by the
/// Windows version of that driver ("32.0.21043.7012"): the display class key of an
/// installed driver carries both.
pub(crate) fn radeon_software(windows_version: &str) -> Option<String> {
    const CLASS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    // Every display adapter Windows has ever seen keeps a numbered key; RDP alone
    // leaves dozens.
    (0..128).find_map(|index| {
        let key = format!(r"{CLASS}\{index:04}");
        (registry_string(&key, "DriverVersion").as_deref() == Some(windows_version))
            .then(|| registry_string(&key, "RadeonSoftwareVersion"))
            .flatten()
            .filter(|version| !version.is_empty())
    })
}

/// A monitor on a GPU other than the one the host prefers is encoded on that GPU:
/// a display plugged into the motherboard runs on the integrated graphics.
fn weaker_gpu_notes(report: &HardwareReport) -> Vec<String> {
    let Some(preferred) = report.gpus.iter().find(|gpu| gpu.preferred) else {
        return Vec::new();
    };
    report
        .displays
        .iter()
        .filter(|display| !display.virtual_display)
        .filter_map(|display| {
            let gpu = display.gpu.as_deref()?;
            let encodes = report
                .gpus
                .iter()
                .any(|other| other.name == gpu && other.encoder.is_some());
            (encodes && gpu != preferred.name).then(|| {
                format!(
                    "A display is connected to a GPU other than the main one: {} runs on {gpu} and is encoded there, not on {}",
                    display.name, preferred.name
                )
            })
        })
        .collect()
}

fn registry_dword(key: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
    };
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: both names are NUL-terminated and the DWORD buffer is 4 bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (rc == 0).then_some(data)
}

pub(crate) fn os_label(build: u32, display_version: Option<&str>) -> String {
    let name = if build >= 22000 {
        "Windows 11"
    } else {
        "Windows 10"
    };
    match display_version {
        Some(v) if !v.is_empty() => format!("{name} {v}"),
        _ => name.to_owned(),
    }
}

fn system() -> SystemInfo {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformation, GlobalMemoryStatusEx, MEMORYSTATUSEX,
        RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
    };
    const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = registry_string(VERSION, "CurrentBuildNumber")
        .and_then(|b| b.parse::<u32>().ok())
        .unwrap_or(0);
    let ubr = registry_dword(VERSION, "UBR").unwrap_or(0);
    let display_version = registry_string(VERSION, "DisplayVersion");
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: dwLength is set as the API requires.
    let memory_mb = unsafe { GlobalMemoryStatusEx(&mut memory) }
        .map(|()| memory.ullTotalPhys / (1024 * 1024))
        .unwrap_or(0);
    let mut cores = 0;
    let mut length = 0u32;
    // SAFETY: the first call only reports the required length.
    let _ = unsafe { GetLogicalProcessorInformation(None, &mut length) };
    if length > 0 {
        let count = length as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        let mut info = vec![SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); count];
        // SAFETY: the buffer holds `length` bytes of initialized records.
        if unsafe { GetLogicalProcessorInformation(Some(info.as_mut_ptr()), &mut length) }.is_ok() {
            cores = info
                .iter()
                .filter(|i| i.Relationship == RelationProcessorCore)
                .count() as u32;
        }
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(0);
    SystemInfo {
        os: os_label(build, display_version.as_deref()),
        build: format!("{build}.{ubr}"),
        cpu: registry_string(
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .unwrap_or_default(),
        cores: if cores > 0 { cores } else { threads },
        threads,
        memory_mb,
    }
}

/// IANA ifType values from GetAdaptersAddresses.
pub(crate) fn link_kind(if_type: u32, description: &str) -> LinkKind {
    const ETHERNET: u32 = 6;
    const PPP: u32 = 23;
    const LOOPBACK: u32 = 24;
    const WIFI: u32 = 71;
    const TUNNEL: u32 = 131;
    const PROP_VIRTUAL: u32 = 53;
    let lower = description.to_lowercase();
    let virtual_adapter = [
        "hyper-v",
        "virtual",
        "vmware",
        "virtualbox",
        "vethernet",
        "loopback",
        "npcap",
        "bluetooth",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    let vpn = [
        "wireguard",
        "tap-",
        "tun",
        "openvpn",
        "tailscale",
        "zerotier",
        "amnezia",
        "vpn",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    match if_type {
        TUNNEL | PPP | PROP_VIRTUAL if vpn => LinkKind::Vpn,
        _ if vpn => LinkKind::Vpn,
        WIFI => LinkKind::Wifi,
        ETHERNET if virtual_adapter => LinkKind::Virtual,
        ETHERNET => LinkKind::Ethernet,
        TUNNEL | PPP => LinkKind::Vpn,
        LOOPBACK | PROP_VIRTUAL => LinkKind::Virtual,
        _ => LinkKind::Other,
    }
}

fn wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: GetAdaptersAddresses returns NUL-terminated strings inside its buffer.
    let len = unsafe { (0..).take_while(|&i| *text.add(i) != 0).count() };
    // SAFETY: the `len` units before the terminator were just read above.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}

fn network() -> Vec<NetworkAdapter> {
    use windows_sys::Win32::{
        NetworkManagement::IpHelper::{
            GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6},
    };
    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_INCLUDE_GATEWAYS;
    let mut size = 32 * 1024u32;
    let mut buffer: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer is 8-byte aligned and `size` bytes long.
        let rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match rc {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: retry with the reported size
            _ => return crate::platform::hardware::portable_network(),
        }
    }
    let mut adapters = Vec::new();
    let mut best_metric = u32::MAX;
    let mut best_index = None;
    let mut cursor = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: the list is a NULL-terminated chain inside `buffer`, which stays alive.
    while let Some(adapter) = unsafe { cursor.as_ref() } {
        cursor = adapter.Next;
        const LOOPBACK: u32 = 24;
        if adapter.IfType == LOOPBACK {
            continue;
        }
        let description = wide(adapter.Description);
        let mut addresses = Vec::new();
        let mut unicast = adapter.FirstUnicastAddress;
        // SAFETY: unicast entries form a NULL-terminated chain inside `buffer`.
        while let Some(entry) = unsafe { unicast.as_ref() } {
            unicast = entry.Next;
            let socket = entry.Address.lpSockaddr;
            if socket.is_null() {
                continue;
            }
            // SAFETY: the family selects which sockaddr layout the pointer refers to.
            let address = unsafe {
                match (*socket).sa_family {
                    AF_INET => {
                        let v4 = &*(socket as *const SOCKADDR_IN);
                        Some(std::net::IpAddr::from(
                            v4.sin_addr.S_un.S_addr.to_ne_bytes(),
                        ))
                    }
                    AF_INET6 => {
                        let v6 = &*(socket as *const SOCKADDR_IN6);
                        Some(std::net::IpAddr::from(v6.sin6_addr.u.Byte))
                    }
                    _ => None,
                }
            };
            if let Some(address) = address
                && !matches!(address, std::net::IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80)
            {
                addresses.push(address.to_string());
            }
        }
        let up = adapter.OperStatus == 1;
        let speed = adapter.TransmitLinkSpeed;
        let has_gateway = !adapter.FirstGatewayAddress.is_null();
        let index = adapters.len();
        if up && has_gateway && adapter.Ipv4Metric < best_metric {
            best_metric = adapter.Ipv4Metric;
            best_index = Some(index);
        }
        adapters.push(NetworkAdapter {
            name: wide(adapter.FriendlyName),
            kind: link_kind(adapter.IfType, &description),
            description,
            up,
            link_mbps: (speed != 0 && speed != u64::MAX).then_some(speed / 1_000_000),
            addresses,
            default_route: false,
            carries_bind: false,
        });
    }
    if let Some(index) = best_index {
        adapters[index].default_route = true;
    }
    // Down and address-less adapters only clutter the passport.
    adapters.retain(|a| a.up && !a.addresses.is_empty());
    adapters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_types_read_as_the_owner_knows_them() {
        assert_eq!(
            link_kind(6, "Realtek Gaming 2.5GbE Family Controller"),
            LinkKind::Ethernet
        );
        assert_eq!(
            link_kind(71, "Intel(R) Wi-Fi 6E AX211 160MHz"),
            LinkKind::Wifi
        );
        assert_eq!(
            link_kind(6, "Hyper-V Virtual Ethernet Adapter"),
            LinkKind::Virtual
        );
        assert_eq!(link_kind(53, "WireGuard Tunnel"), LinkKind::Vpn);
        assert_eq!(
            link_kind(131, "Teredo Tunneling Pseudo-Interface"),
            LinkKind::Vpn
        );
        assert_eq!(link_kind(6, "AmneziaWG Tunnel"), LinkKind::Vpn);
    }

    /// Run with `--nocapture` to see what "Find games on this PC" offers here.
    #[test]
    #[ignore = "reads the game libraries of this computer"]
    fn games_of_this_computer() {
        for found in crate::host::library::discover(&game_sources()) {
            assert!(found.game.executable.is_file(), "{found:?}");
            println!("{}: {:?}", found.store, found.game);
        }
    }

    #[test]
    fn a_monitor_on_the_integrated_gpu_is_pointed_out() {
        use crate::platform::hardware::{GpuInfo, MonitorInfo};
        let gpu = |name: &str, preferred: bool| GpuInfo {
            name: name.into(),
            encoder: Some("AMF".into()),
            preferred,
            ..Default::default()
        };
        let display = |name: &str, gpu: &str, virtual_display: bool| MonitorInfo {
            name: name.into(),
            gpu: Some(gpu.into()),
            virtual_display,
            ..Default::default()
        };
        let mut report = HardwareReport {
            gpus: vec![
                gpu("AMD Radeon RX 9070 XT", true),
                gpu("AMD Radeon(TM) Graphics", false),
            ],
            displays: vec![display("DELL", "AMD Radeon RX 9070 XT", false)],
            ..Default::default()
        };
        assert!(weaker_gpu_notes(&report).is_empty());
        report
            .displays
            .push(display("LG", "AMD Radeon(TM) Graphics", false));
        // A virtual monitor is placed by the host itself, and a remote session's
        // adapter cannot encode: neither is the owner's cabling.
        report
            .displays
            .push(display("Rustyshine", "AMD Radeon(TM) Graphics", true));
        report
            .displays
            .push(display("RDP", "Microsoft Remote Display Adapter", false));
        let notes = weaker_gpu_notes(&report);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("LG") && notes[0].contains("RX 9070 XT"));
    }

    #[test]
    fn windows_name_follows_the_build() {
        assert_eq!(os_label(26100, Some("24H2")), "Windows 11 24H2");
        assert_eq!(os_label(19045, Some("22H2")), "Windows 10 22H2");
        assert_eq!(os_label(22631, None), "Windows 11");
    }
}

#[cfg(test)]
mod machine {
    #[test]
    #[ignore = "reads this machine's hardware; prints the passport"]
    fn hardware_report_on_this_machine() {
        let started = std::time::Instant::now();
        let report = super::read_hardware();
        let cold = started.elapsed();
        let again = std::time::Instant::now();
        let _ = super::read_hardware();
        println!("cold={cold:?} warm={:?}", again.elapsed());
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert!(!report.gpus.is_empty());
    }
}
