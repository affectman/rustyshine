//! Session reports the paired Rustylight devices send (`extensions::CLIENT_REPORTS`). A
//! report goes next to the log of the process that took it, so the diagnostics archive
//! carries it with the host's own logs. A host without a log file keeps them in its
//! profile. Old and surplus reports go, as old logs do.
use anyhow::{Context, Result};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PREFIX: &str = "client-";
const SUFFIX: &str = ".jsonl";
/// A report being written; renamed to its name once it is whole.
const PART: &str = ".part";
/// The newest reports kept, by count and by size: a report is at most 8 MiB.
const KEEP_FILES: usize = 40;
const KEEP_BYTES: u64 = 32 * 1024 * 1024;
/// As long as the logs they belong to.
const RETAIN: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// A partial file this old was left by a process that stopped while writing it.
const STALE_PART: Duration = Duration::from_secs(60 * 60);

/// Where this process keeps the reports it takes.
pub(crate) fn directory(profile: &Path) -> PathBuf {
    crate::trace_log::directory().map_or_else(|| profile.join("client-reports"), Path::to_path_buf)
}

/// Whether a file name is a report this module writes: `client-<device>-<time>.jsonl`.
/// The diagnostics archive of Windows looks for them.
#[cfg(any(windows, test))]
pub(crate) fn is_report(name: &str) -> bool {
    is_named(PREFIX, name)
}

/// Whether a file name is `<prefix><device>-<time>.jsonl`, as [`keep`] names its files.
pub(crate) fn is_named(prefix: &str, name: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(SUFFIX))
        .is_some_and(|stem| {
            !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The short device name the reports and the log use: the start of the certificate
/// fingerprint, as the panel shows it.
pub(crate) fn device_label(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Keep a validated report from the device with this certificate fingerprint, then drop
/// what is too old or too many. Returns the file name.
pub(crate) fn save(dir: &Path, device: &str, report: &[u8], now: SystemTime) -> Result<String> {
    keep(dir, PREFIX, device, report, now)
}

/// Keep `bytes` as `<prefix><device>-<time>.jsonl`, then drop the files of that prefix that
/// are too old or too many. Returns the file name.
pub(crate) fn keep(
    dir: &Path,
    prefix: &str,
    device: &str,
    bytes: &[u8],
    now: SystemTime,
) -> Result<String> {
    fs::create_dir_all(dir).context("could not create the session report folder")?;
    let device = device_label(device);
    let device = if device.is_empty() {
        "device".into()
    } else {
        device
    };
    let millis = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut name = format!("{prefix}{device}-{millis}{SUFFIX}");
    let mut again = 1;
    while dir.join(&name).exists() {
        name = format!("{prefix}{device}-{millis}-{again}{SUFFIX}");
        again += 1;
    }
    let part = dir.join(format!("{name}{PART}"));
    let written = fs::write(&part, bytes)
        .and_then(|()| fs::rename(&part, dir.join(&name)))
        .context("could not save the session report");
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written?;
    if let Err(error) = prune(dir, prefix, now) {
        tracing::debug!("Old {prefix} files were not removed: {error}");
    }
    Ok(name)
}

fn prune(dir: &Path, prefix: &str, now: SystemTime) -> io::Result<()> {
    let mut reports = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .unwrap_or_default();
        if is_named(prefix, &name) {
            reports.push((age, meta.len(), entry.path()));
        } else if name
            .strip_suffix(PART)
            .is_some_and(|whole| is_named(prefix, whole) && age > STALE_PART)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    reports.sort_by_key(|(age, _, _)| *age);
    let mut kept = 0u64;
    for (index, (age, length, path)) in reports.into_iter().enumerate() {
        if index >= KEEP_FILES || age > RETAIN || kept + length > KEEP_BYTES {
            let _ = fs::remove_file(path);
        } else {
            kept += length;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_names_are_recognised_and_nothing_else() {
        assert!(is_report("client-74c5dec080eb-1796747346070.jsonl"));
        assert!(is_report("client-74c5dec080eb-1796747346070-2.jsonl"));
        for name in [
            "client-.jsonl",
            "client-74c5.jsonl.part",
            "network-55788.log",
            "client-../x.jsonl",
            "client-a b.jsonl",
            "client-74c5.json",
        ] {
            assert!(!is_report(name), "{name}");
        }
        assert_eq!(device_label("74C5:DE-c080ebfcad0b8b3c"), "74c5dec080eb");
    }

    #[test]
    fn a_report_is_kept_under_a_name_of_its_own() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let now = UNIX_EPOCH + Duration::from_millis(1_796_747_346_070);
        let first = save(
            dir.path(),
            "74c5dec080ebfcad",
            b"{\"type\":\"header\"}\n",
            now,
        )?;
        let second = save(
            dir.path(),
            "74c5dec080ebfcad",
            b"{\"type\":\"header\"}\n",
            now,
        )?;
        assert_eq!(first, "client-74c5dec080eb-1796747346070.jsonl");
        assert_eq!(second, "client-74c5dec080eb-1796747346070-1.jsonl");
        assert_eq!(
            fs::read(dir.path().join(&first))?,
            b"{\"type\":\"header\"}\n"
        );
        // Nothing half-written is left behind.
        let names: Vec<_> = fs::read_dir(dir.path())?
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|name| is_report(name)), "{names:?}");
        Ok(())
    }

    #[test]
    fn only_the_newest_reports_within_the_limits_stay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = UNIX_EPOCH + Duration::from_secs(1_796_000_000);
        // The files are written now; ages come from `now` running ahead of them.
        for index in 0..KEEP_FILES + 5 {
            save(
                dir.path(),
                "aa",
                b"{}",
                base + Duration::from_secs(index as u64),
            )?;
        }
        let count = || {
            fs::read_dir(dir.path())
                .unwrap()
                .filter(|entry| is_report(&entry.as_ref().unwrap().file_name().to_string_lossy()))
                .count()
        };
        assert_eq!(count(), KEEP_FILES);
        // A log in the same folder is not a report and stays.
        fs::write(dir.path().join("network-1.log"), b"log")?;
        prune(
            dir.path(),
            PREFIX,
            SystemTime::now() + RETAIN + Duration::from_secs(60),
        )?;
        assert_eq!(count(), 0, "reports older than the logs go");
        assert!(dir.path().join("network-1.log").exists());
        Ok(())
    }

    #[test]
    fn the_size_limit_keeps_the_newest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let big = vec![b' '; (KEEP_BYTES / 3) as usize + 1];
        for (index, name) in ["client-a-1.jsonl", "client-a-2.jsonl", "client-a-3.jsonl"]
            .into_iter()
            .enumerate()
        {
            let path = dir.path().join(name);
            fs::write(&path, &big)?;
            let file = fs::File::options().write(true).open(&path)?;
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000 + index as u64))?;
        }
        // A timeline in the same folder counts against its own prefix only.
        fs::write(dir.path().join("stream-a-1.jsonl"), &big)?;
        prune(dir.path(), PREFIX, UNIX_EPOCH + Duration::from_secs(2_000))?;
        assert!(dir.path().join("stream-a-1.jsonl").exists());
        assert!(!dir.path().join("client-a-1.jsonl").exists());
        assert!(dir.path().join("client-a-2.jsonl").exists());
        assert!(dir.path().join("client-a-3.jsonl").exists());
        Ok(())
    }
}
