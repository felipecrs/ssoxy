//! Live end-to-end checks for the screen methods' reads, driving a real Chrome.
//!
//! These launch Chrome and inject keys (Ctrl+L, plus Ctrl+A / Ctrl+C on Windows and macOS, Cmd on
//! macOS), so they steal keyboard focus and need an interactive desktop. On Windows they run inside
//! a disposable Windows VM, locally or on an Ubuntu CI runner with KVM, driven by `cargo xtask e2e`
//! (`mise run e2e`). On macOS they run directly on a hosted macOS runner
//! (.github/workflows/e2e-macos.yml), and on Linux in a Wayland desktop container (`cargo xtask
//! e2e-wayland`). Either way `CI` and `SSOXY_UI_BIN` must be set, so a bare
//! `cargo test -p ssoxy-e2e` refuses to run rather than hijack your keyboard. See
//! docs/e2e-tests.md.
use ssoxy_core::testkit as upstream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// `ssoxy-capture`, the visible-capture method, drives the same browser the same way, so its
/// cases share this test binary, the harness guard and the lock. It sits in a subfolder so Cargo
/// does not build it as a second test binary.
#[path = "screen/capture.rs"]
mod capture;

/// The screen read steals global keyboard focus, so only one read can run at a time. cargo runs
/// tests in parallel by default; this serializes them whatever the invocation.
static SCREEN_LOCK: Mutex<()> = Mutex::new(());

/// Refuse to run outside the e2e harness: these steal focus and need Chrome. `mise run e2e` sets
/// `CI`; a developer running `cargo test -p ssoxy-e2e` by hand gets a clear message, not a hijacked
/// keyboard.
fn require_harness() -> bool {
    if std::env::var_os("CI").is_none() {
        eprintln!(
            "skipping: run the screen e2e with `mise run e2e`, which sets CI and runs it in a VM or \
             on a CI runner. Running it directly would launch Chrome and steal keyboard focus."
        );
        return false;
    }
    true
}

/// Where xtask put the `ssoxy-ui` binary under test.
fn ui_bin() -> PathBuf {
    std::env::var_os("SSOXY_UI_BIN")
        .map(PathBuf::from)
        .expect("SSOXY_UI_BIN is not set; run the e2e via `mise run e2e`")
}

/// The browser the reads drive: Chrome, unless the harness names another (`SSOXY_E2E_BROWSER`, set by
/// the KDE image, where Google Chrome does not start; see e2e/linux/kde.Dockerfile).
fn browser() -> String {
    std::env::var("SSOXY_E2E_BROWSER").unwrap_or_else(|_| "chrome".to_owned())
}

/// Run `ssoxy-ui` in launch mode against the fake upstream's `path`, reading it back through the
/// probe client.
fn read_through_browser(path: &str) -> Output {
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_as(upstream::start().port, "127.0.0.1", path, true)
}

/// Run `ssoxy-ui` against `path` on the fake upstream listening on `port`, reached as `host` (it
/// listens on 127.0.0.1), in launch mode or else attach mode. The caller holds `SCREEN_LOCK`.
///
/// `ssoxy-ui run <origin>` serves a loopback proxy; the screen method fetches `<origin>` plus each
/// proxied request's path. The probe is the client: `--env SSOXY_PROBE_URL={url}` names the proxy
/// (ssoxy replaces `{url}` with the proxy's address when it spawns the probe, and refuses to run if
/// `{url}` appears nowhere in the command), and `--path` picks which page to GET.
fn read_as(port: u16, host: &str, path: &str, launch: bool) -> Output {
    read_with(port, host, path, launch, &[])
}

/// [`read_as`], with `env` set for `ssoxy-ui`.
fn read_with(port: u16, host: &str, path: &str, launch: bool, env: &[(&str, &str)]) -> Output {
    let origin = format!("http://{host}:{port}");
    let probe_url = "SSOXY_PROBE_URL={url}".to_owned();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let bin = ui_bin();
    let bin_str = bin.to_str().expect("ssoxy-ui path is not UTF-8");
    let mut cmd = Command::new(&bin);
    cmd.args(["run", &origin, "--browser", &browser()]);
    if launch {
        cmd.args(["--launch", "--user-data-dir"])
            .arg(profile.path().to_str().expect("profile path is not UTF-8"));
    } else {
        cmd.arg("--attach");
    }
    #[cfg(windows)]
    let since = history_check_start();
    let out = cmd
        .args([
            "--env",
            "SSOXY_TOKEN={token}",
            "--no-open",
            "--env",
            &probe_url,
            "--",
            bin_str,
            "probe",
            "--bearer-env",
            "SSOXY_TOKEN",
            "--path",
            path,
        ])
        .env("SSOXY_TOKEN", "e2e-token")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-ui");
    eprintln!(
        "--- ssoxy-ui stderr ({host} {path}) ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!(
        "--- probe stdout ({host} {path}) ---\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    #[cfg(windows)]
    assert_history_clean(since, &out.stderr);
    out
}

/// Start Chrome on a throwaway `profile` at `about:blank`, for an attach-mode read to drive, and wait
/// for it to come to the front, as a user focuses their browser before one. Its stderr goes to
/// [`CHROME_LOG`] in the profile. The caller kills it.
fn start_chrome(profile: &Path) -> Child {
    let exe = if cfg!(windows) {
        r"C:\Program Files\Google\Chrome\Application\chrome.exe"
    } else if cfg!(target_os = "macos") {
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    } else if browser() == "chromium" {
        "/usr/bin/chromium"
    } else {
        "/usr/bin/google-chrome-stable"
    };
    let log = std::fs::File::create(profile.join(CHROME_LOG)).expect("create Chrome's log");
    let chrome = Command::new(exe)
        // On Linux attach mode reads the user's browser over AT-SPI, which Chrome joins only when
        // accessibility is on at its start; a user who runs attach mode has turned it on.
        .env("ACCESSIBILITY_ENABLED", "1")
        .args(["--no-first-run", "--no-default-browser-check"])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("launch Chrome");
    #[cfg(not(target_os = "linux"))]
    std::thread::sleep(Duration::from_secs(3));
    #[cfg(windows)]
    foreground(chrome.id());
    #[cfg(target_os = "macos")]
    wait_until_front(chrome.id());
    #[cfg(target_os = "linux")]
    let chrome = wait_until_active(chrome);
    chrome
}

/// Wait for the `chrome` just started to be the active window, as a user focuses their browser
/// before an attach-mode read. A fixed 3 seconds was not enough on a loaded machine: KDE's Chromium
/// on a fresh profile was not up yet, and the read refused. This asks AT-SPI, through the screen
/// method's own client.
#[cfg(target_os = "linux")]
fn wait_until_active(mut chrome: Child) -> Child {
    use ssoxy_core::config::BrowserKind;
    use ssoxy_ui::screen::linux::{Window, a11y::A11y};
    let kind = if browser() == "chromium" {
        BrowserKind::Chromium
    } else {
        BrowserKind::Chrome
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("start a runtime for AT-SPI")
        .block_on(async {
            let a11y = A11y::connect().await.expect("connect to AT-SPI");
            Window::launched(&a11y, &mut chrome, kind, deadline)
                .await
                .expect("Chrome's window did not become the active one");
        });
    chrome
}

/// Wait for process `pid` to be the frontmost app. Chrome started this way comes to the front on
/// its own, but on a fresh profile that took more than 3 seconds on the hosted runner. `lsappinfo`
/// asks LaunchServices afresh on every call and needs no grant.
#[cfg(target_os = "macos")]
fn wait_until_front(pid: u32) {
    let lsappinfo = |args: &[&str]| {
        let out = Command::new("lsappinfo").args(args).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let mut front = String::new();
    for _ in 0..40 {
        // `"pid"=1234`
        front = lsappinfo(&["info", "-only", "pid", &lsappinfo(&["front"])]);
        if front.rsplit('=').next() == Some(pid.to_string().as_str()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    panic!("Chrome (pid {pid}) did not come to the front; the frontmost app is {front}");
}

/// Bring process `pid`'s window to the foreground. Windows lets a background process do that only
/// with its input attached to the foreground thread's, the dance `ssoxy-ui` does in launch mode.
#[cfg(windows)]
fn foreground(pid: u32) {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn find(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut (u32, Option<HWND>)` below, alive for the whole EnumWindows.
        let (pid, found) = unsafe { &mut *(lparam.0 as *mut (u32, Option<HWND>)) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
        let shown = unsafe { IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 };
        if owner == *pid && shown {
            *found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }
    for _ in 0..20 {
        let mut search = (pid, None);
        // Err only means the callback stopped it early.
        let _ = unsafe { EnumWindows(Some(find), LPARAM(&mut search as *mut _ as isize)) };
        if search.1.is_some_and(to_front) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    panic!("could not bring Chrome to the foreground for the attach-mode read");
}

/// Bring `hwnd` to the foreground, as a click on it would, and say whether it got there.
#[cfg(windows)]
fn to_front(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    };
    // SAFETY: plain Win32 calls on a window handle; a stale one makes them fail harmlessly.
    unsafe {
        let ours = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let _ = AttachThreadInput(ours, theirs, true);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = AttachThreadInput(ours, theirs, false);
        GetForegroundWindow() == hwnd
    }
}

/// How long [`assert_history_clean`] keeps listing after ssoxy exits, and how long the canary may
/// take to show up: under load history listed a copy up to 1.7 s late (ADR 0007, "The clipboard").
#[cfg(windows)]
const HISTORY_LATE: Duration = Duration::from_secs(3);

/// The time a run starts, for [`assert_history_clean`]. The first call also checks that clipboard
/// history records a copy at all ([`history_records_a_copy`]): history that is on but records
/// nothing, as on build 26100 with Suggested actions on, would otherwise pass every case.
#[cfg(windows)]
fn history_check_start() -> std::time::SystemTime {
    static RECORDS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // WinRT's Clipboard refuses a multithreaded apartment, so it runs on a thread of its own.
    let records = RECORDS.get_or_init(|| std::thread::spawn(history_records_a_copy).join().is_ok());
    assert!(
        *records,
        "clipboard history did not record a canary copy, so nothing would check what ssoxy leaves \
         there; the first case's output says why"
    );
    std::time::SystemTime::now()
}

/// Fail if ssoxy warned about clipboard history (Win+V), or if history lists an entry added since
/// `since` ([`history_check_start`]) within [`HISTORY_LATE`]. ssoxy deletes the browser's copies it
/// read (the URL it typed, the body, the DevTools command) from history; e2e/logon.ps1 turns
/// history on, and nothing else in the VM copies, so an entry added since is one ssoxy left there.
#[cfg(windows)]
fn assert_history_clean(since: std::time::SystemTime, stderr: &[u8]) {
    let stderr = String::from_utf8_lossy(stderr);
    assert!(
        !stderr.contains("clipboard history (Win+V)"),
        "ssoxy warned about clipboard history:\n{stderr}"
    );
    let left = std::thread::spawn(move || history_since(since))
        .join()
        .expect("list clipboard history");
    assert!(
        left.is_empty(),
        "clipboard history (Win+V) kept {} entries from the run:\n{left:#?}",
        left.len()
    );
}

/// Copy a canary text that is not excluded from history, wait for history to list it, then delete
/// it. Panics if history is off or never lists it. Call it on a new thread.
#[cfg(windows)]
fn history_records_a_copy() {
    use windows::ApplicationModel::DataTransfer::{Clipboard, DataPackage};
    sta();
    assert!(
        Clipboard::IsHistoryEnabled().expect("ask whether clipboard history is on"),
        "clipboard history is off; e2e/logon.ps1 turns it on"
    );
    let canary = format!("ssoxy-e2e-canary-{:?}", std::time::SystemTime::now());
    let package = DataPackage::new().expect("make a data package");
    package
        .SetText(&windows::core::HSTRING::from(canary.as_str()))
        .expect("put the canary in it");
    Clipboard::SetContent(&package).expect("copy the canary");
    Clipboard::Flush().expect("leave the canary on the clipboard");
    let deadline = std::time::Instant::now() + HISTORY_LATE;
    loop {
        if let Some((_, _, entry)) = history_entries().into_iter().find(|e| e.1 == canary) {
            let gone = Clipboard::DeleteItemFromHistory(&entry).expect("delete the canary");
            assert!(gone, "clipboard history would not delete the canary");
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "clipboard history did not list a canary copy within {HISTORY_LATE:?}: is Suggested \
             actions on? (e2e/logon.ps1 turns it off)"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The texts of the clipboard history entries added at or after `since`, listed until one shows up
/// or [`HISTORY_LATE`] is up. Call it on a new thread.
#[cfg(windows)]
fn history_since(since: std::time::SystemTime) -> Vec<String> {
    sta();
    let since = windows::Foundation::DateTime::try_from(since).expect("a time WinRT can hold");
    let deadline = std::time::Instant::now() + HISTORY_LATE;
    loop {
        let added: Vec<String> = history_entries()
            .into_iter()
            .filter(|(at, ..)| *at >= since)
            .map(|(_, text, _)| text)
            .collect();
        if !added.is_empty() || std::time::Instant::now() >= deadline {
            return added;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Clipboard history's entries, each with its time stamp (the latest possible when it has none)
/// and its text.
#[cfg(windows)]
fn history_entries() -> Vec<(
    windows::Foundation::DateTime,
    String,
    windows::ApplicationModel::DataTransfer::ClipboardHistoryItem,
)> {
    use windows::ApplicationModel::DataTransfer::{Clipboard, ClipboardHistoryItemsResultStatus};
    let history = Clipboard::GetHistoryItemsAsync()
        .and_then(|listing| listing.join())
        .expect("list clipboard history");
    assert_eq!(
        history.Status().expect("read the listing's status"),
        ClipboardHistoryItemsResultStatus::Success
    );
    history
        .Items()
        .expect("read the history entries")
        .into_iter()
        .map(|item| {
            let at = item
                .Timestamp()
                .unwrap_or(windows::Foundation::DateTime::MAX);
            let text = item.Content().and_then(|c| c.GetTextAsync()?.join());
            let text = text.map_or_else(|e| format!("(no text: {e})"), |t| t.to_string_lossy());
            (at, text, item)
        })
        .collect()
}

/// Make this thread a single-threaded apartment, which WinRT's Clipboard needs.
#[cfg(windows)]
fn sta() {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    // SAFETY: called first thing on a new thread, before any COM object exists on it.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .expect("enter a single-threaded apartment");
}

/// Where [`start_chrome`] keeps Chrome's stderr, inside the profile.
const CHROME_LOG: &str = "chrome-stderr.log";

/// Fail if the Chrome that `profile` belongs to has exited by the time of `step`, with its exit
/// status and the end of its log: a read must not take the browser down.
fn still_running(chrome: &mut Child, profile: &Path, step: &str) {
    if let Ok(Some(status)) = chrome.try_wait() {
        let log = std::fs::read_to_string(profile.join(CHROME_LOG)).unwrap_or_default();
        let tail = log.lines().rev().take(40).collect::<Vec<_>>();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        panic!("Chrome exited ({status}) by {step}. The end of its stderr:\n{tail}");
    }
}

/// The body the probe printed: everything after its blank line.
fn body(stdout: &str) -> &str {
    stdout
        .split_once("\n\n")
        .map_or("", |(_, body)| body.trim())
}

#[test]
fn reads_the_planted_body() {
    if !require_harness() {
        return;
    }
    let out = read_through_browser("/plant");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 200"),
        "expected a 200 from the screen read:\n{stdout}"
    );
    assert!(
        stdout.contains(upstream::PLANT_BODY),
        "the read body did not contain the planted JSON {:?}:\n{stdout}",
        upstream::PLANT_BODY
    );
}

#[test]
fn reports_logged_out_when_the_page_redirects_away() {
    if !require_harness() {
        return;
    }
    // `/redirect` bounces to `/echo`, a different resource that itself returns valid JSON. The
    // omnibox guard must catch that the browser left the requested page and report a logged-out
    // session (401), never pass `/echo`'s body off as the answer.
    let out = read_through_browser("/redirect");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 401"),
        "a redirect away from the requested page should read as logged out (401):\n{stdout}"
    );
    assert!(
        !stdout.contains("\"host\""),
        "the redirected page's JSON must not be returned as the body:\n{stdout}"
    );
}

#[test]
fn reports_logged_out_when_the_page_redirects_to_another_host() {
    if !require_harness() {
        return;
    }
    // Reached as `localhost`, `/redirect` bounces to `127.0.0.1`, another host, the way a session
    // that expired bounces to a login page elsewhere. That must read as logged out (401), not time
    // out waiting for a title that names the requested host.
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = read_as(upstream::start().port, "localhost", "/redirect", true);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 401"),
        "a redirect to another host should read as logged out (401):\n{stdout}"
    );
    assert!(
        !stdout.contains("\"host\""),
        "the redirected page's JSON must not be returned as the body:\n{stdout}"
    );
}

#[test]
fn attach_reads_the_page_it_asked_for_not_the_one_already_shown() {
    if !require_harness() {
        return;
    }
    // Attach mode drives a tab that already shows a page, and the browser keeps that page and its
    // title until the next one commits. `/slow` answers after 3 seconds with a body that changes on
    // every request, so each read has to wait for the page it asked for: after another view-source
    // page it must not read as logged out, and after this same URL it must not return the body the
    // tab already shows.
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let port = upstream::start().port;
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_chrome(profile.path());
    let mut reads = Vec::new();
    for path in ["/plant", "/slow", "/slow"] {
        let out = read_as(port, "127.0.0.1", path, false);
        reads.push(String::from_utf8_lossy(&out.stdout).into_owned());
        still_running(&mut chrome, profile.path(), path);
    }
    let _ = chrome.kill();
    let _ = chrome.wait();
    assert!(
        reads[0].contains("STATUS 200") && reads[0].contains(upstream::PLANT_BODY),
        "attach mode should read the planted body:\n{}",
        reads[0]
    );
    for read in &reads[1..] {
        assert!(
            read.contains("STATUS 200") && body(read).starts_with("{\"slow\":"),
            "a slow page should be read once it loads, not judged by the page shown before it:\n{read}"
        );
    }
    assert_ne!(
        body(&reads[1]),
        body(&reads[2]),
        "the second read of /slow returned the body the tab already showed"
    );
}

/// The address bar completes a typed URL from history, inline, with the completion selected. After a
/// read of `/plant?from=history`, typing the `/plant` read's URL shows `/plant?from=history` until
/// the Delete that drops the completion arrives, and the read must still press Enter on `/plant`
/// alone. Linux only for now: the Windows and macOS drivers have not been run against it.
#[cfg(target_os = "linux")]
#[test]
fn attach_types_past_a_completion_from_history() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let port = upstream::start().port;
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_chrome(profile.path());
    let mut reads = Vec::new();
    for path in ["/plant?from=history", "/plant"] {
        let out = read_as(port, "127.0.0.1", path, false);
        reads.push(String::from_utf8_lossy(&out.stdout).into_owned());
        still_running(&mut chrome, profile.path(), path);
    }
    let _ = chrome.kill();
    let _ = chrome.wait();
    for read in &reads {
        assert!(
            read.contains("STATUS 200") && read.contains(upstream::PLANT_BODY),
            "attach mode should read the planted body:\n{read}"
        );
    }
}

/// Attach mode types only while the browser's window is the active one. With Chrome on the bus but
/// another window in front, standing in for a terminal, it must refuse rather than type the URL
/// there. The other window is a second Chrome on a profile of its own, started without
/// accessibility, so it is not on the bus and cannot pass for the one attach mode drives.
#[cfg(target_os = "linux")]
#[test]
fn attach_refuses_when_the_browser_is_not_the_active_window() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_chrome(profile.path());
    let other_profile = tempfile::tempdir().expect("make a second throwaway profile");
    let mut other = Command::new(if browser() == "chromium" {
        "/usr/bin/chromium"
    } else {
        "/usr/bin/google-chrome-stable"
    })
    .env_remove("ACCESSIBILITY_ENABLED")
    .args(["--no-first-run", "--no-default-browser-check"])
    .arg(format!(
        "--user-data-dir={}",
        other_profile.path().display()
    ))
    .arg("about:blank")
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("launch a second Chrome");
    wait_until_inactive(chrome.id());
    let out = read_as(upstream::start().port, "127.0.0.1", "/plant", false);
    still_running(&mut chrome, profile.path(), "the read");
    for c in [&mut chrome, &mut other] {
        let _ = c.kill();
        let _ = c.wait();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 502") && stdout.contains("is not the active window"),
        "attach mode should refuse while Chrome runs but is not the active window:\n{stdout}"
    );
    assert!(
        !stdout.contains(upstream::PLANT_BODY),
        "attach mode must not read anything while Chrome is not the active window:\n{stdout}"
    );
}

/// Wait until no window of the Chrome running as `pid` is the active one: another window took the
/// focus.
#[cfg(target_os = "linux")]
fn wait_until_inactive(pid: u32) {
    use ssoxy_ui::screen::linux::{a11y::A11y, active_frame};
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("start a runtime for AT-SPI")
        .block_on(async {
            let a11y = A11y::connect().await.expect("connect to AT-SPI");
            loop {
                let mut active = false;
                for app in a11y.apps().await.unwrap_or_default() {
                    if a11y.pid(&app).await.ok() == Some(pid) {
                        active |= active_frame(&a11y, &app).await.is_some();
                    }
                }
                if !active {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the second Chrome never took the focus"
                );
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        });
}

#[cfg(target_os = "macos")]
#[test]
fn attach_refuses_when_the_browser_is_not_frontmost() {
    if !require_harness() {
        return;
    }
    // Attach mode types into the frontmost app. With Chrome running but Finder in front, standing
    // in for a terminal, it must refuse rather than type the URL into Finder. Chrome has to be
    // running, or this would only check the "not running" path.
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_chrome(profile.path());
    let opened = Command::new("open")
        .args(["-a", "Finder"])
        .status()
        .expect("run open");
    std::thread::sleep(Duration::from_secs(1));
    let out = read_as(upstream::start().port, "127.0.0.1", "/plant", false);
    still_running(&mut chrome, profile.path(), "the read");
    let _ = chrome.kill();
    let _ = chrome.wait();
    assert!(opened.success(), "could not bring Finder to the front");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 502") && stdout.contains("is not the frontmost app"),
        "attach mode should refuse while Chrome runs but is not frontmost:\n{stdout}"
    );
    assert!(
        !stdout.contains(upstream::PLANT_BODY),
        "attach mode must not read anything while Chrome is not frontmost:\n{stdout}"
    );
}

/// While a read drives the browser, the user moves the mouse: the read stops before its next keys
/// and says why, rather than type into whatever the user is doing. The moves come from this test,
/// another process than ssoxy, which is all that tells a user's input from ssoxy's own (see
/// crates/ui/src/screen/hands.rs). Linux has no such watch: the portal shows no input.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn stops_when_the_user_moves_the_mouse() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = Arc::new(AtomicBool::new(false));
    let mover = std::thread::spawn({
        let done = Arc::clone(&done);
        move || {
            let mut step = 0;
            while !done.load(Ordering::Relaxed) {
                step += 1;
                nudge_mouse(if step % 2 == 0 { 40 } else { -40 });
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });
    let out = read_as(upstream::start().port, "127.0.0.1", "/plant", true);
    done.store(true, Ordering::Relaxed);
    mover.join().expect("the mouse mover panicked");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 503") && stdout.contains("used the keyboard or mouse"),
        "a read the user interrupts should stop and say why:\n{stdout}"
    );
    assert!(
        !stdout.contains(upstream::PLANT_BODY),
        "an interrupted read must not return a body:\n{stdout}"
    );
}

/// With dialogs on, `ssoxy-ui` asks "Can ssoxy-ui use your screen?" in a task dialog before it types:
/// Not now (Esc) fails the read with a 503 that says why, Use the screen (Tab, then Enter, since Not
/// now is the default button) lets it read, and a dialog nobody answers ends itself after a minute.
/// The harness sets `CI`, which turns dialogs off, so the runs turn them on.
#[cfg(windows)]
#[test]
fn asks_before_it_takes_the_screen() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN, VK_TAB};
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let (out, _) = read_answering(&[VK_ESCAPE]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 503") && stdout.contains("you chose Not now"),
        "Not now should fail the read and say why:\n{stdout}"
    );
    assert!(!stdout.contains(upstream::PLANT_BODY), "{stdout}");

    let (out, _) = read_answering(&[VK_TAB, VK_RETURN]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 200") && stdout.contains(upstream::PLANT_BODY),
        "Use the screen should let the read go ahead:\n{stdout}"
    );

    let (out, took) = read_answering(&[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 503") && stdout.contains("nobody answered within a minute"),
        "a dialog nobody answers should count as Not now:\n{stdout}"
    );
    assert!(
        took < Duration::from_secs(90),
        "the dialog took {took:?} to give up"
    );
}

/// Read `/plant` with dialogs on, typing `keys` into the question about the screen once it shows,
/// or leaving it alone with none. The dialog comes up above other windows but without the focus,
/// so it is brought to the front first, as the user's click on it would. Returns the read's output
/// and how long it took.
#[cfg(windows)]
fn read_answering(
    keys: &'static [windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY],
) -> (Output, Duration) {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};
    use windows::core::w;
    let answer = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let dialog = loop {
            // A task dialog's class is #32770; its title is the program's name.
            // SAFETY: plain Win32 lookups.
            let found = unsafe { FindWindowW(w!("#32770"), w!("ssoxy-ui")) };
            if let Ok(hwnd) = found
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
            {
                break hwnd;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no \"ssoxy-ui\" dialog showed within 30 seconds"
            );
            std::thread::sleep(Duration::from_millis(200));
        };
        if keys.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
        assert!(to_front(dialog), "could not bring the dialog to the front");
        for &key in keys {
            press(key);
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    let start = std::time::Instant::now();
    let out = read_with(
        upstream::start().port,
        "127.0.0.1",
        "/plant",
        true,
        &[("SSOXY_ASK", "always")],
    );
    let took = start.elapsed();
    if let Err(e) = answer.join() {
        std::panic::resume_unwind(e);
    }
    (out, took)
}

/// Presses and releases `key`, as a user would.
#[cfg(windows)]
fn press(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    };
    let input = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let inputs = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
    // SAFETY: two well-formed INPUTs, sized as SendInput expects.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    assert_eq!(sent, 2, "SendInput did not press the key");
}

/// Moves the mouse `dx` pixels sideways, as a user would: an event without ssoxy's marker.
#[cfg(windows)]
fn nudge_mouse(dx: i32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    // SAFETY: one well-formed INPUT, sized as SendInput expects.
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "SendInput did not move the mouse");
}

/// Moves the mouse `dx` pixels sideways, as a user would: an event without ssoxy's marker.
#[cfg(target_os = "macos")]
fn nudge_mouse(dx: i32) {
    use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton};
    let at = CGEvent::location(CGEvent::new(None).as_deref());
    let to = objc2_core_foundation::CGPoint::new(at.x + f64::from(dx), at.y);
    let event = CGEvent::new_mouse_event(None, CGEventType::MouseMoved, to, CGMouseButton::Left);
    assert!(event.is_some(), "could not make a mouse event");
    CGEvent::post(CGEventTapLocation::HIDEventTap, event.as_deref());
}
