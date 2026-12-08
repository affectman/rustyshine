use anyhow::{Context, Result, ensure};
use rustyshine_protocol::clipboard::{ClipboardUpload, FILE_LIMIT};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use tempfile::{Builder, NamedTempFile};
use windows::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_FLAG_ON_CLOSE, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfoEx, SetFileInformationByHandle,
    },
};

pub(super) struct FileUpload {
    temp: NamedTempFile,
    destination: PathBuf,
    remaining: u64,
}

impl FileUpload {
    pub(super) fn new(destination: PathBuf, size: u64) -> Result<Self> {
        ensure!(size <= FILE_LIMIT, "File exceeds limit");
        let name = destination.file_name().context("Invalid save location")?;
        ensure!(
            destination.is_absolute() && !name.encode_wide().any(|unit| unit == b':' as u16),
            "Invalid save location"
        );
        let parent = destination
            .parent()
            .context("The destination folder is not accessible")?;
        ensure!(
            !destination.try_exists()?,
            "The destination file already exists"
        );
        let temp = Builder::new()
            .prefix(".rustyshine-download-")
            .suffix(".part")
            .make_in(parent, |path| {
                OpenOptions::new()
                    .create_new(true)
                    .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0)
                    .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
                    .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
                    .open(path)
            })?;
        Ok(Self {
            temp,
            destination,
            remaining: size,
        })
    }
}

fn keep_on_close(file: &File) -> Result<()> {
    // ON_CLOSE without DELETE clears the delete-on-close bit on this handle.
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_ON_CLOSE,
    };
    // SAFETY: the owned file handle allows DELETE and the ABI struct lives for the call.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )?;
    }
    Ok(())
}

fn windows_zone(path: &Path) -> Result<()> {
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    let mut zone = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(zone)
        .context("The file system does not support the Windows mark of origin")?;
    zone.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    zone.sync_all()?;
    Ok(())
}

impl Write for FileUpload {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.len() as u64 > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "File exceeds declared size",
            ));
        }
        let n = self.temp.write(buffer)?;
        self.remaining -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.temp.flush()
    }
}

impl ClipboardUpload for FileUpload {
    fn commit(mut self: Box<Self>, check_active: &dyn Fn() -> Result<()>) -> Result<()> {
        ensure!(self.remaining == 0, "Incomplete upload");
        check_active()?;
        self.temp.flush()?;
        self.temp.as_file().sync_all()?;
        windows_zone(self.temp.path())?;
        check_active()?;
        let file = self
            .temp
            .persist_noclobber(&self.destination)
            .map_err(|error| error.error)
            .context("Could not save the received file")?;
        // Keep automatic cleanup until the complete, marked file reaches the approved path.
        check_active()?;
        keep_on_close(&file)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    #[test]
    fn publish_puts_motw_on_complete_file_and_cleans_interruption() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("received.bin");
        let mut partial = Box::new(FileUpload::new(target.clone(), 3)?);
        let staging = partial.temp.path().to_owned();
        partial.write_all(b"x")?;
        assert!(partial.commit(&|| Ok(())).is_err());
        assert!(!staging.exists() && !target.exists());

        let mut cancelled = Box::new(FileUpload::new(target.clone(), 3)?);
        let staging = cancelled.temp.path().to_owned();
        cancelled.write_all(b"abc")?;
        assert!(cancelled.commit(&|| anyhow::bail!("cancelled")).is_err());
        assert!(!staging.exists() && !target.exists());

        let mut raced = Box::new(FileUpload::new(target.clone(), 1)?);
        let staging = raced.temp.path().to_owned();
        raced.write_all(b"x")?;
        fs::write(&target, b"existing")?;
        assert!(raced.commit(&|| Ok(())).is_err());
        assert!(!staging.exists());
        assert_eq!(fs::read(&target)?, b"existing");

        let target = dir.path().join("cancel-after-rename.bin");
        let mut renamed = Box::new(FileUpload::new(target.clone(), 3)?);
        renamed.write_all(b"abc")?;
        let checks = Cell::new(0);
        assert!(
            renamed
                .commit(&|| {
                    let ordinal = checks.get() + 1;
                    checks.set(ordinal);
                    if ordinal == 3 {
                        assert!(target.exists());
                        let mut zone = target.clone().into_os_string();
                        zone.push(":Zone.Identifier");
                        assert_eq!(fs::read(zone)?, b"[ZoneTransfer]\r\nZoneId=3\r\n");
                        anyhow::bail!("cancelled after rename");
                    }
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(checks.get(), 3);
        assert!(!target.exists());

        let target = dir.path().join("completed.bin");
        let mut complete = Box::new(FileUpload::new(target.clone(), 3)?);
        complete.write_all(b"abc")?;
        complete.commit(&|| Ok(()))?;
        assert_eq!(fs::read(&target)?, b"abc");
        let mut zone = target.into_os_string();
        zone.push(":Zone.Identifier");
        assert_eq!(fs::read(zone)?, b"[ZoneTransfer]\r\nZoneId=3\r\n");
        Ok(())
    }
}
