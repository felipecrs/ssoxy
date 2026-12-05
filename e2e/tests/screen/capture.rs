//! Live end-to-end checks for `ssoxy-capture`, the visible-capture method: drive a real Chrome's
//! DevTools to copy the session's `Cookie` header, then replay it through the proxy. Same guards as
//! the screen read next door (`CI` set, one browser drive at a time). On Windows they run in the VM
//! through `mise run e2e`; on macOS directly on a hosted runner
//! (.github/workflows/e2e-macos.yml); on Linux in a Wayland desktop container (`cargo xtask
//! e2e-wayland`).
//!
//! The fake upstream's `/login` sets an `HttpOnly` session cookie (`sid`) and a persistent one
//! (`keep`). Capturing on `/login` means the browser's reload of that page carries both, so a
//! passing run proves the copy includes the `HttpOnly` one, which page script could never read.
use super::{SCREEN_LOCK, require_harness};
use ssoxy_core::testkit as upstream;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// Where xtask put the `ssoxy-capture` binary under test.
fn bin() -> PathBuf {
    std::env::var_os("SSOXY_CAPTURE_BIN")
        .map(PathBuf::from)
        .expect("SSOXY_CAPTURE_BIN is not set; run the e2e via `mise run e2e`")
}

/// The Chrome the attach case starts itself: the one the VM image installs, the runner's, or on
/// Linux the one the desktop image installs (Chromium on KDE).
#[cfg(windows)]
const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
#[cfg(target_os = "macos")]
const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
#[cfg(target_os = "linux")]
fn chrome() -> &'static str {
    if super::browser() == "chromium" {
        "/usr/bin/chromium"
    } else {
        "/usr/bin/google-chrome-stable"
    }
}

/// Wait until the Chrome the attach case started shows its logged-in `/login` page.
#[cfg(windows)]
fn wait_for_login_window() {
    // A cold Chrome in a fresh VM can take well over 5 s to show its window, so wait for the
    // logged-in page's window rather than a fixed time.
    let shown = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "$end = (Get-Date).AddSeconds(60); \
             while ((Get-Date) -lt $end) { \
               if (Get-Process chrome -ErrorAction SilentlyContinue | \
                   Where-Object { $_.MainWindowTitle -like '*/login*' }) { exit 0 }; \
               Start-Sleep -Milliseconds 500 }; exit 1",
        ])
        .status()
        .expect("run powershell");
    assert!(shown.success(), "Chrome never showed the /login window");
}

/// Wait until the Chrome the attach case started shows its logged-in `/login` page. Reading other
/// apps' window titles takes Screen Recording or Accessibility scripting on macOS, so this waits a
/// fixed time instead; attach itself then waits for the window it opens.
#[cfg(not(windows))]
fn wait_for_login_window() {
    std::thread::sleep(std::time::Duration::from_secs(10));
}

/// Run `ssoxy-capture run <origin>` with `mode` flags, capturing on `capture_path`, and POST
/// through the proxy with the probe so the reply shows the cookies and the method that arrived.
fn capture_and_post(origin: &str, capture_path: &str, mode: &[&str]) -> Output {
    let probe_url = "SSOXY_PROBE_URL={url}".to_owned();
    let capture_url = format!("{origin}{capture_path}");
    let browser = super::browser();
    let bin = bin();
    let bin_str = bin.to_str().expect("ssoxy-capture path is not UTF-8");
    let mut args = vec![
        "run",
        origin,
        "--browser",
        &browser,
        "--capture-url",
        &capture_url,
    ];
    args.extend_from_slice(mode);
    args.extend_from_slice(&[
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
        "--data",
        "{\"via\":\"proxy\"}",
    ]);
    let started = std::time::Instant::now();
    #[cfg(windows)]
    let since = super::history_check_start();
    let out = Command::new(&bin)
        .args(&args)
        .env("SSOXY_TOKEN", "e2e-token")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-capture");
    eprintln!(
        "--- ssoxy-capture stderr ({capture_path}, {:.1}s) ---\n{}",
        started.elapsed().as_secs_f64(),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!(
        "--- probe stdout ({capture_path}) ---\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    #[cfg(windows)]
    super::assert_history_clean(since, &out.stderr);
    out
}

/// The replayed POST reached the upstream with both cookies, `HttpOnly` one included.
fn assert_replayed(out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("STATUS 200"),
        "expected a 200 from the replayed POST:\n{stdout}"
    );
    assert!(
        stdout.contains("\"method\":\"POST\""),
        "the POST did not reach the upstream:\n{stdout}"
    );
    assert!(
        stdout.contains(upstream::SESSION_VALUE),
        "the HttpOnly session cookie was not replayed:\n{stdout}"
    );
    assert!(
        stdout.contains(upstream::PERSISTENT_VALUE),
        "the persistent cookie was not replayed:\n{stdout}"
    );
    // Names only on stderr, never values.
    assert!(
        stderr.contains("sid"),
        "the startup line should name the cookies:\n{stderr}"
    );
    assert!(
        !stderr.contains(upstream::SESSION_VALUE),
        "a cookie value leaked to stderr:\n{stderr}"
    );
}

#[test]
fn launch_captures_the_httponly_session_and_replays_a_post() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_and_post(
        &up.origin(),
        "/login",
        &["--launch", "--user-data-dir", dir],
    );
    assert_replayed(&out);
}

#[test]
fn launch_copies_the_page_not_its_background_requests() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    // `/busy` keeps fetching on its own origin and on another one, so the Network log holds those
    // requests around the page's own. The capture must copy the page's request: the poll would
    // add the `bg` cookie, and a request to the other origin would read as logged out.
    let out = capture_and_post(&up.origin(), "/busy", &["--launch", "--user-data-dir", dir]);
    assert_replayed(&out);
    assert_not_the_poll(&out);
}

#[test]
fn launch_copies_the_page_when_devtools_keeps_its_log() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    // DevTools' "Preserve log", stored the way DevTools stores it in the profile, so the log
    // keeps the page's background requests from before the reload above the page's own row.
    let prefs = profile.path().join("Default");
    std::fs::create_dir_all(&prefs).expect("make the profile's Default folder");
    std::fs::write(
        prefs.join("Preferences"),
        r#"{"devtools":{"preferences":{"network-log.preserve-log":"true"}}}"#,
    )
    .expect("write the profile's Preferences");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_and_post(&up.origin(), "/busy", &["--launch", "--user-data-dir", dir]);
    assert_replayed(&out);
    assert_not_the_poll(&out);
}

/// The replayed cookies are the page's: `/busy`'s own background poll would add the `bg` cookie.
fn assert_not_the_poll(out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains(&format!("{}=", upstream::BACKGROUND_COOKIE)),
        "the background poll's request was copied instead of the page's:\n{stdout}"
    );
}

#[test]
fn attach_captures_from_the_running_browser_in_a_new_window() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    // The user's side: a running browser that is logged in. The session cookie lives only in this
    // browser's memory, which is the case attach mode is for.
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    #[cfg(not(target_os = "linux"))]
    let exe = CHROME;
    #[cfg(target_os = "linux")]
    let exe = chrome();
    let mut chrome = Command::new(exe)
        // On Linux attach mode reads the browser over AT-SPI, which it joins only when
        // accessibility is on at its start; a user who runs attach mode has turned it on.
        .env("ACCESSIBILITY_ENABLED", "1")
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .arg(format!("{origin}/login"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start Chrome");
    wait_for_login_window();
    assert!(
        chrome.try_wait().expect("check Chrome").is_none(),
        "the Chrome the test started has exited"
    );
    #[cfg(not(windows))]
    eprintln!(
        "--- Chrome processes ---\n{}",
        String::from_utf8_lossy(
            &Command::new("pgrep")
                .args(["-lf", "Google Chrome"])
                .output()
                .map(|o| o.stdout)
                .unwrap_or_default()
        )
    );
    // Capture on /redirect, which bounces to /echo on the same site: the capture copies the page
    // it landed on, so a redirecting capture URL (often the site root) still works. The running
    // Chrome uses a throwaway profile, so attach names it, as a user on a non-default one would.
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_and_post(&origin, "/redirect", &["--attach", "--user-data-dir", dir]);
    let _ = chrome.kill();
    let _ = chrome.wait();
    assert_replayed(&out);
}

/// The user already has DevTools open in a window of its own, for another tab. Attach mode must
/// drive the DevTools it opened, docked in its window, not theirs, which shows another tab's
/// requests.
#[cfg(target_os = "macos")]
#[test]
fn attach_drives_its_own_devtools_not_one_already_open() {
    use serde_json::json;
    use ssoxy_cdp::Session;
    use std::time::{Duration, Instant};
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let chrome = KillOnDrop(
        Command::new(CHROME)
            .arg(format!("--user-data-dir={dir}"))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--remote-debugging-port=0",
            ])
            .arg(format!("{origin}/login"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start Chrome"),
    );
    // The user opens DevTools on the /login tab and undocks it into a window of its own, titled
    // "DevTools - <the tab's URL>", over remote debugging, since only keys could do it otherwise.
    // Undocking it this way leaves the profile's dock setting alone, so ssoxy's DevTools docks.
    let wait = Duration::from_secs(10);
    let (port, endpoint) = wait_for_debugging_port(profile.path());
    let mut browser = Session::connect(port, &endpoint, wait).expect("connect to Chrome");
    let page = page_id(&mut browser, "/login");
    let opened = browser
        .call("Target.openDevTools", json!({ "targetId": page }), wait)
        .expect("open DevTools");
    let devtools = opened["targetId"]
        .as_str()
        .unwrap_or_else(|| panic!("Chrome did not open DevTools: {opened}"))
        .to_owned();
    // DevTools' front end is a target with an endpoint of its own.
    let mut front = Session::connect(port, &format!("/devtools/page/{devtools}"), wait)
        .expect("connect to DevTools' front end");
    let mut window_of = |target: &str| {
        browser
            .call(
                "Browser.getWindowForTarget",
                json!({ "targetId": target }),
                wait,
            )
            .map(|r| r["windowId"].as_u64())
    };
    // DevTools docks itself again as it starts, so undock until it sits in a window of its own.
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let undocked = front.call(
            "Runtime.evaluate",
            json!({ "expression": "InspectorFrontendHost.setIsDocked(false, () => {})" }),
            wait,
        );
        std::thread::sleep(Duration::from_secs(1));
        let (tab, own) = (window_of(&page), window_of(&devtools));
        if let (Ok(Some(tab)), Ok(Some(own))) = (&tab, &own)
            && tab != own
        {
            break;
        }
        assert!(
            Instant::now() < end,
            "could not undock the user's DevTools: {undocked:?}, {tab:?}, {own:?}"
        );
    }
    wait_for_login_window();
    let out = capture_and_post(&origin, "/redirect", &["--attach", "--user-data-dir", dir]);
    drop(chrome);
    assert_replayed(&out);
}

/// A child process that is killed when this drops, so a failing case leaves no browser behind.
#[cfg(target_os = "macos")]
struct KillOnDrop(std::process::Child);

#[cfg(target_os = "macos")]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The port Chrome's remote debugging listens on and its browser endpoint's path, from the file it
/// writes into the profile.
#[cfg(target_os = "macos")]
fn wait_for_debugging_port(profile: &std::path::Path) -> (u16, String) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Some(found) = std::fs::read_to_string(profile.join("DevToolsActivePort"))
            .ok()
            .and_then(|t| {
                let mut lines = t.lines();
                let port = lines.next()?.trim().parse().ok()?;
                Some((port, lines.next()?.trim().to_owned()))
            })
        {
            return found;
        }
        assert!(
            std::time::Instant::now() < end,
            "Chrome never wrote DevToolsActivePort"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// The id of the page whose URL contains `path`.
#[cfg(target_os = "macos")]
fn page_id(browser: &mut ssoxy_cdp::Session, path: &str) -> String {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let targets = browser
            .call(
                "Target.getTargets",
                serde_json::json!({}),
                std::time::Duration::from_secs(10),
            )
            .expect("list Chrome's targets");
        let found = targets["targetInfos"].as_array().and_then(|all| {
            all.iter()
                .find(|t| {
                    t["type"] == "page" && t["url"].as_str().is_some_and(|u| u.contains(path))
                })
                .and_then(|t| t["targetId"].as_str())
        });
        if let Some(id) = found {
            return id.to_owned();
        }
        assert!(
            std::time::Instant::now() < end,
            "Chrome never listed a page on {path}: {targets}"
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[test]
fn a_browser_with_no_session_stops_with_a_clear_error() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    // A fresh profile has no cookies for the site, so the copied request carries none. ssoxy must
    // stop and say so, not start the command with an empty jar.
    let out = capture_and_post(&up.origin(), "/echo", &["--launch", "--user-data-dir", dir]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(70),
        "expected ssoxy's failure code:\n{stderr}"
    );
    assert!(
        stderr.contains("sent no cookies"),
        "expected the no-session message:\n{stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("STATUS"),
        "the command must not have run"
    );
}

/// `/slow` answers after 3 seconds. The capture must wait for the page to load and read its request,
/// not judge the blank page the window opened on, which would read as a redirect to another origin.
/// The page sets no cookies, so a fresh profile ends with the no-session error. Linux only for now:
/// the Windows and macOS drivers have not been run against it.
#[cfg(target_os = "linux")]
#[test]
fn a_slow_page_is_read_once_it_loads() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_and_post(&up.origin(), "/slow", &["--launch", "--user-data-dir", dir]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("sent no cookies"),
        "expected the no-session message for the loaded page:\n{stderr}"
    );
}

/// `/refetch` logs in like `/login`, then fetches its own URL once without credentials, so the
/// Network log shows two requests of the same name, one with the session and one without. The
/// capture must copy the navigation's, so the POST arrives with the session. Linux only for now: the
/// Windows and macOS drivers have not been run against it.
#[cfg(target_os = "linux")]
#[test]
fn launch_copies_the_navigation_not_a_fetch_of_the_same_url() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_and_post(
        &up.origin(),
        "/refetch",
        &["--launch", "--user-data-dir", dir],
    );
    assert_replayed(&out);
}
