//! Updates without UAC. The owner starts a new `Rustyshine-Setup.exe`, which hands
//! its own bytes to the SYSTEM broker over `\\.\pipe\Rustyshine.Update.v2`.
//!
//! The broker is the boundary. It installs only a package that a release key it was
//! built with signed (`release-keys.txt`), and never one older than itself. Without
//! that check any program running as the owner could get SYSTEM through this pipe.
//! The pipe admits only the owner, and the client checks that the server is the
//! running broker. The package travels in memory: the broker never opens a path the
//! client names. A verified package goes to `Program Files\Rustyshine\staging`,
//! which only SYSTEM and administrators can write, and runs from there as a separate
//! SYSTEM process, because the update stops the broker itself.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::super::service::CapturePipe;
use super::{payload, win};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, Cryptography::*, *},
    Storage::FileSystem::*,
    System::{Pipes::*, Threading::*},
};

const PIPE: &str = r"\\.\pipe\Rustyshine.Update.v2";
pub(super) fn available() -> bool {
    unsafe { WaitNamedPipeW(win::wide(PIPE).as_ptr(), NMPWAIT_NOWAIT) != 0 }
}

/// The build's commit time. The broker refuses a package with an older one. build.rs
/// writes digits only; anything else stops the build rather than ordering it first. A tree
/// without git and without `RUSTYSHINE_BUILD_SERIAL` builds with 0 (see `admit`).
pub(super) const SERIAL: u64 = match u64::from_str_radix(env!("RUSTYSHINE_SERIAL"), 10) {
    Ok(serial) => serial,
    Err(_) => panic!("RUSTYSHINE_SERIAL is not a build number"),
};
const APPLY_LOCK: &str = "apply.lock";

pub(super) fn staging(install: &Path) -> PathBuf {
    install.join("staging")
}

/// The broker side: accept update requests until the service stops.
pub(super) fn serve(
    owner: &str,
    install: &Path,
    stopping: impl Fn() -> bool + Send + Sync + 'static,
) {
    let stopping: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(stopping);
    if let Ok(_lock) = lifecycle_lock(install) {
        clean_staging(&staging(install));
    }
    let mut last = String::new();
    while !stopping() {
        let result = accept(PIPE, owner, stopping.clone()).and_then(|mut file| {
            file.deadline = Instant::now() + Duration::from_secs(90);
            let staged = handle(owner, install, &mut file);
            let reply = match &staged {
                Ok(package) => json!({"receipt": format!("release-{}.json", package.id)}),
                Err(e) => {
                    tracing::warn!("Update refused: {e:#}");
                    json!({"error": format!("{e:#}")})
                }
            };
            let body = serde_json::to_vec(&reply)?;
            file.write_all(&(body.len() as u32).to_le_bytes())?;
            file.write_all(&body)?;
            file.flush()?;
            if let Ok(package) = staged {
                if let Err(error) = spawn_apply(&package.exe, &package.id, &package.lock) {
                    let mut receipt = super::Receipt {
                        path: install.join(format!("release-{}.json", package.id)),
                        data: Default::default(),
                    };
                    receipt.set("id", package.id);
                    receipt.set("status", "failed");
                    receipt.set("error", format!("{error:#}"));
                    receipt
                        .save()
                        .with_context(|| format!("{error:#}; writing launch failure receipt"))?;
                    return Err(error);
                }
                tracing::info!("Update to {} started", package.version);
            }
            Ok(())
        });
        if let Err(e) = result {
            let message = format!("{e:#}");
            if message != last && !stopping() {
                tracing::warn!("Update pipe: {message}");
                last = message;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

fn clean_staging(staging: &Path) {
    let Ok(entries) = fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|id| id.parse::<u128>().is_ok())
            && path.is_dir()
            && !win::is_reparse_point(&path)
        {
            if let Err(error) = fs::remove_file(path.join("Rustyshine-Setup.exe"))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("Staged update cleanup: {error}");
                continue;
            }
            if let Err(error) = fs::remove_dir(&path) {
                tracing::warn!(
                    "Keeping non-empty or busy staging directory {}: {error}",
                    path.display()
                );
            }
        }
    }
}

/// Deny sharing for the lifetime of this file object. An explicitly duplicated
/// standard input handle lets the broker transfer the same lock to the updater.
pub(super) fn prepare_lifecycle(install: &Path) -> Result<()> {
    win::protect_directory(install, true)?;
    let dir = staging(install);
    win::protect_directory(&dir, false)?;
    let lock = dir.join(APPLY_LOCK);
    if lock.try_exists()? {
        win::verify_entry(&lock)?;
    }
    Ok(())
}
pub(super) fn lifecycle_lock(install: &Path) -> Result<File> {
    prepare_lifecycle(install)?;
    let dir = staging(install);
    let lock = exclusive_lock(&dir)?;
    win::verify_lock(&lock, &dir.join(APPLY_LOCK))?;
    Ok(lock)
}

fn exclusive_lock(staging: &Path) -> Result<File> {
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(staging.join(APPLY_LOCK))
        .context("Install, update or uninstall already in progress")
}

pub(super) fn inherited_lock(install: &Path) -> Result<File> {
    use std::os::windows::{ffi::OsStringExt, io::AsHandle};
    let handle = std::io::stdin().as_handle().try_clone_to_owned()?;
    let mut path = vec![0u16; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            0,
        )
    } as usize;
    ensure!(
        len > 0
            && len < path.len()
            && Path::new(&std::ffi::OsString::from_wide(&path[..len]))
                == fs::canonicalize(staging(install))?.join(APPLY_LOCK),
        "Invalid inherited lifecycle lock"
    );
    Ok(File::from(handle))
}

fn accept(
    name: &str,
    owner: &str,
    stopping: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<CapturePipe<'static>> {
    unsafe {
        // Only SYSTEM and the owner may open the pipe; the signature is the real gate.
        let sddl = win::wide(format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{owner})"));
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            bail!("Pipe SDDL: {}", std::io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let pipe = CreateNamedPipeW(
            win::wide(name).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 20,
            1 << 20,
            0,
            &attributes,
        );
        LocalFree(sd);
        ensure!(
            pipe != INVALID_HANDLE_VALUE,
            "Creating the pipe: {}",
            std::io::Error::last_os_error()
        );
        let pipe = OwnedHandle::from_raw_handle(pipe);
        let mut pipe = CapturePipe::owned(
            File::from(pipe),
            Instant::now() + Duration::from_secs(86400),
            stopping,
        )?
        // `stopping` is the broker's stop event, or never true in a test.
        .woken_by(super::super::service::native::stop_wake());
        pipe.connect_server()?;
        let raw = pipe.as_raw_handle();
        let mut pid = 0;
        ensure!(
            GetNamedPipeClientProcessId(raw, &mut pid) != 0 && pid != 0,
            "Unknown update pipe client"
        );
        let user = super::super::service::native::process_user(pid)
            .map_err(|code| anyhow::anyhow!("Client user: code {code}"))?;
        ensure!(user == owner, "Only the host owner can update");
        Ok(pipe)
    }
}

struct Staged {
    id: String,
    version: String,
    exe: PathBuf,
    lock: File,
}

fn handle(owner: &str, install: &Path, pipe: &mut impl Read) -> Result<Staged> {
    receive_update(pipe, &payload::trusted_keys(), SERIAL, |bytes, version| {
        stage(owner, install, bytes, version)
    })
}

fn receive_update<T>(
    pipe: &mut impl Read,
    keys: &[Vec<u8>],
    own_serial: u64,
    launch: impl FnOnce(&[u8], &str) -> Result<T>,
) -> Result<T> {
    let mut len = [0u8; 8];
    pipe.read_exact(&mut len)?;
    let len = usize::try_from(u64::from_le_bytes(len))?;
    ensure!(
        len <= payload::LIMIT + 64 * 1024 * 1024,
        "The package is too large"
    );
    let mut bytes = Vec::new();
    pipe.take(len as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() == len, "Incomplete update package");
    let version = admit(payload::parse_file_with(&bytes, keys)?, own_serial)?
        .manifest
        .version;
    launch(&bytes, &version)
}

fn stage(owner: &str, install: &Path, bytes: &[u8], version: &str) -> Result<Staged> {
    let lock = lifecycle_lock(install)?;
    ensure!(
        fs::read_to_string(install.join("owner.sid"))?.trim() == owner,
        "The owner of the installation changed"
    );
    let staging = staging(install);
    clean_staging(&staging);
    let id = super::stamp();
    let dir = staging.join(&id);
    fs::create_dir(&dir)?;
    let exe = dir.join("Rustyshine-Setup.exe");
    fs::write(&exe, bytes)?;
    ensure!(
        payload::sha256(&fs::read(&exe)?) == payload::sha256(bytes),
        "The package changed while being written"
    );
    Ok(Staged {
        id,
        version: version.to_owned(),
        exe,
        lock,
    })
}

/// The broker installs a package only when a release key signed it, it is newer
/// than the running broker, and it carries the host.
fn admit(package: payload::Package, own_serial: u64) -> Result<payload::Package> {
    // A broker built without a number cannot tell an older release from a newer one, and
    // would let any signed package replace it, a downgrade included.
    ensure!(
        own_serial != 0,
        "This host was built without a build number and does not update without UAC. Run the setup as administrator"
    );
    ensure!(
        package.signed,
        "The package is not signed with a Rustyshine release key. Update by running the setup as administrator"
    );
    ensure!(
        package.manifest.serial > own_serial,
        "Build number {} must be higher than the installed one ({}). To reinstall, run the setup as administrator",
        package.manifest.version,
        own_serial
    );
    ensure!(
        package.entries.iter().any(|e| e.path == "rustyshine.exe"),
        "The package has no rustyshine.exe"
    );
    Ok(package)
}

fn spawn_apply(exe: &Path, id: &str, lock: &File) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let run = |flags: u32| {
        std::process::Command::new(exe)
            .args(["setup", "apply", "--id", id, "--inherited-lock"])
            .stdin(lock.try_clone()?)
            .current_dir(exe.parent().unwrap())
            .creation_flags(flags)
            .spawn()
    };
    let detached = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // The update stops the broker. Leave its job, if it has one, so SCM does not take
    // the updater down with it.
    run(detached | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| run(detached))
        .context("Starting the update")?;
    Ok(())
}

/// The client side: send this setup executable to the broker and wait for the receipt.
pub(super) fn request(install: &Path, log: &mut impl FnMut(&str)) -> Result<Value> {
    let bytes = fs::read(std::env::current_exe()?)?;
    let broker = super::super::service::native::broker_pid();
    ensure!(broker != 0, "The RustyshineConsole service is not running");
    let pipe = unsafe {
        let handle = CreateFileW(
            win::wide(PIPE).as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION | FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            let code = GetLastError();
            if code == ERROR_FILE_NOT_FOUND {
                bail!(Refused(
                    "The installed Rustyshine does not accept updates without UAC".into()
                ));
            }
            bail!("Update pipe: code {code}");
        }
        OwnedHandle::from_raw_handle(handle)
    };
    let mut server = 0;
    ensure!(
        unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server) } != 0
            && server == broker,
        "The update pipe was not opened by the Rustyshine service"
    );
    let mut file = CapturePipe::owned(
        File::from(pipe),
        Instant::now() + Duration::from_secs(90),
        Arc::new(|| false),
    )?;
    log("Handing the package to the Rustyshine service");
    file.write_all(&(bytes.len() as u64).to_le_bytes())?;
    file.write_all(&bytes)?;
    file.flush()?;
    let mut len = [0u8; 4];
    file.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= 64 * 1024, "The service reply is too long");
    let mut body = vec![0; len];
    file.read_exact(&mut body)?;
    let reply: Value = serde_json::from_slice(&body)?;
    if let Some(error) = reply["error"].as_str() {
        bail!(Refused(error.to_owned()));
    }
    let name = reply["receipt"]
        .as_str()
        .context("No receipt in the reply")?;
    ensure!(
        name.starts_with("release-") && name.ends_with(".json") && !name.contains(['/', '\\']),
        "Wrong receipt name"
    );
    let receipt = install.join(name);
    log("The service is updating Rustyshine; this takes up to a minute");
    let start = Instant::now();
    loop {
        if let Ok(text) = fs::read(&receipt)
            && let Ok(value) = serde_json::from_slice::<Value>(&text)
            && value.get("finished").is_some()
        {
            return Ok(value);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(180),
            "The service did not finish the update within 3 minutes. Receipt: {}",
            receipt.display()
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The installed host did not take the package, and nothing has changed. A host older than
/// the key of this release says so, as 1.8 does; one that predates updates without UAC does
/// not listen at all. An administrator can still install the package over it.
#[derive(Debug)]
pub(super) struct Refused(pub(super) String);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}

fn dpapi(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = if protect {
            CryptProtectData(
                &input,
                win::wide("Rustyshine release key").as_ptr(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        ensure!(ok != 0, "DPAPI: {}", std::io::Error::last_os_error());
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

/// Create a release key. The PKCS#8 key is sealed with DPAPI for the current user,
/// and the file is readable only by that user. Returns the hex public key.
pub(super) fn keygen(path: &Path) -> Result<String> {
    ensure!(
        !path.exists(),
        "The key file already exists: {}",
        path.display()
    );
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| anyhow::anyhow!("Could not create the key"))?;
    let key = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| anyhow::anyhow!("Invalid key"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(&dpapi(pkcs8.as_ref(), true)?)?;
    let (me, _) = super::current_user()?;
    win::set_security(path, &format!("D:P(A;;FA;;;{me})"))?;
    Ok(public_key(&key))
}

pub(super) fn load_key(path: &Path) -> Result<aws_lc_rs::signature::Ed25519KeyPair> {
    let pkcs8 = dpapi(&fs::read(path)?, false).context("Release key")?;
    aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| anyhow::anyhow!("Invalid release key"))
}

pub(super) fn public_key(key: &aws_lc_rs::signature::Ed25519KeyPair) -> String {
    hex::encode(aws_lc_rs::signature::KeyPair::public_key(key).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_transfer_releases_the_pipe_for_a_new_client() -> Result<()> {
        let name = format!(r"\\.\pipe\Rustyshine.Test.{}", uuid::Uuid::new_v4());
        let owner = super::super::current_user()?.0;
        let (timed_out, next) = std::sync::mpsc::channel();
        let server_name = name.clone();
        let deadline = Instant::now() + Duration::from_secs(8);
        let server = std::thread::spawn(move || -> Result<()> {
            let stopping = Arc::new(move || Instant::now() >= deadline);
            {
                let mut pipe = accept(&server_name, &owner, stopping.clone())?;
                pipe.deadline = Instant::now() + Duration::from_millis(120);
                let mut header = [0; 8];
                assert_eq!(
                    pipe.read_exact(&mut header).unwrap_err().kind(),
                    std::io::ErrorKind::TimedOut
                );
            }
            timed_out.send(())?;
            let mut pipe = accept(&server_name, &owner, stopping)?;
            let mut byte = [0];
            pipe.read_exact(&mut byte)?;
            ensure!(byte == [42], "subsequent request was lost");
            Ok(())
        });
        let connect = || -> Result<File> {
            loop {
                match File::options().read(true).write(true).open(&name) {
                    Ok(file) => return Ok(file),
                    Err(e) if Instant::now() >= deadline => return Err(e.into()),
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        let mut stalled = connect()?;
        stalled.write_all(&[1])?;
        next.recv_timeout(Duration::from_secs(5))?;
        drop(stalled);
        let mut fresh = connect()?;
        fresh.write_all(&[42])?;
        server.join().expect("pipe server panicked")?;
        Ok(())
    }

    #[test]
    fn duplicate_lock_survives_broker_handoff_and_ids_do_not_collide() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = exclusive_lock(dir.path())?;
        let child = first.try_clone()?;
        drop(first);
        assert!(exclusive_lock(dir.path()).is_err());
        drop(child);
        let _next = exclusive_lock(dir.path())?;
        let ids: std::collections::HashSet<_> = (0..1000).map(|_| super::super::stamp()).collect();
        assert_eq!(ids.len(), 1000);
        Ok(())
    }

    #[test]
    fn the_broker_admits_only_signed_current_packages_with_the_host() -> Result<()> {
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let key = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let trusted = vec![
            aws_lc_rs::signature::KeyPair::public_key(&key)
                .as_ref()
                .to_vec(),
        ];
        let build = |files: &[(&str, &[u8])], serial, signer| -> Result<Vec<u8>> {
            let data = payload::build_payload(files);
            let manifest = payload::Manifest {
                version: "test".into(),
                serial,
                payload_sha256: hex::encode(payload::sha256(&data)),
            };
            let package = payload::pack(b"host", &data, &manifest, signer)?;
            let mut wire = (package.len() as u64).to_le_bytes().to_vec();
            wire.extend_from_slice(&package);
            Ok(wire)
        };
        let host: &[(&str, &[u8])] = &[("rustyshine.exe", b"host")];
        let launches = std::cell::Cell::new(0);
        let receive = |mut wire: &[u8]| {
            receive_update(&mut wire, &trusted, 100, |_, version| {
                assert_eq!(version, "test");
                launches.set(launches.get() + 1);
                Ok(())
            })
        };
        let valid = build(host, 101, Some(&key))?;
        let mut wrong_image = valid.clone();
        wrong_image[8] ^= 1;
        for invalid in [
            wrong_image,
            valid[..valid.len() - 1].to_vec(),
            build(host, 99, Some(&key))?,
            build(host, 100, Some(&key))?,
            build(host, 101, None)?,
            build(&[("README.md", b"x")], 101, Some(&key))?,
        ] {
            assert!(receive(&invalid).is_err());
            assert_eq!(launches.get(), 0);
        }
        receive(&valid)?;
        receive(&build(host, 102, Some(&key))?)?;
        assert_eq!(launches.get(), 2);
        // A broker built without a number refuses even a signed package with one.
        let mut wire = &valid[..];
        let unnumbered = receive_update(&mut wire, &trusted, 0, |_, _| {
            launches.set(launches.get() + 1);
            Ok(())
        });
        assert!(unnumbered.is_err());
        assert_eq!(launches.get(), 2);
        Ok(())
    }

    #[test]
    fn a_dpapi_sealed_key_round_trips_for_its_user() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("release.key");
        let public = keygen(&path)?;
        assert_eq!(public.len(), 64);
        let raw = fs::read(&path)?;
        assert!(
            aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(&raw).is_err(),
            "the file holds the sealed key, not PKCS#8"
        );
        assert_eq!(public_key(&load_key(&path)?), public);
        assert!(keygen(&path).is_err(), "an existing key is never replaced");
        Ok(())
    }
}
