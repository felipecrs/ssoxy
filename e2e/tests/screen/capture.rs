//! Live end-to-end checks for the visible-capture method: drive a real Chrome's
//! DevTools to copy the session's `Cookie` header, then replay it through the proxy. The guards live
//! in `tests/screen.rs` (`CI` set, one browser drive at a time). On Windows they run in the VM
//! through `mise run e2e`; on macOS directly on a hosted runner
//! (.github/workflows/e2e-macos.yml); on Linux in a Wayland desktop container (`cargo xtask
//! e2e-wayland`).
//!
//! The fake upstream's `/login` sets an `HttpOnly` session cookie (`sid`) and a persistent one
//! (`keep`). Capturing on `/login` means the browser's reload of that page carries both, so a
//! passing run proves the copy includes the `HttpOnly` one, which page script could never read.
//!
//! The last cases check that the capture stops before its keys can land elsewhere: when the user
//! moves the mouse, says Not now, or switches away from the browser in attach mode.
use super::{SCREEN_LOCK, require_harness};
use ssoxy_core::testkit as upstream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

/// Where xtask put the `ssoxy` binary under test.
fn bin() -> PathBuf {
    std::env::var_os("SSOXY_BIN")
        .map(PathBuf::from)
        .expect("SSOXY_BIN is not set; run the e2e via `mise run e2e`")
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

/// Start Chrome on a throwaway `profile` at `origin`'s `page`, one of the fake upstream's logins, as
/// the user's running browser that attach mode opens its window in, and wait for the page. The
/// caller kills it.
fn start_logged_in(origin: &str, page: &str, profile: &Path) -> Child {
    #[cfg(not(target_os = "linux"))]
    let exe = CHROME;
    #[cfg(target_os = "linux")]
    let exe = chrome();
    let mut chrome = Command::new(exe)
        // On Linux attach mode reads the browser over AT-SPI, which it joins only when
        // accessibility is on at its start; a user who runs attach mode has turned it on.
        .env("ACCESSIBILITY_ENABLED", "1")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .arg(format!("{origin}{page}"))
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
    chrome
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

/// Run `ssoxy run <origin> --method capture` with `mode` flags, capturing on `capture_path`, and POST
/// through the proxy with the probe so the reply shows the cookies and the method that arrived.
fn capture_and_post(origin: &str, capture_path: &str, mode: &[&str]) -> Output {
    capture_with(origin, capture_path, mode, &[])
}

/// [`capture_and_post`], with `env` set for `ssoxy`.
fn capture_with(origin: &str, capture_path: &str, mode: &[&str], env: &[(&str, &str)]) -> Output {
    let probe_url = "SSOXY_PROBE_URL={url}".to_owned();
    let capture_url = format!("{origin}{capture_path}");
    let browser = super::browser();
    let bin = bin();
    let bin_str = bin.to_str().expect("ssoxy path is not UTF-8");
    let mut args = vec![
        "run",
        origin,
        "--method",
        "capture",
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
        // The probe's site is no subject of these cases: `allow` lets that one host through.
        .env(
            "SSOXY_CONFIG",
            upstream::allow_hosts(&std::env::temp_dir(), &["127.0.0.1"]),
        )
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy");
    eprintln!(
        "--- ssoxy stderr ({capture_path}, {:.1}s) ---\n{}",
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
    let mut chrome = start_logged_in(&origin, "/login", profile.path());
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
    let (port, endpoint) = wait_for_debugging_port(profile.path());
    let mut browser = Cdp::connect(port, &endpoint);
    let page = page_id(&mut browser, "/login");
    let opened = browser
        .call("Target.openDevTools", json!({ "targetId": page }))
        .expect("open DevTools");
    let devtools = opened["targetId"]
        .as_str()
        .unwrap_or_else(|| panic!("Chrome did not open DevTools: {opened}"))
        .to_owned();
    // DevTools' front end is a target with an endpoint of its own.
    let mut front = Cdp::connect(port, &format!("/devtools/page/{devtools}"));
    let mut window_of = |target: &str| {
        browser
            .call("Browser.getWindowForTarget", json!({ "targetId": target }))
            .map(|r| r["windowId"].as_u64())
    };
    // DevTools docks itself again as it starts, so undock until it sits in a window of its own.
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let undocked = front.call(
            "Runtime.evaluate",
            json!({ "expression": "InspectorFrontendHost.setIsDocked(false, () => {})" }),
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

/// The test's own DevTools connection to a Chrome it started with a debugging port, as a user's
/// would be. ssoxy's cdp crate speaks only over a pipe to a browser ssoxy starts (ADR 0025).
#[cfg(target_os = "macos")]
struct Cdp {
    ws: tungstenite::WebSocket<std::net::TcpStream>,
    next_id: u64,
}

#[cfg(target_os = "macos")]
impl Cdp {
    fn connect(port: u16, path: &str) -> Cdp {
        let stream = std::net::TcpStream::connect(("127.0.0.1", port))
            .expect("connect to Chrome's debugging port");
        let wait = std::time::Duration::from_secs(10);
        stream
            .set_read_timeout(Some(wait))
            .expect("set a read timeout");
        let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}{path}"), stream)
            .expect("open a DevTools connection");
        Cdp { ws, next_id: 0 }
    }

    /// Sends one command and waits for its reply, skipping events and other replies.
    fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = serde_json::json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(msg.to_string().into())
            .map_err(|e| e.to_string())?;
        loop {
            let tungstenite::Message::Text(text) = self.ws.read().map_err(|e| e.to_string())?
            else {
                continue;
            };
            let mut reply: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| e.to_string())?;
            if reply["id"].as_u64() == Some(id) {
                return match reply.get("error") {
                    Some(e) => Err(format!("{method} failed: {e}")),
                    None => Ok(reply["result"].take()),
                };
            }
        }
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
fn page_id(browser: &mut Cdp, path: &str) -> String {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let targets = browser
            .call("Target.getTargets", serde_json::json!({}))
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

/// The capture stopped before it copied anything, and stderr says why with one of `reasons`: the
/// command never ran, so no request went out.
fn assert_refused(out: &Output, reason: &str) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "the capture should have stopped:\n{stderr}"
    );
    assert!(
        stderr.contains(reason),
        "expected the capture to stop saying {reason:?}:\n{stderr}"
    );
    assert!(
        !stdout.contains("STATUS"),
        "the command must not have run:\n{stdout}"
    );
}

/// The page the attach refusal cases capture. The upstream holds it (`hold`) until the case has
/// seen another app in front, so the capture, which loads it before its next check, finds the
/// browser already displaced: left to run, it could check just before the other app took the front,
/// type there, and stop with an error about the keys instead (DevTools not opening). Another app
/// takes the front only once the capture has asked for the page, so the capture never stops
/// earlier, while it opens its window.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const STEAL_AFTER: &str = "/login?from=steal&hold";

/// Whether the capture asked `up` for [`STEAL_AFTER`].
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn loaded(up: &upstream::FakeUpstream) -> impl Fn() -> bool + Send + 'static {
    let requests = up.requests.clone();
    move || {
        let seen = requests.lock().unwrap_or_else(|e| e.into_inner());
        seen.iter().any(|r| r == STEAL_AFTER)
    }
}

/// Run `capture` while another thread calls `act` every `every`, standing in for a user or another
/// app, until the capture returns.
fn while_repeating(
    every: Duration,
    mut act: impl FnMut() + Send + 'static,
    capture: impl FnOnce() -> Output,
) -> Output {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = Arc::new(AtomicBool::new(false));
    let actor = std::thread::spawn({
        let done = Arc::clone(&done);
        move || {
            while !done.load(Ordering::Relaxed) {
                act();
                std::thread::sleep(every);
            }
        }
    });
    let out = capture();
    done.store(true, Ordering::Relaxed);
    actor.join().expect("the repeating action panicked");
    out
}

/// While the capture drives the browser, the user moves the mouse: it stops before its next keys
/// and says why, rather than type into whatever the user is doing. Without dialogs it asks no Try
/// again, so ssoxy stops at start. The moves come from this test, another process than ssoxy, which
/// is all that tells a user's input from ssoxy's own (see crates/ui/src/screen/hands.rs). Linux has
/// no such watch: the portal shows no input.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn stops_when_the_user_moves_the_mouse() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let mut step = 0;
    let nudge = move || {
        step += 1;
        nudge_mouse(if step % 2 == 0 { 40 } else { -40 });
    };
    let out = while_repeating(Duration::from_millis(200), nudge, || {
        capture_and_post(
            &up.origin(),
            "/login",
            &["--launch", "--user-data-dir", dir],
        )
    });
    assert_refused(&out, "used the keyboard or mouse");
}

/// With dialogs on, ssoxy asks "Can ssoxy use your screen?" in a task dialog on
/// the first request, before it types: Not now (Esc) fails that request with a 503 that says why.
/// The harness sets `CI`, which turns dialogs off, so the run turns them on.
#[cfg(windows)]
#[test]
fn asks_before_it_takes_the_screen() {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};
    use windows::core::w;
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // The dialog comes up above other windows but without the focus, so it is brought to the
    // front first, as the user's click on it would.
    let answer = std::thread::spawn(|| {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let dialog = loop {
            // A task dialog's class is #32770; its title is the program's name.
            // SAFETY: plain Win32 lookups.
            let found = unsafe { FindWindowW(w!("#32770"), w!("ssoxy")) };
            if let Ok(hwnd) = found
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
            {
                break hwnd;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no \"ssoxy\" dialog showed within 30 seconds"
            );
            std::thread::sleep(Duration::from_millis(200));
        };
        std::thread::sleep(Duration::from_secs(1));
        assert!(to_front(dialog), "could not bring the dialog to the front");
        press(VK_ESCAPE);
    });
    let up = upstream::start();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = capture_with(
        &up.origin(),
        "/login",
        &["--launch", "--user-data-dir", dir],
        &[("SSOXY_ASK", "always")],
    );
    if let Err(e) = answer.join() {
        std::panic::resume_unwind(e);
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 503") && stdout.contains("you chose Not now"),
        "Not now should fail the request and say why:\n{stdout}"
    );
    assert!(!stdout.contains(upstream::SESSION_VALUE), "{stdout}");
}

/// Bring `hwnd` to the foreground, as a click on it would, and say whether it got there. Windows
/// lets a background process do that only with its input attached to the foreground thread's.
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

/// The name of the app in front, as Launch Services (`lsappinfo`) says: its `info` line starts
/// with `"<name>" ASN:…`.
#[cfg(target_os = "macos")]
fn front_app_name() -> Option<String> {
    let run = |args: &[&str]| {
        let out = Command::new("lsappinfo").args(args).output().ok()?;
        String::from_utf8(out.stdout).ok()
    };
    let info = run(&["info", run(&["front"])?.trim()])?;
    Some(info.split('"').nth(1)?.to_owned())
}

/// Attach mode types into the user's browser only while it is the frontmost app, and never takes
/// the front back. With Finder brought to the front over and over once the capture loaded its page,
/// standing in for the user switching to a terminal, it must stop at its next check rather than send
/// keys to Finder.
#[cfg(target_os = "macos")]
#[test]
fn attach_refuses_when_the_browser_is_not_frontmost() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_logged_in(&origin, "/login", profile.path());
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let (loaded, release) = (loaded(&up), up.releaser());
    let finder = move || {
        if !loaded() {
            return;
        }
        let opened = Command::new("open").args(["-a", "Finder"]).status();
        assert!(
            opened.is_ok_and(|s| s.success()),
            "could not bring Finder to the front"
        );
        // The page is held until Finder is the app in front (as Launch Services sees it, which
        // `open` returning does not say), so no check of the capture's comes before.
        if front_app_name().as_deref() == Some("Finder") {
            release();
        }
    };
    let out = while_repeating(Duration::from_millis(500), finder, || {
        capture_and_post(&origin, STEAL_AFTER, &["--attach", "--user-data-dir", dir])
    });
    let _ = chrome.kill();
    let _ = chrome.wait();
    assert_refused(&out, "is no longer the frontmost app");
}

/// Attach mode types only while its window is the active one, and Wayland lets no program take the
/// focus back. A second Chrome on a profile of its own, started without accessibility so it is not
/// on the bus and cannot pass for the user's, opens a new window every second once the capture
/// asked for its page, standing in for the user switching to a terminal. The page is held until one
/// of those windows has asked the upstream for its own page, so the capture's next check finds the
/// browser displaced. It must stop there rather than type.
#[cfg(target_os = "linux")]
#[test]
fn attach_refuses_when_the_browser_is_not_the_active_window() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut user = start_logged_in(&origin, "/login", profile.path());
    let other_profile = tempfile::tempdir().expect("make a second throwaway profile");
    let other_dir = other_profile.path().to_owned();
    let other_chrome = move |page: &str| {
        let mut cmd = Command::new(chrome());
        cmd.env_remove("ACCESSIBILITY_ENABLED")
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--new-window",
            ])
            .arg(format!("--user-data-dir={}", other_dir.display()))
            .arg(page)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    };
    let mut other = other_chrome("about:blank")
        .spawn()
        .expect("launch a second Chrome");
    // Up before the next launches hand their windows to it.
    std::thread::sleep(Duration::from_secs(5));
    // A launch that hands its window to the running browser exits at once. The launches are kept,
    // not waited on, so one that does not can never hold up the capture, and none outlives the
    // test as a browser of its own once `other` is gone.
    let launchers = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (loaded, kept, release) = (loaded(&up), launchers.clone(), up.releaser());
    // Its windows load a page of the upstream, which is how this case knows one exists: the
    // desktop has no active-window query to ask, and a window asks for its page once it is open.
    let (requests, stolen) = (up.requests.clone(), format!("{origin}/stolen"));
    let steal = move || {
        if loaded()
            && let Ok(launcher) = other_chrome(&stolen).spawn()
        {
            kept.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(launcher);
        }
        let seen = requests.lock().unwrap_or_else(|e| e.into_inner());
        if seen.iter().any(|r| r == "/stolen") {
            release();
        }
    };
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let out = while_repeating(Duration::from_secs(1), steal, || {
        capture_and_post(&origin, STEAL_AFTER, &["--attach", "--user-data-dir", dir])
    });
    let mut launchers = std::mem::take(&mut *launchers.lock().unwrap_or_else(|e| e.into_inner()));
    for c in launchers.iter_mut().chain([&mut user, &mut other]) {
        let _ = c.kill();
        let _ = c.wait();
    }
    assert_refused(&out, "is no longer the active window");
}

/// The address bar completes a typed URL from history, inline, with the completion selected. After
/// a capture on `/login?from=history`, typing the next capture's `/login` shows
/// `/login?from=history` until the Delete that drops the completion arrives; the capture must still
/// press Enter on `/login` alone, and refuses if the address bar holds anything else. The browser
/// starts on `/csp-login`, the same login, so `/login` itself is not in its history. Linux only for
/// now: the Windows and macOS drivers have not been run against it.
#[cfg(target_os = "linux")]
#[test]
fn attach_types_past_a_completion_from_history() {
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let mut chrome = start_logged_in(&origin, "/csp-login", profile.path());
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let mut outs = Vec::new();
    for path in ["/login?from=history", "/login"] {
        outs.push(capture_and_post(
            &origin,
            path,
            &["--attach", "--user-data-dir", dir],
        ));
        assert!(
            chrome.try_wait().expect("check Chrome").is_none(),
            "Chrome exited by the capture of {path}"
        );
    }
    let _ = chrome.kill();
    let _ = chrome.wait();
    for out in &outs {
        assert_replayed(out);
    }
}
