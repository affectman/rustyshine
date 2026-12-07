use anyhow::{Context, Result, ensure};
use std::ffi::OsStr;
use windows::{
    Win32::Graphics::{Direct3D11::ID3D11Device, Dxgi::IDXGIDevice},
    core::Interface,
};

const NVENC_GPU_PRIORITY: &str = "RUSTYSHINE_NVENC_GPU_PRIORITY";

fn parse(value: &OsStr) -> Result<i32> {
    let priority = value
        .to_str()
        .context("GPU priority must be a number")?
        .parse::<i32>()?;
    ensure!(
        (-7..=7).contains(&priority),
        "GPU priority must be between -7 and 7"
    );
    Ok(priority)
}

/// The host setting chooses the priority; the environment variable, used by lab
/// runs, overrides it.
pub(super) fn configure(device: &ID3D11Device, chosen: Option<i8>) {
    let requested = match std::env::var_os(NVENC_GPU_PRIORITY) {
        Some(value) => parse(&value),
        None => match chosen {
            Some(priority) => Ok(i32::from(priority)),
            None => return,
        },
    };
    match requested.and_then(|priority| apply(device, priority).map(|()| priority)) {
        Ok(priority) => tracing::info!(priority, "NVENC GPU scheduler priority"),
        Err(error) => tracing::warn!(%error, "NVENC GPU scheduler priority was not changed"),
    }
}

pub(super) fn apply(device: &ID3D11Device, priority: i32) -> Result<()> {
    let dxgi: IDXGIDevice = device.cast()?;
    // SAFETY: dxgi is the live interface of the stream's Direct3D device.
    unsafe { dxgi.SetGPUThreadPriority(priority)? };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_relative_gpu_priority() {
        for priority in [-7, 0, 1, 7] {
            assert_eq!(parse(OsStr::new(&priority.to_string())).unwrap(), priority);
        }
        for invalid in ["", "normal", "-8", "8", "1073741825"] {
            assert!(parse(OsStr::new(invalid)).is_err());
        }
    }
}
