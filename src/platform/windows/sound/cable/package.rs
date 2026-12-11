//! The VB-CABLE package: one known release from VB-Audio, checked against its
//! SHA-256 and unpacked where nothing unelevated can change it before it runs.
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

/// VB-Audio keeps every release at its own address, so this one stays available.
pub(super) const URL: &str =
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
/// SHA-256 of the release above, published in November 2026 (driver 3.5.2.0).
const SHA256: &str = "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
const SETUP: &str = "VBCABLE_Setup_x64.exe";
/// The package is about 1.3 MB; nothing in it comes near this.
const MAX_SIZE: usize = 16 << 20;
/// The vendor's setup shows "not responding" for a few seconds while it works.
const SETUP_TIMEOUT: Duration = Duration::from_secs(180);

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_DIRECTORY: u32 = 0x0605_4b50;

pub(super) fn elevated() -> Result<bool> {
    crate::platform::windows::service::native::current_user()
        .map(|(_, elevated)| elevated)
        .map_err(|code| std::io::Error::from_raw_os_error(code as i32))
        .context("Process token")
}

/// A folder in `%SystemRoot%\Temp` that only SYSTEM and administrators may change.
/// Users may add folders there but not rename or remove those of others, so nothing
/// unelevated can swap the setup between the check and the start. Dropping it
/// removes the folder.
pub(super) struct Workspace(PathBuf);

impl Workspace {
    pub(super) fn create() -> Result<Self> {
        let mut buffer = [0u16; 260];
        // SAFETY: the buffer is writable and its length is passed.
        let length = unsafe {
            windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(Some(&mut buffer))
        } as usize;
        ensure!(
            length > 0 && length < buffer.len(),
            "The Windows folder was not found"
        );
        let path = PathBuf::from(OsString::from_wide(&buffer[..length]))
            .join("Temp")
            .join(format!(
                "Rustyshine-VBCABLE-{}",
                uuid::Uuid::new_v4().simple()
            ));
        create_private_directory(&path).with_context(|| format!("Creating {}", path.display()))?;
        Ok(Self(path))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            tracing::warn!("Could not delete {}: {error}", self.0.display());
        }
    }
}

/// Create a directory whose DACL admits only SYSTEM and administrators. It fails
/// if the path exists, so a folder prepared by someone else is never used.
fn create_private_directory(path: &Path) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        .encode_utf16()
        .chain([0])
        .collect();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: a NUL-terminated SDDL string; the descriptor is freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    ensure!(converted != 0, "{}", std::io::Error::last_os_error());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: a NUL-terminated path and attributes that live through the call.
    let created = unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) };
    let error = std::io::Error::last_os_error();
    // SAFETY: the descriptor came from LocalAlloc in the conversion above.
    unsafe { LocalFree(descriptor) };
    ensure!(created != 0, "{error}");
    Ok(())
}

/// Download the package into the workspace and read it back. A connection that drops
/// gets two more tries.
pub(super) fn download(dir: &Path) -> Result<Vec<u8>> {
    use windows::{Win32::System::Com::Urlmon::URLDownloadToFileW, core::HSTRING};
    let file = dir.join("VBCABLE_Driver_Pack.zip");
    let _com = super::super::Apartment::enter()?;
    let (url, target) = (HSTRING::from(URL), HSTRING::from(file.as_os_str()));
    let mut attempt = 1;
    loop {
        // SAFETY: both strings live through the call; no caller object or callback.
        let result = unsafe {
            URLDownloadToFileW(
                None::<&windows::core::IUnknown>,
                &url,
                &target,
                0,
                None::<&windows::Win32::System::Com::IBindStatusCallback>,
            )
        };
        match result {
            Ok(()) => break,
            Err(error) if attempt < 3 => {
                tracing::warn!("Downloading {URL}, attempt {attempt}: {error}");
                let _ = fs::remove_file(&file);
                thread::sleep(Duration::from_secs(2));
                attempt += 1;
            }
            Err(error) => return Err(error).with_context(|| format!("Downloading {URL}")),
        }
    }
    let size = fs::metadata(&file)?.len();
    ensure!(
        size <= MAX_SIZE as u64,
        "The VB-CABLE package is too large: {size} bytes"
    );
    Ok(fs::read(&file)?)
}

pub(super) fn verify(archive: &[u8]) -> Result<()> {
    let digest = hex::encode(aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        archive,
    ));
    ensure!(
        digest == SHA256,
        "The package SHA-256 is {digest}, the checked one is {SHA256}"
    );
    Ok(())
}

/// Unpack an archive whose files all lie at its top level, as VB-CABLE's do.
/// Returns how many files it wrote.
pub(super) fn unpack(archive: &[u8], dir: &Path) -> Result<usize> {
    let mut written = 0;
    for entry in entries(archive)? {
        if entry.name.ends_with('/') && entry.size == 0 {
            continue;
        }
        ensure!(
            plain_name(&entry.name),
            "Unexpected file in the package: {}",
            entry.name
        );
        fs::write(dir.join(&entry.name), entry.read(archive)?)?;
        written += 1;
    }
    ensure!(
        dir.join(SETUP).is_file(),
        "The package has no installer {SETUP}"
    );
    Ok(written)
}

/// Run the vendor's setup without its window: `-i` installs, `-h` hides it.
pub(super) fn run_setup(dir: &Path) -> Result<()> {
    let mut child = Command::new(dir.join(SETUP))
        .args(["-i", "-h"])
        .current_dir(dir)
        .spawn()
        .with_context(|| format!("Starting {SETUP}"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            tracing::info!("{SETUP} ended: {status}");
            return Ok(());
        }
        if start.elapsed() >= SETUP_TIMEOUT {
            let _ = child.kill();
            bail!("{SETUP} did not end within {} s", SETUP_TIMEOUT.as_secs());
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// A file name without a folder, of the characters VB-CABLE's files use.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// One file in the archive's central directory.
struct Entry {
    name: String,
    method: u16,
    checksum: u32,
    packed: usize,
    size: usize,
    /// Where its local header starts.
    offset: usize,
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    let field = bytes.get(at..at + 2).context("The archive is truncated")?;
    Ok(u16::from_le_bytes([field[0], field[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    let field = bytes.get(at..at + 4).context("The archive is truncated")?;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

/// The central directory: from the end record, which is 22 bytes plus a comment of
/// at most 65535.
fn entries(archive: &[u8]) -> Result<Vec<Entry>> {
    let last = archive
        .len()
        .checked_sub(22)
        .context("This is not a ZIP archive")?;
    let end = (last.saturating_sub(0xffff)..=last)
        .rev()
        .find(|&at| u32_at(archive, at).ok() == Some(END_OF_DIRECTORY))
        .context("This is not a ZIP archive")?;
    let count = usize::from(u16_at(archive, end + 10)?);
    let mut at = u32_at(archive, end + 16)? as usize;
    let mut found = Vec::with_capacity(count);
    for _ in 0..count {
        ensure!(
            u32_at(archive, at)? == CENTRAL_HEADER,
            "The archive's central directory is damaged"
        );
        ensure!(
            u16_at(archive, at + 8)? & 1 == 0,
            "The archive is encrypted"
        );
        let name_length = usize::from(u16_at(archive, at + 28)?);
        let name = archive
            .get(at + 46..at + 46 + name_length)
            .context("The archive is truncated")?;
        found.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            method: u16_at(archive, at + 10)?,
            checksum: u32_at(archive, at + 16)?,
            packed: u32_at(archive, at + 20)? as usize,
            size: u32_at(archive, at + 24)? as usize,
            offset: u32_at(archive, at + 42)? as usize,
        });
        at += 46
            + name_length
            + usize::from(u16_at(archive, at + 30)?)
            + usize::from(u16_at(archive, at + 32)?);
    }
    Ok(found)
}

impl Entry {
    fn read(&self, archive: &[u8]) -> Result<Vec<u8>> {
        ensure!(self.size <= MAX_SIZE, "File {} is too large", self.name);
        let at = self.offset;
        ensure!(
            u32_at(archive, at)? == LOCAL_HEADER,
            "File {} in the archive is damaged",
            self.name
        );
        let start = at
            + 30
            + usize::from(u16_at(archive, at + 26)?)
            + usize::from(u16_at(archive, at + 28)?);
        let packed = archive
            .get(start..start + self.packed)
            .context("The archive is truncated")?;
        let data = match self.method {
            0 => packed.to_vec(),
            8 => {
                let mut data = Vec::with_capacity(self.size);
                flate2::read::DeflateDecoder::new(packed)
                    .take(self.size as u64 + 1)
                    .read_to_end(&mut data)?;
                data
            }
            method => bail!(
                "File {} is compressed with unknown method {method}",
                self.name
            ),
        };
        ensure!(
            data.len() == self.size,
            "The size of {} does not match",
            self.name
        );
        let mut checksum = flate2::Crc::new();
        checksum.update(&data);
        ensure!(
            checksum.sum() == self.checksum,
            "The checksum of {} does not match",
            self.name
        );
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::diagnostics::archive::{Archive, Stamp};

    fn archive(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        let mut archive = Archive::new(Stamp::new(2026, 12, 6, 12, 0, 0));
        for (name, data) in files {
            archive.add(name, data)?;
        }
        archive.finish()
    }

    #[test]
    fn unpacks_stored_and_deflated_files() -> Result<()> {
        let text = "VB-CABLE ".repeat(200);
        let packed = archive(&[
            ("readme.txt", text.as_bytes()),
            ("VBCABLE_Setup_x64.exe", b"MZ"),
        ])?;
        let dir = tempfile::tempdir()?;
        assert_eq!(unpack(&packed, dir.path())?, 2);
        assert_eq!(fs::read_to_string(dir.path().join("readme.txt"))?, text);
        assert_eq!(fs::read(dir.path().join(SETUP))?, b"MZ");
        Ok(())
    }

    #[test]
    fn refuses_folders_damage_and_a_package_without_setup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let nested = archive(&[("drivers/x.sys", b"x"), (SETUP, b"MZ")])?;
        assert!(unpack(&nested, dir.path()).is_err());
        let without_setup = archive(&[("readme.txt", b"text")])?;
        assert!(unpack(&without_setup, dir.path()).is_err());
        let mut damaged = archive(&[(SETUP, "MZ".repeat(100).as_bytes())])?;
        // Flip a byte of the compressed data, past the local header and the name.
        damaged[30 + SETUP.len() + 2] ^= 0xff;
        assert!(unpack(&damaged, tempfile::tempdir()?.path()).is_err());
        assert!(unpack(b"not a zip", dir.path()).is_err());
        assert!(unpack(&[], dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn plain_names_have_no_folder_or_hidden_part() {
        for name in [
            SETUP,
            "vbaudio_cable64_win10.sys",
            "readme.txt",
            "pin_in.ico",
        ] {
            assert!(plain_name(name), "{name}");
        }
        for name in ["", "..", ".hidden", "a/b", r"a\b", "C:x", "a b"] {
            assert!(!plain_name(name), "{name}");
        }
    }

    #[test]
    #[ignore = "reads VBCABLE_Driver_Pack46.zip from the path in RUSTYSHINE_TEST_VBCABLE_ZIP"]
    fn the_checked_release_unpacks() -> Result<()> {
        let path = std::env::var("RUSTYSHINE_TEST_VBCABLE_ZIP")
            .context("set RUSTYSHINE_TEST_VBCABLE_ZIP to the downloaded package")?;
        let archive = fs::read(path)?;
        verify(&archive)?;
        let dir = tempfile::tempdir()?;
        assert!(unpack(&archive, dir.path())? >= 30);
        for file in [
            SETUP,
            "vbMmeCable64_win10.inf",
            "vbaudio_cable64_win10.sys",
            "vbaudio_cable64_win10.cat",
        ] {
            assert!(dir.path().join(file).is_file(), "{file}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "downloads the package from vb-audio.com"]
    fn downloads_the_checked_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        verify(&download(dir.path())?)
    }

    #[test]
    fn only_the_checked_release_passes() {
        assert!(verify(b"something else").is_err());
        assert_eq!(SHA256.len(), 64);
        assert_eq!(SHA256, SHA256.to_ascii_lowercase());
    }
}
