//! Where an installation keeps its files.
use super::*;

pub(in crate::platform::windows) struct Layout {
    /// `Program Files\Rustyshine`: the executable, the receipts of Setup, `owner.sid`.
    pub(in crate::platform::windows) install: PathBuf,
    /// The profile of the network service: settings, devices, the host key.
    pub(in crate::platform::windows) store: PathBuf,
    pub(super) owner: PathBuf,
    /// `ProgramData\Rustyshine`: the logs of the services.
    pub(in crate::platform::windows) logs_root: PathBuf,
}
impl Layout {
    pub(in crate::platform::windows) fn new() -> Result<Self> {
        use windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
        let install =
            win::known_folder(&FOLDERID_ProgramFiles, std::ptr::null_mut())?.join("Rustyshine");
        Ok(Self {
            store: install.join("profile"),
            owner: install.join("owner"),
            install,
            logs_root: service_log_root()?,
        })
    }
    pub(in crate::platform::windows) fn exe(&self) -> PathBuf {
        self.install.join("rustyshine.exe")
    }
}
pub(crate) fn service_log_root() -> Result<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramData;
    Ok(win::known_folder(&FOLDERID_ProgramData, std::ptr::null_mut())?.join("Rustyshine"))
}
pub(super) fn ensure_dir(path: &Path) -> Result<()> {
    ensure!(
        !win::is_reparse_point(path),
        "Unexpected link in the installation directory: {}",
        path.display()
    );
    fs::create_dir_all(path)?;
    Ok(())
}
