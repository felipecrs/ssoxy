//! Windows: the registry key that points a browser at the host manifest. The current user's SID, the
//! pipe only this user can open and the owner check a client makes are in `ssoxy-endpoint`.
pub use ssoxy_endpoint::{PipeSecurity, UserSid, check_owner};
use ssoxy_endpoint::{check, wide};
use std::{ffi::OsStr, io, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_ANY, RegDeleteKeyW,
        RegGetValueW, RegSetKeyValueW,
    },
};

fn hive(machine: bool) -> HKEY {
    if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

/// Sets the value `name` (the default value if `None`) of `HKCU\<subkey>`, or of `HKLM\<subkey>`
/// for the whole machine, creating the key if needed.
pub fn set_registry(
    machine: bool,
    subkey: &str,
    name: Option<&str>,
    value: impl AsRef<OsStr>,
) -> io::Result<()> {
    let value = wide(value);
    let name = name.map(wide);
    // SAFETY: the strings are NUL-terminated; the size is in bytes, terminator included.
    check(unsafe {
        RegSetKeyValueW(
            hive(machine),
            wide(subkey).as_ptr(),
            name.as_ref().map_or(ptr::null(), |n| n.as_ptr()),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    })
}

/// Whether `HKCU\<subkey>`, or `HKLM\<subkey>` for the whole machine, has the value `name`.
pub fn registry_has(machine: bool, subkey: &str, name: &str) -> bool {
    // SAFETY: the strings are NUL-terminated; the call reads nothing back.
    let rc = unsafe {
        RegGetValueW(
            hive(machine),
            wide(subkey).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_ANY,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    rc == ERROR_SUCCESS
}

/// Deletes `subkey`, if it is there: whether it was.
pub fn delete_registry(machine: bool, subkey: &str) -> io::Result<bool> {
    // SAFETY: the key name is NUL-terminated.
    match unsafe { RegDeleteKeyW(hive(machine), wide(subkey).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        rc => check(rc).map(|()| true),
    }
}
