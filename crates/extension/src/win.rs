//! Windows: the registry key that points a browser at the host manifest. The current user's SID, the
//! pipe only this user can open and the owner check a client makes are in `ssoxy-endpoint`.
pub use ssoxy_endpoint::{PipeSecurity, UserSid, check_owner};
use ssoxy_endpoint::{check, wide};
use std::{ffi::OsStr, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_ANY, RegDeleteKeyW,
            RegGetValueW, RegSetKeyValueW,
        },
        Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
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

/// The executable of the browser that started this host. Windows starts a host through
/// `cmd.exe /d /s /c "<host>"` unless the NativeHostsExecutablesLaunchDirectly policy says to start
/// it directly (Chromium's `launch_context_win.cc`: the policy is off by default, and a host
/// started by Brave Origin 159 here was a child of that cmd.exe), so this climbs past a `cmd.exe`.
/// `None` when Windows won't say, such as for a process of another user.
pub fn launcher_exe() -> Option<PathBuf> {
    let parents = parents()?;
    // SAFETY: takes nothing.
    let mut pid = unsafe { GetCurrentProcessId() };
    // The host, the cmd.exe, the browser.
    for _ in 0..2 {
        pid = *parents.get(&pid)?;
        let exe = image(pid)?;
        if !exe.file_name()?.eq_ignore_ascii_case("cmd.exe") {
            return Some(exe);
        }
    }
    None
}

/// Each process's parent, by ID, as of now.
fn parents() -> Option<std::collections::HashMap<u32, u32>> {
    // SAFETY: the snapshot handle is closed after the walk, and the entry's `dwSize` is set as the
    // API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut parents = std::collections::HashMap::new();
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        Some(parents)
    }
}

/// The executable `pid` runs, if Windows says.
fn image(pid: u32) -> Option<PathBuf> {
    // SAFETY: the handle is closed after the one query that uses it, into a buffer whose length
    // the call is given.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let done = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (done != 0).then(|| std::ffi::OsString::from_wide(&buf[..len as usize]).into())
    }
}
