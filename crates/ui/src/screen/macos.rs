//! macOS helpers for the capture method: launch a browser window to drive and find the running
//! browser's processes. See ADR 0007.
use anyhow::{Context, Result};
use ssoxy_core::browser::mac_app;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::process::{Child, Stdio};

/// Open a blank browser window to drive (launch mode). With a `user_data_dir` it is a throwaway
/// profile clear of the real session; without one it opens the user's normal profile. The binary
/// inside the app bundle is run directly, not through `open`, so the child's PID is the browser
/// process that owns the window.
pub fn launch(kind: BrowserKind, user_data_dir: Option<&std::path::Path>) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("about:blank")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("launching {}", exe.display()))
}

/// The PIDs of running `kind` browser processes, by the path of their executable. The kernel lists
/// them fresh on every call, so a browser restarted while ssoxy runs is still found; AppKit's
/// running-application lists update only on a main run loop, which this process never runs.
pub fn browser_pids(kind: BrowserKind) -> Vec<i32> {
    let exe = format!("/{0}.app/Contents/MacOS/{0}", mac_app(kind));
    // Grow the buffer until the list fits, rather than trusting a sizing call first: sized that way,
    // the running browser was missing from the list in some runs on the hosted runner.
    let mut pids = vec![0i32; 4096];
    loop {
        let bytes = i32::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(i32::MAX);
        // SAFETY: the buffer is `bytes` long, and the call writes at most that many.
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let listed = usize::try_from(listed).unwrap_or(0);
        if listed < pids.len() {
            pids.truncate(listed);
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    pids.retain(|&pid| {
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is PROC_PIDPATHINFO_MAXSIZE long, as proc_pidpath requires.
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if usize::try_from(len).is_ok_and(|len| path[..len].ends_with(exe.as_bytes())) {
            return true;
        }
        // An update that replaces the browser's bundle on disk leaves the running browser's
        // executable path gone or pointing at the old bundle wherever it was moved (seen on the
        // hosted runner, whose Chrome updated itself mid-run). The main process is still named
        // after the app, which its helpers ("… Helper (Renderer)") are not.
        let mut name = [0u8; 64];
        // SAFETY: the buffer is `name.len()` long, and the call writes at most that many.
        let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        usize::try_from(len).is_ok_and(|len| name[..len] == *mac_app(kind).as_bytes())
    });
    pids
}

/// First existing executable for `kind` in `/Applications` or `~/Applications`.
// Ignores SSOXY_BROWSER_PATH: browser_pids finds the browser by its standard app name only.
fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    ssoxy_core::browser::installed(kind).with_context(|| {
        format!(
            "could not find {} in /Applications or ~/Applications; the screen method's launch \
                 mode needs it on disk",
            kind.name()
        )
    })
}
