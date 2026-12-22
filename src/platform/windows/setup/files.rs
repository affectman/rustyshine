//! The files of an installation: writing a package, keeping a rollback copy and
//! pruning old ones.
use super::*;

pub(super) const REPLACE_TIMEOUT: Duration = Duration::from_secs(15);
/// Put a written file in the place of `dest`, which a program may still hold: `release` is
/// called before every further try, and is what may let go of it.
fn replace(
    mut staged: tempfile::TempPath,
    dest: &Path,
    timeout: Duration,
    release: impl Fn() -> Result<()>,
) -> Result<()> {
    let start = Instant::now();
    loop {
        match staged.persist(dest) {
            Ok(()) => return Ok(()),
            Err(error) if start.elapsed() < timeout => {
                staged = error.path;
                release()?;
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                return Err(error).with_context(|| format!("Replacing {}", dest.display()));
            }
        }
    }
}
pub(super) fn write_files<'a>(
    layout: &Layout,
    entries: &'a [payload::Entry],
    replaced: &mut Vec<&'a payload::Entry>,
    timeout: Duration,
    release: impl Fn() -> Result<()>,
) -> Result<()> {
    for entry in entries {
        let dest = layout.install.join(&entry.path);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        ensure!(
            !win::is_reparse_point(&dest),
            "Unexpected link: {}",
            dest.display()
        );
        let mut staged =
            tempfile::NamedTempFile::new_in(dest.parent().context("Missing payload parent")?)?;
        staged.write_all(&entry.data)?;
        staged.as_file().sync_all()?;
        replace(staged.into_temp_path(), &dest, timeout, &release)?;
        // Even a subsequent checksum/read error leaves this path changed.
        replaced.push(entry);
        ensure!(
            payload::sha256(&fs::read(&dest)?) == entry.sha256,
            "Checksum after writing: {}",
            entry.path
        );
    }
    Ok(())
}
pub(super) fn restore_files(
    layout: &Layout,
    backup: &Path,
    entries: &[&payload::Entry],
    saved: &[String],
    timeout: Duration,
    release: impl Fn() -> Result<()>,
) -> Result<()> {
    let mut errors = Vec::new();
    for entry in entries.iter().rev() {
        let dest = layout.install.join(&entry.path);
        let restored = (|| -> Result<()> {
            if saved.contains(&entry.path) {
                let src = backup.join(&entry.path);
                let mut tmp = tempfile::NamedTempFile::new_in(
                    dest.parent().context("Missing destination parent")?,
                )?;
                std::io::copy(&mut fs::File::open(&src)?, &mut tmp)?;
                tmp.as_file().sync_all()?;
                replace(tmp.into_temp_path(), &dest, timeout, &release)?;
                ensure!(
                    payload::sha256(&fs::read(&src)?) == payload::sha256(&fs::read(&dest)?),
                    "Rollback checksum mismatch"
                );
            } else if dest.try_exists()? {
                fs::remove_file(dest)?;
            }
            Ok(())
        })();
        if let Err(error) = restored {
            errors.push(format!("{}: {error:#}", entry.path));
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join(" | "));
    Ok(())
}
// A partial SCM stop has already changed availability. Before the first write
// only service state is restored. After it, the saved files are restored as well.
pub(super) fn transaction<T>(
    receipt: &mut Receipt,
    apply: impl FnOnce(&mut Option<T>, &mut Receipt) -> Result<()>,
    rollback: impl FnOnce(Option<T>) -> Result<()>,
) -> Result<()> {
    let mut snapshot = None;
    if let Err(error) = apply(&mut snapshot, receipt) {
        log(&format!("Rollback: {error:#}"));
        receipt.set("status", "rollback");
        if let Err(failure) = rollback(snapshot) {
            receipt.set("rollback_error", format!("{failure:#}"));
            return Err(error.context(format!("Rollback failed: {failure:#}")));
        }
        receipt.set("rollback", "previous version restored");
        return Err(error);
    }
    Ok(())
}
/// Old receipts tie each deletion to the exact backup and files we created.
/// Legacy, failed and unrecognized directories are preserved for recovery.
pub(super) fn prune_rollbacks(layout: &Layout, keep: &str) -> Result<()> {
    use std::collections::BTreeSet;
    for entry in fs::read_dir(&layout.install)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_prefix("rollback-"))
        else {
            continue;
        };
        let dir = entry.path();
        if id == keep
            || id.parse::<u128>().is_err()
            || !entry.file_type()?.is_dir()
            || win::is_reparse_point(&dir)
        {
            continue;
        }
        let path = layout.install.join(format!("release-{id}.json"));
        if !path.try_exists()? || win::is_reparse_point(&path) {
            continue;
        }
        let data: Value = serde_json::from_slice(&fs::read(path)?)?;
        if data["id"] != id
            || data["status"] != "installed"
            || data["backup_dir"].as_str() != dir.to_str()
        {
            continue;
        }
        let Some(files) = data["backup_files"].as_array() else {
            continue;
        };
        let mut named = BTreeSet::new();
        for file in files {
            let file = file.as_str().context("Invalid rollback manifest")?;
            ensure!(
                !file.is_empty()
                    && file.split('/').all(|part| !part.is_empty()
                        && part != "."
                        && part != ".."
                        && !part.contains(['\\', ':'])),
                "Invalid rollback manifest path"
            );
            named.insert(dir.join(file));
        }
        let mut folders = vec![dir.clone()];
        let mut found = BTreeSet::new();
        let mut index = 0;
        let mut foreign = false;
        while index < folders.len() && !foreign {
            for item in fs::read_dir(&folders[index])? {
                let item = item?;
                let path = item.path();
                if win::is_reparse_point(&path) {
                    foreign = true;
                    break;
                }
                if item.file_type()?.is_dir() && named.iter().any(|f| f.starts_with(&path)) {
                    folders.push(path);
                } else if item.file_type()?.is_file() && named.contains(&path) {
                    found.insert(path);
                } else {
                    foreign = true;
                    break;
                }
            }
            index += 1;
        }
        if foreign || named != found {
            continue;
        }
        for file in found {
            fs::remove_file(file)?;
        }
        for folder in folders.iter().rev() {
            fs::remove_dir(folder)?;
        }
    }
    Ok(())
}
