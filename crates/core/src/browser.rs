//! Where each Chromium browser lives (its executable, user data directory and internal-page
//! scheme), and opening a page in it. In core, because every method that names a browser with
//! `--browser` opens its login page there, including the ones that never talk DevTools.
use crate::config::BrowserKind;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use url::Url;

/// Hidden override for tests and unusual installs: the browser's executable.
pub const BROWSER_PATH_ENV: &str = "SSOXY_BROWSER_PATH";

/// The browser's executable: `SSOXY_BROWSER_PATH`, else the [`installed`] one.
pub fn executable(browser: BrowserKind) -> Result<PathBuf> {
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
pub fn installed(browser: BrowserKind) -> Option<PathBuf> {
    install_locations(browser).into_iter().find(|p| p.is_file())
}

/// Where a standard install of the browser puts its executable on this platform, in the order to
/// try them.
fn install_locations(browser: BrowserKind) -> Vec<PathBuf> {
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
        let rel = format!("{app}.app/Contents/MacOS/{app}");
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
        std::env::split_paths(&path)
            .flat_map(|d| linux_launchers(browser).iter().map(move |n| d.join(n)))
            .collect()
    }
}

/// Program Files and Program Files (x86). Known folders rather than the variables that name them:
/// an MCP host may pass on only part of the environment, and mcpproxy drops `ProgramFiles(x86)`,
/// where Edge installs.
#[cfg(windows)]
fn program_files() -> [Option<PathBuf>; 2] {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    [FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86].map(|id| {
        // SAFETY: on success Windows hands over a NUL-terminated string, copied once and then
        // freed the way it was allocated.
        unsafe {
            let path = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
            let dir = OsString::from_wide(path.as_wide());
            CoTaskMemFree(Some(path.0.cast()));
            Some(dir.into())
        }
    })
}

#[cfg(not(windows))]
fn program_files() -> [Option<PathBuf>; 2] {
    [None, None]
}

/// The browser's executable on Windows, under Program Files or `%LOCALAPPDATA%`.
pub fn windows_exe(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => r"Google\Chrome\Application\chrome.exe",
        BrowserKind::Edge => r"Microsoft\Edge\Application\msedge.exe",
        BrowserKind::Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
        BrowserKind::Chromium => r"Chromium\Application\chrome.exe",
        BrowserKind::Vivaldi => r"Vivaldi\Application\vivaldi.exe",
    }
}

/// The browser's app bundle name on macOS, as installed in `/Applications`.
pub fn mac_app(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "Google Chrome",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave Browser",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}

/// The browser's launchers on `PATH` on Linux. Each is a script that `exec`s the browser, so the
/// PID of a child started through one is the browser's.
pub fn linux_launchers(browser: BrowserKind) -> &'static [&'static str] {
    match browser {
        BrowserKind::Chrome => &["google-chrome", "google-chrome-stable"],
        BrowserKind::Edge => &["microsoft-edge", "microsoft-edge-stable"],
        BrowserKind::Brave => &["brave-browser", "brave-browser-stable", "brave"],
        BrowserKind::Chromium => &["chromium", "chromium-browser"],
        BrowserKind::Vivaldi => &["vivaldi", "vivaldi-stable"],
    }
}

/// The browser's default user data directory, or `None` when this user has no data directory.
pub fn default_user_data_dir(browser: BrowserKind) -> Option<PathBuf> {
    use BrowserKind::*;
    let (base, rel) = if cfg!(windows) {
        let rel = match browser {
            Chrome => r"Google\Chrome\User Data",
            Edge => r"Microsoft\Edge\User Data",
            Brave => r"BraveSoftware\Brave-Browser\User Data",
            Chromium => r"Chromium\User Data",
            Vivaldi => r"Vivaldi\User Data",
        };
        (dirs::data_local_dir(), rel)
    } else if cfg!(target_os = "macos") {
        let rel = match browser {
            Chrome => "Google/Chrome",
            Edge => "Microsoft Edge",
            Brave => "BraveSoftware/Brave-Browser",
            Chromium => "Chromium",
            Vivaldi => "Vivaldi",
        };
        (dirs::data_dir(), rel)
    } else {
        let rel = match browser {
            Chrome => "google-chrome",
            Edge => "microsoft-edge",
            Brave => "BraveSoftware/Brave-Browser",
            Chromium => "chromium",
            Vivaldi => "vivaldi",
        };
        (dirs::config_dir(), rel)
    };
    Some(base?.join(rel))
}

/// The scheme of the browser's internal pages, as in `edge://inspect`.
pub fn scheme(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Edge => "edge",
        BrowserKind::Brave => "brave",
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
pub fn open(browser: BrowserKind, url: &Url, profile: Option<&Path>) {
    let mut args = Vec::new();
    if let Some(dir) = profile {
        let mut arg = OsString::from("--user-data-dir=");
        arg.push(dir);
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
/// in with, and a host that stops ssoxy must not close it under them.
fn start(exe: &Path, args: &[OsString]) -> Result<()> {
    // On Windows Explorer starts it, outside the job an MCP host may run ssoxy in: mcpproxy's job
    // kills everything in it once ssoxy exits, and lets nothing break away. Only an .exe that is
    // there: Explorer would open a console window for a script (a test's stand-in browser), and an
    // error dialog for a missing file.
    #[cfg(windows)]
    if exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && exe.is_file()
        && shell::execute(exe.as_os_str(), &shell::command_line(args)).is_ok()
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
fn open_default(url: &Url) -> std::io::Result<()> {
    #[cfg(windows)]
    if shell::execute(url.as_str().as_ref(), &[]).is_ok() {
        return Ok(());
    }
    open::that_detached(url.as_str())
}

/// Starting a program through Explorer.
#[cfg(windows)]
mod shell {
    use std::ffi::{OsStr, OsString};
    use std::mem::ManuallyDrop;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_I4, VariantClear};
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{BSTR, Interface, Result};

    /// Runs `file` with the command line `args` through Explorer's own ShellExecute, so that
    /// Explorer starts it: outside any job ssoxy is in, with none of ssoxy's stdio, unelevated and
    /// on the user's desktop. Fails where Explorer is not the running shell.
    pub fn execute(file: &OsStr, args: &[u16]) -> Result<()> {
        let (file, args): (Vec<u16>, Vec<u16>) = (file.encode_wide().collect(), args.to_vec());
        // On a thread of its own, whose COM apartment cannot clash with the caller's.
        std::thread::spawn(move || {
            // SAFETY: COM stays initialized on this thread until every object is released.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            let done = desktop_shell().and_then(|shell| {
                let mut vargs = VARIANT::default();
                let mut show = VARIANT::default();
                let none = VARIANT::default();
                // SAFETY: each VARIANT's type tag matches the field set, and VariantClear frees
                // the string `vargs` took over.
                unsafe {
                    let a = &mut *vargs.Anonymous.Anonymous;
                    a.vt = VT_BSTR;
                    a.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from_wide(&args));
                    let s = &mut *show.Anonymous.Anonymous;
                    s.vt = VT_I4;
                    s.Anonymous.lVal = SW_SHOWNORMAL.0;
                    let done =
                        shell.ShellExecute(&BSTR::from_wide(&file), &vargs, &none, &none, &show);
                    let _ = VariantClear(&mut vargs);
                    done
                }
            });
            // SAFETY: pairs the CoInitializeEx above.
            unsafe { CoUninitialize() };
            done
        })
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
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

    /// A browser ssoxy starts must outlive the job its host runs it in: the user logs in there.
    /// The browser is headless on a throwaway profile, and opens a page this test holds the answer
    /// to: its open connection shows the browser is alive after the job closes.
    #[test]
    #[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
    fn a_browser_it_starts_outlives_the_job_ssoxy_runs_in() {
        const URL: &str = "SSOXY_TEST_LOGIN_URL";
        const PROFILE: &str = "SSOXY_TEST_PROFILE";
        let exe = executable(BrowserKind::Chrome).unwrap();
        if let (Some(url), Some(profile)) = (std::env::var_os(URL), std::env::var_os(PROFILE)) {
            // Inside the job once the parent says so: start the browser and exit, as a logged-out
            // `ssoxy-cookies mcp` does. `--timeout` ends the browser if the page never loads.
            std::io::stdin().read_line(&mut String::new()).unwrap();
            let mut dir = OsString::from("--user-data-dir=");
            dir.push(profile);
            let args = ["--headless", "--dump-dom", "--timeout=15000"].map(OsString::from);
            start(&exe, &[&args[..], &[dir, url]].concat()).unwrap();
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let page = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/login", page.local_addr().unwrap());
        let mut ssoxy = this_test("a_browser_it_starts_outlives_the_job_ssoxy_runs_in")
            .env(URL, &url)
            .env(PROFILE, profile.path())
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

        let (mut conn, _) = page.accept().unwrap();
        drop(job); // kills whatever is still in it
        std::thread::sleep(Duration::from_secs(2));
        conn.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let alive = loop {
            match conn.read(&mut [0; 1024]) {
                Ok(0) => break false,
                Ok(_) => continue, // the request
                Err(e) => break matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            }
        };
        // The page loads, so the browser dumps it and quits.
        let _ =
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        assert!(alive, "the browser died with the job");
    }
}
