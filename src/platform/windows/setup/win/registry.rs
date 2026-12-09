//! Registry values of the machine, and a snapshot of them to put back.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

pub(in crate::platform::windows::setup) enum Value<'a> {
    String(&'a str),
    Dword(u32),
    Raw(u32, Vec<u8>),
}
pub(in crate::platform::windows::setup) struct RegistrySnapshot<'a> {
    pub(super) key: &'a str,
    pub(super) values: Vec<(&'a str, Option<Value<'static>>)>,
}
impl<'a> RegistrySnapshot<'a> {
    pub fn read(key: &'a str, names: &[&'a str]) -> Result<Self> {
        let mut values = Vec::new();
        for &name in names {
            let mut size = 0;
            let mut kind = 0;
            let read = |bytes, size, kind| unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    wide(key).as_ptr(),
                    wide(name).as_ptr(),
                    RRF_RT_ANY | RRF_NOEXPAND,
                    kind,
                    bytes,
                    size,
                )
            };
            let result = read(null_mut(), &mut size, &mut kind);
            if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
                values.push((name, None));
                continue;
            }
            ensure!(
                result == ERROR_SUCCESS && size <= 1024 * 1024,
                "Reading registry value {name}: {result}"
            );
            let mut bytes = vec![0u8; size as usize];
            let result = read(bytes.as_mut_ptr().cast(), &mut size, &mut kind);
            ensure!(
                result == ERROR_SUCCESS,
                "Reading registry value {name}: {result}"
            );
            bytes.truncate(size as usize);
            values.push((name, Some(Value::Raw(kind, bytes))));
        }
        Ok(Self { key, values })
    }
    pub fn restore(self) -> Result<()> {
        for (name, previous) in self.values {
            match previous {
                Some(value) => set_machine_value(self.key, name, value)?,
                None => delete_value(HKEY_LOCAL_MACHINE, self.key, name)?,
            }
        }
        Ok(())
    }
}
/// Create the key under HKLM and set the value.
pub(in crate::platform::windows::setup) fn set_machine_value(
    key: &str,
    name: &str,
    value: Value,
) -> Result<()> {
    set_value(HKEY_LOCAL_MACHINE, key, name, value)
}
/// Create the key and set the value.
pub(in crate::platform::windows::setup) fn set_value(
    root: HKEY,
    key: &str,
    name: &str,
    value: Value,
) -> Result<()> {
    unsafe {
        let mut hkey: HKEY = null_mut();
        let rc = RegCreateKeyExW(
            root,
            wide(key).as_ptr(),
            0,
            null(),
            0,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        );
        ensure!(rc == 0, "Registry {key}: code {rc}");
        let (kind, data): (u32, Vec<u8>) = match value {
            Value::String(s) => (
                REG_SZ,
                wide(s).iter().flat_map(|c| c.to_le_bytes()).collect(),
            ),
            Value::Dword(d) => (REG_DWORD, d.to_le_bytes().to_vec()),
            Value::Raw(kind, bytes) => (kind, bytes),
        };
        let rc = RegSetValueExW(
            hkey,
            wide(name).as_ptr(),
            0,
            kind,
            data.as_ptr(),
            data.len() as u32,
        );
        RegCloseKey(hkey);
        ensure!(rc == 0, "Registry {key}\\{name}: code {rc}");
        Ok(())
    }
}
/// Delete a key and its values. A missing key is not an error.
pub(in crate::platform::windows::setup) fn delete_tree(root: HKEY, key: &str) -> Result<()> {
    let rc = unsafe { RegDeleteTreeW(root, wide(key).as_ptr()) };
    ensure!(
        rc == 0 || rc == ERROR_FILE_NOT_FOUND,
        "Registry {key}: code {rc}"
    );
    let rc = unsafe { RegDeleteKeyW(root, wide(key).as_ptr()) };
    ensure!(
        rc == 0 || rc == ERROR_FILE_NOT_FOUND,
        "Registry {key}: code {rc}"
    );
    Ok(())
}
/// Delete one value. A missing key or value is not an error.
pub(in crate::platform::windows::setup) fn delete_value(
    root: HKEY,
    key: &str,
    name: &str,
) -> Result<()> {
    let rc = unsafe { RegDeleteKeyValueW(root, wide(key).as_ptr(), wide(name).as_ptr()) };
    ensure!(
        rc == 0 || rc == ERROR_FILE_NOT_FOUND,
        "Registry {key}\\{name}: code {rc}"
    );
    Ok(())
}
/// The type and data of a value, or None when the key or the value is missing.
pub(in crate::platform::windows::setup) fn read_value(
    root: HKEY,
    key: &str,
    name: &str,
) -> Result<Option<(u32, Vec<u8>)>> {
    let (key, name) = (wide(key), wide(name));
    let read = |bytes, size: &mut u32, kind: &mut u32| unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_ANY | RRF_NOEXPAND,
            kind,
            bytes,
            size,
        )
    };
    let (mut size, mut kind) = (0, 0);
    let result = read(null_mut(), &mut size, &mut kind);
    if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    ensure!(
        result == ERROR_SUCCESS && size <= 64 * 1024,
        "Reading registry value: {result}"
    );
    let mut bytes = vec![0u8; size as usize];
    let result = read(bytes.as_mut_ptr().cast(), &mut size, &mut kind);
    ensure!(result == ERROR_SUCCESS, "Reading registry value: {result}");
    bytes.truncate(size as usize);
    Ok(Some((kind, bytes)))
}
/// Whether the key exists, such as the hive of a user under HKEY_USERS, which
/// Windows loads only while that user is signed in.
pub(in crate::platform::windows::setup) fn key_exists(root: HKEY, key: &str) -> Result<bool> {
    let mut hkey: HKEY = null_mut();
    let rc = unsafe { RegOpenKeyExW(root, wide(key).as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc == ERROR_SUCCESS {
        unsafe { RegCloseKey(hkey) };
        return Ok(true);
    }
    ensure!(
        matches!(rc, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND),
        "Registry {key}: code {rc}"
    );
    Ok(false)
}
