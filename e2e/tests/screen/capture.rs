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
    if !require_harness() {
        return;
    }
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let dir = profile.path().to_str().expect("profile path is not UTF-8");
    let mut chrome = Command::new(CHROME)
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
        .expect("start Chrome");
    // The user opens DevTools on the /login tab and undocks it into a window of its own, titled
    // "DevTools - <the tab's URL>", over remote debugging, since only keys could do it otherwise.
    // Undocking it this way leaves the profile's dock setting alone, so ssoxy's DevTools docks.
    let port = wait_for_debugging_port(profile.path());
    let page = page_id(port, "/login");
    let mut cdp = Cdp::connect(port);
    let opened = cdp.call(
        "Target.openDevTools",
        &format!(r#"{{"targetId":"{page}"}}"#),
        None,
    );
    let devtools = json_str(&opened, "targetId")
        .unwrap_or_else(|| panic!("Chrome did not open DevTools: {opened}"));
    let attached = cdp.call(
        "Target.attachToTarget",
        &format!(r#"{{"targetId":"{devtools}","flatten":true}}"#),
        None,
    );
    let session = json_str(&attached, "sessionId")
        .unwrap_or_else(|| panic!("could not attach to DevTools: {attached}"));
    // DevTools docks itself again as it starts, so undock until it sits in a window of its own.
    let window_of = |cdp: &mut Cdp, target: &str| {
        let reply = cdp.call(
            "Browser.getWindowForTarget",
            &format!(r#"{{"targetId":"{target}"}}"#),
            None,
        );
        let id = reply.find("\"windowId\":").map(|i| {
            reply[i + 11..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        });
        (id, reply)
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        cdp.call(
            "Runtime.evaluate",
            r#"{"expression":"InspectorFrontendHost.setIsDocked(false, () => {})"}"#,
            Some(&session),
        );
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let (tab, tab_reply) = window_of(&mut cdp, &page);
        let (own, own_reply) = window_of(&mut cdp, &devtools);
        if tab.is_some() && own.is_some() && tab != own {
            break;
        }
        assert!(
            std::time::Instant::now() < end,
            "could not undock the user's DevTools:\n{tab_reply}\n{own_reply}"
        );
    }
    wait_for_login_window();
    let out = capture_and_post(&origin, "/redirect", &["--attach", "--user-data-dir", dir]);
    let _ = chrome.kill();
    let _ = chrome.wait();
    assert_replayed(&out);
}

/// The port Chrome's remote debugging listens on, from the file it writes into the profile.
#[cfg(target_os = "macos")]
fn wait_for_debugging_port(profile: &std::path::Path) -> u16 {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Some(port) = std::fs::read_to_string(profile.join("DevToolsActivePort"))
            .ok()
            .and_then(|t| t.lines().next()?.trim().parse().ok())
        {
            return port;
        }
        assert!(
            std::time::Instant::now() < end,
            "Chrome never wrote DevToolsActivePort"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// GET `path` from Chrome's remote debugging HTTP endpoint, or curl's error.
#[cfg(target_os = "macos")]
fn debugging_get(port: u16, path: &str) -> String {
    let out = Command::new("curl")
        .args(["--silent", "--show-error", "--max-time", "5"])
        .arg(format!("http://127.0.0.1:{port}{path}"))
        .output()
        .expect("run curl");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The first string value of `key` in Chrome's JSON, pretty-printed or not.
#[cfg(target_os = "macos")]
fn json_str(json: &str, key: &str) -> Option<String> {
    let after = &json[json.find(&format!("\"{key}\":"))? + key.len() + 3..];
    let rest = after.trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_owned())
}

/// A CDP connection to the browser endpoint over a bare WebSocket, enough for a few commands.
#[cfg(target_os = "macos")]
struct Cdp {
    ws: std::net::TcpStream,
    reader: std::io::BufReader<std::net::TcpStream>,
    id: u32,
}

#[cfg(target_os = "macos")]
impl Cdp {
    fn connect(port: u16) -> Self {
        use std::io::{BufRead, Write};
        let version = debugging_get(port, "/json/version");
        let url = json_str(&version, "webSocketDebuggerUrl")
            .unwrap_or_else(|| panic!("no browser endpoint in {version}"));
        let path = &url[url.find("/devtools/").expect("endpoint path")..];
        let mut ws = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to Chrome");
        ws.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("set a read timeout");
        write!(
            ws,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        )
        .expect("send the WebSocket handshake");
        let mut reader = std::io::BufReader::new(ws.try_clone().expect("clone the socket"));
        let mut line = String::new();
        while reader.read_line(&mut line).expect("read the handshake") > 2 {
            line.clear();
        }
        Cdp { ws, reader, id: 0 }
    }

    /// Send `method` with `params` (JSON), to `session` if given, and return its reply, skipping
    /// the events that arrive before it.
    fn call(&mut self, method: &str, params: &str, session: Option<&str>) -> String {
        use std::io::{Read, Write};
        self.id += 1;
        let session = session
            .map(|s| format!(r#","sessionId":"{s}""#))
            .unwrap_or_default();
        let command = format!(
            r#"{{"id":{},"method":"{method}","params":{params}{session}}}"#,
            self.id
        );
        // One masked text frame (a zero mask leaves the payload as is), under 64 KiB.
        let len = command.len();
        let mut frame = vec![0x81u8];
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        frame.extend_from_slice(&[0, 0, 0, 0]);
        frame.extend_from_slice(command.as_bytes());
        self.ws.write_all(&frame).expect("send the command");
        loop {
            // Chrome's frames: unmasked text, one per message.
            let mut head = [0u8; 2];
            self.reader.read_exact(&mut head).expect("read a reply");
            let len = match head[1] & 0x7f {
                126 => {
                    let mut n = [0u8; 2];
                    self.reader.read_exact(&mut n).expect("read a length");
                    u16::from_be_bytes(n) as usize
                }
                127 => {
                    let mut n = [0u8; 8];
                    self.reader.read_exact(&mut n).expect("read a length");
                    u64::from_be_bytes(n) as usize
                }
                n => n as usize,
            };
            let mut body = vec![0u8; len];
            self.reader.read_exact(&mut body).expect("read a message");
            let message = String::from_utf8_lossy(&body).into_owned();
            if message.starts_with(&format!(r#"{{"id":{},"#, self.id)) {
                return message;
            }
        }
    }
}

/// The id of the page whose URL contains `path`, from the remote debugging target list.
#[cfg(target_os = "macos")]
fn page_id(port: u16, path: &str) -> String {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let list = debugging_get(port, "/json/list");
        // Each target is an object with "id" before "url"; take the id of the one on `path`.
        let found = list
            .split('{')
            .find(|t| t.contains(path))
            .and_then(|t| json_str(t, "id"));
        if let Some(id) = found {
            return id;
        }
        assert!(
            std::time::Instant::now() < end,
            "Chrome never listed a page on {path}:\n{list}"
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
