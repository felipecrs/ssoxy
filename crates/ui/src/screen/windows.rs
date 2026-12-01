//! Windows implementation of the screen method: drive the address bar with `enigo` to
//! `view-source:<url>`, then read the raw body with the browser's own select-all + copy and the
//! clipboard (`arboard`). Chrome does not expose the page body to UI Automation, but it does expose
//! the browser frame, so the omnibox URL is read from UIA to confirm the page and settle the load.
//! See ADR 0006.
use crate::screen::{
    Fetched, Read, ScreenOptions, clipboard_sentinel, interpret, omnibox_shows, view_source_url,
};
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use uiautomation::UIAutomation;
use uiautomation::UIElement;
use uiautomation::controls::ControlType;
use uiautomation::patterns::UIValuePattern;
use url::Url;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
    ShowWindow,
};
use windows::core::BOOL;

/// Poll interval while waiting for the page to load and the clipboard to fill.
const POLL: Duration = Duration::from_millis(300);

/// Fetch `target` through the browser and return its validated body (or a logged-out signal).
pub(crate) fn fetch(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    let host = target
        .host_str()
        .ok_or_else(|| anyhow!("target URL has no host"))?
        .to_owned();
    let window_match = opts.window.clone().unwrap_or_else(|| host.clone());
    let view_source = view_source_url(target);

    // Launch mode opens its own window to drive; attach mode uses whatever window the user focused.
    // Both then type `view-source:<url>` into the address bar: Chrome ignores `view-source:` passed
    // as a command-line argument, so it has to go through the omnibox either way.
    let mut child: Option<Child> = None;
    let result = (|| -> Result<Fetched> {
        // In launch mode we own the window and keep its handle to re-confirm focus before each
        // keystroke burst. In attach mode there is no handle: the caller owns focus (see `browser`).
        let mut target_hwnd = None;
        if opts.launch {
            let c = launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = c.id();
            child = Some(c);
            // Let the new window come up before we foreground it.
            std::thread::sleep(Duration::from_millis(1500));
            // enigo types into the foreground window, so bring ours there and confirm it, rather
            // than typing into whatever else had focus (which is why the read timed out on CI).
            target_hwnd = Some(focus_launched_window(pid, &host, opts.timeout)?);
        }
        drive_and_read(
            target,
            &view_source,
            &window_match,
            &host,
            opts.timeout,
            opts.browser,
            target_hwnd,
        )
    })();

    // Launch mode cleans up the window it opened. With a throwaway --user-data-dir this closes only
    // that profile's window; without one it opened your normal profile, so this closes a window of
    // your real browser. Attach mode launches nothing and touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate to `view_source`, confirm the browser settled on that exact page, then copy the body.
fn drive_and_read(
    target: &Url,
    view_source: &str,
    window_match: &str,
    host: &str,
    timeout_secs: u64,
    kind: BrowserKind,
    target_hwnd: Option<HWND>,
) -> Result<Fetched> {
    ensure_foreground(target_hwnd)?;
    drive_address_bar(view_source)?;
    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));

    // Load-settle via the omnibox. The page body is not on UIA for Chrome, but the browser frame is,
    // so poll the address bar until its URL holds steady across two reads. There is no visible DOM
    // load event, so a stable omnibox value is the heuristic for "the navigation finished".
    let Some(settled) = wait_for_stable_omnibox(&auto, window_match, deadline) else {
        bail!(
            "{host}: could not read {}'s address bar to confirm the page loaded within {timeout_secs}s. \
             Is the browser window focused?",
            browser_name(kind)
        );
    };
    // Trust the read only if the omnibox shows the exact view-source page requested. A redirect to
    // another host (a login page) or any other page is a logged-out session, never a stale body.
    if !omnibox_shows(target, &settled) {
        return Ok(Fetched::LoggedOut);
    }

    // Copy the raw body off the view-source page. A stable omnibox does not mean the body finished
    // streaming, and a large body can copy partially, so retry select-all + copy and re-read until
    // the clipboard parses as a complete body (or a login page), or time runs out.
    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let read = copy_until_complete(&mut clip, target_hwnd, deadline)?;
    // Don't leave this session-gated body on the clipboard for clipboard history (Win+V) to keep.
    let _ = clip.clear();

    match read {
        Read::Body(body) => Ok(Fetched::Body(body)),
        Read::LoggedOut => Ok(Fetched::LoggedOut),
        Read::Incomplete => bail!(
            "{host}: could not read a complete JSON body from {} within {timeout_secs}s. The body may \
             not be JSON, or the window did not keep focus for the copy.",
            browser_name(kind)
        ),
    }
}

/// Select-all + copy, then read the clipboard, retrying until the copied text is a complete body or
/// a login page, or the deadline passes (then the last reading, `Incomplete`, is returned). Each
/// attempt arms a fresh sentinel so a copy that silently does nothing cannot pass a previous
/// request's body off as this one, and re-confirms focus so the keystrokes land in the right window.
fn copy_until_complete(
    clip: &mut Clipboard,
    target_hwnd: Option<HWND>,
    deadline: Instant,
) -> Result<Read> {
    loop {
        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        ensure_foreground(target_hwnd)?;
        select_all_copy()?;
        if let Some(copied) = wait_for_clipboard(clip, &sentinel, deadline) {
            match interpret(&copied) {
                // A partial copy mid-stream: let the body finish and try again.
                Read::Incomplete => {}
                done => return Ok(done),
            }
        }
        if Instant::now() >= deadline {
            return Ok(Read::Incomplete);
        }
        std::thread::sleep(POLL);
    }
}

/// Type `Ctrl+L`, the URL, then Enter into the focused window. In launch mode that is the window
/// ssoxy just opened; in attach mode the user must have focused their browser first. This is the
/// visible, watchable step that is the point of the method.
fn drive_address_bar(url: &str) -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("could not start input injection: {e}"))?;
    let key = |e: &mut Enigo, k: Key, d: Direction| {
        e.key(k, d)
            .map_err(|err| anyhow!("key event failed: {err}"))
    };
    key(&mut enigo, Key::Control, Direction::Press)?;
    key(&mut enigo, Key::Unicode('l'), Direction::Click)?;
    key(&mut enigo, Key::Control, Direction::Release)?;
    enigo
        .text(url)
        .map_err(|e| anyhow!("typing the URL failed: {e}"))?;
    key(&mut enigo, Key::Return, Direction::Click)?;
    Ok(())
}

/// `Ctrl+A` then `Ctrl+C` into the focused window. After Enter in the omnibox the browser moves
/// focus to the page, so this selects and copies the rendered `view-source` text.
fn select_all_copy() -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("could not start input injection: {e}"))?;
    let chord = |e: &mut Enigo, c: char| -> Result<()> {
        e.key(Key::Control, Direction::Press)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        e.key(Key::Unicode(c), Direction::Click)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        e.key(Key::Control, Direction::Release)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        Ok(())
    };
    chord(&mut enigo, 'a')?;
    std::thread::sleep(Duration::from_millis(100));
    chord(&mut enigo, 'c')?;
    Ok(())
}

/// Open a blank browser window to drive (launch mode). With a `user_data_dir` it is a throwaway
/// profile clear of the real session; without one it opens the user's normal profile.
fn launch(kind: BrowserKind, user_data_dir: Option<&std::path::Path>) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("about:blank")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window")
        // Keep the browser's own output off ssoxy's streams.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("launching {}", exe.display()))
}

/// Bring the window of the browser we launched (process `pid`) to the foreground and confirm it is
/// there, so the `Ctrl+L`/typing lands in it. `enigo` injects into the foreground window, and a
/// freshly launched window does not reliably take focus, so without this the keystrokes go to
/// whatever else had focus and the navigation never happens (the read then times out reading the
/// omnibox). Fails with a clear error if the window cannot be foregrounded, rather than typing into
/// the void; a headless or locked desktop session (as on a hosted CI runner) is where that happens.
fn focus_launched_window(pid: u32, host: &str, timeout_secs: u64) -> Result<HWND> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    // Match by PID: before we navigate, the window title is "about:blank"/"New Tab", not the host.
    let hwnd = loop {
        if let Some(h) = find_window_for_pid(pid) {
            break h;
        }
        if Instant::now() >= deadline {
            bail!(
                "{host}: the launched browser never showed a window to drive within {timeout_secs}s"
            );
        }
        std::thread::sleep(POLL);
    };
    loop {
        bring_to_foreground(hwnd);
        if is_foreground(hwnd) {
            return Ok(hwnd);
        }
        if Instant::now() >= deadline {
            bail!(
                "{host}: could not bring the launched browser window to the foreground within \
                 {timeout_secs}s, so the typed URL would not reach it. This desktop session may not \
                 allow foregrounding a window (common on hosted CI runners)."
            );
        }
        std::thread::sleep(POLL);
    }
}

/// The first visible, titled top-level window owned by `pid`, or `None`. Chrome's real browser
/// window is visible and titled; its hidden helper windows are not, so they are skipped.
fn find_window_for_pid(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        hwnd: Option<HWND>,
    }
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` carries the &mut Find that `find_window_for_pid` keeps alive across the
        // whole EnumWindows call.
        let find = unsafe { &mut *(lparam.0 as *mut Find) };
        let mut wpid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut wpid)) };
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let titled = unsafe { GetWindowTextLengthW(hwnd) } > 0;
        if wpid == find.pid && visible && titled {
            find.hwnd = Some(hwnd);
            return BOOL(0); // stop enumerating
        }
        BOOL(1) // keep going
    }
    let mut find = Find { pid, hwnd: None };
    // EnumWindows returns Err when the callback stops it early; the answer is read from `find`.
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut find as *mut _ as isize)) };
    find.hwnd
}

/// The background-process foreground dance: a process that is not itself in the foreground cannot
/// just call `SetForegroundWindow`, so attach our input queue to the current foreground thread's
/// first, which lets the call through.
fn bring_to_foreground(hwnd: HWND) {
    unsafe {
        let our = GetCurrentThreadId();
        let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let attach = fg_thread != 0 && fg_thread != our;
        if attach {
            let _ = AttachThreadInput(our, fg_thread, true);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attach {
            let _ = AttachThreadInput(our, fg_thread, false);
        }
    }
}

fn is_foreground(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd }
}

/// Make sure the window we are about to type into still has the foreground before each keystroke
/// burst. enigo injects into whatever is foregrounded, so a focus change between steps would send
/// keystrokes to the wrong window. In launch mode `target` is the window ssoxy opened, and a
/// transient focus steal on a real desktop is reclaimed once before giving up. In attach mode it is
/// `None`: the caller owns focus (see [`ScreenOptions::browser`]), so this is a no-op.
fn ensure_foreground(target: Option<HWND>) -> Result<()> {
    let Some(hwnd) = target else { return Ok(()) };
    if is_foreground(hwnd) {
        return Ok(());
    }
    bring_to_foreground(hwnd);
    std::thread::sleep(POLL);
    if is_foreground(hwnd) {
        return Ok(());
    }
    bail!(
        "the launched browser window lost foreground focus and could not reclaim it before the \
         keystrokes were sent; aborted rather than typing into another window"
    );
}

/// Poll the omnibox until its URL holds steady across two reads, or time runs out. Returns the last
/// value seen (so a timed-out poll still lets the caller judge where the browser ended up).
fn wait_for_stable_omnibox(
    auto: &UIAutomation,
    window_match: &str,
    deadline: Instant,
) -> Option<String> {
    let mut prev: Option<String> = None;
    loop {
        if let Some(url) = read_omnibox(auto, window_match) {
            if prev.as_deref() == Some(url.as_str()) {
                return Some(url);
            }
            prev = Some(url);
        }
        if Instant::now() >= deadline {
            return prev;
        }
        std::thread::sleep(POLL);
    }
}

/// The address-bar URL, read from the browser frame that UIA does expose. Takes the first Edit
/// control under the window whose text looks like a URL.
fn read_omnibox(auto: &UIAutomation, window_match: &str) -> Option<String> {
    let window = auto
        .create_matcher()
        .contains_name(window_match)
        .control_type(ControlType::Window)
        .timeout(400)
        .find_first()
        .ok()?;
    let edits = auto
        .create_matcher()
        .from(window)
        .control_type(ControlType::Edit)
        .timeout(400)
        .find_all()
        .ok()?;
    edits.iter().find_map(edit_url_value)
}

/// The URL an Edit control holds, if it looks like one. The omnibox exposes the current URL as its
/// ValuePattern value, or on some builds as its Name.
fn edit_url_value(e: &UIElement) -> Option<String> {
    let looks_url = |s: &str| {
        let t = s.trim();
        t.starts_with("view-source:") || t.starts_with("http://") || t.starts_with("https://")
    };
    if let Ok(p) = e.get_pattern::<UIValuePattern>()
        && let Ok(v) = p.get_value()
        && looks_url(&v)
    {
        return Some(v.trim().to_owned());
    }
    if let Ok(name) = e.get_name()
        && looks_url(&name)
    {
        return Some(name.trim().to_owned());
    }
    None
}

/// Wait for the clipboard to change from `sentinel` to a non-empty value, or time out.
fn wait_for_clipboard(clip: &mut Clipboard, sentinel: &str, deadline: Instant) -> Option<String> {
    loop {
        std::thread::sleep(POLL);
        if let Ok(text) = clip.get_text()
            && text != sentinel
            && !text.trim().is_empty()
        {
            return Some(text);
        }
        if Instant::now() >= deadline {
            return None;
        }
    }
}

/// First existing executable for `kind` among its standard install locations.
fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    let pf = env("ProgramFiles");
    let pf86 = env("ProgramFiles(x86)");
    let local = env("LOCALAPPDATA");
    let join =
        |base: &Option<String>, rest: &str| base.as_ref().map(|b| PathBuf::from(b).join(rest));

    let rel: &[&str] = match kind {
        BrowserKind::Chrome => &[r"Google\Chrome\Application\chrome.exe"],
        BrowserKind::Edge => &[r"Microsoft\Edge\Application\msedge.exe"],
        BrowserKind::Brave => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        BrowserKind::Chromium => &[r"Chromium\Application\chrome.exe"],
        BrowserKind::Vivaldi => &[r"Vivaldi\Application\vivaldi.exe"],
    };
    let candidates = rel.iter().flat_map(|r| {
        [join(&pf, r), join(&pf86, r), join(&local, r)]
            .into_iter()
            .flatten()
    });
    for path in candidates {
        if path.exists() {
            return Ok(path);
        }
    }
    bail!(
        "could not find {} in its standard install locations; the screen method's launch mode needs \
         it on disk",
        browser_name(kind)
    )
}

fn browser_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Edge => "Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}
