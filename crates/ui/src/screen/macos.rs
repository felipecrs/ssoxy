//! macOS implementation of the screen method, the same read as `windows`: type `view-source:<url>`
//! into the address bar with `enigo` (Cmd+L, the URL, Return), confirm the page from the browser
//! window's title, then copy the body with the browser's own Cmd+A/Cmd+C and read it off the
//! clipboard (`arboard`). See ADR 0006.
//!
//! The title is read through the Accessibility API (AXUIElement), which needs only the
//! Accessibility grant that typing needs anyway. It is the same accessible title UI Automation reports
//! on Windows (`view-source:<host/path> - Google Chrome`), so [`title_shows`] checks both. The page
//! body is never read from the accessibility tree: the clipboard read is the one Windows verified,
//! and it does not depend on how a browser exposes its web content.
use crate::screen::{
    Fetched, Read, ScreenOptions, clipboard_sentinel, interpret, title_shows, view_source_url,
};
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, NewConError, Settings};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFBoolean, CFRetained, CFString, CFType};
use objc2_foundation::NSString;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::ptr::NonNull;
use std::time::{Duration, Instant};
use url::Url;

/// Poll interval while waiting for the page to load and the clipboard to fill.
const POLL: Duration = Duration::from_millis(300);

/// Fetch `target` through the browser and return its validated body (or a logged-out signal).
pub(crate) fn fetch(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    let host = target
        .host_str()
        .ok_or_else(|| anyhow!("target URL has no host"))?
        .to_owned();
    let window_match = opts.window.clone().unwrap_or_else(|| host.clone());
    // Without the Accessibility grant macOS drops synthetic keystrokes silently and hides window
    // titles, so stop here, before opening or typing into anything.
    input()?;

    let mut child: Option<Child> = None;
    let result = (|| -> Result<Fetched> {
        // In launch mode we own the browser and re-confirm it is frontmost before each keystroke
        // burst. In attach mode the caller owns focus (see `ScreenOptions::browser`); we only
        // find which running instance of the browser that is, and refuse to type if none is.
        let owned = if opts.launch {
            let c = launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = i32::try_from(c.id()).context("browser PID out of range")?;
            child = Some(c);
            // Let the new window come up before we bring it to the front.
            std::thread::sleep(Duration::from_millis(1500));
            focus_launched_app(pid, &host, opts.timeout)?;
            Some(pid)
        } else {
            None
        };
        let app = match owned {
            Some(pid) => pid,
            None => frontmost_instance(opts.browser)?,
        };
        drive_and_read(target, &window_match, &host, opts, app, owned)
    })();

    // Launch mode cleans up the browser it opened; attach mode touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate to the view-source page, confirm the browser settled on it, then copy the body.
fn drive_and_read(
    target: &Url,
    window_match: &str,
    host: &str,
    opts: &ScreenOptions,
    app: i32,
    owned: Option<i32>,
) -> Result<Fetched> {
    let timeout_secs = opts.timeout;
    ensure_frontmost(owned)?;
    drive_address_bar(&view_source_url(target))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));

    // No page-load event is visible from outside, so a title that holds steady across two reads
    // is the heuristic for "the navigation finished", as on Windows.
    let Some(settled) = wait_for_stable_title(target, app, window_match, deadline) else {
        bail!(
            "{host}: could not read {}'s window title to confirm the page loaded within \
             {timeout_secs}s. Is the browser window focused?",
            browser_name(opts.browser)
        );
    };
    // Trust the read only if the title shows the exact view-source page requested. A redirect to
    // another host (a login page) or any other page is a logged-out session, never a stale body.
    if title_shows(target, &settled) != Some(true) {
        return Ok(Fetched::LoggedOut);
    }

    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let read = copy_until_complete(&mut clip, owned, deadline)?;
    // Don't leave this session-gated body on the clipboard. Universal Clipboard may already have
    // offered it to the user's other Apple devices; clearing cannot retract that.
    let _ = clip.clear();

    match read {
        Read::Body(body) => Ok(Fetched::Body(body)),
        Read::LoggedOut => Ok(Fetched::LoggedOut),
        Read::Incomplete => bail!(
            "{host}: could not read a complete JSON body from {} within {timeout_secs}s. The body \
             may not be JSON, or the window did not keep focus for the copy.",
            browser_name(opts.browser)
        ),
    }
}

/// Select-all + copy, then read the clipboard, retrying until the copied text is a complete body or
/// a login page, or the deadline passes. Each attempt arms a fresh sentinel so a copy that silently
/// does nothing cannot pass a previous request's body off as this one.
fn copy_until_complete(
    clip: &mut Clipboard,
    owned: Option<i32>,
    deadline: Instant,
) -> Result<Read> {
    loop {
        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        ensure_frontmost(owned)?;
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

/// An input injector, or a clear error when macOS has not granted Accessibility. `enigo` shows the
/// system's own permission prompt the first time; ssoxy never grants or bypasses it.
fn input() -> Result<Enigo> {
    Enigo::new(&Settings::default()).map_err(|e| match e {
        NewConError::NoPermission => anyhow!(
            "macOS has not given this program the Accessibility permission, which typing into the \
             browser and reading its window title need. Allow the app you run ssoxy-ui from (your \
             terminal) in System Settings > Privacy & Security > Accessibility, then run it again."
        ),
        e => anyhow!("could not start input injection: {e}"),
    })
}

/// Press `key` with Command held.
fn command(enigo: &mut Enigo, key: char) -> Result<()> {
    let ev = |e: &mut Enigo, k: Key, d: Direction| {
        e.key(k, d)
            .map_err(|err| anyhow!("key event failed: {err}"))
    };
    ev(enigo, Key::Meta, Direction::Press)?;
    ev(enigo, Key::Unicode(key), Direction::Click)?;
    ev(enigo, Key::Meta, Direction::Release)
}

/// Type `Cmd+L`, the URL, then Return into the frontmost window.
fn drive_address_bar(url: &str) -> Result<()> {
    let mut enigo = input()?;
    command(&mut enigo, 'l')?;
    enigo
        .text(url)
        .map_err(|e| anyhow!("typing the URL failed: {e}"))?;
    enigo
        .key(Key::Return, Direction::Click)
        .map_err(|e| anyhow!("key event failed: {e}"))
}

/// `Cmd+A` then `Cmd+C`. After Return in the address bar the browser moves focus to the page, so
/// this selects and copies the rendered `view-source` text.
fn select_all_copy() -> Result<()> {
    let mut enigo = input()?;
    command(&mut enigo, 'a')?;
    std::thread::sleep(Duration::from_millis(100));
    command(&mut enigo, 'c')
}

/// Open a blank browser window to drive (launch mode). With a `user_data_dir` it is a throwaway
/// profile clear of the real session; without one it opens the user's normal profile. The binary
/// inside the app bundle is run directly, not through `open`, so the child's PID is the browser
/// process that owns the window.
fn launch(kind: BrowserKind, user_data_dir: Option<&std::path::Path>) -> Result<Child> {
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

/// Wait for the launched browser (process `pid`) to show a window, then bring it to the front and
/// confirm it is there, so the keystrokes land in it: `enigo` posts to whichever app is frontmost.
fn focus_launched_app(pid: i32, host: &str, timeout_secs: u64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    while window_title(pid).is_none() {
        if Instant::now() >= deadline {
            bail!(
                "{host}: the launched browser never showed a window to drive within {timeout_secs}s"
            );
        }
        std::thread::sleep(POLL);
    }
    if std::env::var_os("SSOXY_UI_DIAG").is_some() {
        diag::run(pid);
    }
    loop {
        if is_frontmost(pid) {
            return Ok(());
        }
        bring_to_front(pid);
        if Instant::now() >= deadline {
            bail!(
                "{host}: could not bring the launched browser to the front within {timeout_secs}s, \
                 so the typed URL would not reach it"
            );
        }
        std::thread::sleep(POLL);
    }
}

/// Make sure the app we are about to type into is still frontmost before each keystroke burst. In
/// launch mode a transient focus steal is reclaimed once before giving up; in attach mode (`None`)
/// the caller owns focus, so this is a no-op.
fn ensure_frontmost(owned: Option<i32>) -> Result<()> {
    let Some(pid) = owned else { return Ok(()) };
    if is_frontmost(pid) {
        return Ok(());
    }
    bring_to_front(pid);
    std::thread::sleep(POLL);
    if is_frontmost(pid) {
        return Ok(());
    }
    bail!(
        "the launched browser lost the front and could not reclaim it before the keystrokes were \
         sent; aborted rather than typing into another app"
    );
}

/// Ask app `pid` to become frontmost.
fn bring_to_front(pid: i32) {
    // SAFETY: AXUIElementCreateApplication accepts any PID; a dead one just yields an element whose
    // calls fail. The value is a CFBoolean, the type AXFrontmost takes.
    unsafe {
        let app = AXUIElement::new_application(pid);
        let _ = app.set_attribute_value(
            &CFString::from_static_str("AXFrontmost"),
            CFBoolean::new(true),
        );
    }
}

/// Whether app `pid` is the frontmost app, the one that gets keystrokes, asked of the app itself
/// through its `AXFrontmost` attribute. The system-wide `AXFocusedApplication` is no substitute: on
/// a hosted macOS runner it had no value even while Chrome was frontmost.
fn is_frontmost(pid: i32) -> bool {
    // SAFETY: see `bring_to_front`.
    let app = unsafe { AXUIElement::new_application(pid) };
    copy_attr(&app, "AXFrontmost")
        .and_then(|v| v.downcast::<CFBoolean>().ok())
        .is_some_and(|v| v.as_bool())
}

/// Attach mode: the PID of the running instance of `kind` that is frontmost. Attach mode types into
/// the frontmost app, so if that is not the named browser (a terminal, a chat app) this refuses
/// rather than typing the URL into it.
fn frontmost_instance(kind: BrowserKind) -> Result<i32> {
    let id = NSString::from_str(bundle_id(kind));
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&id)
        .iter()
        .map(|app| app.processIdentifier())
        .find(|&pid| is_frontmost(pid))
        .with_context(|| {
            format!(
                "{} is not the frontmost app, so ssoxy did not type anything. Focus its window and \
                 keep it focused while ssoxy runs.",
                browser_name(kind)
            )
        })
}

/// The title of app `pid`'s focused window, or `None` if it has none (yet).
fn window_title(pid: i32) -> Option<String> {
    // SAFETY: see `bring_to_front`.
    let app = unsafe { AXUIElement::new_application(pid) };
    let window = copy_attr(&app, "AXFocusedWindow")?
        .downcast::<AXUIElement>()
        .ok()?;
    let title = copy_attr(&window, "AXTitle")?.downcast::<CFString>().ok()?;
    Some(title.to_string())
}

/// An attribute's value, or `None` when the element has no such attribute or no value for it.
fn copy_attr(element: &AXUIElement, name: &'static str) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out-pointer; on success it holds a +1 reference that `from_raw`
    // takes ownership of.
    let err = unsafe {
        element.copy_attribute_value(&CFString::from_static_str(name), NonNull::from(&mut value))
    };
    if err != AXError::Success {
        return None;
    }
    NonNull::new(value.cast_mut()).map(|v| unsafe { CFRetained::from_raw(v) })
}

/// Poll app `pid`'s window title until it shows a view-source page and holds steady across two
/// reads, or time runs out. Returns the last such title seen, so a timed-out poll still lets the
/// caller judge where the browser ended up.
fn wait_for_stable_title(
    target: &Url,
    pid: i32,
    window_match: &str,
    deadline: Instant,
) -> Option<String> {
    let mut prev: Option<String> = None;
    loop {
        let shown = window_title(pid)
            .filter(|t| t.contains(window_match) && title_shows(target, t).is_some());
        if let Some(title) = shown {
            if prev.as_deref() == Some(title.as_str()) {
                return Some(title);
            }
            prev = Some(title);
        }
        if Instant::now() >= deadline {
            return prev;
        }
        std::thread::sleep(POLL);
    }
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

/// The app bundle name of `kind`, as installed in `/Applications`.
fn app_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "Google Chrome",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave Browser",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}

fn bundle_id(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "com.google.Chrome",
        BrowserKind::Edge => "com.microsoft.edgemac",
        BrowserKind::Brave => "com.brave.Browser",
        BrowserKind::Chromium => "org.chromium.Chromium",
        BrowserKind::Vivaldi => "com.vivaldi.Vivaldi",
    }
}

/// First existing executable for `kind` in `/Applications` or `~/Applications`.
fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    let app = app_name(kind);
    let rel = format!("{app}.app/Contents/MacOS/{app}");
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    [Some(PathBuf::from("/Applications")), home]
        .into_iter()
        .flatten()
        .map(|base| base.join(&rel))
        .find(|p| p.is_file())
        .with_context(|| {
            format!(
                "could not find {} in /Applications or ~/Applications; the screen method's launch \
                 mode needs it on disk",
                browser_name(kind)
            )
        })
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

// TEMPORARY diagnostics, round 2: is AXFrontmost live (does a focus steal flip it), and which
// route reclaims the front. Removed before review.
mod diag {
    use super::*;
    use objc2_app_kit::NSWorkspace;

    fn system_focused() -> String {
        let system = unsafe { AXUIElement::new_system_wide() };
        let mut value: *const CFType = std::ptr::null();
        let err = unsafe {
            system.copy_attribute_value(
                &CFString::from_static_str("AXFocusedApplication"),
                NonNull::from(&mut value),
            )
        };
        format!("{err:?} null={}", value.is_null())
    }

    fn finder() -> Option<i32> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
            "com.apple.finder",
        ))
        .iter()
        .map(|a| a.processIdentifier())
        .next()
    }

    fn report(step: &str, pid: i32) {
        let ws = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier());
        let f = finder();
        eprintln!(
            "[diag] {step}: chrome={pid} chrome_front={} finder={f:?} finder_front={:?} ws_front={ws:?} sys_focused=[{}] title={:?}",
            is_frontmost(pid),
            f.map(is_frontmost),
            system_focused(),
            window_title(pid)
        );
    }

    pub(super) fn run(pid: i32) {
        let wait = || std::thread::sleep(Duration::from_millis(1500));
        report("start", pid);
        let st = std::process::Command::new("open")
            .args(["-a", "Finder"])
            .status();
        eprintln!("[diag] open -a Finder -> {st:?}");
        wait();
        report("after open -a Finder", pid);

        bring_to_front(pid);
        wait();
        report("after AXFrontmost=true", pid);
        if is_frontmost(pid) {
            return;
        }
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            let ok = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
            eprintln!("[diag] activateWithOptions(AllWindows) -> {ok}");
            wait();
            report("after activateWithOptions", pid);
            if is_frontmost(pid) {
                return;
            }
        }
        let bundle = browser_exe(BrowserKind::Chrome)
            .ok()
            .and_then(|e| e.ancestors().nth(3).map(|p| p.to_path_buf()));
        if let Some(b) = bundle {
            let st = std::process::Command::new("open")
                .arg("-a")
                .arg(&b)
                .status();
            eprintln!("[diag] open -a {b:?} -> {st:?}");
            wait();
            report("after open -a Chrome", pid);
        }
    }
}
