//! Rustyshine's drivers, the virtual display and the virtual gamepads: their
//! publisher certificate, root devices and driver packages, and the retirement
//! of SudoVDA that earlier versions installed.
//!
//! Windows trusts the catalogs because the publisher certificate is in the machine's
//! Root and TrustedPublisher stores, as SudoVDA's was. The packages reach this
//! code inside the signed setup payload. See `drivers/vdisplay/README.md` and
//! `drivers/vgamepad/README.md`.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::*,
            Properties::{DEVPKEY_Device_DriverInfPath, DEVPKEY_Device_DriverVersion, DEVPROPTYPE},
        },
        Foundation::DEVPROPKEY,
    },
    core::{BOOL, PCWSTR},
};

const SUDOVDA_HARDWARE_ID: &str = r"Root\SudoMaker\SudoVDA";
/// SHA-1 of `CN=sudovda@su.mk`, the certificate SudoVDA 1.10.9.289 installs.
const SUDOVDA_THUMBPRINT: &str = "3C918FC73525AD8B1521B6DB26B71F694277CC49";
/// Both packages carry the same publisher certificate.
const CERTIFICATE: &str = "rustyshine-driver.cer";
const READY_TIMEOUT: Duration = Duration::from_secs(20);

/// One of Rustyshine's drivers and how Setup handles it.
pub(super) struct Spec {
    /// The device name in messages.
    pub name: &'static str,
    pub hardware_id: &'static str,
    /// A lab device of the same driver, removed where a test left it installed.
    lab_hardware_id: Option<&'static str>,
    class: windows::core::GUID,
    class_name: &'static str,
    /// Where the package lands inside the installation.
    pub package_dir: &'static str,
    pub inf: &'static str,
    pub files: [&'static str; 4],
    kind: packages::Kind,
    /// The driver serves its control interface.
    ready: fn() -> bool,
    /// A stream uses the device now: an update waits for the broker.
    busy: fn() -> bool,
    /// Setup keeps this driver on this machine.
    enabled: fn(&Path) -> bool,
    /// The receipt keys start with this.
    pub receipt: &'static str,
}

pub(super) const DISPLAY: Spec = Spec {
    name: "Rustyshine Virtual Display",
    hardware_id: r"Root\RustyshineVDisplay",
    lab_hardware_id: Some(r"Root\RustyshineVDisplayPrototype"),
    class: GUID_DEVCLASS_DISPLAY,
    class_name: "Display",
    package_dir: "drivers/vdisplay",
    inf: "RustyshineVDisplay.inf",
    files: [
        "RustyshineVDisplay.inf",
        "RustyshineVDisplay.cat",
        "rustyshine_vdisplay.dll",
        CERTIFICATE,
    ],
    kind: packages::Kind::Display,
    ready: display_ready,
    busy: session_monitor_present,
    enabled: display_enabled,
    receipt: "vdisplay",
};

pub(super) const GAMEPAD: Spec = Spec {
    name: "Rustyshine Virtual Gamepads",
    hardware_id: r"Root\RustyshineGamepad",
    lab_hardware_id: None,
    class: GUID_DEVCLASS_SYSTEM,
    class_name: "System",
    package_dir: "drivers/vgamepad",
    inf: "RustyshineGamepad.inf",
    files: [
        "RustyshineGamepad.inf",
        "RustyshineGamepad.cat",
        "rustyshine_vgamepad.dll",
        CERTIFICATE,
    ],
    kind: packages::Kind::Gamepad,
    ready: gamepad_ready,
    busy: pads_plugged,
    enabled: |_| true,
    receipt: "vgamepad",
};

/// What a run did to the driver, for the receipt.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// `installed`, `updated`, `ready` or `deferred`.
    pub state: &'static str,
    pub version: String,
    /// This run put the publisher certificate into the machine stores.
    pub certificate_added: bool,
    pub reboot: bool,
}

/// The adapter as the panel shows it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub present: bool,
    pub version: String,
    /// The Configuration Manager problem code, 0 when the device works.
    pub problem: u32,
}

/// A driver version from `DriverVer` or `DEVPKEY_Device_DriverVersion`.
pub(super) fn parse_version(text: &str) -> Option<[u16; 4]> {
    let mut parts = text.trim().split('.').map(|part| part.parse::<u16>().ok());
    let version = [
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ];
    parts.next().is_none().then_some(version)
}

/// The version that `stampinf` wrote into the package's INF.
pub(super) fn package_version(inf: &str) -> Result<[u16; 4]> {
    inf.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim().eq_ignore_ascii_case("DriverVer"))
        .and_then(|(_, value)| value.split(',').nth(1))
        .and_then(parse_version)
        .context("В INF драйвера нет версии DriverVer")
}

fn version_text(version: [u16; 4]) -> String {
    version.map(|part| part.to_string()).join(".")
}

/// Install the driver from `dir`, or update it when the package is newer.
/// A running stream keeps its devices: the update then waits for the broker.
pub(super) fn ensure(spec: &Spec, dir: &Path, log: &mut impl FnMut(&str)) -> Result<Outcome> {
    for file in spec.files {
        ensure!(
            dir.join(file).is_file(),
            "В пакете нет файла драйвера {file}"
        );
    }
    let inf = dir.join(spec.inf);
    let version = package_version(&fs::read_to_string(&inf)?)?;
    let mut outcome = Outcome {
        version: version_text(version),
        ..Default::default()
    };
    log("Регистрация издателя драйвера Rustyshine");
    let certificate = fs::read(dir.join(CERTIFICATE))?;
    for store in ["Root", "TrustedPublisher"] {
        outcome.certificate_added |= certificates::add(store, &certificate)
            .with_context(|| format!("Сертификат драйвера в хранилище {store}"))?;
    }
    if let Some(lab) = spec.lab_hardware_id
        && devices::remove(spec, lab).context("Удаление лабораторного устройства")? > 0
    {
        log(&format!("Удалено лабораторное устройство {}", spec.name));
    }
    let previous = devices::find(spec, spec.hardware_id)?;
    let installed = previous
        .as_ref()
        .and_then(|device| parse_version(&device.version));
    let healthy = previous.as_ref().is_some_and(|device| device.problem == 0) && (spec.ready)();
    match installed {
        Some(current) if current >= version && healthy => {
            outcome.state = "ready";
            outcome.version = version_text(current);
            return Ok(outcome);
        }
        Some(current) if healthy && (spec.busy)() => {
            log(&format!(
                "Обновление {} отложено до конца стрима",
                spec.name
            ));
            outcome.state = "deferred";
            outcome.version = version_text(current);
            return Ok(outcome);
        }
        _ => {}
    }
    if previous.is_none() {
        log(&format!("Создание устройства {}", spec.name));
        devices::create(spec)?;
    }
    log(&format!("Установка драйвера {}", spec.name));
    outcome.reboot = devices::install(spec, &inf)?;
    if let Err(error) = wait_until_ready(spec) {
        if let Some(previous) = previous.filter(|device| device.problem == 0) {
            log("Новый драйвер не запустился, возврат прежнего");
            devices::roll_back(spec).with_context(|| {
                format!("{error:#}; возврат драйвера {} не удался", previous.version)
            })?;
            bail!("{error:#}. Возвращён драйвер {}", previous.version);
        }
        return Err(error);
    }
    outcome.state = if previous.is_some() {
        "updated"
    } else {
        "installed"
    };
    if let Err(error) = packages::remove_unbound(spec, previous.as_ref().map(|d| d.inf.as_str())) {
        log(&format!("Старые пакеты драйвера остались: {error:#}"));
    }
    Ok(outcome)
}

/// Finish an update that the installer deferred because a stream was running.
/// The broker calls this regularly; it acts only while the device is idle.
pub(crate) fn apply_pending(spec: &Spec, install: &Path) -> Result<Option<Outcome>> {
    let dir = install.join(spec.package_dir);
    if !(spec.enabled)(install) || !dir.join(spec.inf).is_file() || (spec.busy)() {
        return Ok(None);
    }
    let version = package_version(&fs::read_to_string(dir.join(spec.inf))?)?;
    let installed =
        devices::find(spec, spec.hardware_id)?.and_then(|device| parse_version(&device.version));
    if installed.is_some_and(|current| current >= version) {
        return Ok(None);
    }
    ensure(spec, &dir, &mut |line| tracing::info!("{line}")).map(Some)
}

/// The owner kept the virtual display: see `install::display_enabled`.
fn display_enabled(install: &Path) -> bool {
    fs::read(install.join("virtual-display.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<bool>(&data).ok())
        .unwrap_or(false)
}

/// Remove both drivers' devices and packages, and the certificate when a
/// receipt shows that Rustyshine added it.
pub(super) fn uninstall(install: &Path, log: &mut impl FnMut(&str)) -> Result<()> {
    for spec in [&DISPLAY, &GAMEPAD] {
        log(&format!("Удаление {}", spec.name));
        devices::remove(spec, spec.hardware_id)?;
        if let Some(lab) = spec.lab_hardware_id {
            devices::remove(spec, lab)?;
        }
        packages::remove(spec.kind)?;
    }
    let added = receipts(install)?.iter().any(|receipt| {
        [&DISPLAY, &GAMEPAD]
            .iter()
            .any(|spec| receipt[format!("{}_certificate", spec.receipt)] == "added")
    });
    let certificate = [&DISPLAY, &GAMEPAD]
        .iter()
        .map(|spec| install.join(spec.package_dir).join(CERTIFICATE))
        .find(|path| path.is_file());
    if added && let Some(certificate) = certificate {
        let thumbprint = certificates::thumbprint(&fs::read(certificate)?);
        for store in ["Root", "TrustedPublisher"] {
            certificates::remove(store, &thumbprint)?;
        }
    }
    Ok(())
}

/// Retire SudoVDA where an earlier Rustyshine installed it, after this driver
/// works. SudoVDA from Apollo or a manual install stays.
pub(super) fn retire_sudovda(install: &Path, log: &mut impl FnMut(&str)) -> Result<&'static str> {
    if devices::find(&DISPLAY, SUDOVDA_HARDWARE_ID)?.is_none()
        && !packages::present(packages::Kind::Sudovda)?
    {
        return Ok("absent");
    }
    // Earlier receipts said `virtual_display: installed` only when setup added SudoVDA.
    if !receipts(install)?
        .iter()
        .any(|receipt| receipt["virtual_display"] == "installed")
    {
        return Ok("kept: not installed by Rustyshine");
    }
    if super::win::service_exists("ApolloService")? {
        return Ok("kept: Apollo uses it");
    }
    log("Удаление SudoVDA: его заменил Rustyshine Virtual Display");
    remove_sudovda()?;
    Ok("removed")
}

/// Remove SudoVDA's devices, packages and certificate.
pub(super) fn remove_sudovda() -> Result<()> {
    devices::remove(&DISPLAY, SUDOVDA_HARDWARE_ID)?;
    packages::remove(packages::Kind::Sudovda)?;
    let thumbprint = hex::decode(SUDOVDA_THUMBPRINT)?;
    for store in ["Root", "TrustedPublisher"] {
        certificates::remove(store, &thumbprint)?;
    }
    Ok(())
}

pub(crate) fn status(spec: &Spec) -> Status {
    match devices::find(spec, spec.hardware_id) {
        Ok(Some(device)) => Status {
            present: true,
            version: device.version,
            problem: device.problem,
        },
        _ => Status::default(),
    }
}

fn receipts(install: &Path) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(install)? {
        let entry = entry?;
        let name = entry.file_name();
        let is_receipt = name
            .to_str()
            .is_some_and(|name| name.starts_with("release-") && name.ends_with(".json"));
        if is_receipt
            && entry.file_type()?.is_file()
            && let Ok(data) = serde_json::from_slice::<Value>(&fs::read(entry.path())?)
        {
            found.push(data);
        }
    }
    Ok(found)
}

fn display_ready() -> bool {
    super::super::display::lease::interface().is_ok_and(|path| path.is_some())
}

fn session_monitor_present() -> bool {
    super::super::display::session_monitor_present().unwrap_or(true)
}

fn gamepad_ready() -> bool {
    rustyshine_gamepad_wire::client::interface().is_ok_and(|path| path.is_some())
}

/// A stream has pads plugged in; restarting the device would unplug them.
fn pads_plugged() -> bool {
    use rustyshine_gamepad_wire::client::Control;
    Control::open()
        .ok()
        .flatten()
        .and_then(|control| control.query().ok())
        .is_some_and(|caps| caps.free < caps.max_pads)
}

fn wait_until_ready(spec: &Spec) -> Result<()> {
    let start = Instant::now();
    loop {
        let device = devices::find(spec, spec.hardware_id)?;
        if device.as_ref().is_some_and(|device| device.problem == 0) && (spec.ready)() {
            return Ok(());
        }
        if start.elapsed() >= READY_TIMEOUT {
            let problem = device.map_or(0, |device| device.problem);
            bail!(
                "Windows не запустила {} (код проблемы {problem}). Проверьте диспетчер устройств",
                spec.name
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Root-enumerated devices of one class, found by hardware ID.
mod devices {
    use super::*;

    pub(super) struct Device {
        pub(super) version: String,
        /// The `oem*.inf` the device uses.
        pub(super) inf: String,
        pub(super) problem: u32,
    }

    /// Every device of one class, present or not.
    struct Set(HDEVINFO);

    impl Drop for Set {
        fn drop(&mut self) {
            // SAFETY: the set was created here and is destroyed once.
            let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    impl Set {
        fn class(spec: &Spec) -> Result<Self> {
            // SAFETY: a class GUID and no enumerator; Set owns the handle.
            let set =
                unsafe { SetupDiGetClassDevsW(Some(&spec.class), None, None, DIGCF_PROFILE)? };
            Ok(Self(set))
        }

        fn matching(&self, id: &str) -> Vec<SP_DEVINFO_DATA> {
            let mut found = Vec::new();
            for index in 0.. {
                let mut info = SP_DEVINFO_DATA {
                    cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                // SAFETY: info is a correctly sized output structure.
                if unsafe { SetupDiEnumDeviceInfo(self.0, index, &mut info) }.is_err() {
                    break;
                }
                let mut buf = [0u8; 2048];
                // SAFETY: the buffer is writable and its length is passed.
                let read = unsafe {
                    SetupDiGetDeviceRegistryPropertyW(
                        self.0,
                        &info,
                        SPDRP_HARDWAREID,
                        None,
                        Some(&mut buf),
                        None,
                    )
                };
                if read.is_ok()
                    && multi_sz(&buf)
                        .iter()
                        .any(|hwid| hwid.eq_ignore_ascii_case(id))
                {
                    found.push(info);
                }
            }
            found
        }

        fn string(&self, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> String {
            let mut buf = [0u8; 1024];
            let mut kind = DEVPROPTYPE::default();
            // SAFETY: the buffer is writable and its length is passed.
            let read = unsafe {
                SetupDiGetDevicePropertyW(self.0, info, key, &mut kind, Some(&mut buf), None, 0)
            };
            if read.is_err() {
                return String::new();
            }
            multi_sz(&buf).into_iter().next().unwrap_or_default()
        }
    }

    fn multi_sz(bytes: &[u8]) -> Vec<String> {
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&wide)
            .split('\0')
            .take_while(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn problem(info: &SP_DEVINFO_DATA) -> u32 {
        let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
        // SAFETY: both outputs are writable; DevInst comes from the enumeration.
        let result = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, info.DevInst, 0) };
        if result == CR_SUCCESS {
            problem.0
        } else {
            // A device that is not present has no devnode status.
            u32::MAX
        }
    }

    /// The device of the spec's class with this hardware ID, a working one first.
    pub(super) fn find(spec: &Spec, id: &str) -> Result<Option<Device>> {
        let set = Set::class(spec)?;
        let mut devices: Vec<Device> = set
            .matching(id)
            .iter()
            .map(|info| Device {
                version: set.string(info, &DEVPKEY_Device_DriverVersion),
                inf: set.string(info, &DEVPKEY_Device_DriverInfPath),
                problem: problem(info),
            })
            .collect();
        devices.sort_by_key(|device| device.problem != 0);
        Ok(devices.into_iter().next())
    }

    /// Uninstall every device with this hardware ID. Returns how many there were.
    pub(super) fn remove(spec: &Spec, id: &str) -> Result<usize> {
        let set = Set::class(spec)?;
        let found = set.matching(id);
        for info in &found {
            let mut reboot = BOOL(0);
            // SAFETY: the device belongs to this set; no window is shown.
            unsafe { DiUninstallDevice(Default::default(), set.0, info, 0, Some(&mut reboot)) }
                .with_context(|| format!("Удаление устройства {id}"))?;
        }
        Ok(found.len())
    }

    /// A root-enumerated device for PnP to bind the driver to.
    pub(super) fn create(spec: &Spec) -> Result<()> {
        // SAFETY: a class GUID and no window; Set owns the handle.
        let set = Set(unsafe { SetupDiCreateDeviceInfoList(Some(&spec.class), None)? });
        let class_name = super::super::win::wide(spec.class_name);
        let mut info = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: a static class name and a correctly sized info structure.
        unsafe {
            SetupDiCreateDeviceInfoW(
                set.0,
                PCWSTR(class_name.as_ptr()),
                &spec.class,
                PCWSTR::null(),
                None,
                DICD_GENERATE_ID,
                Some(&mut info),
            )?;
        }
        let ids: Vec<u8> = spec
            .hardware_id
            .encode_utf16()
            .chain([0, 0])
            .flat_map(u16::to_le_bytes)
            .collect();
        // SAFETY: a REG_MULTI_SZ with its exact length, for the device just created.
        unsafe {
            SetupDiSetDeviceRegistryPropertyW(set.0, &mut info, SPDRP_HARDWAREID, Some(&ids))?;
            SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set.0, Some(&info))
        }
        .with_context(|| format!("Регистрация устройства {}", spec.name))
    }

    /// Bind the package to the device. Returns whether Windows wants a restart.
    pub(super) fn install(spec: &Spec, inf: &Path) -> Result<bool> {
        let id = super::super::win::wide(spec.hardware_id);
        let path = super::super::win::wide(inf);
        let mut reboot = BOOL(0);
        // SAFETY: both strings are NUL-terminated and live through the call.
        unsafe {
            UpdateDriverForPlugAndPlayDevicesW(
                None,
                PCWSTR(id.as_ptr()),
                PCWSTR(path.as_ptr()),
                INSTALLFLAG_FORCE | INSTALLFLAG_NONINTERACTIVE,
                Some(&mut reboot),
            )
        }
        .with_context(|| format!("Windows не установила драйвер {}", spec.name))?;
        Ok(reboot.as_bool())
    }

    pub(super) fn roll_back(spec: &Spec) -> Result<()> {
        let set = Set::class(spec)?;
        let info = set
            .matching(spec.hardware_id)
            .into_iter()
            .next()
            .with_context(|| format!("Устройство {} пропало", spec.name))?;
        let mut reboot = BOOL(0);
        // SAFETY: the device belongs to this set; no window is shown.
        unsafe { DiRollbackDriver(set.0, &info, None, ROLLBACK_FLAG_NO_UI, Some(&mut reboot)) }?;
        Ok(())
    }
}

/// Driver packages in the Driver Store, recognized by their published INF copy.
mod packages {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Kind {
        Display,
        Gamepad,
        Sudovda,
    }

    pub(super) fn kind(inf: &[u8]) -> Option<Kind> {
        let text = String::from_utf8_lossy(inf).to_ascii_lowercase();
        if text.contains(r"root\rustyshinevdisplay") {
            Some(Kind::Display)
        } else if text.contains(r"root\rustyshinegamepad") {
            Some(Kind::Gamepad)
        } else if text.contains("catalogfile=sudovda.cat")
            && text.contains(r"root\sudomaker\sudovda")
        {
            Some(Kind::Sudovda)
        } else {
            None
        }
    }

    /// The `oem*.inf` names of one kind of package.
    fn published(wanted: Kind) -> Result<Vec<String>> {
        let system = super::super::win::system_file("inf")?;
        let directory = system
            .parent()
            .and_then(Path::parent)
            .context("Нет каталога Windows")?
            .join("INF");
        let mut found = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("oem")
                && name.ends_with(".inf")
                && fs::read(entry.path()).is_ok_and(|data| kind(&data) == Some(wanted))
            {
                found.push(name);
            }
        }
        Ok(found)
    }

    pub(super) fn present(wanted: Kind) -> Result<bool> {
        Ok(!published(wanted)?.is_empty())
    }

    fn delete(name: &str) -> Result<()> {
        let wide = super::super::win::wide(name);
        // SAFETY: a NUL-terminated file name in the INF directory.
        unsafe { SetupUninstallOEMInfW(PCWSTR(wide.as_ptr()), SUOI_FORCEDELETE, None) }
            .ok()
            .with_context(|| format!("Удаление пакета {name}"))
    }

    pub(super) fn remove(wanted: Kind) -> Result<()> {
        for name in published(wanted)? {
            delete(&name)?;
        }
        Ok(())
    }

    /// Keep the package the device uses and the one it used before the update,
    /// for a rollback; remove older packages of the same driver.
    pub(super) fn remove_unbound(spec: &Spec, previous: Option<&str>) -> Result<()> {
        let bound =
            devices::find(spec, spec.hardware_id)?.map(|device| device.inf.to_ascii_lowercase());
        let keep = [bound, previous.map(str::to_ascii_lowercase)];
        for name in published(spec.kind)? {
            if !keep.iter().flatten().any(|kept| *kept == name) {
                delete(&name)?;
            }
        }
        Ok(())
    }
}

/// The machine's Root and TrustedPublisher certificate stores.
mod certificates {
    use super::*;
    use windows_sys::Win32::Security::Cryptography::{
        CERT_CONTEXT, CERT_FIND_SHA1_HASH, CERT_STORE_ADD_NEW, CERT_STORE_PROV_SYSTEM_W,
        CERT_SYSTEM_STORE_LOCAL_MACHINE, CRYPT_INTEGER_BLOB, CertAddEncodedCertificateToStore,
        CertCloseStore, CertDeleteCertificateFromStore, CertFindCertificateInStore, CertOpenStore,
        HCERTSTORE, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };

    const CRYPT_E_EXISTS: u32 = 0x8009_2005;

    struct Store(HCERTSTORE);

    impl Drop for Store {
        fn drop(&mut self) {
            // SAFETY: the store was opened by CertOpenStore and is closed once.
            unsafe { CertCloseStore(self.0, 0) };
        }
    }

    fn open(name: &str) -> Result<Store> {
        let wide = super::super::win::wide(name);
        // SAFETY: a NUL-terminated system store name for the local machine.
        let store = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                CERT_SYSTEM_STORE_LOCAL_MACHINE,
                wide.as_ptr().cast(),
            )
        };
        ensure!(!store.is_null(), "{}", std::io::Error::last_os_error());
        Ok(Store(store))
    }

    pub(super) fn thumbprint(der: &[u8]) -> Vec<u8> {
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, der)
            .as_ref()
            .to_vec()
    }

    /// Add a DER certificate unless it is already there. Returns whether it was added.
    pub(super) fn add(store: &str, der: &[u8]) -> Result<bool> {
        let store = open(store)?;
        // SAFETY: the encoded certificate lives through the call; no context is returned.
        let added = unsafe {
            CertAddEncodedCertificateToStore(
                store.0,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
                CERT_STORE_ADD_NEW,
                std::ptr::null_mut(),
            )
        };
        if added != 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error().map(|code| code as u32) == Some(CRYPT_E_EXISTS) {
            return Ok(false);
        }
        Err(error.into())
    }

    /// Remove every copy of the certificate with this SHA-1 thumbprint.
    pub(super) fn remove(store: &str, thumbprint: &[u8]) -> Result<()> {
        let store = open(store)?;
        let blob = CRYPT_INTEGER_BLOB {
            cbData: thumbprint.len() as u32,
            pbData: thumbprint.as_ptr().cast_mut(),
        };
        loop {
            // SAFETY: the blob points to the thumbprint for the duration of the call.
            let found: *const CERT_CONTEXT = unsafe {
                CertFindCertificateInStore(
                    store.0,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    0,
                    CERT_FIND_SHA1_HASH,
                    (&raw const blob).cast(),
                    std::ptr::null(),
                )
            };
            if found.is_null() {
                return Ok(());
            }
            // SAFETY: the context came from this store; deletion also frees it.
            if unsafe { CertDeleteCertificateFromStore(found) } == 0 {
                return Err(std::io::Error::last_os_error()).context("Удаление сертификата");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lookup_runs_without_administrator_rights() {
        // Enumerating devices needs no elevation; the answer depends on the machine.
        for spec in [&DISPLAY, &GAMEPAD] {
            assert!(devices::find(spec, spec.hardware_id).is_ok());
            let _ = status(spec);
        }
    }

    #[test]
    fn the_package_version_comes_from_the_stamped_inf() -> Result<()> {
        assert_eq!(
            package_version("[Version]\r\nDriverVer = 11/30/2026,0.5.0.0\r\nPnpLockdown=1")?,
            [0, 5, 0, 0]
        );
        assert_eq!(
            package_version("driverver=01/02/2027,1.2.3.4")?,
            [1, 2, 3, 4]
        );
        assert!(package_version("[Version]\r\nClass=Display").is_err());
        assert!(package_version("DriverVer=11/30/2026,0.5.0").is_err());
        assert_eq!(parse_version("0.5.0.0"), Some([0, 5, 0, 0]));
        assert_eq!(parse_version("0.5.0.70000"), None);
        // The repository INFs carry the same version as their driver crates.
        for (inf, manifest) in [
            (
                include_str!("../../../../drivers/vdisplay/RustyshineVDisplay.inf"),
                include_str!("../../../../drivers/vdisplay/Cargo.toml"),
            ),
            (
                include_str!("../../../../drivers/vgamepad/RustyshineGamepad.inf"),
                include_str!("../../../../drivers/vgamepad/Cargo.toml"),
            ),
        ] {
            let crate_version = manifest
                .lines()
                .find_map(|line| line.strip_prefix("version = \""))
                .and_then(|rest| rest.strip_suffix('"'))
                .unwrap();
            assert_eq!(
                version_text(package_version(inf)?),
                format!("{crate_version}.0")
            );
        }
        Ok(())
    }

    #[test]
    fn packages_are_recognized_by_their_own_hardware_ids() {
        let display = include_bytes!("../../../../drivers/vdisplay/RustyshineVDisplay.inf");
        assert_eq!(packages::kind(display), Some(packages::Kind::Display));
        let gamepad = include_bytes!("../../../../drivers/vgamepad/RustyshineGamepad.inf");
        assert_eq!(packages::kind(gamepad), Some(packages::Kind::Gamepad));
        let sudovda = b"[Version]\r\nCatalogFile=sudovda.cat\r\n[Models]\r\n%DeviceName%=SudoVDA_Install, Root\\SudoMaker\\SudoVDA\r\n";
        assert_eq!(packages::kind(sudovda), Some(packages::Kind::Sudovda));
        assert_eq!(
            packages::kind(b"[Version]\r\nCatalogFile=other.cat\r\n"),
            None
        );
    }

    // The Setup path of the gamepad driver on a lab machine. Point
    // RUSTYSHINE_GAMEPAD_PACKAGE at a package from build-drivers.ps1 -Lab.
    #[test]
    #[ignore = "installs and removes the gamepad driver; needs administrator rights"]
    fn gamepad_driver_installs_reports_busy_and_uninstalls() -> Result<()> {
        use rustyshine_gamepad_wire::{Plug, Profile, client::Control};
        let dir = std::path::PathBuf::from(
            std::env::var("RUSTYSHINE_GAMEPAD_PACKAGE")
                .context("set RUSTYSHINE_GAMEPAD_PACKAGE to a gamepad driver package")?,
        );
        let mut log = |line: &str| eprintln!("{line}");
        let first = ensure(&GAMEPAD, &dir, &mut log)?;
        eprintln!("first run: {} {}", first.state, first.version);
        let installed = status(&GAMEPAD);
        assert!(installed.present && installed.problem == 0, "{installed:?}");
        assert!(gamepad_ready());
        assert_eq!(ensure(&GAMEPAD, &dir, &mut log)?.state, "ready");
        assert!(!pads_plugged());
        let control = Control::open()?.context("control interface")?;
        let pad = control.plug(Plug {
            profile: Profile::Ds4,
            client_index: 0,
            address: [2, 0, 0, 0, 0, 9],
        })?;
        assert!(pads_plugged(), "a stream's pad defers an update");
        control.unplug(pad)?;
        assert!(!pads_plugged());
        drop(control);
        assert_eq!(devices::remove(&GAMEPAD, GAMEPAD.hardware_id)?, 1);
        packages::remove(GAMEPAD.kind)?;
        assert!(!packages::present(GAMEPAD.kind)?);
        assert!(!status(&GAMEPAD).present);
        if first.certificate_added {
            let thumbprint = certificates::thumbprint(&fs::read(dir.join(CERTIFICATE))?);
            for store in ["Root", "TrustedPublisher"] {
                certificates::remove(store, &thumbprint)?;
            }
        }
        Ok(())
    }

    #[test]
    fn certificate_thumbprints_are_sha1_of_the_der_bytes() {
        assert_eq!(hex::decode(SUDOVDA_THUMBPRINT).unwrap().len(), 20);
        assert_eq!(
            hex::encode_upper(certificates::thumbprint(b"abc")),
            "A9993E364706816ABA3E25717850C26C9CD0D89D"
        );
    }
}
