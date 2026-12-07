//! The virtual cable that brings a client's microphone to Windows applications.
//!
//! An audio device needs a kernel driver, and Windows loads a new kernel driver only
//! with Microsoft's signature, which Rustyshine's own publisher certificate cannot
//! give. VB-CABLE by VB-Audio (www.vb-cable.com, donationware) has one: what plays
//! into its playback side comes out of its recording side. The host plays the
//! client's voice into the first, and applications record the second.
//!
//! The owner installs the cable from the panel. The panel asks Windows to run
//! `rustyshine --install-virtual-microphone` as an administrator. That process
//! downloads one checked release of the vendor's package and runs the vendor's
//! setup. It then puts back the default devices if Windows moved them to the cable,
//! and names both sides after Rustyshine so that applications say what they are.
mod package;

use super::{Apartment, endpoint_by_id};
use crate::platform::{
    VirtualMicrophone,
    windows::setup::{Elevation, elevate},
};
use anyhow::{Context, Result, bail};
use std::{
    thread,
    time::{Duration, Instant},
};
use wasapi::{DeviceEnumerator, Direction};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_DeviceDesc,
        Media::Audio::{
            EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eCommunications,
            eConsole, eMultimedia, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemAlloc, CoUninitialize, STGM_READWRITE, StructuredStorage::PROPVARIANT,
            },
            Variant::VT_LPWSTR,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

/// The argument that makes `rustyshine.exe` the elevated installer.
pub(in crate::platform::windows) const COMMAND: &str = "--install-virtual-microphone";
/// What VB-CABLE calls the adapter behind both sides. Renaming a side keeps it.
const ADAPTER: &str = "VB-Audio Virtual Cable";
/// How long Windows may take to show the endpoints of a new driver.
const ENDPOINTS_TIMEOUT: Duration = Duration::from_secs(30);

/// The two sides of the cable under one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Names {
    /// The playback side, where the host plays the voice.
    output: &'static str,
    /// The recording side, which applications use as a microphone.
    input: &'static str,
}

/// VB-CABLE's own names.
const VENDOR: Names = Names {
    output: "CABLE Input",
    input: "CABLE Output",
};
const RUSSIAN: Names = Names {
    output: "Вход микрофона Rustyshine",
    input: "Микрофон Rustyshine",
};
const ENGLISH: Names = Names {
    output: "Rustyshine Microphone Input",
    input: "Rustyshine Microphone",
};

impl Names {
    /// The names Rustyshine gives the sides, in the language of Windows: every
    /// application shows them, not only the panel.
    fn for_language(language: u16) -> Self {
        // The primary language of a LANGID is its low ten bits; 0x19 is Russian.
        if language & 0x3ff == 0x19 {
            RUSSIAN
        } else {
            ENGLISH
        }
    }

    fn of(self, direction: &Direction) -> &'static str {
        match direction {
            Direction::Render => self.output,
            Direction::Capture => self.input,
        }
    }
}

/// The cable as the panel shows it.
pub(in crate::platform::windows) fn status() -> Result<VirtualMicrophone> {
    let _com = Apartment::enter()?;
    let devices = DeviceEnumerator::new()?;
    let output = side(&devices, &Direction::Render)?;
    let input = side(&devices, &Direction::Capture)?;
    let default_output = output.as_ref().is_some_and(|output| {
        devices
            .get_default_device(&Direction::Render)
            .and_then(|device| device.get_id())
            .is_ok_and(|id| id == output.id)
    });
    Ok(VirtualMicrophone {
        output: output.map(|side| side.id).unwrap_or_default(),
        input: input.map(|side| side.name).unwrap_or_default(),
        default_output,
    })
}

/// One side of the cable.
struct Side {
    id: String,
    /// The name applications list: the description with the adapter in brackets.
    name: String,
    /// The description alone, which a rename changes.
    description: String,
}

/// The cable's active endpoint in one direction. VB-CABLE may add a second playback
/// endpoint with sixteen channels; the side with a known name comes first.
fn side(devices: &DeviceEnumerator, direction: &Direction) -> Result<Option<Side>> {
    let mut found = Vec::new();
    for device in &devices.get_device_collection(direction)? {
        let device = device?;
        if device
            .get_interface_friendlyname()
            .is_ok_and(|name| name == ADAPTER)
        {
            found.push(Side {
                id: device.get_id()?,
                name: device.get_friendlyname()?,
                description: device.get_description().unwrap_or_default(),
            });
        }
    }
    let known = [VENDOR, RUSSIAN, ENGLISH].map(|names| names.of(direction));
    found.sort_by_key(|side| !known.contains(&side.description.as_str()));
    Ok(found.into_iter().next())
}

/// Ask the owner for administrator rights and install the cable. Runs in the owner's
/// session, so the UAC prompt appears on their desktop, and waits for the result.
pub(in crate::platform::windows) fn request_install() -> Result<()> {
    // SAFETY: paired with CoUninitialize below on this thread; ShellExecuteEx wants
    // a single-threaded apartment.
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = elevate(COMMAND);
    if initialized {
        // SAFETY: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    match result? {
        Elevation::Declined => {
            bail!("Запрос Windows отменён. Виртуальный микрофон не установлен.")
        }
        Elevation::Finished(0) => Ok(()),
        Elevation::Finished(code) => bail!("{}", Failure::from_code(code).message(code)),
    }
}

/// Why the elevated installer stopped: its exit code, and what the panel says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Rights = 70,
    Download = 71,
    Package = 72,
    Setup = 73,
    Endpoints = 74,
    Platform = 75,
    Other = 1,
}

impl Failure {
    const ALL: [Failure; 6] = [
        Failure::Rights,
        Failure::Download,
        Failure::Package,
        Failure::Setup,
        Failure::Endpoints,
        Failure::Platform,
    ];

    fn from_code(code: u32) -> Self {
        Self::ALL
            .into_iter()
            .find(|failure| *failure as u32 == code)
            .unwrap_or(Failure::Other)
    }

    fn message(self, code: u32) -> String {
        match self {
            Failure::Rights => "Для установки нужны права администратора.".into(),
            Failure::Download => {
                "Не удалось скачать VB-CABLE с сайта vb-audio.com. Проверьте подключение к интернету и повторите.".into()
            }
            Failure::Package => {
                "Скачанный пакет VB-CABLE не совпадает с проверенным. Повторите позже или обновите Rustyshine.".into()
            }
            Failure::Setup => "Установщик VB-CABLE завершился с ошибкой.".into(),
            Failure::Endpoints => {
                "VB-CABLE установлен, но Windows ещё не показала его устройства. Перезагрузите компьютер.".into()
            }
            Failure::Platform => {
                "Эта кнопка ставит VB-CABLE только на 64-битную Windows для процессоров x64.".into()
            }
            Failure::Other => format!(
                "Не удалось установить виртуальный микрофон (код {code}). Подробности — в журнале virtual-microphone в папке журналов Rustyshine."
            ),
        }
    }
}

/// An error with the exit code the panel turns into its message.
struct Failed(Failure, anyhow::Error);

trait Classify<T> {
    fn or_fail(self, failure: Failure) -> std::result::Result<T, Failed>;
}

impl<T, E: Into<anyhow::Error>> Classify<T> for std::result::Result<T, E> {
    fn or_fail(self, failure: Failure) -> std::result::Result<T, Failed> {
        self.map_err(|error| Failed(failure, error.into()))
    }
}

/// `rustyshine --install-virtual-microphone`, started elevated by [`request_install`].
/// The exit code tells the panel what happened. The log, which its console window
/// also shows, says more.
pub(in crate::platform::windows) fn install_command() -> ! {
    let code = match install(&mut |line| tracing::info!("{line}"), package::download) {
        Ok(()) => 0,
        Err(Failed(failure, error)) => {
            tracing::error!("Виртуальный микрофон не установлен: {error:#}");
            failure as i32
        }
    };
    std::process::exit(code)
}

/// `fetch` puts the package into the folder it is given and returns its bytes.
fn install(
    log: &mut impl FnMut(&str),
    fetch: impl FnOnce(&std::path::Path) -> Result<Vec<u8>>,
) -> std::result::Result<(), Failed> {
    if !cfg!(target_arch = "x86_64") {
        return Err(Failed(
            Failure::Platform,
            anyhow::anyhow!("VBCABLE_Setup_x64.exe needs an x64 build"),
        ));
    }
    if !package::elevated().or_fail(Failure::Rights)? {
        return Err(Failed(
            Failure::Rights,
            anyhow::anyhow!("The process has no administrator rights"),
        ));
    }
    if !status().or_fail(Failure::Other)?.output.is_empty() {
        log("VB-CABLE уже установлен");
        return Ok(());
    }
    let defaults = Defaults::read().or_fail(Failure::Other)?;
    let workspace = package::Workspace::create().or_fail(Failure::Other)?;
    log(&format!("Скачиваю VB-CABLE: {}", package::URL));
    let archive = fetch(workspace.path()).or_fail(Failure::Download)?;
    package::verify(&archive).or_fail(Failure::Package)?;
    package::unpack(&archive, workspace.path()).or_fail(Failure::Package)?;
    log("Устанавливаю драйвер VB-CABLE (VB-Audio, www.vb-cable.com)");
    package::run_setup(workspace.path()).or_fail(Failure::Setup)?;
    drop(workspace);
    let cable = wait_for_endpoints().or_fail(Failure::Endpoints)?;
    // Windows may pick the new device as the default a moment after it appears.
    let mut restored = 0;
    for pause in [2, 3] {
        thread::sleep(Duration::from_secs(pause));
        match defaults.restore() {
            Ok(count) => restored += count,
            Err(error) => log(&format!(
                "Не удалось вернуть устройства по умолчанию: {error:#}"
            )),
        }
    }
    if restored > 0 {
        log("Вернул устройства Windows по умолчанию, которые установка переключила на кабель");
    }
    // SAFETY: takes no arguments and reads the user's settings.
    let language = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    let names = Names::for_language(language);
    for (id, name) in [(&cable.output, names.output), (&cable.input, names.input)] {
        if let Err(error) = rename(id, name) {
            log(&format!(
                "Не удалось назвать устройство «{name}»: {error:#}"
            ));
        }
    }
    log(&format!(
        "Готово. В Discord и других программах выберите микрофон «{}». VB-CABLE — donationware: если пригодится, поддержите автора на www.vb-cable.com.",
        names.input
    ));
    Ok(())
}

/// The endpoint IDs of a freshly installed cable.
struct Cable {
    output: String,
    input: String,
}

fn wait_for_endpoints() -> Result<Cable> {
    let start = Instant::now();
    loop {
        let found = {
            let _com = Apartment::enter()?;
            let devices = DeviceEnumerator::new()?;
            (
                side(&devices, &Direction::Render)?,
                side(&devices, &Direction::Capture)?,
            )
        };
        if let (Some(output), Some(input)) = found {
            return Ok(Cable {
                output: output.id,
                input: input.id,
            });
        }
        if start.elapsed() >= ENDPOINTS_TIMEOUT {
            bail!("Windows did not list the endpoints of {ADAPTER}");
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Give an endpoint the description applications show. The adapter stays in the
/// brackets of its full name, so VB-CABLE is still named there.
fn rename(id: &str, name: &str) -> Result<()> {
    let _com = Apartment::enter()?;
    let device = endpoint_by_id(id)?;
    let value = wide_value(name)?;
    // SAFETY: the store comes from a live endpoint; the key and the value outlive the
    // calls. Writing needs administrator rights, which this process has.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READWRITE)?;
        store.SetValue(&PKEY_Device_DeviceDesc, &value)?;
        store.Commit()?;
    }
    Ok(())
}

/// A `VT_LPWSTR` value, the type endpoint names have. Its drop frees the string.
fn wide_value(text: &str) -> Result<PROPVARIANT> {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the allocation is checked and sized for the string; PROPVARIANT's drop
    // calls PropVariantClear, which frees a VT_LPWSTR with CoTaskMemFree.
    unsafe {
        let buffer = CoTaskMemAlloc(wide.len() * size_of::<u16>()).cast::<u16>();
        if buffer.is_null() {
            bail!("Out of memory");
        }
        buffer.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
        let mut value = PROPVARIANT::default();
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = PWSTR(buffer);
        Ok(value)
    }
}

/// The undocumented interface the Sound control panel uses to choose the default
/// devices. It has kept this layout since Windows 7.
mod policy {
    #![allow(
        non_snake_case,
        dead_code,
        reason = "Windows names the methods; all but one only hold their vtable slots"
    )]
    use std::ffi::c_void;
    use windows::{
        Win32::Media::Audio::ERole,
        core::{GUID, HRESULT, PCWSTR},
    };

    // A method the macro should expose carries its own `pub`; the module keeps it here.
    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: windows::core::IUnknown {
        fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut c_void) -> HRESULT;
        fn GetDeviceFormat(
            &self,
            device: PCWSTR,
            default: i32,
            format: *mut *mut c_void,
        ) -> HRESULT;
        fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(
            &self,
            device: PCWSTR,
            endpoint: *mut c_void,
            mix: *mut c_void,
        ) -> HRESULT;
        fn GetProcessingPeriod(
            &self,
            device: PCWSTR,
            default: i32,
            default_period: *mut i64,
            minimum_period: *mut i64,
        ) -> HRESULT;
        fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> HRESULT;
        fn GetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn SetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn GetPropertyValue(
            &self,
            device: PCWSTR,
            key: *const c_void,
            value: *mut c_void,
        ) -> HRESULT;
        fn SetPropertyValue(
            &self,
            device: PCWSTR,
            key: *const c_void,
            value: *const c_void,
        ) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
    }

    pub(super) const CLIENT: GUID = GUID::from_u128(0x870a_f99c_171d_4f9e_af0d_e63d_f40c_2bc9);
}
use policy::IPolicyConfig;

const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

/// The default playback and recording devices for each role, before the install.
#[derive(Debug, PartialEq, Eq)]
struct Defaults(Vec<(EDataFlow, ERole, String)>);

impl Defaults {
    fn read() -> Result<Self> {
        let _com = Apartment::enter()?;
        // SAFETY: a COM object created in this apartment and used only here.
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let mut found = Vec::new();
        for flow in [eRender, eCapture] {
            for role in ROLES {
                // A machine without such a device has no default to keep.
                // SAFETY: the returned string is freed by take_id.
                if let Ok(device) = unsafe { devices.GetDefaultAudioEndpoint(flow, role) } {
                    found.push((flow, role, take_id(unsafe { device.GetId()? })?));
                }
            }
        }
        Ok(Self(found))
    }

    /// Choose again each default that changed. Returns how many there were.
    fn restore(&self) -> Result<usize> {
        let now = Self::read()?;
        let _com = Apartment::enter()?;
        // SAFETY: the client object is created and used in this apartment.
        let policy: IPolicyConfig = unsafe { CoCreateInstance(&policy::CLIENT, None, CLSCTX_ALL)? };
        let mut restored = 0;
        for (flow, role, id) in &self.0 {
            if now.0.contains(&(*flow, *role, id.clone())) {
                continue;
            }
            let id = HSTRING::from(id.as_str());
            // SAFETY: the ID string lives through the call.
            unsafe { policy.SetDefaultEndpoint(PCWSTR(id.as_ptr()), *role) }
                .ok()
                .with_context(|| format!("Default device for role {}", role.0))?;
            restored += 1;
        }
        Ok(restored)
    }
}

/// Copy a string COM allocated and free it.
fn take_id(id: PWSTR) -> Result<String> {
    // SAFETY: GetId returns a NUL-terminated string from CoTaskMemAlloc.
    unsafe {
        let text = id.to_string();
        windows::Win32::System::Com::CoTaskMemFree(Some(id.0.cast()));
        Ok(text?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_language_of_windows() {
        assert_eq!(Names::for_language(0x0419), RUSSIAN);
        assert_eq!(Names::for_language(0x0409), ENGLISH);
        assert_eq!(Names::for_language(0x0809), ENGLISH);
        assert_eq!(Names::for_language(0x0422), ENGLISH, "Ukrainian");
    }

    #[test]
    fn exit_codes_round_trip_and_unknown_codes_point_to_the_log() {
        for failure in Failure::ALL {
            assert_eq!(Failure::from_code(failure as u32), failure);
            assert!(!failure.message(failure as u32).contains("код"));
        }
        for code in [1, 2, 101, 1223] {
            assert_eq!(Failure::from_code(code), Failure::Other);
            assert!(
                Failure::Other
                    .message(code)
                    .contains(&format!("код {code}"))
            );
        }
    }

    #[test]
    fn a_wide_value_carries_the_name_as_lpwstr() -> Result<()> {
        let value = wide_value("Микрофон Rustyshine")?;
        // SAFETY: reads the union fields this function just wrote.
        unsafe {
            let inner = &value.Anonymous.Anonymous;
            assert_eq!(inner.vt, VT_LPWSTR);
            assert_eq!(inner.Anonymous.pwszVal.to_string()?, "Микрофон Rustyshine");
        }
        Ok(())
    }

    #[test]
    fn the_status_reads_without_administrator_rights() -> Result<()> {
        // Whether a cable is there depends on the machine; reading must work anyway.
        let cable = status()?;
        assert!(!cable.default_output || !cable.output.is_empty());
        Ok(())
    }

    #[test]
    fn the_default_devices_read_and_restore_is_a_no_op_when_nothing_changed() -> Result<()> {
        let defaults = Defaults::read()?;
        assert_eq!(defaults.restore()?, 0);
        Ok(())
    }

    #[test]
    #[ignore = "switches this machine's default playback device and back; needs two outputs"]
    fn a_default_the_install_moved_comes_back() -> Result<()> {
        let before = Defaults::read()?;
        let current = before
            .0
            .iter()
            .find(|(flow, role, _)| *flow == eRender && *role == eConsole)
            .map(|(_, _, id)| id.clone())
            .context("no default playback device")?;
        let other = {
            let _com = Apartment::enter()?;
            let devices = DeviceEnumerator::new()?;
            let mut ids = Vec::new();
            for device in &devices.get_device_collection(&Direction::Render)? {
                ids.push(device?.get_id()?);
            }
            ids.into_iter()
                .find(|id| *id != current)
                .context("a second playback device")?
        };
        {
            let _com = Apartment::enter()?;
            // SAFETY: as in Defaults::restore.
            let policy: IPolicyConfig =
                unsafe { CoCreateInstance(&policy::CLIENT, None, CLSCTX_ALL)? };
            let id = HSTRING::from(other.as_str());
            for role in ROLES {
                // SAFETY: the ID string lives through the call.
                unsafe { policy.SetDefaultEndpoint(PCWSTR(id.as_ptr()), role) }.ok()?;
            }
        }
        assert_ne!(Defaults::read()?, before, "the switch took no effect");
        assert!(before.restore()? >= 1);
        assert_eq!(Defaults::read()?, before);
        Ok(())
    }

    // The whole path on a lab machine without VB-CABLE, run elevated. The package comes
    // from RUSTYSHINE_TEST_VBCABLE_ZIP when set, otherwise from vb-audio.com.
    #[test]
    #[ignore = "installs VB-CABLE; needs administrator rights"]
    fn installs_and_names_both_sides() -> Result<()> {
        let fetch = |dir: &std::path::Path| match std::env::var("RUSTYSHINE_TEST_VBCABLE_ZIP") {
            Ok(path) => Ok(std::fs::read(path)?),
            Err(_) => package::download(dir),
        };
        install(&mut |line| eprintln!("{line}"), fetch)
            .map_err(|Failed(failure, error)| error.context(format!("{failure:?}")))?;
        let cable = status()?;
        assert!(!cable.output.is_empty(), "no playback side");
        assert!(
            cable.input.starts_with(RUSSIAN.input) || cable.input.starts_with(ENGLISH.input),
            "{}",
            cable.input
        );
        assert!(cable.input.contains(ADAPTER), "{}", cable.input);
        Ok(())
    }
}
