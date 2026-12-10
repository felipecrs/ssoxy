//! Windows: the current user's SID, a pipe that only this user can open, the owner check a client
//! makes before trusting a pipe, and the registry key that points a browser at the host manifest.
use std::{
    ffi::{OsStr, c_void},
    io,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE,
        LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        },
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::Packaging::Appx::GetCurrentPackageFullName,
    System::{
        Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_ANY, RegDeleteKeyW,
            RegGetValueW, RegSetKeyValueW,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn check(rc: u32) -> io::Result<()> {
    match rc {
        ERROR_SUCCESS => Ok(()),
        rc => Err(io::Error::from_raw_os_error(rc as i32)),
    }
}

/// The current user's SID, inside the `TOKEN_USER` buffer Windows filled (u64 for its alignment).
pub struct UserSid(Vec<u64>);

impl UserSid {
    pub fn current() -> io::Result<Self> {
        // SAFETY: the buffer is sized by the first call; the token handle is closed on every path.
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0;
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
            let err = io::Error::last_os_error();
            CloseHandle(token);
            if ok == 0 {
                return Err(err);
            }
            Ok(Self(buf))
        }
    }

    fn psid(&self) -> PSID {
        // SAFETY: `current` filled the buffer with a TOKEN_USER whose SID points into it.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The SID in its `S-1-5-21-...` form.
    pub fn string(&self) -> io::Result<String> {
        // SAFETY: Windows returns a NUL-terminated string that we free with LocalFree.
        unsafe {
            let mut s = ptr::null_mut();
            if ConvertSidToStringSidW(self.psid(), &mut s) == 0 {
                return Err(io::Error::last_os_error());
            }
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s.cast());
            Ok(out)
        }
    }
}

/// Security attributes that make the current user the pipe's owner and the only one allowed in.
/// The default pipe ACL also lets Everyone read.
pub struct PipeSecurity(SECURITY_ATTRIBUTES);

impl PipeSecurity {
    pub fn current_user_only() -> io::Result<Self> {
        let sid = UserSid::current()?.string()?;
        let sddl = wide(format!("O:{sid}D:P(A;;GA;;;{sid})"));
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated; `sd` is freed in Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        }))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        (&raw const self.0).cast_mut().cast()
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.0.lpSecurityDescriptor) };
    }
}

/// Fails unless the current user owns the pipe. Another user can create a pipe of the same name
/// before the host does, and must not get to answer `ssoxy run`.
pub fn check_owner(pipe: &std::fs::File) -> io::Result<()> {
    let me = UserSid::current()?;
    // SAFETY: the handle is open for the call; the descriptor holding `owner` is freed after use.
    unsafe {
        let mut owner: PSID = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        check(GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        ))?;
        let same = EqualSid(owner, me.psid()) != 0;
        LocalFree(sd);
        if !same {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the ssoxy pipe belongs to another user",
            ));
        }
    }
    Ok(())
}

fn hive(machine: bool) -> HKEY {
    if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

/// Whether this process has a package identity: a Microsoft Store (MSIX) app started it, and
/// Windows shows it a private copy of `%APPDATA%`, `%LOCALAPPDATA%` and `HKCU` (#229).
pub fn packaged() -> bool {
    let mut len = 0;
    // SAFETY: with no buffer the call only says how long one would have to be.
    let rc = unsafe { GetCurrentPackageFullName(&mut len, ptr::null_mut()) };
    rc == ERROR_INSUFFICIENT_BUFFER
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
