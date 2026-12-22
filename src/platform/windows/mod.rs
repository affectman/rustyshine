pub(crate) const NATIVE_MODULES: &str =
    "cursor=Rust, d3d11=Rust, nvenc=Rust, amf=Rust, qsv=Rust, service=Rust, nvenc_mode=runtime";

mod capture;
mod diagnostics;
pub mod display;
mod elevation;
mod extensions;
mod firewall;
mod hardware;
mod input;
mod local_panel;
mod placement;
mod power;
mod recent;
mod scheduling;
pub mod service;
mod setup;
pub(crate) use hardware::game_sources;
pub(crate) use setup::service_log_root;
mod shutdown;
mod sound;
mod tray;

use super::{Capabilities, DeviceOption, ExternalPanel, Guard, Platform};
use crate::host::backend::{LocalBackend, SessionBackend};
use crate::settings::{DeviceProfile, Settings};
use anyhow::{Context, Result, ensure};
use capture::{encoder_test, portable_capture, probe, video};
pub use display::Screen;
use rustyshine_protocol::{seam::*, server::ProtocolServer};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Give up the console window Windows opened for this process alone, as it does for a
/// double click on systems before Windows 11 24H2. From 24H2 on the manifest of
/// rustyshine.exe asks for no console at all (`consoleAllocationPolicy`), and a
/// terminal that started the process keeps its console.
pub(in crate::platform::windows) fn release_own_console() {
    use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    let mut processes = [0u32; 2];
    // SAFETY: the call writes at most the length of the slice.
    if unsafe { GetConsoleProcessList(&mut processes) } == 1 {
        // SAFETY: detaching takes no arguments; Rust's standard streams treat the
        // missing console as a sink afterwards.
        let _ = unsafe { FreeConsole() };
    }
}

/// The tray, Setup and the names of the sound cable speak the language of the Windows
/// interface: Russian on a Russian Windows, English everywhere else.
pub(in crate::platform::windows) fn is_russian(language: u16) -> bool {
    // The primary language of a LANGID is its low ten bits; 0x19 is Russian.
    language & 0x3ff == 0x19
}

/// Whether the interface of this user's Windows is Russian.
pub(in crate::platform::windows) fn russian_interface() -> bool {
    static RUSSIAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RUSSIAN.get_or_init(|| {
        // SAFETY: GetUserDefaultUILanguage takes no arguments and only reads the user's settings.
        let language = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        is_russian(language)
    })
}

/// A text of a window in the language of the Windows interface.
pub(in crate::platform::windows) fn pick(ru: &'static str, en: &'static str) -> &'static str {
    if russian_interface() { ru } else { en }
}

/// `pick` for text with format arguments: `say!("Обновить до {v}?", "Update to {v}?")`.
macro_rules! say {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::platform::windows::russian_interface() {
            format!($ru $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}
pub(in crate::platform::windows) use say;

/// A stream captures the owner's unlocked desktop on the local console.
pub fn check_session() -> anyhow::Result<()> {
    display::require_local_console()?;
    display::require_user_desktop()
}

/// The host runs either as the owner's portable process or as the network service
/// that streams the console through a capture worker.
pub struct Windows;

/// Set by `--console-host`: the host ends when its session leaves the local console.
static CONSOLE_HOST: AtomicBool = AtomicBool::new(false);

impl Platform for Windows {
    type Screen = Screen;

    const GAMES: bool = true;
    const EXTENSIONS: bool = true;
    const REMOTE_RESTART: bool = true;
    const REMOTE_SLEEP: bool = true;
    const CLIENT_CURSOR: bool = true;
    // SendInput presses a key once; the repeat of a real keyboard comes from its driver.
    const REPEATS_HELD_KEYS: bool = true;
    const RESTORES_DISPLAYS_ON_DISCONNECT: bool = true;
    const USAGE: &'static str = concat!(
        "rustyshine --console-host [--bind IPv4|IPv6] [--port 47989]\nWindows service installation: Rustyshine-Setup.exe\nrustyshine restore-displays [--wait]\nrustyshine ",
        probe::usage!(),
        "\nrustyshine ",
        diagnostics::usage!()
    );

    fn boot() {
        init_dpi();
        // Every process starts its log with the build that wrote it.
        tracing::info!("Rustyshine {}", setup::VERSION);
        tracing::info!("Windows modules: {NATIVE_MODULES}");
    }

    fn report_crash(line: &str) {
        // The diagnostics archive takes the event log without administrator rights,
        // the log files of the services only with them.
        service::native::event(tracing::Level::ERROR, line);
    }

    fn command(args: &[String]) -> Option<Result<()>> {
        if let Some(result) = setup::launched_as_installer(args) {
            return Some(result);
        }
        let first = args.first()?.as_str();
        // What a person starts from Explorer, the Start menu or the startup apps has
        // windows of its own: a console it got from Windows only gets in the way.
        if matches!(first, "open" | "--autostart")
            || first == "setup" && args.iter().any(|a| a == "--gui")
        {
            release_own_console();
        }
        Some(match first {
            "setup" => setup::run(&args[1..]),
            "open" => setup::open_command(),
            "--autostart" => setup::autostart_command(),
            "--network-service" | "--console-service" => service::dispatch(args),
            "--console-worker" => service::worker(&args[1..]),
            "--portable-capture" => portable_capture::worker(),
            "--encoder-test" => encoder_test::worker(),
            "--owner-panel" => service::user_panel(),
            "--set-session-access" => service::set_session_access(&args[1..]),
            "--approve-elevated-game" => service::approve_elevated_game(&args[1..]),
            // Started elevated from the panel; `setup::elevate` adds `--caller-pid`.
            sound::cable::COMMAND => sound::cable::install_command(),
            "--session-input" => service::session_input(),
            "restore-displays" => match &args[1..] {
                [] => display::recover(),
                [wait] if wait == "--wait" => display::wait_for_recovery(),
                _ => Err(anyhow::anyhow!("restore-displays [--wait]")),
            },
            "probe" => probe::run(&args[1..]),
            "diagnostics" => diagnostics::run(&args[1..]),
            "--console-host" => {
                if !display::local_console() {
                    return Some(Ok(()));
                }
                CONSOLE_HOST.store(true, Ordering::Release);
                crate::host::run(&args[1..])
            }
            _ => return None,
        })
    }

    fn on_shutdown(stop: Arc<AtomicBool>) -> Result<Guard> {
        Ok(Box::new(shutdown::Shutdown::register(stop)?))
    }

    fn stopping() -> bool {
        service::stopping()
    }

    fn keep_running() -> bool {
        !service::stopping() && !(CONSOLE_HOST.load(Ordering::Acquire) && !display::local_console())
    }

    fn protect_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
        if let Err(status) = service::native::private_profile(dir, default_profile) {
            return Err(std::io::Error::from_raw_os_error(status as i32)).with_context(|| {
                format!(
                    "Profile {} needs its own directory with access for the owner, SYSTEM and administrators",
                    dir.display()
                )
            });
        }
        Ok(dir.to_path_buf())
    }

    fn open_profile(dir: &Path, default_profile: bool) -> Result<PathBuf> {
        // The installer protects the profile of the service.
        if service::network() {
            std::fs::create_dir_all(dir)?;
            return Ok(dir.to_path_buf());
        }
        let dir = crate::panel::owner::prepare(dir, default_profile)?;
        if default_profile {
            service::import_retired_profile(&dir)?;
        }
        sound::start_playback_recovery();
        Ok(dir)
    }

    fn fixed_panel_port() -> Result<Option<u16>> {
        if service::network() {
            Ok(Some(service::panel_port()?))
        } else {
            Ok(None)
        }
    }

    fn external_panel() -> Option<ExternalPanel> {
        service::network().then_some(service::management as ExternalPanel)
    }

    fn show_owner_link(url: &str, stop: &Arc<AtomicBool>) -> Result<Option<Guard>> {
        Ok(tray::Tray::with_url(url.to_owned(), stop.clone())
            .inspect_err(|e| tracing::warn!("The Rustyshine icon is unavailable: {e:#}"))
            .ok()
            .map(|tray| Box::new(tray) as Guard))
    }

    fn panel_action(path: &str) -> Option<Result<()>> {
        (path == "/discard-display-journal").then(display::discard_journal)
    }

    fn install_virtual_microphone() -> Result<()> {
        sound::cable::request_install()
    }

    fn read_capabilities() -> Capabilities {
        read_capabilities()
    }

    fn current_mode(name: &str) -> Result<(u32, u32, u32)> {
        display::current_mode(name)
    }

    fn read_hardware() -> super::hardware::HardwareReport {
        hardware::read_hardware()
    }

    fn encoder_test(
        command: crate::platform::encoder_test::TestCommand,
    ) -> crate::platform::encoder_test::TestSnapshot {
        encoder_test(command)
    }

    fn session_formats(settings: &Settings, profile: &DeviceProfile) -> Vec<VideoFormat> {
        let formats = session_formats(
            (!profile.virtual_monitor).then_some(settings.display.as_str()),
            &settings.stream.windows_encoder,
            profile.virtual_monitor,
            settings.amf_av1,
        );
        filter_session_formats(settings, formats)
    }

    fn restart_computer(device: &str) -> Result<()> {
        service::restart_computer(device)
    }
    fn can_sleep() -> bool {
        service::can_sleep()
    }
    fn sleep_computer(device: &str) -> Result<()> {
        service::sleep_computer(device)
    }

    fn check_launch(application: Option<i32>, game: Option<&crate::settings::Game>) -> Result<()> {
        if service::network() {
            return service::available(application, game);
        }
        check_session()?;
        // The same process starts the game, so it can tell now what would stop it.
        game.map_or(Ok(()), check_game)
    }

    fn process_elevated() -> bool {
        service::native::current_user().is_ok_and(|(_, elevated)| elevated)
    }

    fn controller_sensors_available() -> bool {
        controller_sensors_available()
    }

    fn native_pointers_available() -> bool {
        native_pointers_available()
    }

    fn audio_layout(endpoint: &str) -> AudioLayout {
        session_audio_layout(endpoint)
    }

    fn session_backend(profile: &Path) -> Box<dyn SessionBackend> {
        if service::network() {
            Box::new(service::ServiceBackend::default())
        } else {
            Box::new(LocalBackend::new(crate::panel::approved::path(
                profile, false,
            )))
        }
    }

    fn prepare(
        selected: &str,
        profile: &DeviceProfile,
        video: &VideoStreamContext,
        cancel: &AtomicBool,
        owner: &str,
    ) -> Result<Screen> {
        prepare(selected, profile, video, cancel, owner)
    }

    fn release_stuck_input() {
        if !service::network() {
            input::retry_console_releases();
        }
    }

    fn share_clipboard(engine: &ProtocolServer, generation: u64, cancel: Arc<AtomicBool>) {
        extensions::binary_clipboard::start(engine, generation, cancel);
    }

    fn keep_awake() -> Option<Guard> {
        power::KeepAwake::new()
            .inspect_err(|error| {
                tracing::warn!("Could not keep the computer awake during the stream: {error}")
            })
            .ok()
            .map(|awake| Box::new(awake) as Guard)
    }

    fn recover() -> Result<()> {
        display::recover()
    }

    fn recovery_pending() -> Result<bool> {
        recovery_pending()
    }
}

/// HEVC 4:4:4 needs the BGRA input of NVENC at preset P3.
fn filter_session_formats(cfg: &Settings, mut formats: Vec<VideoFormat>) -> Vec<VideoFormat> {
    if cfg.nvenc_input != NvencInput::Bgra || cfg.stream.nvenc.preset.unwrap_or(3) != 3 {
        formats.retain(|format| *format != VideoFormat::Hevc444);
    }
    formats
}

fn recovery_pending() -> Result<bool> {
    Ok(display::local_console() && display::recovery_pending()?)
}
fn prepare(
    selected: &str,
    profile: &DeviceProfile,
    video: &VideoStreamContext,
    cancel: &AtomicBool,
    owner: &str,
) -> Result<Screen> {
    ensure!(!cancel.load(Ordering::Acquire), "Connection ended");
    portable_capture::require_available()?;
    Screen::prepare_session(
        selected,
        profile,
        video,
        display::lease::client_id(owner),
        cancel,
    )
}
/// The codecs a session may use. mf_av1 adds AV1 of AMD's encoder, an experiment.
fn session_formats(
    display: Option<&str>,
    kind: &str,
    virtual_monitor: bool,
    amf_av1: bool,
) -> Vec<VideoFormat> {
    if service::network()
        && let Some(mut formats) = service::console_formats(display, kind, amf_av1)
    {
        if virtual_monitor && (!service::owner_desktop() || !display::lease::hdr_supported()) {
            formats.retain(|&format| format != VideoFormat::HevcMain10);
        }
        return formats;
    }
    match display {
        Some(name) => video::supported_codecs(Some(name), kind, amf_av1),
        None if virtual_monitor && (service::network() || check_session().is_err()) => {
            video::supported_codecs(None, kind, amf_av1)
        }
        None => video::virtual_codecs(kind, amf_av1),
    }
}
/// Start, stop or read the encoder test. In service mode the console worker,
/// which owns the GPU session, runs it.
fn encoder_test(
    command: crate::platform::encoder_test::TestCommand,
) -> crate::platform::encoder_test::TestSnapshot {
    use crate::platform::encoder_test::{TestCommand, TestSnapshot, TestState};
    if service::network() {
        return service::console_encoder_test(command).unwrap_or_else(|| TestSnapshot {
            state: if command == TestCommand::Status {
                TestState::Idle
            } else {
                TestState::Failed
            },
            error: (command != TestCommand::Status).then(|| {
                "Рабочий стол владельца сейчас недоступен. Войдите в Windows и повторите.".into()
            }),
            ..Default::default()
        });
    }
    encoder_test::local(command)
}
/// The gamepad driver is running. Listing its interface needs no access to it,
/// so the network service account can answer too.
fn controller_sensors_available() -> bool {
    matches!(rustyshine_gamepad_wire::client::interface(), Ok(Some(_)))
}
fn native_pointers_available() -> bool {
    if service::network() {
        service::console_native_pointers()
    } else {
        input::pointer::supported()
    }
}
fn session_audio_layout(endpoint: &str) -> AudioLayout {
    // The network service does not share the owner's default audio routing.
    if service::network() && endpoint.is_empty() {
        return AudioLayout::Stereo;
    }
    sound::supported_layout(endpoint)
        .inspect_err(|error| tracing::debug!(%error, "Could not probe audio output layout"))
        .unwrap_or_default()
}
fn hardware_capabilities() -> Capabilities {
    let mut caps = Capabilities {
        os: "Windows".into(),
        games: true,
        match_mode: true,
        virtual_display: Some(display::lease::interface().is_ok_and(|path| path.is_some())),
        gamepad: Some(controller_sensors_available()),
        ..Default::default()
    };
    caps.encoders = video::inventory().unwrap_or_default();
    // Every NVENC the host supports takes BGRA; a host without NVENC has no such input.
    caps.nvenc_bgra = caps
        .encoders
        .iter()
        .any(|encoder| encoder == video::EncoderKind::Nvenc.name());
    caps.codecs = video::supported_codecs(Some(""), "auto", false);
    if caps.encoders.is_empty() {
        caps.diagnostics
            .push("Аппаратный видеокодировщик недоступен".into());
    }
    caps
}
/// What would stop a catalog game from starting in this process, told before the
/// stream so that the device that asked for it can show why: its file is gone, or
/// Windows would ask for administrator rights this process does not have.
fn check_game(game: &crate::settings::Game) -> Result<()> {
    ensure!(
        game.executable.is_file(),
        "The game file was not found: {}",
        game.executable.display()
    );
    if game.elevated {
        ensure!(
            Windows::process_elevated(),
            "Games that run as administrator need the Rustyshine service, or Rustyshine started as administrator"
        );
    } else {
        ensure!(
            !elevation::needs_administrator(&game.executable),
            crate::host::games::NEEDS_ADMINISTRATOR
        );
    }
    Ok(())
}
fn read_capabilities() -> Capabilities {
    let mut caps = hardware_capabilities();
    let local = display::local_console();
    if !local {
        caps.diagnostics.push("Windows работает в удалённом сеансе. Вернитесь к локальной консоли для захвата физического экрана.".into());
    }
    match video::names() {
        Ok(names) => {
            // A Rustyshine monitor goes with its stream: chosen as the screen, it
            // would leave every later stream without one.
            caps.displays = display::describe_monitors(names)
                .into_iter()
                .filter(|d| !display::rustyshine_monitor_path(&d.id))
                .collect();
            if !local {
                // A remote session numbers monitors of its own from one: a number in the
                // settings means a monitor of this computer, not one of those.
                for display in &mut caps.displays {
                    display.output.clear();
                }
            }
        }
        Err(e) => caps
            .diagnostics
            .push(format!("Не удалось получить экраны: {e:#}")),
    }
    match sound::outputs() {
        Ok((outputs, default)) => {
            caps.audio_outputs = outputs;
            caps.default_audio = default;
        }
        Err(e) => caps.diagnostics.push(format!("Аудиовыходы Windows: {e:#}")),
    }
    match sound::cable::status() {
        Ok(cable) => caps.virtual_microphone = Some(cable),
        Err(e) => tracing::debug!("Virtual microphone: {e:#}"),
    }
    caps
}

fn init_dpi() {
    use ::windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // Absolute input and DXGI output bounds both use physical pixels.
    // SAFETY: takes a documented constant; it fails if the awareness is already set.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn hevc444_follows_device_nvenc_input() {
        let global = Settings {
            nvenc_input: NvencInput::Bgra,
            ..Default::default()
        };
        let probe = || vec![VideoFormat::H264, VideoFormat::Hevc444];
        let tv = DeviceProfile {
            nvenc_input: Some(NvencInput::Nv12),
            ..Default::default()
        };
        let mac = DeviceProfile {
            nvenc_input: Some(NvencInput::Bgra),
            nvenc: Some(NvencOptions {
                preset: Some(3),
                ..Default::default()
            }),
            ..Default::default()
        };
        let slow_preset = DeviceProfile {
            nvenc: Some(NvencOptions {
                preset: Some(5),
                ..Default::default()
            }),
            ..mac.clone()
        };
        assert_eq!(
            filter_session_formats(&global.for_device(&tv), probe()),
            [VideoFormat::H264]
        );
        assert_eq!(
            filter_session_formats(&global.for_device(&mac), probe()),
            probe()
        );
        assert_eq!(
            filter_session_formats(&global.for_device(&slow_preset), probe()),
            [VideoFormat::H264]
        );
    }
}
