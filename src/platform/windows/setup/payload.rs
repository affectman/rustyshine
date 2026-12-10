//! The package that `rustyshine.exe setup pack` appends to a copy of itself to make
//! `Rustyshine-Setup.exe`. Windows ignores bytes after the PE image, so the installer
//! is the host binary itself plus its files.
//!
//! ```text
//! [rustyshine.exe][payload][manifest][Ed25519 signature or zeros]
//!     [u32 manifest length][u64 payload length][SHA-256 of payload][b"RSSETUP2"]
//! payload  = b"RSPK0001" u32 count entry*
//! entry    = u16 path length, UTF-8 path with '/', u64 size, SHA-256, bytes
//! manifest = JSON {"version", "serial", "payload_sha256"}
//! ```
//! The signature covers `SIGNED_CONTEXT` followed by the manifest, and the manifest
//! names the payload hash. The SYSTEM broker installs an update without UAC only
//! when a release key it was built with signed it.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// SHA-256 of `data`.
pub(super) fn sha256(data: &[u8]) -> [u8; 32] {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data)
        .as_ref()
        .try_into()
        .unwrap()
}

const TRAILER_MAGIC: &[u8; 8] = b"RSSETUP2";
const PACK_MAGIC: &[u8; 8] = b"RSPK0001";
const SIGNATURE: usize = 64;
const TRAILER: usize = SIGNATURE + 4 + 8 + 32 + 8;
const SIGNED_CONTEXT: &[u8] = b"rustyshine-setup-manifest-v1\0";
/// The package holds the host, its drivers and documentation, about 15 MB today.
pub(super) const LIMIT: usize = 128 * 1024 * 1024;

/// Release keys whose signature lets the broker update without UAC, one hex
/// Ed25519 public key per line. The private key never enters the repository.
const RELEASE_KEYS: &str = include_str!("release-keys.txt");

pub(super) struct Entry {
    /// Relative path with '/' separators, already validated.
    pub path: String,
    pub sha256: [u8; 32],
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Manifest {
    pub version: String,
    /// The commit time of the build. A broker refuses a package older than itself.
    pub serial: u64,
    pub payload_sha256: String,
}

pub(super) struct Package {
    pub entries: Vec<Entry>,
    pub manifest: Manifest,
    /// Signed by one of `RELEASE_KEYS`.
    pub signed: bool,
}

struct Parts<'a> {
    image: &'a [u8],
    payload: &'a [u8],
    manifest: &'a [u8],
    signature: &'a [u8],
}

fn split(file: &[u8]) -> Result<Parts<'_>> {
    ensure!(file.len() > TRAILER, "no package");
    let tail = &file[file.len() - TRAILER..];
    ensure!(&tail[TRAILER - 8..] == TRAILER_MAGIC, "no package");
    let signature = &tail[..SIGNATURE];
    let manifest_len = u32::from_le_bytes(tail[SIGNATURE..SIGNATURE + 4].try_into()?) as usize;
    let payload_len = u64::from_le_bytes(tail[SIGNATURE + 4..SIGNATURE + 12].try_into()?);
    let payload_len = usize::try_from(payload_len)?;
    let expected: [u8; 32] = tail[SIGNATURE + 12..SIGNATURE + 44].try_into()?;
    ensure!(
        payload_len <= LIMIT && manifest_len <= 64 * 1024,
        "Damaged installer: wrong package size"
    );
    let manifest_end = file.len() - TRAILER;
    let manifest_start = manifest_end
        .checked_sub(manifest_len)
        .context("Damaged installer")?;
    let payload_start = manifest_start
        .checked_sub(payload_len)
        .context("Damaged installer")?;
    let payload = &file[payload_start..manifest_start];
    ensure!(
        sha256(payload) == expected,
        "Damaged installer: the package checksum does not match"
    );
    Ok(Parts {
        image: &file[..payload_start],
        payload,
        manifest: &file[manifest_start..manifest_end],
        signature,
    })
}

/// Whether this executable carries a package.
pub(super) fn present(exe: &Path) -> bool {
    std::fs::File::open(exe).is_ok_and(|mut f| {
        use std::io::{Read, Seek, SeekFrom};
        let mut tail = [0u8; 8];
        f.seek(SeekFrom::End(-8)).is_ok()
            && f.read_exact(&mut tail).is_ok()
            && &tail == TRAILER_MAGIC
    })
}

/// Read and verify the package carried by `exe`.
pub(super) fn read(exe: &Path) -> Result<Package> {
    let file = std::fs::read(exe)?;
    parse_file(&file).context("This file contains no setup package")
}

/// Verify a whole setup executable held in memory, as the broker receives it.
pub(super) fn parse_file(file: &[u8]) -> Result<Package> {
    parse_file_with(file, &trusted_keys())
}

pub(super) fn parse_file_with(file: &[u8], keys: &[Vec<u8>]) -> Result<Package> {
    let parts = split(file)?;
    let manifest: Manifest = serde_json::from_slice(parts.manifest)?;
    ensure!(
        manifest.payload_sha256 == hex::encode(sha256(parts.payload)),
        "The installer manifest does not match the package"
    );
    let signed = verify_signature(keys, parts.manifest, parts.signature);
    let entries = parse(parts.payload)?;
    let host = entries
        .iter()
        .find(|entry| entry.path == "rustyshine.exe")
        .context("The package has no rustyshine.exe")?;
    ensure!(
        !parts.image.is_empty() && parts.image == host.data.as_slice(),
        "The installer's executable image differs from the host in the package"
    );
    Ok(Package {
        entries,
        manifest,
        signed,
    })
}

fn verify_signature(keys: &[Vec<u8>], manifest: &[u8], signature: &[u8]) -> bool {
    let message = [SIGNED_CONTEXT, manifest].concat();
    keys.iter().any(|key| {
        aws_lc_rs::signature::UnparsedPublicKey::new(&aws_lc_rs::signature::ED25519, key)
            .verify(&message, signature)
            .is_ok()
    })
}

pub(super) fn trusted_keys() -> Vec<Vec<u8>> {
    RELEASE_KEYS
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| hex::decode(l).ok().filter(|k| k.len() == 32))
        .collect()
}

/// Append `payload` to `image`, with a manifest signed by `key` when one is given.
pub(super) fn pack(
    image: &[u8],
    payload: &[u8],
    manifest: &Manifest,
    key: Option<&aws_lc_rs::signature::Ed25519KeyPair>,
) -> Result<Vec<u8>> {
    parse(payload).context("Package for the installer")?;
    ensure!(payload.len() <= LIMIT, "The package is too large");
    ensure!(
        key.is_none() || manifest.serial != 0,
        "A signed release needs a build number"
    );
    let manifest_bytes = serde_json::to_vec(manifest)?;
    let signature = match key {
        Some(key) => key
            .sign(&[SIGNED_CONTEXT, &manifest_bytes].concat())
            .as_ref()
            .to_vec(),
        None => vec![0; SIGNATURE],
    };
    let mut out = Vec::with_capacity(image.len() + payload.len() + manifest_bytes.len() + TRAILER);
    out.extend(image);
    out.extend(payload);
    out.extend(&manifest_bytes);
    out.extend(&signature);
    out.extend((manifest_bytes.len() as u32).to_le_bytes());
    out.extend((payload.len() as u64).to_le_bytes());
    out.extend(sha256(payload));
    out.extend(TRAILER_MAGIC);
    Ok(out)
}

fn parse(payload: &[u8]) -> Result<Vec<Entry>> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8]> {
        let end = at.checked_add(n).context("package overflow")?;
        let bytes = payload
            .get(at..end)
            .context("Damaged installer: the package is truncated")?;
        at = end;
        Ok(bytes)
    };
    ensure!(take(8)? == PACK_MAGIC, "Unknown setup package format");
    let count = u32::from_le_bytes(take(4)?.try_into()?);
    ensure!(count <= 4096, "Too many files in the package");
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let len = u16::from_le_bytes(take(2)?.try_into()?) as usize;
        let path = std::str::from_utf8(take(len)?)?.to_owned();
        validate(&path)?;
        let size = u64::from_le_bytes(take(8)?.try_into()?);
        let digest: [u8; 32] = take(32)?.try_into()?;
        let data = take(usize::try_from(size)?)?.to_vec();
        ensure!(sha256(&data) == digest, "Damaged installer: {path}");
        ensure!(
            !entries
                .iter()
                .any(|e: &Entry| e.path.eq_ignore_ascii_case(&path)),
            "Duplicate file in the package: {path}"
        );
        entries.push(Entry {
            path,
            sha256: digest,
            data,
        });
    }
    ensure!(at == payload.len(), "Extra data in the setup package");
    Ok(entries)
}

/// A package path never leaves the install directory.
fn validate(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 260
        || path.starts_with('/')
        || path.chars().any(|ch| ch < ' ' || "\\:\"<>|?*".contains(ch))
        || path.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end_matches(' ');
            let stem = stem.to_ascii_uppercase();
            let device = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ["COM", "LPT"].into_iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            });
            part.is_empty() || part.ends_with([' ', '.']) || device
        })
    {
        bail!("Invalid path in the setup package: {path:?}");
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn build_payload(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut payload = PACK_MAGIC.to_vec();
    payload.extend((files.len() as u32).to_le_bytes());
    for (path, data) in files {
        payload.extend((path.len() as u16).to_le_bytes());
        payload.extend(path.as_bytes());
        payload.extend((data.len() as u64).to_le_bytes());
        payload.extend(sha256(data));
        payload.extend(*data);
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(payload: &[u8]) -> Manifest {
        Manifest {
            version: "0.1.0+test".into(),
            serial: 7,
            payload_sha256: hex::encode(sha256(payload)),
        }
    }

    #[test]
    fn a_package_round_trips_and_rejects_damage_and_escapes() -> Result<()> {
        let payload = build_payload(&[
            ("rustyshine.exe", b"host"),
            ("drivers/vdisplay/RustyshineVDisplay.inf", b"inf"),
        ]);
        let file = pack(b"host", &payload, &manifest(&payload), None)?;
        let package = parse_file(&file)?;
        assert_eq!(package.entries.len(), 2);
        assert_eq!(
            package.entries[1].path,
            "drivers/vdisplay/RustyshineVDisplay.inf"
        );
        assert_eq!(package.entries[1].data, b"inf");
        assert!(!package.signed, "zeros are not a signature");

        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("setup.exe");
        std::fs::write(&exe, &file)?;
        assert!(present(&exe));
        std::fs::write(&exe, b"MZ plain host")?;
        assert!(!present(&exe));

        // One flipped byte in a file fails the package checksum.
        let mut damaged = file.clone();
        damaged[20] ^= 1;
        assert!(parse_file(&damaged).is_err());

        for bad in [
            "../evil.exe",
            "/abs",
            "a\\b",
            "C:x",
            "a//b",
            "a/./b",
            "",
            "file.",
            "drivers /file",
            "aux.txt",
            "drivers/COM1",
            "LPT².txt",
            "a/COM1 .bmp",
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn only_a_trusted_key_makes_a_package_signed() -> Result<()> {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let stranger = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let payload = build_payload(&[("rustyshine.exe", b"host")]);
        let file = pack(b"host", &payload, &manifest(&payload), Some(&stranger))?;
        let no_serial = Manifest {
            serial: 0,
            ..manifest(&payload)
        };
        assert!(pack(b"host", &payload, &no_serial, Some(&stranger)).is_err());
        assert!(
            !parse_file(&file)?.signed,
            "a key outside release-keys.txt is not trusted"
        );
        let trusted = vec![
            aws_lc_rs::signature::KeyPair::public_key(&stranger)
                .as_ref()
                .to_vec(),
        ];
        assert!(parse_file_with(&file, &trusted)?.signed);
        let mismatched = pack(b"other", &payload, &manifest(&payload), Some(&stranger))?;
        assert!(parse_file_with(&mismatched, &trusted).is_err());
        // Any change to the signed manifest breaks the signature.
        let mut forged = file.clone();
        let at = forged.windows(9).position(|w| w == b"\"serial\":").unwrap() + 9;
        forged[at] = b'8';
        assert!(!parse_file_with(&forged, &trusted)?.signed);
        // A manifest that names another payload is rejected before any signature check.
        let other = Manifest {
            payload_sha256: hex::encode([0u8; 32]),
            ..manifest(&payload)
        };
        assert!(parse_file(&pack(b"MZ", &payload, &other, None)?).is_err());
        Ok(())
    }
}
