//! Whether Windows would refuse to start a program without administrator rights, told
//! before the stream starts. A program asks for them in its manifest or through the
//! compatibility settings of its file, and `CreateProcess` from a process without them
//! then fails with ERROR_ELEVATION_REQUIRED. Told early, the device that asked for the
//! game shows why it did not start.
use std::path::Path;

/// What a program asks for, from its manifest or its compatibility layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    AsInvoker,
    /// Administrator rights if the account has them.
    Highest,
    Administrator,
}

/// Whether starting `exe` from this process would fail for want of administrator
/// rights. Unreadable files and settings count as no: the launch itself still tells.
pub(super) fn needs_administrator(exe: &Path) -> bool {
    if super::service::native::current_user().is_ok_and(|(_, elevated)| elevated) {
        return false;
    }
    let level = compat_level(exe).or_else(|| manifest(exe).as_deref().and_then(requested_level));
    refused(level, super::service::native::limited_administrator())
}

/// Whether a request at `level` fails from a process without administrator rights.
/// `limited` says the account is an administrator whose token Windows split.
fn refused(level: Option<Level>, limited: bool) -> bool {
    match level {
        Some(Level::Administrator) => true,
        Some(Level::Highest) => limited,
        Some(Level::AsInvoker) | None => false,
    }
}

/// The level a manifest requests, from `<requestedExecutionLevel level="…"/>`.
fn requested_level(manifest: &str) -> Option<Level> {
    let start = manifest.find("requestedExecutionLevel")?;
    let element = &manifest[start..];
    let element = &element[..element.find('>').unwrap_or(element.len())];
    let at = element.find("level")? + "level".len();
    let value = element[at..].trim_start().strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let value = &value[1..];
    match &value[..value.find(quote)?] {
        "requireAdministrator" => Some(Level::Administrator),
        "highestAvailable" => Some(Level::Highest),
        "asInvoker" => Some(Level::AsInvoker),
        _ => None,
    }
}

/// The level the compatibility layers of a file set, as the Compatibility tab of its
/// properties writes them: `~ RUNASADMIN`, `WIN8RTM RUNASINVOKER`. They win over the
/// manifest.
fn layer_level(layers: &str) -> Option<Level> {
    let words: Vec<_> = layers.split_ascii_whitespace().collect();
    let has = |word: &str| words.iter().any(|w| w.eq_ignore_ascii_case(word));
    if has("RUNASINVOKER") {
        Some(Level::AsInvoker)
    } else if has("RUNASADMIN") {
        Some(Level::Administrator)
    } else if has("RUNASHIGHEST") {
        Some(Level::Highest)
    } else {
        None
    }
}

/// The layers this account and the computer set for the file. The account's own
/// setting comes first, as with Windows.
fn compat_level(exe: &Path) -> Option<Level> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const LAYERS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| registry_string(root, LAYERS, &exe.to_string_lossy()))
        .find_map(|layers| layer_level(&layers))
}

fn registry_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    key: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (key, value) = (wide(key), wide(value));
    let mut data = [0u16; 1024];
    let mut size = size_of_val(&data) as u32;
    // SAFETY: the names are NUL-terminated, and `size` is the byte size of `data`.
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let chars = &data[..(size as usize / 2).min(data.len())];
    Some(String::from_utf16_lossy(
        &chars[..chars.iter().position(|c| *c == 0).unwrap_or(chars.len())],
    ))
}

/// The manifest a program carries as resource 1, which Windows reads at start.
fn manifest(exe: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::{
        Foundation::FreeLibrary,
        System::LibraryLoader::{
            FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE,
            LoadLibraryExW, LoadResource, LockResource, SizeofResource,
        },
        UI::WindowsAndMessaging::RT_MANIFEST,
    };
    use windows::core::PCWSTR;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a data file is mapped, never run; the path is NUL-terminated.
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(path.as_ptr()),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
    }
    .ok()?;
    // SAFETY: the module stays loaded until FreeLibrary below; the resource is
    // copied out before that.
    let text = unsafe {
        let resource = FindResourceW(Some(module), PCWSTR(1 as _), RT_MANIFEST);
        if resource.is_invalid() {
            None
        } else {
            let size = SizeofResource(Some(module), resource) as usize;
            LoadResource(Some(module), resource)
                .ok()
                .and_then(|loaded| {
                    let data = LockResource(loaded).cast::<u8>();
                    (!data.is_null()).then(|| {
                        String::from_utf8_lossy(std::slice::from_raw_parts(data, size)).into_owned()
                    })
                })
        }
    };
    // SAFETY: the module came from LoadLibraryExW above.
    let _ = unsafe { FreeLibrary(module) };
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_and_the_compatibility_layers_tell_what_a_program_asks_for() {
        let manifest = |level: &str| {
            format!(
                r#"<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
                <requestedExecutionLevel level={level} uiAccess="false"/></requestedPrivileges></security></trustInfo>"#
            )
        };
        assert_eq!(
            requested_level(&manifest(r#""requireAdministrator""#)),
            Some(Level::Administrator)
        );
        assert_eq!(
            requested_level(&manifest("'highestAvailable'")),
            Some(Level::Highest)
        );
        assert_eq!(
            requested_level(&manifest(r#""asInvoker""#)),
            Some(Level::AsInvoker)
        );
        assert_eq!(requested_level("<assembly/>"), None);
        assert_eq!(layer_level("~ RUNASADMIN"), Some(Level::Administrator));
        assert_eq!(layer_level("WIN8RTM RunAsInvoker"), Some(Level::AsInvoker));
        assert_eq!(layer_level("~ HIGHDPIAWARE"), None);
        assert!(refused(Some(Level::Administrator), false));
        // The highest rights of a standard account are its own.
        assert!(refused(Some(Level::Highest), true));
        assert!(!refused(Some(Level::Highest), false));
        assert!(!refused(Some(Level::AsInvoker), true));
        assert!(!refused(None, true));
    }

    #[test]
    fn windows_programs_are_read_without_being_run() {
        let system =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        // Each declares its level in an embedded manifest.
        let level = |name: &str| {
            manifest(&system.join(name))
                .as_deref()
                .and_then(requested_level)
        };
        assert_eq!(level("cmd.exe"), Some(Level::AsInvoker));
        assert_eq!(level("mmc.exe"), Some(Level::Highest));
        assert_eq!(manifest(&system.join("missing-program.exe")), None);
    }
}
