//! What Setup asks of the shell: known folders, elevation, message boxes, and
//! deleting a file at the next boot. The diagnostics archive asks for elevation and
//! message boxes as well.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

pub(in crate::platform::windows::setup) fn known_folder(
    id: &windows_sys::core::GUID,
    token: HANDLE,
) -> Result<std::path::PathBuf> {
    let mut buf = null_mut();
    unsafe {
        let status = SHGetKnownFolderPath(id, 0, token, &mut buf);
        ensure!(
            status >= 0 && !buf.is_null(),
            "Windows known folder: {status:#x}"
        );
        let len = (0..).take_while(|&n| *buf.add(n) != 0).count();
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(buf, len));
        windows_sys::Win32::System::Com::CoTaskMemFree(buf.cast());
        Ok(path.into())
    }
}
pub(in crate::platform::windows::setup) fn system_file(name: &str) -> Result<std::path::PathBuf> {
    Ok(known_folder(&FOLDERID_System, null_mut())?.join(name))
}
pub(in crate::platform::windows::setup) fn remove_startup_task(owner: &str) -> Result<()> {
    use windows::Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            TaskScheduler::{ITaskService, TaskScheduler},
            Variant::VARIANT,
        },
    };
    let _apartment = Apartment::enter()?;
    unsafe {
        let tasks: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let default = VARIANT::default();
        tasks.Connect(&default, &default, &default, &default)?;
        let root = tasks.GetFolder(&"\\".into())?;
        match root.DeleteTask(&format!("Rustyshine-Console-{owner}").as_str().into(), 0) {
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
            result => Ok(result?),
        }
    }
}
/// The COM apartment of a short Shell, Task Scheduler or firewall call. A thread that
/// already joined another apartment keeps it.
pub(in crate::platform::windows) struct Apartment(bool);
impl Apartment {
    pub(in crate::platform::windows) fn enter() -> Result<Self> {
        use windows::Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        };
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        hr.ok()?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() }
        }
    }
}
/// A shortcut in the Start menu of every user. Windows Search finds the program by it,
/// and its context menu offers the removal from the list of installed apps.
pub(in crate::platform::windows::setup) fn create_shortcut(
    link: &Path,
    target: &Path,
    arguments: &str,
    description: &str,
) -> Result<()> {
    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{HSTRING, Interface},
    };
    let _apartment = Apartment::enter()?;
    unsafe {
        let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shortcut.SetPath(&HSTRING::from(target.as_os_str()))?;
        shortcut.SetArguments(&HSTRING::from(arguments))?;
        if let Some(dir) = target.parent() {
            shortcut.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        shortcut.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        shortcut.SetDescription(&HSTRING::from(description))?;
        shortcut
            .cast::<IPersistFile>()?
            .Save(&HSTRING::from(link.as_os_str()), true)?;
    }
    Ok(())
}
/// What became of asking Windows to run this executable again as an administrator.
pub(in crate::platform::windows) enum Elevation {
    /// The elevated process ran and ended with this exit code.
    Finished(u32),
    /// The person closed the UAC prompt.
    Declined,
}
/// Run this executable again with administrator rights and wait for it.
pub(in crate::platform::windows::setup) fn run_elevated(args: &str) -> Result<u32> {
    match elevate(args)? {
        Elevation::Finished(code) => Ok(code),
        Elevation::Declined => bail!("Setup was cancelled in the UAC window"),
    }
}
/// Run this executable again with administrator rights and wait for it. The new
/// process learns who started it from `--caller-pid`, added after `args`.
pub(in crate::platform::windows) fn elevate(args: &str) -> Result<Elevation> {
    let exe = std::env::current_exe()?;
    let (verb, file, params) = (
        wide("runas"),
        wide(&exe),
        wide(format!("{args} --caller-pid {}", std::process::id())),
    );
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            let code = GetLastError();
            if code == ERROR_CANCELLED {
                return Ok(Elevation::Declined);
            }
            bail!("Could not ask for administrator rights: code {code}");
        }
        ensure!(
            !info.hProcess.is_null(),
            "The process with administrator rights did not start"
        );
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(Elevation::Finished(code))
    }
}
pub(in crate::platform::windows::setup) fn ask(title: &str, text: &str) -> bool {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        ) == IDYES
    }
}
pub(in crate::platform::windows) fn tell(title: &str, text: &str, error: bool) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_OK
                | MB_SETFOREGROUND
                | if error {
                    MB_ICONERROR
                } else {
                    MB_ICONINFORMATION
                },
        );
    }
}
/// Delete a file that is still in use, such as the running executable, at the next reboot.
pub(in crate::platform::windows::setup) fn delete_at_reboot(path: &Path) -> Result<()> {
    if unsafe { MoveFileExW(wide(path).as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) } == 0 {
        return Err(last_error(&format!(
            "Deferred removal of {}",
            path.display()
        )));
    }
    Ok(())
}
/// Older uninstallers queued the live executable itself. Reuse its name only
/// after Windows has consumed that legacy operation.
pub(in crate::platform::windows::setup) fn check_reboot_queue(exe: &Path) -> Result<()> {
    let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager");
    for name in [
        "PendingFileRenameOperations",
        "PendingFileRenameOperations2",
    ] {
        let name = wide(name);
        let mut bytes = 0;
        let read = |buf, size| unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_MULTI_SZ,
                null_mut(),
                buf,
                size,
            )
        };
        let result = read(null_mut(), &mut bytes);
        if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            continue;
        }
        ensure!(
            result == ERROR_SUCCESS && bytes % 2 == 0 && bytes <= 16 * 1024 * 1024,
            "Cannot check pending reboot operations: {result}"
        );
        let mut words = vec![0u16; (bytes / 2) as usize];
        let result = read(words.as_mut_ptr().cast(), &mut bytes);
        ensure!(
            result == ERROR_SUCCESS,
            "Cannot check pending reboot operations: {result}"
        );
        ensure!(
            !queued_delete(exe, &words[..bytes as usize / 2]),
            "A previous version scheduled Rustyshine for removal after a restart. Restart Windows and run the setup again."
        );
    }
    Ok(())
}
pub(super) fn queued_delete(exe: &Path, words: &[u16]) -> bool {
    let expected = exe.to_string_lossy().to_lowercase();
    let mut paths = words.split(|word| *word == 0);
    while let (Some(from), Some(to)) = (paths.next(), paths.next()) {
        if !to.is_empty() {
            continue;
        }
        let from = String::from_utf16_lossy(from);
        let path = from
            .strip_prefix(r"\??\")
            .or_else(|| from.strip_prefix(r"\\?\"))
            .unwrap_or(&from);
        if path.to_lowercase() == expected {
            return true;
        }
    }
    false
}
