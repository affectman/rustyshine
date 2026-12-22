//! Programs that still run from a file an update has to replace.
use super::*;
use windows_sys::Win32::System::ProcessStatus::EnumProcesses;

/// End every other process that runs from `exe` and wait for it to be gone. Returns how many
/// there were; a process that cannot be ended is left to the caller's next try.
pub(in crate::platform::windows::setup) fn end_processes(exe: &Path) -> usize {
    let mut pids = vec![0u32; 4096];
    let mut filled = 0;
    // SAFETY: the length is that of the buffer, in bytes.
    if unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            size_of_val(&pids[..]) as u32,
            &mut filled,
        )
    } == 0
    {
        return 0;
    }
    pids.truncate(filled as usize / size_of::<u32>());
    let own = std::process::id();
    pids.into_iter()
        .filter(|&pid| pid != 0 && pid != own && end_process(pid, exe))
        .count()
}

fn end_process(pid: u32, exe: &Path) -> bool {
    // SAFETY: the handle is owned from here on, and the length is that of the name buffer.
    unsafe {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
        let process = OpenProcess(access, 0, pid);
        if process.is_null() {
            return false;
        }
        let process = OwnedHandle::from_raw_handle(process);
        let handle = process.as_raw_handle();
        let mut name = vec![0u16; 32768];
        let mut length = name.len() as u32;
        if QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut length) == 0 {
            return false;
        }
        let image = std::ffi::OsString::from_wide(&name[..length as usize]);
        same_file(Path::new(&image), exe)
            && TerminateProcess(handle, 1) != 0
            && WaitForSingleObject(handle, 5000) == WAIT_OBJECT_0
    }
}

/// The name is compared first: only a program called the same is worth a look at the disk.
fn same_file(image: &Path, exe: &Path) -> bool {
    let name = |path: &Path| path.file_name().map(OsStr::to_ascii_lowercase);
    name(image) == name(exe)
        && matches!((image.canonicalize(), exe.canonicalize()), (Ok(a), Ok(b)) if a == b)
}
