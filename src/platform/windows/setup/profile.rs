use crate::host::settings::Settings;
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const FILES: [&str; 7] = [
    "trust.toml",
    "host.pem",
    "host-key.pem",
    "devices.json",
    "settings.json",
    "network.json",
    "hardware-test.json",
];
const MAX_PROFILE_FILE: u64 = 32 * 1024 * 1024;
const MAX_COVER: u64 = 512 * 1024;

// Open the link itself and keep directories pinned while children are accessed.
fn open_local(path: &Path, directory: bool) -> Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .share_mode(if directory {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ
        })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && if directory {
                meta.is_dir()
            } else {
                meta.is_file()
            },
        "Unexpected profile entry: {}",
        path.display()
    );
    Ok(Some(file))
}

fn read_file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    let Some(file) = open_local(path, false)? else {
        return Ok(None);
    };
    ensure!(
        file.metadata()?.len() <= limit,
        "Profile entry too large: {}",
        path.display()
    );
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= limit,
        "Profile entry too large: {}",
        path.display()
    );
    Ok(Some(data))
}

pub(super) fn pin_directory(dir: &Path) -> Result<File> {
    open_local(dir, true)?.context("Missing profile directory")
}

pub(super) fn read_config(dir: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let _root = pin_directory(dir)?;
    read_file(&dir.join(name), MAX_PROFILE_FILE)
}

pub(in super::super) struct Snapshot {
    files: Vec<(&'static str, Vec<u8>)>,
    covers: Vec<(i32, Option<Vec<u8>>)>,
}

impl Snapshot {
    pub(in super::super) fn read(dir: &Path) -> Result<Self> {
        let _root = open_local(dir, true)?.context("Missing profile directory")?;
        let mut files = Vec::new();
        for name in FILES {
            if let Some(data) = read_file(&dir.join(name), MAX_PROFILE_FILE)? {
                files.push((name, data));
            }
        }
        let mut covers = Vec::new();
        let cover_dir = dir.join("covers");
        let pinned = open_local(&cover_dir, true)?;
        let settings = files
            .iter()
            .find(|(name, _)| *name == "settings.json")
            .map(|(_, data)| serde_json::from_slice::<Settings>(data))
            .transpose()?
            .unwrap_or_default();
        ensure!(
            settings.games.len() <= 100,
            "Too many applications in profile"
        );
        for app in settings.apps() {
            let id = app.id();
            let data = if pinned.is_some() {
                read_file(&cover_dir.join(format!("{id}.png")), MAX_COVER)?
            } else {
                None
            };
            ensure!(
                data.as_ref()
                    .is_none_or(|png| png.starts_with(b"\x89PNG\r\n\x1a\n")),
                "Invalid PNG cover for application {id}"
            );
            covers.push((id, data));
        }
        Ok(Self { files, covers })
    }

    pub(in super::super) fn restore(&self, dir: &Path) -> Result<()> {
        let _root = open_local(dir, true)?.context("Missing profile destination")?;
        for (name, data) in &self.files {
            write_file(dir, name, data)?;
        }
        let cover_dir = dir.join("covers");
        if self.covers.iter().any(|(_, data)| data.is_some()) {
            fs::create_dir_all(&cover_dir)?;
        }
        if let Some(_pinned) = open_local(&cover_dir, true)? {
            for (id, data) in &self.covers {
                let name = format!("{id}.png");
                match data {
                    Some(data) => write_file(&cover_dir, &name, data)?,
                    None => {
                        let path = cover_dir.join(name);
                        if read_file(&path, MAX_COVER)?
                            .is_some_and(|old| old.starts_with(b"\x89PNG\r\n\x1a\n"))
                        {
                            fs::remove_file(path)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(name))
        .with_context(|| format!("Writing profile file {name}"))?;
    Ok(())
}

/// Keep the old identity and pending network settings in memory while testing
/// the new service. The public rollback directory must never contain host keys.
pub(super) struct RestartState(Vec<(&'static str, Option<Vec<u8>>)>);

impl RestartState {
    pub fn read(dir: &Path) -> Result<Self> {
        let _root = pin_directory(dir)?;
        let mut files = Vec::new();
        for name in ["trust.toml", "host.pem", "host-key.pem", "network.json"] {
            files.push((name, read_file(&dir.join(name), MAX_PROFILE_FILE)?));
        }
        Ok(Self(files))
    }
    pub fn restore(&self, dir: &Path) -> Result<()> {
        let _root = pin_directory(dir)?;
        for (name, data) in &self.0 {
            let path = dir.join(name);
            if &read_file(&path, MAX_PROFILE_FILE)? == data {
                continue;
            }
            match data {
                Some(bytes) => write_file(dir, name, bytes)?,
                None => fs::remove_file(path)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_migrations_preserve_only_catalog_pngs_and_reject_oversize_assets() -> Result<()> {
        let portable = tempfile::tempdir()?;
        let service = tempfile::tempdir()?;
        let retired = tempfile::tempdir()?;
        let settings = br#"{"display":"","games":[{"name":"Test","executable":"game.exe"}]}"#;
        fs::write(portable.path().join("settings.json"), settings)?;
        let app = serde_json::from_slice::<Settings>(settings)?.apps()[1].id();
        let cover = format!("covers/{app}.png");
        let png = b"\x89PNG\r\n\x1a\ncover";
        fs::create_dir(portable.path().join("covers"))?;
        fs::write(portable.path().join(&cover), png)?;
        fs::write(portable.path().join("covers/other.png"), png)?;
        Snapshot::read(portable.path())?.restore(service.path())?;
        Snapshot::read(service.path())?.restore(retired.path())?;
        assert_eq!(fs::read(retired.path().join(&cover))?, png);
        assert!(!retired.path().join("covers/other.png").exists());
        fs::remove_file(service.path().join(&cover))?;
        Snapshot::read(service.path())?.restore(portable.path())?;
        assert!(!portable.path().join(&cover).exists());
        assert!(portable.path().join("covers/other.png").is_file());
        fs::write(
            portable.path().join(&cover),
            vec![0; MAX_COVER as usize + 1],
        )?;
        assert!(Snapshot::read(portable.path()).is_err());
        Ok(())
    }
}
