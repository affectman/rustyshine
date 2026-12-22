//! The host's hardware passport for the panel: GPUs and their encoders,
//! displays, virtual display drivers, network links and the system itself.
//!
//! The report is read on demand by `GET /hardware`, not by the 2.5 s `/state`
//! poll. `/state` carries only its revision, so the panel fetches the report
//! again when something actually changed.
use rustyshine_protocol::seam::VideoFormat;
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareReport {
    pub system: SystemInfo,
    pub gpus: Vec<GpuInfo>,
    pub displays: Vec<MonitorInfo>,
    pub virtual_displays: VirtualDisplays,
    pub network: Vec<NetworkAdapter>,
    /// What the system's firewall does with connections to the host. None where the
    /// host cannot tell: macOS, Linux, a capture worker of an earlier version.
    pub firewall: Option<Firewall>,
    pub diagnostics: Vec<String>,
}

/// What the firewall does with inbound connections to the host on the networks the
/// computer is connected to right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Inbound {
    /// The firewall is off on every connected network.
    Open,
    /// A rule allows the host's executable.
    Allowed,
    /// A rule blocks the executable, and a block wins over every allowance.
    Blocked,
    /// No rule names the executable: the system drops what comes in, unless the owner
    /// opened the ports with a rule that names no program.
    NoRule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Firewall {
    pub inbound: Inbound,
    /// One of the connected networks is a public one, where the system is strictest.
    pub public_network: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemInfo {
    /// "Windows 11 24H2", "macOS 15.1", "Ubuntu 24.04.1 LTS".
    pub os: String,
    /// Build or kernel version, for diagnostics.
    pub build: String,
    pub cpu: String,
    pub cores: u32,
    pub threads: u32,
    pub memory_mb: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuInfo {
    pub name: String,
    /// "NVIDIA", "AMD", "Intel" or the PCI vendor id in hex.
    pub vendor: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub vram_mb: u64,
    /// The vendor's driver version when known ("566.36" for NVIDIA), otherwise
    /// the Windows driver version.
    pub driver: Option<String>,
    /// "NVENC", "AMF", "Quick Sync", "VideoToolbox"…, when the host can encode on it.
    pub encoder: Option<String>,
    /// The adapter the host prefers for new virtual monitors and the login screen.
    pub preferred: bool,
    pub codecs: Vec<VideoFormat>,
    pub nvenc: Option<NvencCaps>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NvencCaps {
    /// NVENC engines on the chip, when the driver reports it.
    pub engines: Option<u32>,
    pub codecs: Vec<NvencCodecCaps>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvencCodecCaps {
    pub codec: VideoFormat,
    pub max_width: u32,
    pub max_height: u32,
    pub bit10: bool,
    pub yuv444: bool,
    pub async_encode: bool,
    pub ref_invalidation: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorInfo {
    /// The id the panel's display choices use, on Windows the monitor's device path.
    pub id: String,
    pub name: String,
    /// Name of the GPU that drives the monitor.
    pub gpu: Option<String>,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    /// The highest refresh rate at the largest resolution the monitor offers.
    pub native_width: u32,
    pub native_height: u32,
    pub max_hz: u32,
    /// Windows renders this output in HDR10 right now.
    pub hdr: bool,
    /// A virtual monitor, Rustyshine's or another program's, rather than a physical one.
    pub virtual_display: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualDisplays {
    /// The Rustyshine Virtual Display adapter is running.
    pub installed: bool,
    /// Its monitors can be HDR10.
    pub hdr: bool,
    /// The installed driver version, empty when the adapter is missing.
    pub version: String,
    /// The Windows device problem code of the adapter, 0 when it works.
    pub problem: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Ethernet,
    Wifi,
    Vpn,
    Virtual,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkAdapter {
    pub name: String,
    pub description: String,
    pub kind: LinkKind,
    pub up: bool,
    pub link_mbps: Option<u64>,
    pub addresses: Vec<String>,
    /// The adapter with the default route and the lowest metric.
    pub default_route: bool,
    /// Moonlight reaches the host through this adapter (set by the panel).
    pub carries_bind: bool,
}

/// The report together with the identity the panel compares between polls.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub revision: String,
    pub generated_at_ms: u64,
    pub report: HardwareReport,
}

impl HardwareSnapshot {
    pub fn new(report: HardwareReport) -> Self {
        Self {
            revision: revision(&report),
            generated_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            report,
        }
    }
}

/// A short digest of the report. It depends only on the content, so the panel
/// does not refetch a report that merely got re-read.
pub fn revision(report: &HardwareReport) -> String {
    let bytes = serde_json::to_vec(report).unwrap_or_default();
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes);
    hex::encode(&digest.as_ref()[..8])
}

/// Mark the adapter that carries Moonlight traffic. A specific bind address
/// names it; an unspecified one means the default route.
pub fn mark_bind(adapters: &mut [NetworkAdapter], bind: std::net::IpAddr) {
    let wanted = (!bind.is_unspecified()).then(|| bind.to_string());
    for adapter in adapters.iter_mut() {
        adapter.carries_bind = match &wanted {
            Some(address) => adapter.addresses.iter().any(|a| a == address),
            None => adapter.default_route,
        };
    }
}

/// The GPU the encoder test runs on: the preferred adapter with an encoder the host
/// can tune, NVENC before AMF.
pub fn encoder_identity(report: &HardwareReport) -> Option<super::encoder_test::AdapterIdentity> {
    let with = |kind: EncoderKind| {
        let name = Some(kind.name());
        report
            .gpus
            .iter()
            .find(|g| g.preferred && g.encoder.as_deref() == name)
            .or_else(|| report.gpus.iter().find(|g| g.encoder.as_deref() == name))
    };
    let gpu = with(EncoderKind::Nvenc).or_else(|| with(EncoderKind::Amf))?;
    Some(super::encoder_test::AdapterIdentity {
        name: gpu.name.clone(),
        vendor_id: gpu.vendor_id,
        device_id: gpu.device_id,
        driver: gpu.driver.clone().unwrap_or_default(),
    })
}

/// The adapter Moonlight uses, for recommendations.
pub fn host_link(report: &HardwareReport) -> Option<&NetworkAdapter> {
    report.network.iter().find(|a| a.carries_bind && a.up)
}

/// PCI vendor ids of the GPUs a Windows host encodes on.
pub const NVIDIA: u32 = 0x10de;
pub const AMD: u32 = 0x1002;
pub const INTEL: u32 = 0x8086;

pub fn vendor_name(vendor_id: u32) -> String {
    match vendor_id {
        NVIDIA => "NVIDIA".into(),
        AMD | 0x1022 => "AMD".into(),
        INTEL => "Intel".into(),
        0x106b => "Apple".into(),
        0x1414 => "Microsoft".into(),
        other => format!("{other:#06x}"),
    }
}

/// A hardware encoder of a Windows host, one per GPU vendor. Settings, device
/// profiles, the panel and the service pipe carry it by [`name`](Self::name).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EncoderKind {
    Nvenc,
    Amf,
    QuickSync,
}

impl EncoderKind {
    pub const ALL: [Self; 3] = [Self::Nvenc, Self::Amf, Self::QuickSync];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Nvenc => "NVENC",
            Self::Amf => "AMF",
            Self::QuickSync => "Quick Sync",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The encoder of a GPU by its PCI vendor id.
    pub const fn from_vendor(vendor_id: u32) -> Option<Self> {
        match vendor_id {
            NVIDIA => Some(Self::Nvenc),
            AMD => Some(Self::Amf),
            INTEL => Some(Self::QuickSync),
            _ => None,
        }
    }
}

impl std::fmt::Display for EncoderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Held while a report is read, so concurrent callers share one read.
static REPORT: std::sync::Mutex<Option<(std::time::Instant, HardwareSnapshot)>> =
    std::sync::Mutex::new(None);
/// The last finished report, held only briefly.
static LAST: std::sync::Mutex<Option<HardwareSnapshot>> = std::sync::Mutex::new(None);

/// The last report read, however old. `/state` uses it for recommendations and
/// never reads the hardware itself.
pub fn peek() -> Option<HardwareSnapshot> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The report, reused for a few seconds. `refresh` forces a new read.
pub fn snapshot(refresh: bool) -> HardwareSnapshot {
    const TTL: Duration = Duration::from_secs(5);
    let mut slot = REPORT.lock().unwrap_or_else(|e| e.into_inner());
    if !refresh
        && let Some((at, value)) = slot.as_ref()
        && at.elapsed() < TTL
    {
        return value.clone();
    }
    let report = <super::Os as super::Platform>::read_hardware();
    let snapshot = HardwareSnapshot::new(report);
    *slot = Some((std::time::Instant::now(), snapshot.clone()));
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot.clone());
    snapshot
}

/// macOS and Linux: what the host already knows from its capabilities plus the
/// system basics. GPU details and monitor modes stay Windows-only for now.
#[cfg(not(windows))]
pub(crate) fn portable_report() -> HardwareReport {
    let caps = super::capabilities();
    let encoder = caps.encoders.first().cloned();
    let gpus = encoder
        .iter()
        .map(|encoder| GpuInfo {
            name: unix::gpu_name().unwrap_or_else(|| encoder.clone()),
            vendor: unix::gpu_vendor(),
            encoder: Some(encoder.clone()),
            preferred: true,
            codecs: caps.codecs.clone(),
            ..Default::default()
        })
        .collect();
    let displays = caps
        .displays
        .iter()
        .enumerate()
        .map(|(index, display)| MonitorInfo {
            id: display.id.clone(),
            name: display.name.clone(),
            primary: index == 0,
            ..Default::default()
        })
        .collect();
    HardwareReport {
        system: unix::system(),
        gpus,
        displays,
        network: portable_network(),
        diagnostics: caps.diagnostics,
        ..Default::default()
    }
}

#[cfg(not(windows))]
mod unix {
    use super::SystemInfo;

    #[cfg(target_os = "macos")]
    fn sysctl_string(name: &str) -> Option<String> {
        let name = std::ffi::CString::new(name).ok()?;
        let mut size = 0usize;
        // SAFETY: the first call asks only for the size of the value.
        if unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || size == 0
        {
            return None;
        }
        let mut buffer = vec![0u8; size];
        // SAFETY: the buffer has the size sysctl reported.
        if unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return None;
        }
        buffer.truncate(size);
        let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        buffer.truncate(end);
        Some(String::from_utf8_lossy(&buffer).trim().to_owned())
    }

    #[cfg(target_os = "macos")]
    fn sysctl_u64(name: &str) -> Option<u64> {
        let name = std::ffi::CString::new(name).ok()?;
        let mut value = 0u64;
        let mut size = size_of::<u64>();
        // SAFETY: the value is a 64-bit integer and size matches the buffer.
        (unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut u64).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0)
            .then_some(if size == 4 {
                value & 0xffff_ffff
            } else {
                value
            })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn system() -> SystemInfo {
        SystemInfo {
            os: sysctl_string("kern.osproductversion")
                .map(|v| format!("macOS {v}"))
                .unwrap_or_else(|| "macOS".into()),
            build: sysctl_string("kern.osversion").unwrap_or_default(),
            cpu: sysctl_string("machdep.cpu.brand_string").unwrap_or_default(),
            cores: sysctl_u64("hw.physicalcpu").unwrap_or(0) as u32,
            threads: sysctl_u64("hw.logicalcpu").unwrap_or(0) as u32,
            memory_mb: sysctl_u64("hw.memsize").unwrap_or(0) / (1024 * 1024),
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn gpu_name() -> Option<String> {
        sysctl_string("machdep.cpu.brand_string").map(|cpu| format!("{cpu} GPU"))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn gpu_vendor() -> String {
        "Apple".into()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn system() -> SystemInfo {
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let os_release = read("/etc/os-release");
        let os = os_release
            .lines()
            .find_map(|l| l.strip_prefix("PRETTY_NAME="))
            .map(|v| v.trim_matches('"').to_owned())
            .unwrap_or_else(|| "Linux".into());
        let cpuinfo = read("/proc/cpuinfo");
        let cpu = cpuinfo
            .lines()
            .find_map(|l| l.strip_prefix("model name"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_owned())
            .unwrap_or_default();
        let mut cores = std::collections::BTreeSet::new();
        let mut physical = String::new();
        for line in cpuinfo.lines() {
            if let Some((key, value)) = line.split_once(':') {
                match key.trim() {
                    "physical id" => physical = value.trim().to_owned(),
                    "core id" => {
                        cores.insert((physical.clone(), value.trim().to_owned()));
                    }
                    _ => {}
                }
            }
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(0);
        let memory_mb = read("/proc/meminfo")
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|kb| kb / 1024)
            .unwrap_or(0);
        SystemInfo {
            os,
            build: read("/proc/sys/kernel/osrelease").trim().to_owned(),
            cpu,
            cores: if cores.is_empty() {
                threads
            } else {
                cores.len() as u32
            },
            threads,
            memory_mb,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn gpu_name() -> Option<String> {
        None
    }

    #[cfg(target_os = "linux")]
    pub(super) fn gpu_vendor() -> String {
        String::new()
    }
}

/// The general part every OS can read itself: CPU, memory and network.
pub(crate) fn portable_network() -> Vec<NetworkAdapter> {
    let Ok(list) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut adapters: Vec<NetworkAdapter> = Vec::new();
    for interface in list.into_iter().filter(|i| !i.is_loopback()) {
        let address = interface.ip().to_string();
        if let Some(existing) = adapters.iter_mut().find(|a| a.name == interface.name) {
            existing.addresses.push(address);
            continue;
        }
        let lower = interface.name.to_lowercase();
        let kind = if lower.starts_with("wl") || lower.contains("wi-fi") || lower.contains("wlan") {
            LinkKind::Wifi
        } else if lower.starts_with("tun")
            || lower.starts_with("wg")
            || lower.starts_with("utun")
            || lower.starts_with("tailscale")
        {
            LinkKind::Vpn
        } else if lower.starts_with("en") || lower.starts_with("eth") {
            LinkKind::Ethernet
        } else if lower.starts_with("docker")
            || lower.starts_with("veth")
            || lower.starts_with("br-")
            || lower.starts_with("virbr")
            || lower.starts_with("bridge")
        {
            LinkKind::Virtual
        } else {
            LinkKind::Other
        };
        adapters.push(NetworkAdapter {
            name: interface.name.clone(),
            description: interface.name,
            kind,
            up: true,
            link_mbps: None,
            addresses: vec![address],
            default_route: false,
            carries_bind: false,
        });
    }
    if let Some(first) = adapters
        .iter_mut()
        .find(|a| matches!(a.kind, LinkKind::Ethernet | LinkKind::Wifi))
    {
        first.default_route = true;
    }
    adapters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(name: &str, address: &str, default_route: bool) -> NetworkAdapter {
        NetworkAdapter {
            name: name.into(),
            kind: LinkKind::Ethernet,
            up: true,
            addresses: vec![address.into()],
            default_route,
            ..Default::default()
        }
    }

    #[test]
    fn bind_address_or_default_route_marks_the_moonlight_link() {
        let mut list = vec![
            adapter("lan", "192.168.1.120", true),
            adapter("vpn", "10.8.0.2", false),
        ];
        mark_bind(&mut list, "10.8.0.2".parse().unwrap());
        assert!(!list[0].carries_bind && list[1].carries_bind);
        mark_bind(&mut list, "0.0.0.0".parse().unwrap());
        assert!(list[0].carries_bind && !list[1].carries_bind);
        assert_eq!(
            host_link(&HardwareReport {
                network: list,
                ..Default::default()
            })
            .map(|a| a.name.as_str()),
            Some("lan")
        );
    }

    #[test]
    fn revision_ignores_read_time_and_follows_content() {
        let report = HardwareReport {
            gpus: vec![GpuInfo {
                name: "NVIDIA GeForce RTX 3080 Ti".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let first = HardwareSnapshot::new(report.clone());
        let second = HardwareSnapshot::new(report.clone());
        assert_eq!(first.revision, second.revision);
        let mut changed = report;
        changed.gpus[0].driver = Some("566.36".into());
        assert_ne!(first.revision, revision(&changed));
        assert_eq!(first.revision.len(), 16);
    }

    #[test]
    fn report_stays_small_enough_for_the_service_pipe() {
        let report = HardwareReport {
            gpus: vec![GpuInfo::default(); 4],
            displays: vec![MonitorInfo::default(); 8],
            network: vec![adapter("lan", "192.168.1.120", true); 16],
            ..Default::default()
        };
        assert!(serde_json::to_vec(&report).unwrap().len() < 64 * 1024);
    }
}
