//! A ZIP archive built in memory: deflate, no ZIP64, no encryption. A diagnostics
//! archive is a few hundred text files, far inside the limits of the plain format.
use anyhow::{Context, Result, ensure};
use flate2::{Compression, Crc, write::DeflateEncoder};
use std::io::Write;

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_DIRECTORY: u32 = 0x0605_4b50;
/// The format version that introduced deflate: 2.0.
const VERSION: u16 = 20;
/// Bit 11 of the flags: names are UTF-8.
const UTF8_NAMES: u16 = 1 << 11;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;

/// The local time every entry is stamped with, in the two fields of the format.
#[derive(Clone, Copy)]
pub(in crate::platform::windows) struct Stamp {
    date: u16,
    time: u16,
}

impl Stamp {
    pub(in crate::platform::windows) fn new(
        year: u16,
        month: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
    ) -> Self {
        // The format counts years from 1980 in seven bits and seconds in pairs.
        Self {
            date: ((year.clamp(1980, 2107) - 1980) << 9) | (month << 5) | day,
            time: (hour << 11) | (minute << 5) | (second / 2),
        }
    }
}

struct Entry {
    name: String,
    method: u16,
    checksum: u32,
    packed: u32,
    size: u32,
    offset: u32,
}

pub(in crate::platform::windows) struct Archive {
    bytes: Vec<u8>,
    entries: Vec<Entry>,
    stamp: Stamp,
}

/// Whether a name may enter an archive: a short relative path of plain ASCII parts.
/// Whatever unpacks the archive then writes inside the folder it was told to.
pub(super) fn is_entry_name(name: &str) -> bool {
    name.len() <= 200
        && name.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        })
}

impl Archive {
    pub(in crate::platform::windows) fn new(stamp: Stamp) -> Self {
        Self {
            bytes: Vec::new(),
            entries: Vec::new(),
            stamp,
        }
    }

    pub(in crate::platform::windows) fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        ensure!(is_entry_name(name), "Unexpected archive entry name: {name}");
        ensure!(
            self.entries.len() < usize::from(u16::MAX),
            "Too many files for one archive"
        );
        let mut checksum = Crc::new();
        checksum.update(data);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;
        // What does not shrink is stored as it is.
        let (method, body) = if packed.len() < data.len() {
            (DEFLATED, packed.as_slice())
        } else {
            (STORED, data)
        };
        let entry = Entry {
            name: name.to_owned(),
            method,
            checksum: checksum.sum(),
            packed: fits(body.len())?,
            size: fits(data.len())?,
            offset: fits(self.bytes.len())?,
        };
        self.bytes.extend(LOCAL_HEADER.to_le_bytes());
        self.describe(&entry);
        self.bytes.extend(entry.name.as_bytes());
        self.bytes.extend(body);
        self.entries.push(entry);
        Ok(())
    }

    /// The fields the header of an entry and its line of the directory share, from
    /// the version needed to the length of the extra field.
    fn describe(&mut self, entry: &Entry) {
        for field in [
            VERSION,
            UTF8_NAMES,
            entry.method,
            self.stamp.time,
            self.stamp.date,
        ] {
            self.bytes.extend(field.to_le_bytes());
        }
        for field in [entry.checksum, entry.packed, entry.size] {
            self.bytes.extend(field.to_le_bytes());
        }
        // `is_entry_name` keeps a name far inside the sixteen bits of this field.
        self.bytes.extend((entry.name.len() as u16).to_le_bytes());
        self.bytes.extend(0u16.to_le_bytes());
    }

    /// Write the directory and return the finished archive.
    pub(in crate::platform::windows) fn finish(mut self) -> Result<Vec<u8>> {
        let entries = std::mem::take(&mut self.entries);
        let directory = fits(self.bytes.len())?;
        for entry in &entries {
            self.bytes.extend(CENTRAL_HEADER.to_le_bytes());
            // Made by: the same version of the format, with MS-DOS file attributes.
            self.bytes.extend(VERSION.to_le_bytes());
            self.describe(entry);
            // No comment, the first disk, no internal or external attributes.
            self.bytes.extend([0u8; 2 + 2 + 2 + 4]);
            self.bytes.extend(entry.offset.to_le_bytes());
            self.bytes.extend(entry.name.as_bytes());
        }
        let size = fits(self.bytes.len())? - directory;
        let count = entries.len() as u16;
        self.bytes.extend(END_OF_DIRECTORY.to_le_bytes());
        // This disk and the disk of the directory: there is one.
        self.bytes.extend([0u8; 4]);
        self.bytes.extend(count.to_le_bytes());
        self.bytes.extend(count.to_le_bytes());
        self.bytes.extend(size.to_le_bytes());
        self.bytes.extend(directory.to_le_bytes());
        self.bytes.extend(0u16.to_le_bytes());
        fits(self.bytes.len())?;
        Ok(self.bytes)
    }
}

/// Sizes and offsets of the plain format are 32 bits wide.
fn fits(length: usize) -> Result<u32> {
    u32::try_from(length)
        .ok()
        .filter(|length| *length < u32::MAX)
        .context("The archive is too large for the ZIP format")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn stamp() -> Stamp {
        Stamp::new(2026, 12, 5, 14, 30, 12)
    }

    /// Bytes deflate cannot shrink.
    fn noise(length: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect()
    }

    /// The archiver Windows ships: an implementation of the format that is not ours.
    fn tar() -> Command {
        let root = std::env::var_os("SystemRoot").expect("SystemRoot");
        Command::new(std::path::Path::new(&root).join("System32").join("tar.exe"))
    }

    #[test]
    fn the_archiver_of_windows_reads_the_archive_back() -> Result<()> {
        let log = "2026-12-05T11:30:12Z  INFO Журнал хоста\n".repeat(400);
        let random = noise(4096);
        let files: [(&str, &[u8]); 4] = [
            ("MANIFEST.txt", "Диагностика Rustyshine\r\n".as_bytes()),
            ("logs/owner/host-1234.log", log.as_bytes()),
            ("local/noise.bin", &random),
            ("state/display/empty.json", b""),
        ];
        let mut archive = Archive::new(stamp());
        for (name, data) in files {
            archive.add(name, data)?;
        }
        let bytes = archive.finish()?;
        // Text shrinks; the whole archive is smaller than the log alone.
        assert!(bytes.len() < log.len());
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("diagnostics.zip");
        std::fs::write(&path, &bytes)?;

        let listing = tar().arg("-tf").arg(&path).output()?;
        assert!(listing.status.success(), "{listing:?}");
        let names: Vec<_> = std::str::from_utf8(&listing.stdout)?.lines().collect();
        assert_eq!(names, files.map(|(name, _)| name));
        for (name, data) in files {
            let read = tar().arg("-xOf").arg(&path).arg(name).output()?;
            assert!(read.status.success(), "{name}: {read:?}");
            assert_eq!(read.stdout, data, "{name}");
        }
        Ok(())
    }

    #[test]
    fn the_directory_counts_every_entry_and_ends_the_archive() -> Result<()> {
        let mut archive = Archive::new(stamp());
        archive.add("a.txt", b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")?;
        archive.add("b/c.txt", &noise(64))?;
        let bytes = archive.finish()?;
        assert_eq!(bytes[..4], LOCAL_HEADER.to_le_bytes());
        let end = &bytes[bytes.len() - 22..];
        assert_eq!(end[..4], END_OF_DIRECTORY.to_le_bytes());
        assert_eq!(u16::from_le_bytes([end[10], end[11]]), 2);
        let directory = u32::from_le_bytes([end[16], end[17], end[18], end[19]]) as usize;
        assert_eq!(
            bytes[directory..directory + 4],
            CENTRAL_HEADER.to_le_bytes()
        );
        // The first entry is deflated and the second stored: method is at offset 8.
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), DEFLATED);
        let second = 30
            + "a.txt".len()
            + u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]) as usize;
        assert_eq!(
            u16::from_le_bytes([bytes[second + 8], bytes[second + 9]]),
            STORED
        );
        // 2026-12-05 14:30:12, in the fields of the format.
        assert_eq!(
            u16::from_le_bytes([bytes[12], bytes[13]]),
            (46 << 9) | (12 << 5) | 5
        );
        assert_eq!(
            u16::from_le_bytes([bytes[10], bytes[11]]),
            (14 << 11) | (30 << 5) | 6
        );
        Ok(())
    }

    #[test]
    fn names_stay_inside_the_archive() {
        for name in [
            "MANIFEST.txt",
            "logs/owner/host-1.log.3",
            "setup/release-12.json",
        ] {
            assert!(is_entry_name(name), "{name}");
        }
        for name in [
            "",
            "/absolute.txt",
            "../outside.txt",
            "logs/../../outside.txt",
            "logs//double.txt",
            "logs/",
            "C:/drive.txt",
            "back\\slash.txt",
            "пробел и кириллица.txt",
            "./here.txt",
        ] {
            assert!(!is_entry_name(name), "{name}");
            assert!(Archive::new(stamp()).add(name, b"x").is_err(), "{name}");
        }
    }
}
