//! Whether a newer Rustyshine was released. Once a day the host asks GitHub for its latest
//! release, the same request a browser makes for the releases page: no identifiers, no
//! data of this computer. The panel offers the new version; nothing installs by itself.
//! On Windows the owner runs the downloaded Setup, which a signed release updates through
//! the service without asking for administrator rights.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};

const LATEST_URL: &str = "https://api.github.com/repos/affectman/rustyshine/releases/latest";
/// The release record with its notes; a few hundred kilobytes at most.
const LIMIT: usize = 1024 * 1024;
/// How often the host asks.
pub(crate) const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The first look waits until the host has started and the network is up.
pub(crate) const FIRST: Duration = Duration::from_secs(90);
/// After a failed look the next one comes sooner, doubling up to `EVERY`: a network that was
/// not up 90 s after the start should not keep the notice away for a day.
const RETRY: Duration = Duration::from_secs(15 * 60);

/// How long to wait after `failures` failed looks in a row; none means the last one answered.
fn next_look(failures: u32) -> Duration {
    match failures {
        0 => EVERY,
        n => RETRY
            .checked_mul(1 << (n - 1).min(16))
            .map_or(EVERY, |wait| wait.min(EVERY)),
    }
}

/// A release newer than this host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Release {
    pub version: String,
    /// The release page, with its notes.
    pub page: String,
    /// The file this system installs from, when the release has one.
    pub download: Option<String>,
}

/// What the panel shows: the newer release, if any.
pub(crate) static LATEST: Mutex<Option<Release>> = Mutex::new(None);

/// The version of this build, as Setup and the logs name it.
const CURRENT: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("RUSTYSHINE_COMMIT"));

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// The file of a release this system installs from.
fn installer_name() -> &'static str {
    if cfg!(windows) {
        "Rustyshine-Setup.exe"
    } else if cfg!(target_os = "macos") {
        "Rustyshine-macos-arm64.zip"
    } else {
        "Rustyshine-linux-x64.tar.gz"
    }
}

/// A release newer than `current`, from GitHub's record of the latest one.
pub(crate) fn newer(body: &[u8], current: &str) -> Result<Option<Release>> {
    let release: GithubRelease = serde_json::from_slice(body).context("Invalid release record")?;
    if release.prerelease || release.draft {
        return Ok(None);
    }
    let version = release.tag_name.trim_start_matches('v').to_owned();
    ensure!(
        release.html_url.starts_with("https://github.com/"),
        "Unexpected release page"
    );
    let download = release
        .assets
        .iter()
        .find(|asset| asset.name == installer_name())
        .map(|asset| asset.browser_download_url.clone())
        .filter(|url| url.starts_with("https://github.com/"));
    Ok(is_newer(&version, current).then_some(Release {
        version,
        page: release.html_url,
        download,
    }))
}

/// Versions compare by their numbers: `1.10.0` is newer than `1.9.2`. What follows `+`
/// (the commit of a build) does not count, so a build of a release is not older than it.
fn is_newer(candidate: &str, current: &str) -> bool {
    let numbers = |version: &str| -> Option<Vec<u64>> {
        version
            .split(['+', '-'])
            .next()?
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    };
    match (numbers(candidate), numbers(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// Ask GitHub once, through the system's curl.
pub(crate) fn check(current: &str) -> Result<Option<Release>> {
    let curl = if cfg!(windows) {
        std::path::PathBuf::from(std::env::var_os("SystemRoot").context("No SystemRoot")?)
            .join("System32")
            .join("curl.exe")
    } else {
        std::path::PathBuf::from("/usr/bin/curl")
    };
    let mut command = Command::new(curl);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--location",
            "--max-redirs",
            "3",
            "--connect-timeout",
            "10",
            "--max-time",
            "30",
            "--max-filesize",
            &LIMIT.to_string(),
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            "Rustyshine",
            "--url",
            LATEST_URL,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("Could not start curl")?;
    ensure!(
        output.status.success(),
        "The release check failed ({})",
        output.status
    );
    ensure!(
        output.stdout.len() <= LIMIT,
        "The release record is too large"
    );
    newer(&output.stdout, current)
}

/// Ask once a day while the host runs, unless the owner turned it off. Off, the last
/// answer is forgotten.
pub(crate) fn watch(enabled: impl Fn() -> bool + Send + 'static) {
    crate::platform::spawn_named("updates", move || {
        std::thread::sleep(FIRST);
        let mut failures = 0;
        loop {
            if enabled() {
                match check(CURRENT) {
                    Ok(found) => {
                        if let Some(release) = &found {
                            tracing::info!(version = %release.version, "A newer Rustyshine was released");
                        }
                        *LATEST.lock().unwrap() = found;
                        failures = 0;
                    }
                    Err(error) => {
                        failures += 1;
                        tracing::debug!(
                            "Release check failed, the next one in {:?}: {error:#}",
                            next_look(failures)
                        );
                    }
                }
            } else {
                *LATEST.lock().unwrap() = None;
                failures = 0;
            }
            std::thread::sleep(next_look(failures));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_look_is_retried_sooner_and_less_often_each_time() {
        let minutes = |failures| next_look(failures).as_secs() / 60;
        assert_eq!(next_look(0), EVERY);
        assert_eq!([1, 2, 3, 4, 5, 6].map(minutes), [15, 30, 60, 120, 240, 480]);
        assert_eq!(next_look(8), EVERY);
        assert_eq!(next_look(u32::MAX), EVERY);
    }

    fn record(tag: &str, prerelease: bool) -> Vec<u8> {
        serde_json::json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/affectman/rustyshine/releases/tag/{tag}"),
            "prerelease": prerelease,
            "draft": false,
            "body": "notes",
            "assets": [
                {"name": "Rustyshine-Setup.exe", "browser_download_url": format!("https://github.com/affectman/rustyshine/releases/download/{tag}/Rustyshine-Setup.exe")},
                {"name": "Rustyshine-macos-arm64.zip", "browser_download_url": "https://github.com/x/y.zip"},
                {"name": "Rustyshine-linux-x64.tar.gz", "browser_download_url": "https://github.com/x/y.tar.gz"},
                {"name": "manifest.json", "browser_download_url": "https://github.com/x/manifest.json"}
            ]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn a_newer_release_is_offered_with_the_file_this_system_installs_from() {
        let found = newer(&record("v1.9.0", false), "1.8.0+b768328")
            .unwrap()
            .unwrap();
        assert_eq!(found.version, "1.9.0");
        assert!(found.page.ends_with("/tag/v1.9.0"));
        if cfg!(windows) {
            assert!(
                found
                    .download
                    .unwrap()
                    .ends_with("/v1.9.0/Rustyshine-Setup.exe")
            );
        }
        // The same release, an older one, a prerelease: nothing to offer.
        assert_eq!(
            newer(&record("v1.8.0", false), "1.8.0+b768328").unwrap(),
            None
        );
        assert_eq!(newer(&record("v1.7.1", false), "1.8.0").unwrap(), None);
        assert_eq!(newer(&record("v2.0.0", true), "1.8.0").unwrap(), None);
        assert!(is_newer("1.10.0", "1.9.2") && !is_newer("1.9.2", "1.10.0"));
        assert!(!is_newer("garbage", "1.8.0"));
        // A page outside GitHub is not followed.
        let forged = String::from_utf8(record("v9.0.0", false)).unwrap().replace(
            "https://github.com/affectman/rustyshine/releases/tag",
            "https://evil.example",
        );
        assert!(newer(forged.as_bytes(), "1.8.0").is_err());
    }
}
