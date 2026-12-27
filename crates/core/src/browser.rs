//! Where each browser lives (its executable, and for the Chromium ones their user data directory and
//! internal-page scheme), and opening a page in it. In core, because every method that names a
//! browser with `--browser` opens its login page there, including the ones that never talk DevTools.
use crate::config::{Browser, BrowserKind};
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use url::Url;

/// Hidden override for tests and unusual installs: the browser's executable.
pub const BROWSER_PATH_ENV: &str = "SSOXY_BROWSER_PATH";

/// The test hook behind `--no-open`: set to a true value, ssoxy opens no login page, in the browser
/// it names, the default browser or a dedicated profile ([`open`], [`start`], and the methods'
/// `login` commands). Browsers a method drives to read the session (a screen method's window, a
/// headless DevTools browser) still start, and webtools still opens tabs in the user's browser.
pub const NO_OPEN_ENV: &str = "SSOXY_NO_OPEN";

/// Set by [`hold`]: `--no-open` on the command line.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set by a test that opens a page or starts a browser for real, in a process of its own.
#[cfg(test)]
static OPEN_FOR_REAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The browser's executable: `SSOXY_BROWSER_PATH`, else the [`installed`] one.
pub fn executable(browser: impl Into<Browser>) -> Result<PathBuf> {
    let browser = browser.into();
    if let Some(p) = std::env::var_os(BROWSER_PATH_ENV) {
        return Ok(p.into());
    }
    installed(browser).with_context(|| {
        format!(
            "{} is not installed in a standard location. Install it, or set {BROWSER_PATH_ENV} \
             to its executable.",
            browser.name()
        )
    })
}

/// The executable of a standard install of the browser: the first of its install locations that
/// holds one.
pub fn installed(browser: impl Into<Browser>) -> Option<PathBuf> {
    install_locations(browser).into_iter().find(|p| p.is_file())
}

/// Where a standard install of the browser puts its executable on this platform, in the order to
/// try them.
fn install_locations(browser: impl Into<Browser>) -> Vec<PathBuf> {
    let browser = browser.into();
    if cfg!(windows) {
        let [program_files, program_files_x86] = program_files();
        // dirs reads LocalAppData as a known folder too.
        [program_files, program_files_x86, dirs::data_local_dir()]
            .into_iter()
            .flatten()
            .map(|base| base.join(windows_exe(browser)))
            .collect()
    } else if cfg!(target_os = "macos") {
        let app = mac_app(browser);
        let exe = if browser == Browser::Firefox {
            "firefox"
        } else {
            app
        };
        let rel = format!("{app}.app/Contents/MacOS/{exe}");
        [
            Some(PathBuf::from("/Applications")),
            dirs::home_dir().map(|h| h.join("Applications")),
        ]
        .into_iter()
        .flatten()
        .map(|base| base.join(&rel))
        .collect()
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        crate::shim::path_dirs(&path)
            .flat_map(|d| linux_launchers(browser).iter().map(move |n| d.join(n)))
            .collect()
    }
}

/// Program Files and Program Files (x86). Known folders rather than the variables that name them:
/// an MCP host may pass on only part of the environment, and mcpproxy drops `ProgramFiles(x86)`,
/// where Edge installs.
#[cfg(windows)]
pub fn program_files() -> [Option<PathBuf>; 2] {
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86};
    [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86].map(|id| known_folder(&id))
}

/// A Windows known folder, such as `FOLDERID_ProgramFiles`.
#[cfg(windows)]
pub(crate) fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: on success Windows hands over a NUL-terminated string, copied once and then freed the
    // way it was allocated.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let dir = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Some(dir.into())
    }
}

#[cfg(not(windows))]
pub fn program_files() -> [Option<PathBuf>; 2] {
    [None, None]
}

/// The browser's executable on Windows, under Program Files or `%LOCALAPPDATA%`.
pub fn windows_exe(browser: impl Into<Browser>) -> &'static str {
    let Browser::Chromium(browser) = browser.into() else {
        return r"Mozilla Firefox\firefox.exe";
    };
    match browser {
        BrowserKind::Chrome => r"Google\Chrome\Application\chrome.exe",
        BrowserKind::Edge => r"Microsoft\Edge\Application\msedge.exe",
        BrowserKind::Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
        BrowserKind::BraveOrigin => r"BraveSoftware\Brave-Origin\Application\brave.exe",
        BrowserKind::Chromium => r"Chromium\Application\chrome.exe",
        BrowserKind::Vivaldi => r"Vivaldi\Application\vivaldi.exe",
    }
}

/// The browser's app bundle name on macOS, as installed in `/Applications`.
pub fn mac_app(browser: impl Into<Browser>) -> &'static str {
    let Browser::Chromium(browser) = browser.into() else {
        return "Firefox";
    };
    match browser {
        BrowserKind::Chrome => "Google Chrome",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave Browser",
        BrowserKind::BraveOrigin => "Brave Origin",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}

/// The browser's launchers on `PATH` on Linux. Each is a script that `exec`s the browser, so the
/// PID of a child started through one is the browser's.
pub fn linux_launchers(browser: impl Into<Browser>) -> &'static [&'static str] {
    let Browser::Chromium(browser) = browser.into() else {
        return &["firefox", "firefox-esr"];
    };
    match browser {
        BrowserKind::Chrome => &["google-chrome", "google-chrome-stable"],
        BrowserKind::Edge => &["microsoft-edge", "microsoft-edge-stable"],
        BrowserKind::Brave => &["brave-browser", "brave-browser-stable", "brave"],
        BrowserKind::BraveOrigin => &["brave-origin", "brave-origin-stable"],
        BrowserKind::Chromium => &["chromium", "chromium-browser"],
        BrowserKind::Vivaldi => &["vivaldi", "vivaldi-stable"],
    }
}

/// The browser's user data directory: the one its `UserDataDir` policy sets, else the default.
/// `None` when this user has no data directory.
pub fn default_user_data_dir(browser: BrowserKind) -> Option<PathBuf> {
    crate::policy::user_data_dir(browser).or_else(|| vendor_user_data_dir(browser))
}

/// Where the browser keeps its profiles when no policy moves them.
fn vendor_user_data_dir(browser: BrowserKind) -> Option<PathBuf> {
    use BrowserKind::*;
    let (base, rel) = if cfg!(windows) {
        let rel = match browser {
            Chrome => r"Google\Chrome\User Data",
            Edge => r"Microsoft\Edge\User Data",
            Brave => r"BraveSoftware\Brave-Browser\User Data",
            BraveOrigin => r"BraveSoftware\Brave-Origin\User Data",
            Chromium => r"Chromium\User Data",
            Vivaldi => r"Vivaldi\User Data",
        };
        (dirs::data_local_dir(), rel)
    } else if cfg!(target_os = "macos") {
        let rel = match browser {
            Chrome => "Google/Chrome",
            Edge => "Microsoft Edge",
            Brave => "BraveSoftware/Brave-Browser",
            BraveOrigin => "BraveSoftware/Brave-Origin",
            Chromium => "Chromium",
            Vivaldi => "Vivaldi",
        };
        (dirs::data_dir(), rel)
    } else {
        let rel = match browser {
            Chrome => "google-chrome",
            Edge => "microsoft-edge",
            Brave => "BraveSoftware/Brave-Browser",
            BraveOrigin => "BraveSoftware/Brave-Origin",
            Chromium => "chromium",
            Vivaldi => "vivaldi",
        };
        (dirs::config_dir(), rel)
    };
    Some(base?.join(rel))
}

/// Whether the browser executable at `path` is the standalone Brave Origin's. Its `brave.exe` and
/// `brave` are named as Brave's are, so only where it is installed tells them apart, in the layout
/// of each OS and no other (docs/adr/0083), with `-Beta` and the other channels after the name:
/// - Windows: `...\Brave-Origin\Application\brave.exe`, the folder two above the executable.
/// - Linux: `/opt/brave.com/brave-origin/brave` and the AUR's `/opt/brave-origin-bin/brave`, the
///   executable's own folder.
/// - macOS: a `Brave Origin.app` bundle anywhere in the path.
///
/// The rule is applied to any path string whatever the OS: no real install has the shape of another
/// OS's, so it does no harm.
pub fn is_brave_origin(path: &str) -> bool {
    let named = |dir: &str, name: &str| dir.to_ascii_lowercase().starts_with(name);
    let mut up = path.rsplit(['/', '\\']).skip(1);
    let (parent, grandparent) = (up.next().unwrap_or(""), up.next().unwrap_or(""));
    let windows = parent.eq_ignore_ascii_case("Application") && named(grandparent, "brave-origin");
    let linux = named(parent, "brave-origin");
    let mac = path
        .rsplit(['/', '\\'])
        .any(|dir| named(dir, "brave origin") && dir.to_ascii_lowercase().ends_with(".app"));
    windows || linux || mac
}

/// The scheme of the browser's internal pages, as in `edge://inspect`.
pub fn scheme(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Edge => "edge",
        BrowserKind::Brave | BrowserKind::BraveOrigin => "brave",
        BrowserKind::Vivaldi => "vivaldi",
        BrowserKind::Chrome | BrowserKind::Chromium => "chrome",
    }
}

/// Opens `url` in `browser` rather than the system's default browser: the session ssoxy reads lives
/// in that browser, so logging in anywhere else would not fix it. `profile` is the
/// `--user-data-dir` to open it on, if not the browser's default. A browser that is already
/// running opens a tab in its window. Falls back to the default browser when `browser` is not where
/// ssoxy looks for it or does not start (a stale `SSOXY_BROWSER_PATH`), and says so on stderr when
/// that fails too.
pub fn open(browser: impl Into<Browser>, url: &Url, profile: Option<&Path>) {
    let mut args = Vec::new();
    if let Some(dir) = profile {
        let mut arg = OsString::from("--user-data-dir=");
        // Absolute: on Windows the browser starts in Explorer's working directory, not ssoxy's.
        arg.push(std::path::absolute(dir).as_deref().unwrap_or(dir));
        args.push(arg);
    }
    args.push(url.as_str().into());
    if executable(browser)
        .and_then(|exe| start(&exe, &args))
        .is_err()
        && let Err(e) = open_default(url)
    {
        eprintln!("ssoxy: could not open {url} ({e}); open it in your browser yourself");
    }
}

/// Starts the browser at `exe` with `args` so that it outlives ssoxy: it is the one the user logs
/// in with, and a host that stops ssoxy must not close it under them. On Windows it gets
/// Explorer's working directory, so a path in `args` must be absolute. However it is started, it
/// holds no handle of ssoxy's, so it keeps none of a caller's pipes open. Starts nothing while
/// [`no_open`]: under [`NO_OPEN_ENV`], or after [`hold`].
pub fn start(exe: &Path, args: &[OsString]) -> Result<()> {
    if no_open() {
        return Ok(());
    }
    // On Windows Explorer starts it, outside the job an MCP host may run ssoxy in: mcpproxy's job
    // kills everything in it once ssoxy exits, and lets nothing break away. Only an .exe that is
    // there: Explorer would open a console window for a script (a test's stand-in browser), and an
    // error dialog for a missing file. Absolute, as Explorer may look for a relative one elsewhere.
    #[cfg(windows)]
    if exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && exe.is_file()
        && std::path::absolute(exe)
            .is_ok_and(|exe| shell::execute(exe.as_os_str(), &shell::command_line(args)))
    {
        return Ok(());
    }
    let mut cmd = Command::new(exe);
    // Silence the browser's stdio: on Linux a hand-off to an already-running Chrome prints
    // "Opening in existing browser session.", which would otherwise land in the wrapped
    // command's stdout, i.e. an MCP server's JSON-RPC channel. open::that nulls it too.
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Nulled stdio still hands Windows's child every inheritable handle.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::inherit_handles(&mut cmd, false);
    // A process group of its own, so a host that stops ssoxy by signalling its group does not
    // close the browser.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn()?;
    // Reaped on a thread of its own: the launcher exits once it hands the URL to the running
    // browser, or runs as the browser it started until the user quits it.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Opens `url` in the system's default browser: through Explorer on Windows, as [`start`] does.
pub fn open_default(url: &Url) -> std::io::Result<()> {
    if no_open() {
        return Ok(());
    }
    #[cfg(windows)]
    if shell::execute(url.as_str().as_ref(), &[]) {
        return Ok(());
    }
    open::that_detached(url.as_str())
}

/// From now on this process opens no login page, as under [`NO_OPEN_ENV`]: `--no-open` was given.
pub fn hold() {
    HELD.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether ssoxy opens no login page: after [`hold`], under [`NO_OPEN_ENV`] read with the parser
/// `--no-open` reads it with, and always in core's own tests.
pub fn no_open() -> bool {
    #[cfg(test)]
    {
        !OPEN_FOR_REAL.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        no_open_when(&HELD, no_open_env)
    }
}

/// [`no_open`], with what it reads given: `--no-open` alone is enough, whatever the environment says.
fn no_open_when(held: &std::sync::atomic::AtomicBool, env: impl Fn() -> bool) -> bool {
    held.load(std::sync::atomic::Ordering::SeqCst) || env()
}

/// Whether [`NO_OPEN_ENV`] is set, read with the parser `--no-open` reads it with. It also keeps the
/// overlay window from opening ([`crate::overlay`]), which AGENTS.md says no test or agent may do.
#[cfg_attr(test, expect(dead_code))]
pub(crate) fn no_open_env() -> bool {
    use clap::builder::TypedValueParser;
    std::env::var_os(NO_OPEN_ENV).is_some_and(|v| {
        no_open_parser()
            .parse_ref(&clap::Command::new("ssoxy"), None, &v)
            .unwrap_or(false)
    })
}

/// How `--no-open` and [`NO_OPEN_ENV`] read a value.
pub(crate) fn no_open_parser() -> clap::builder::FalseyValueParser {
    clap::builder::FalseyValueParser::new()
}

/// Whether process `pid` runs as this process's user, in any session.
#[cfg(windows)]
pub(crate) use shell::same_user;

/// Whether process `pid` is running, as this process's user.
pub fn running_as_us(pid: u32) -> bool {
    #[cfg(windows)]
    {
        shell::running_as_us(pid)
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 sends nothing; it only checks that `pid` exists and is ours.
        libc::pid_t::try_from(pid).is_ok_and(|p| unsafe { libc::kill(p, 0) } == 0)
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

/// When process `pid` started, to tell it from another that was given the same id later. `None`
/// when it can't be told: the process is gone, or isn't this user's to ask about. On Unix it asks
/// `ps -o etime=`, which POSIX defines (`[[dd-]hh:]mm:ss` since the start), so it is good to the
/// second.
pub fn process_started(pid: u32) -> Option<jiff::Timestamp> {
    #[cfg(windows)]
    {
        shell::started(pid)
    }
    #[cfg(unix)]
    {
        // Not from the current directory, as a relative `PATH` entry would have it. No fixed
        // path: NixOS has no /bin/ps.
        let ps = crate::shim::find_program("ps", &std::env::var_os("PATH")?)?;
        let out = std::process::Command::new(ps)
            .args(["-o", "etime=", "-p", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        let seconds = parse_etime(&String::from_utf8_lossy(&out.stdout))?;
        let seconds = i64::try_from(seconds).ok()?;
        jiff::Timestamp::now()
            .checked_sub(jiff::SignedDuration::from_secs(seconds))
            .ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        None
    }
}

/// The seconds in `ps`'s `etime` (`[[dd-]hh:]mm:ss`).
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_etime(text: &str) -> Option<u64> {
    let text = text.trim();
    let (days, rest) = match text.split_once('-') {
        Some((d, rest)) => (d.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let parts: Vec<u64> = rest
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [h, m, s] = match parts.as_slice() {
        [m, s] => [0, *m, *s],
        [h, m, s] => [*h, *m, *s],
        _ => return None,
    };
    Some(((days * 24 + h) * 60 + m) * 60 + s)
}

/// Starting a program through Explorer.
#[cfg(windows)]
mod shell {
    use std::ffi::{OsStr, OsString};
    use std::mem::ManuallyDrop;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;
    use windows::Win32::Foundation::{E_ACCESSDENIED, HANDLE, HWND, S_OK};
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenSessionId, TokenUser,
    };
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VariantClear};
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    use windows::core::{BSTR, Interface, Owned, Result};

    /// Runs `file` with the command line `args` through Explorer's own ShellExecute, so that
    /// Explorer starts it: outside any job ssoxy is in, with none of ssoxy's stdio, unelevated and
    /// on the user's desktop, with Explorer's working directory and environment. False
    /// where Explorer is not this user's shell in this session (SSH, a service, `runas`): COM would
    /// still reach the interactive user's, and the program would start there.
    pub fn execute(file: &OsStr, args: &[u16]) -> bool {
        // SAFETY: takes nothing.
        if !ours(unsafe { GetShellWindow() }) {
            return false;
        }
        let wide = |s: &OsStr| s.encode_wide().collect::<Vec<u16>>();
        let (file, args) = (wide(file), args.to_vec());
        let (done, outcome) = channel();
        // On a thread of its own, whose COM apartment cannot clash with the caller's.
        std::thread::spawn(move || {
            // SAFETY: COM stays initialized on this thread until every object is released.
            if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
                return;
            }
            let started = desktop_shell().and_then(|shell| {
                let mut vargs = string(&args);
                // Left empty, the show command is SW_SHOWNORMAL, as in Microsoft's sample.
                let none = VARIANT::default();
                // SAFETY: VariantClear frees the string the VARIANT took over.
                unsafe {
                    let file = BSTR::from_wide(&file);
                    let started = shell.ShellExecute(&file, &vargs, &none, &none, &none);
                    let _ = VariantClear(&mut vargs);
                    started
                }
            });
            // Only the code: an error may hold COM error info, released before COM goes.
            let started = started.map_or_else(|e| e.code(), |()| S_OK);
            // SAFETY: pairs the CoInitializeEx above.
            unsafe { CoUninitialize() };
            let _ = done.send(started);
        });
        // A hung Explorer must not hang ssoxy, which may be waiting to serve.
        match outcome.recv_timeout(Duration::from_secs(5)) {
            Ok(started) => started.is_ok(),
            // Explorer may yet start it: starting it another way could open it twice.
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => false,
        }
    }

    /// A VARIANT holding the string `s`, to free with VariantClear.
    fn string(s: &[u16]) -> VARIANT {
        let mut v = VARIANT::default();
        // SAFETY: the type tag matches the field set.
        unsafe {
            let a = &mut *v.Anonymous.Anonymous;
            a.vt = VT_BSTR;
            a.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from_wide(s));
        }
        v
    }

    /// Whether `window` belongs to a process of this process's user, in its session.
    pub(super) fn ours(window: HWND) -> bool {
        let mut pid = 0;
        // SAFETY: GetWindowThreadProcessId only writes `pid`, and Owned closes the handle.
        unsafe {
            if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 {
                return false;
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let process = Owned::new(process);
            identity(*process).is_some_and(|it| identity(GetCurrentProcess()) == Some(it))
        }
    }

    /// [`same_user`], for a process that hasn't exited: one that has can still be opened while
    /// another handle to it stays open.
    pub(super) fn running_as_us(pid: u32) -> bool {
        // GetExitCodeProcess's code for a process that is still running.
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: Owned closes the handle, and GetExitCodeProcess only writes `code`.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let process = Owned::new(process);
            let mut code = 0;
            let user = |p| identity(p).map(|(sid, _)| sid);
            GetExitCodeProcess(*process, &mut code).is_ok()
                && code == STILL_ACTIVE
                && user(*process).is_some_and(|it| user(GetCurrentProcess()) == Some(it))
        }
    }

    /// When the process began, from the time Windows keeps for it.
    pub(super) fn started(pid: u32) -> Option<jiff::Timestamp> {
        use windows::Win32::System::Threading::GetProcessTimes;
        // SAFETY: Owned closes the handle, and GetProcessTimes only writes the four times.
        unsafe {
            let process =
                Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
            let (mut created, mut exited, mut kernel, mut user) = Default::default();
            GetProcessTimes(*process, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
            // 100 ns ticks since 1601-01-01, where the Unix epoch is 11,644,473,600 s later.
            let ticks =
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            let since_unix = ticks.checked_sub(116_444_736_000_000_000)?;
            jiff::Timestamp::from_nanosecond(i128::from(since_unix) * 100).ok()
        }
    }

    pub(crate) fn same_user(pid: u32) -> bool {
        // SAFETY: Owned closes the handle.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let process = Owned::new(process);
            let user = |p| identity(p).map(|(sid, _)| sid);
            user(*process).is_some_and(|it| user(GetCurrentProcess()) == Some(it))
        }
    }

    /// The user SID and the session of `process`'s token.
    fn identity(process: HANDLE) -> Option<(Vec<u8>, u32)> {
        let (mut token, mut len, mut session) = (HANDLE::default(), 0, 0u32);
        // SAFETY: Owned closes the token. The TokenUser buffer is sized by the first call and
        // aligned for TOKEN_USER, and the SID inside it is copied out before it goes.
        unsafe {
            OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
            let token = Owned::new(token);
            let _ = GetTokenInformation(*token, TokenUser, None, 0, &mut len);
            let mut user = vec![0u64; (len as usize).div_ceil(8)];
            let buf = Some(user.as_mut_ptr().cast());
            GetTokenInformation(*token, TokenUser, buf, len, &mut len).ok()?;
            let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let sid = std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize);
            let buf = Some((&raw mut session).cast());
            GetTokenInformation(*token, TokenSessionId, buf, 4, &mut len).ok()?;
            Some((sid.to_vec(), session))
        }
    }

    /// The ShellExecute of the desktop window that Explorer runs, found as
    /// <https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643> shows. Needs COM.
    fn desktop_shell() -> Result<IShellDispatch2> {
        let any = VARIANT::default(); // SWC_DESKTOP finds the desktop whatever the location
        let mut hwnd = 0;
        // SAFETY: COM calls on the interfaces Windows hands back; `any` and `hwnd` outlive the
        // call that reads them.
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let desktop =
                windows.FindWindowSW(&any, &any, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
            // The Explorer that owns the shell window [`execute`] checked, not another's.
            if hwnd as isize != GetShellWindow().0 as isize {
                return Err(E_ACCESSDENIED.into());
            }
            let browser: IShellBrowser = desktop
                .cast::<IServiceProvider>()?
                .QueryService(&SID_STopLevelBrowser)?;
            let view = browser.QueryActiveShellView()?;
            view.GetItemObject::<IDispatch>(SVGIO_BACKGROUND)?
                .cast::<IShellFolderViewDual>()?
                .Application()?
                .cast()
        }
    }

    /// `args` as one command line that CommandLineToArgvW, which browsers parse theirs with,
    /// splits back into the same arguments: Explorer takes them as one string.
    pub fn command_line(args: &[OsString]) -> Vec<u16> {
        let [space, tab, quote, backslash] = b" \t\"\\".map(u16::from);
        let mut line = Vec::new();
        for arg in args {
            if !line.is_empty() {
                line.push(space);
            }
            let arg: Vec<u16> = arg.encode_wide().collect();
            if !arg.is_empty() && !arg.iter().any(|c| [space, tab, quote].contains(c)) {
                line.extend(arg);
                continue;
            }
            // Backslashes are literal except before a quote, so double those, and escape quotes.
            line.push(quote);
            let mut backslashes = 0;
            for c in arg {
                if c == quote {
                    line.extend(std::iter::repeat_n(backslash, backslashes + 1));
                }
                backslashes = if c == backslash { backslashes + 1 } else { 0 };
                line.push(c);
            }
            line.extend(std::iter::repeat_n(backslash, backslashes));
            line.push(quote);
        }
        line
    }
}

#[cfg(test)]
mod origin_tests {
    use super::is_brave_origin;

    #[test]
    fn brave_origin_is_told_from_brave_by_where_it_is_installed() {
        for origin in [
            r"C:\Program Files\BraveSoftware\Brave-Origin\Application\brave.exe",
            r"C:\Users\me\AppData\Local\BraveSoftware\Brave-Origin-Beta\Application\brave.exe",
            "/opt/brave.com/brave-origin/brave",
            "/opt/brave.com/brave-origin-nightly/brave",
            "/opt/brave-origin-bin/brave",
            "/Applications/Brave Origin.app/Contents/MacOS/Brave Origin",
            "/Users/me/Applications/brave origin nightly.app/Contents/MacOS/Brave Origin Nightly",
            "/Applications/Brave Origin Beta.app/Contents/MacOS/Brave Origin Beta",
        ] {
            assert!(is_brave_origin(origin), "{origin}");
        }
        for brave in [
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
            r"C:\Users\me\AppData\Local\BraveSoftware\Brave-Browser-Beta\Application\brave.exe",
            "/opt/brave.com/brave/brave",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            // A folder above the install is the user's own business, wherever it is.
            r"C:\brave-origin-notes\tools\Brave\Application\x\brave.exe",
            r"D:\brave-origin-old\Brave-Browser\Application\brave.exe",
            "/home/me/brave-origin/tools/brave/brave",
            "/home/me/brave-origin/brave-browser/brave",
            "/Users/me/brave-origin/Brave Browser.app/Contents/MacOS/Brave Browser",
            r"C:\Brave-Origin\Other\brave.exe",
            "brave.exe",
            "",
        ] {
            assert!(!is_brave_origin(brave), "{brave}");
        }
    }
}

#[cfg(test)]
mod running_tests {
    #[test]
    fn a_process_knows_when_it_started() {
        let started = super::process_started(std::process::id()).expect("this process");
        let age = jiff::Timestamp::now().duration_since(started).as_secs();
        assert!((0..86_400).contains(&age), "{started}");
        assert!(super::process_started(0).is_none() || cfg!(unix));
    }

    #[test]
    fn etime_is_read_in_every_form_ps_prints_it() {
        assert_eq!(super::parse_etime("  05:07\n"), Some(307));
        assert_eq!(super::parse_etime("01:02:03"), Some(3723));
        assert_eq!(
            super::parse_etime("2-03:04:05"),
            Some(2 * 86_400 + 3 * 3600 + 4 * 60 + 5)
        );
        assert_eq!(super::parse_etime(""), None);
        assert_eq!(super::parse_etime("abc"), None);
    }

    #[test]
    fn a_process_that_exited_is_not_running() {
        assert!(super::running_as_us(std::process::id()));
        let mut gone = match cfg!(windows) {
            true => std::process::Command::new("cmd")
                .args(["/c", "exit"])
                .spawn(),
            false => std::process::Command::new("true").spawn(),
        }
        .unwrap();
        gone.wait().unwrap();
        // `gone` still holds its handle on Windows: the process can be opened, but it exited.
        assert!(!super::running_as_us(gone.id()));
    }
}

#[cfg(test)]
mod no_open_tests {
    #[test]
    fn no_open_alone_keeps_the_windows_off_whatever_the_environment_says() {
        use std::sync::atomic::AtomicBool;
        let flag = AtomicBool::new(false);
        assert!(!super::no_open_when(&flag, || false));
        assert!(super::no_open_when(&flag, || true));
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(super::no_open_when(&flag, || false), "--no-open alone");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Output;
    use std::time::Duration;
    use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    use windows::core::PCWSTR;

    /// This test binary, set to run only this module's test `name`, ignored or not: for checks that
    /// need an environment or a job of their own.
    fn this_test(name: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        let name = format!("browser::tests::{name}");
        cmd.args(["--exact", &name, "--include-ignored", "--nocapture"]);
        cmd
    }

    /// `out` is a passing run of one test: a renamed test must not pass unrun.
    fn assert_ran(out: &Output) {
        let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains(" 1 passed"), "{text}");
    }

    #[test]
    fn the_command_line_splits_back_into_the_arguments() {
        let args = [
            r"--user-data-dir=C:\Users\Jane Doe\profile",
            r"C:\with space\",
            r#"a"b\"c\\"#,
            "",
            "https://app.test/login?next=%2F&x=1",
        ]
        .map(OsString::from);
        let mut line: Vec<u16> = "ssoxy ".encode_utf16().collect();
        line.extend(shell::command_line(&args));
        line.push(0);
        let mut n = 0;
        // SAFETY: `line` is NUL-terminated, and the array Windows returns is read within its
        // length, then freed with LocalFree as documented.
        let got: Vec<OsString> = unsafe {
            let argv = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut n);
            let got = (1..n as usize)
                .map(|i| OsString::from_wide((*argv.add(i)).as_wide()))
                .collect();
            LocalFree(Some(HLOCAL(argv.cast())));
            got
        };
        assert_eq!(got, args);
    }

    /// mcpproxy passes `ProgramFiles` and `LOCALAPPDATA` on to a server, but not
    /// `ProgramFiles(x86)`, where Edge installs. Without any of them ssoxy looks in the same
    /// places.
    #[test]
    fn install_locations_do_not_need_the_environment() {
        const EXPECTED: &str = "SSOXY_TEST_EXPECTED_LOCATIONS";
        let edge = BrowserKind::Edge;
        if let Some(expected) = std::env::var_os(EXPECTED) {
            let found = std::env::join_paths(install_locations(edge)).unwrap();
            assert_eq!(found, expected);
            return;
        }
        let vars = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"];
        let from_env =
            vars.map(|v| PathBuf::from(std::env::var_os(v).unwrap()).join(windows_exe(edge)));
        let mut cmd = this_test("install_locations_do_not_need_the_environment");
        cmd.env(EXPECTED, std::env::join_paths(from_env).unwrap());
        for var in vars {
            cmd.env_remove(var);
        }
        assert_ran(&cmd.output().unwrap());
    }

    /// Over SSH or in a service there is no shell window, so ssoxy starts the browser itself
    /// rather than have COM find the interactive user's Explorer.
    #[test]
    fn no_shell_window_is_not_ours() {
        assert!(!shell::ours(windows::Win32::Foundation::HWND::default()));
    }

    /// A job like the one mcpproxy runs each server in: closing it kills everything in it, and
    /// nothing may break away.
    fn mcpproxy_job() -> OwnedHandle {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` outlives the call that reads it, with its size passed alongside, and
        // the new handle is handed straight to an OwnedHandle.
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).unwrap();
            let job = OwnedHandle::from_raw_handle(job.0);
            SetInformationJobObject(
                HANDLE(job.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
            .unwrap();
            job
        }
    }

    /// A headless browser on a throwaway `profile` that opens `url`, then quits once the page
    /// loads, or after 15 s if it never does.
    fn headless(profile: &Path, url: &str) -> Vec<OsString> {
        let mut dir = OsString::from("--user-data-dir=");
        dir.push(profile);
        let args = ["--headless", "--dump-dom", "--timeout=15000"].map(OsString::from);
        [&args[..], &[dir, url.into()]].concat()
    }

    /// Runs this module's test `name` inside a job like mcpproxy's, where it opens the page `page`
    /// serves in a browser and exits. Then closes the job and says whether that browser is still
    /// alive: the connection its request came on is still open. The page answers last, so the
    /// browser quits.
    fn browser_outlives_the_job(name: &str, page: TcpListener, env: &[(&str, &OsStr)]) -> bool {
        let mut ssoxy = this_test(name)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let job = mcpproxy_job();
        // SAFETY: both handles are live: `job` owns one, `ssoxy` the other.
        unsafe {
            AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(ssoxy.as_raw_handle()))
        }
        .unwrap();
        ssoxy.stdin.take().unwrap().write_all(b"\n").unwrap();
        assert_ran(&ssoxy.wait_with_output().unwrap());

        // The browser may also open a spare connection that never carries a request, and close
        // it whenever it likes, so watch the one the request comes on.
        page.set_nonblocking(true).unwrap();
        let started = std::time::Instant::now();
        let mut conns = Vec::new();
        let mut request = loop {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no request came"
            );
            if let Ok((conn, _)) = page.accept() {
                conn.set_nonblocking(true).unwrap();
                conns.push(conn);
            }
            if let Some(i) = conns
                .iter()
                .position(|c| c.peek(&mut [0]).is_ok_and(|n| n > 0))
            {
                break conns.swap_remove(i);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        drop(job); // kills whatever is still in it
        std::thread::sleep(Duration::from_secs(2));
        let alive = loop {
            match request.read(&mut [0; 1024]) {
                Ok(0) => break false,
                Ok(_) => continue, // the request
                Err(e) => break e.kind() == ErrorKind::WouldBlock,
            }
        };
        request.set_nonblocking(false).unwrap();
        let _ =
            request.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        alive
    }

    /// In the job, once the parent has put this process there.
    fn wait_for_the_job() {
        std::io::stdin().read_line(&mut String::new()).unwrap();
    }

    /// A browser ssoxy starts must outlive the job its host runs it in: the user logs in there.
    #[test]
    #[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
    fn a_browser_it_starts_outlives_the_job_ssoxy_runs_in() {
        const URL: &str = "SSOXY_TEST_LOGIN_URL";
        const PROFILE: &str = "SSOXY_TEST_PROFILE";
        if let (Some(url), Some(profile)) = (std::env::var_os(URL), std::env::var_os(PROFILE)) {
            // Start the browser and exit, as a logged-out `ssoxy mcp` does.
            wait_for_the_job();
            super::OPEN_FOR_REAL.store(true, std::sync::atomic::Ordering::SeqCst);
            let args = headless(Path::new(&profile), url.to_str().unwrap());
            start(&executable(BrowserKind::Chrome).unwrap(), &args).unwrap();
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let page = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = OsString::from(format!("http://{}/", page.local_addr().unwrap()));
        let env = [
            (URL, url.as_os_str()),
            (PROFILE, profile.path().as_os_str()),
        ];
        let name = "a_browser_it_starts_outlives_the_job_ssoxy_runs_in";
        assert!(
            browser_outlives_the_job(name, page, &env),
            "the browser died with the job"
        );
    }

    /// Core's default [`CookieSource::open_login`] opens the login page with whatever Windows opens
    /// its URL with, and that must outlive the job too. A `file:` URL of a shortcut to a headless
    /// browser stands in for the page: Windows opens it the same way, and no window shows.
    #[test]
    #[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
    fn what_the_default_login_opens_outlives_the_job_ssoxy_runs_in() {
        use crate::cookie::{CookieSource, Found};
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            IPersistFile,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::{HSTRING, Interface};
        const URL: &str = "SSOXY_TEST_LOGIN_URL";
        if let Some(url) = std::env::var_os(URL) {
            struct NoSession;
            impl CookieSource for NoSession {
                fn load(&self, _: &Url) -> Result<Found> {
                    unreachable!()
                }
            }
            wait_for_the_job();
            super::OPEN_FOR_REAL.store(true, std::sync::atomic::Ordering::SeqCst);
            NoSession.open_login(&Url::parse(url.to_str().unwrap()).unwrap());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let page = TcpListener::bind("127.0.0.1:0").unwrap();
        let page_url = format!("http://{}/", page.local_addr().unwrap());
        let mut args = shell::command_line(&headless(&dir.path().join("profile"), &page_url));
        args.push(0);
        let lnk = dir.path().join("browser.lnk");
        // SAFETY: COM calls on this test's own thread, with `args` NUL-terminated.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(
                executable(BrowserKind::Chrome).unwrap().as_path(),
            ))
            .unwrap();
            link.SetArguments(PCWSTR(args.as_ptr())).unwrap();
            let file = link.cast::<IPersistFile>().unwrap();
            file.Save(&HSTRING::from(lnk.as_path()), true).unwrap();
        }

        let name = "what_the_default_login_opens_outlives_the_job_ssoxy_runs_in";
        let url = OsString::from(Url::from_file_path(&lnk).unwrap().as_str());
        assert!(
            browser_outlives_the_job(name, page, &[(URL, &url)]),
            "the browser died with the job"
        );
    }
}
