//! macOS implementation of the screen method, the same read as `windows`: type `view-source:<url>`
//! into the address bar with `enigo` (Cmd+L, the URL, Return), confirm the page from the browser
//! window's title, then copy the body with the browser's own Cmd+A/Cmd+C and read it off the
//! clipboard (`arboard`). See ADR 0006.
//!
//! The title is read through the Accessibility API (AXUIElement), which needs only the
//! Accessibility grant that typing needs anyway. It is Chrome's accessible window title, the same
//! text as the window caption the Windows read uses (`view-source:<host/path> - Google Chrome`), and
//! [`title_shows`] checks it. The page body is never read from the accessibility tree: the
//! clipboard read is the one Windows verified, and it does not depend on how a browser exposes its
//! web content.
//!
//! The browser window is always found by its process, never by title, so a redirect to a login page
//! on another host reads as logged out instead of timing out.
use crate::screen::{
    Fetched, LEAVE_URL, Read, ScreenOptions, clipboard_sentinel, interpret, title_shows,
    view_source_url,
};
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, NewConError, Settings};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFBoolean, CFRetained, CFString, CFType};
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
    // Without the Accessibility grant macOS drops synthetic keystrokes silently and hides window
    // titles, so stop here, before opening or typing into anything.
    input()?;
    limit_ax_wait();

    let mut child: Option<Child> = None;
    let result = (|| -> Result<Fetched> {
        // Launch mode owns the browser it opened: it brings it to the front and reclaims the front
        // if something takes it. Attach mode drives the instance of the browser that is frontmost
        // now, and before each keystroke burst only checks that it still is (see
        // `ScreenOptions::browser`).
        let front = if opts.launch {
            let c = launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = i32::try_from(c.id()).context("browser PID out of range")?;
            child = Some(c);
            // Let the new window come up before we bring it to the front. Polling for the window
            // alone is not enough: on the hosted runner the tab was still "Untitled" by then.
            std::thread::sleep(Duration::from_millis(1500));
            focus_launched_app(pid, &host, opts.timeout)?;
            Front {
                pid,
                reclaim: true,
                browser: opts.browser,
            }
        } else {
            Front {
                pid: frontmost_instance(opts.browser)?,
                reclaim: false,
                browser: opts.browser,
            }
        };
        drive_and_read(target, &host, opts, front)
    })();

    // Launch mode cleans up the browser it opened; attach mode touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate to the view-source page, confirm the browser settled on it, then copy the body.
fn drive_and_read(target: &Url, host: &str, opts: &ScreenOptions, front: Front) -> Result<Fetched> {
    let timeout_secs = opts.timeout;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    if !opts.launch {
        leave_page(target, front, deadline)?;
    }
    front.ensure()?;
    drive_address_bar(&view_source_url(target), front, deadline)?;

    // No page-load event is visible from outside, so a title that holds steady across two reads
    // is the heuristic for "the navigation finished", as on Windows.
    let Some(settled) = wait_for_stable_title(target, front.pid, deadline) else {
        bail!(
            "{host}: {} did not show the page in its window title within {timeout_secs}s (the \
             title is {:?}). Is the browser window focused?",
            browser_name(opts.browser),
            window_title(front.pid).unwrap_or_default()
        );
    };
    // Trust the read only if the title shows the exact view-source page requested. A redirect to
    // another host (a login page) or any other page is a logged-out session, never a stale body.
    if title_shows(target, &settled) != Some(true) {
        return Ok(Fetched::LoggedOut);
    }

    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let read = copy_until_complete(&mut clip, front, deadline);
    // Don't leave this session-gated body on the clipboard, even when the read failed partway.
    // Universal Clipboard or a clipboard history may already have taken a copy; clearing cannot
    // retract that.
    let _ = clip.clear();
    // A copy still queued in a slow browser can land after that clear when the read failed, so
    // clear again once the last attempt's copy has had its time.
    if !matches!(read, Ok(Read::Body(_) | Read::LoggedOut)) {
        std::thread::sleep(Duration::from_secs(2));
        let _ = clip.clear();
    }
    let read = read?;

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

/// Attach mode: when the tab shows a view-source page, move it to [`LEAVE_URL`] before typing the
/// view-source URL. The browser keeps a page's title until the next page commits, so on a slow
/// server the old title could settle first: a false logged-out, or this URL's previous body. A tab
/// on any other page needs none of this: its title never passes for a view-source page.
///
/// The wait for the title to leave the view-source page also tells when this navigation has
/// committed: a URL typed before that comes out mangled, as the commit resets the address bar.
fn leave_page(target: &Url, front: Front, deadline: Instant) -> Result<()> {
    let view_source = |t: &str| title_shows(target, t).is_some();
    if window_title(front.pid).is_some_and(|t| !view_source(&t)) {
        return Ok(());
    }
    front.ensure()?;
    drive_address_bar(LEAVE_URL, front, deadline)?;
    while window_title(front.pid).is_none_or(|t| view_source(&t)) {
        if Instant::now() >= deadline {
            bail!("the browser did not leave the view-source page it showed in time for the read");
        }
        std::thread::sleep(POLL);
    }
    // Let the address bar settle after the commit before the next Ctrl+L.
    std::thread::sleep(POLL);
    Ok(())
}

/// Select-all + copy, then read the clipboard, retrying until the copied text is a complete body or
/// a login page, or the deadline passes. Each attempt arms a fresh sentinel so a copy that silently
/// does nothing cannot pass a previous request's body off as this one.
fn copy_until_complete(clip: &mut Clipboard, front: Front, deadline: Instant) -> Result<Read> {
    loop {
        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        front.ensure()?;
        select_all_copy()?;
        // A copy that never lands (a dropped keystroke) is retried after a couple of seconds rather
        // than waited on until the overall deadline.
        let attempt = deadline.min(Instant::now() + Duration::from_secs(2));
        if let Some(copied) = wait_for_clipboard(clip, &sentinel, attempt) {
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

/// Type `Cmd+L`, the URL, then Return into the frontmost window. The URL is typed only once `Cmd+L`
/// has focused the address bar. Typing it takes a moment, so the browser is checked again before
/// Return: a Return that lands in a terminal runs a command.
fn drive_address_bar(url: &str, front: Front, deadline: Instant) -> Result<()> {
    let mut enigo = input()?;
    command(&mut enigo, 'l')?;
    // Vivaldi draws its interface as a web page, so its address bar sits under an `AXWebArea` like
    // any page's field, and the check cannot tell them apart there.
    if front.browser != BrowserKind::Vivaldi {
        wait_for_address_bar(front.pid, deadline)?;
        // The address bar keeps its focus inside the browser after the user switches apps, so
        // check the front again after the wait.
        front.ensure()?;
    }
    enigo
        .text(url)
        .map_err(|e| anyhow!("typing the URL failed: {e}"))?;
    front.ensure()?;
    enigo
        .key(Key::Return, Direction::Click)
        .map_err(|e| anyhow!("key event failed: {e}"))
}

/// Wait for `Cmd+L` to focus app `pid`'s address bar: a text field in the browser's own window, not
/// in a web page. It is told apart by accessibility role, which no page can fake outside its
/// `AXWebArea` and no language changes. A window with no address bar, such as DevTools, never gets
/// there, so ssoxy stops before typing the URL into it.
///
/// The wait ends at the read's `deadline` (`--timeout`): a slow machine gets the whole budget, and
/// a window with no address bar is still refused once it passes.
fn wait_for_address_bar(pid: i32, deadline: Instant) -> Result<()> {
    loop {
        let seen = focus(pid);
        if matches!(&seen, Some((role, true)) if role == "AXTextField") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let what = match seen {
                Some((role, true)) => role,
                Some((role, false)) => format!("{role}, not in the browser's own interface"),
                None => "nothing".to_owned(),
            };
            bail!(
                "Cmd+L did not focus the browser's address bar (focus is on {what}), so ssoxy did \
                 not type the URL. The frontmost window may be DevTools or an installed web app; \
                 focus a normal browser window."
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What has keyboard focus in app `pid`: its accessibility role, and whether it sits in the
/// browser's own interface, which takes reaching the window without passing an `AXWebArea`. A walk
/// that stops short (an error, a timeout) proves nothing, so it counts as not. `None` when nothing
/// has focus.
fn focus(pid: i32) -> Option<(String, bool)> {
    let mut element = copy_attr(&app(pid), "AXFocusedUIElement")?
        .downcast::<AXUIElement>()
        .ok()?;
    let focused = role(&element)?;
    // Bounded in case an accessibility tree loops.
    for _ in 0..64 {
        let Some(parent) =
            copy_attr(&element, "AXParent").and_then(|p| p.downcast::<AXUIElement>().ok())
        else {
            break;
        };
        match role(&parent).as_deref() {
            Some("AXWindow") => return Some((focused, true)),
            Some("AXWebArea") => break,
            _ => element = parent,
        }
    }
    Some((focused, false))
}

/// An element's accessibility role, such as `AXTextField`.
fn role(element: &AXUIElement) -> Option<String> {
    let role = copy_attr(element, "AXRole")?.downcast::<CFString>().ok()?;
    Some(role.to_string())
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

/// The browser app the keystrokes go to, and whether ssoxy may bring it back to the front.
#[derive(Clone, Copy)]
struct Front {
    pid: i32,
    /// Launch mode owns the browser it opened, so it may take the front back after a transient
    /// focus steal. Attach mode never moves focus itself.
    reclaim: bool,
    browser: BrowserKind,
}

impl Front {
    /// Make sure the browser is still frontmost before a keystroke burst, so the keys cannot land in
    /// another app. Launch mode reclaims the front once before giving up; attach mode just stops.
    fn ensure(self) -> Result<()> {
        if is_frontmost(self.pid) {
            return Ok(());
        }
        if self.reclaim {
            bring_to_front(self.pid);
            std::thread::sleep(POLL);
            if is_frontmost(self.pid) {
                return Ok(());
            }
        }
        bail!(
            "the browser is no longer the frontmost app, so ssoxy stopped rather than send \
             keystrokes to another app"
        );
    }
}

/// The accessibility object for app `pid`.
fn app(pid: i32) -> CFRetained<AXUIElement> {
    // SAFETY: AXUIElementCreateApplication accepts any PID; a dead one just yields an element whose
    // calls fail.
    unsafe { AXUIElement::new_application(pid) }
}

/// Cut the accessibility messaging timeout to one second for every call this process makes, so a
/// busy browser cannot hold a poll past its deadline for the system default of several seconds.
/// Set on the system-wide element, it applies process-wide.
fn limit_ax_wait() {
    // SAFETY: the system-wide element is always valid, and this is a plain setter.
    let _ = unsafe { AXUIElement::new_system_wide().set_messaging_timeout(1.0) };
}

/// Ask app `pid` to become frontmost by setting its `AXFrontmost`. On the hosted runner this took
/// the front back from Finder.
fn bring_to_front(pid: i32) {
    // SAFETY: AXFrontmost takes a CFBoolean.
    let _ = unsafe {
        app(pid).set_attribute_value(
            &CFString::from_static_str("AXFrontmost"),
            CFBoolean::new(true),
        )
    };
}

/// Whether app `pid` is the frontmost app, the one that gets keystrokes, asked of the app itself
/// through its `AXFrontmost` attribute. Measured on a hosted runner, the alternatives fail: the
/// system-wide `AXFocusedApplication` returned `kAXErrorCannotComplete`, and
/// `NSWorkspace.frontmostApplication` went stale in this process, which never runs a main run loop.
/// A busy browser can miss the one-second AX timeout, though: on the runner Chrome read as not
/// frontmost while Launch Services named that same Chrome, pid included, as the app in front. So a
/// "no" is checked there.
fn is_frontmost(pid: i32) -> bool {
    copy_attr(&app(pid), "AXFrontmost")
        .and_then(|v| v.downcast::<CFBoolean>().ok())
        .is_some_and(|v| v.as_bool())
        || front_pid() == Some(pid)
}

/// The PID of the app in front as Launch Services (`lsappinfo`) sees it.
fn front_pid() -> Option<i32> {
    let run = |args: &[&str]| {
        std::process::Command::new("lsappinfo")
            .args(args)
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
    };
    pid_in(&run(&["info", run(&["front"])?.trim()])?)
}

/// The `pid = <n>` field of `lsappinfo info` output.
fn pid_in(info: &str) -> Option<i32> {
    info.split("pid = ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Attach mode: the PID of the running instance of `kind` that is frontmost. Attach mode types into
/// the frontmost app, so if that is not the named browser (a terminal, a chat app) this refuses
/// rather than typing the URL into it.
fn frontmost_instance(kind: BrowserKind) -> Result<i32> {
    // One listing missed a running browser in some runner runs, so list again for a few seconds
    // before calling it not running.
    let deadline = Instant::now() + Duration::from_secs(3);
    let pids = loop {
        let pids = browser_pids(kind);
        if !pids.is_empty() || Instant::now() >= deadline {
            break pids;
        }
        std::thread::sleep(POLL);
    };
    if pids.is_empty() {
        bail!(
            "{} is not running, so ssoxy did not type anything. Open it, focus its window and keep \
             it focused while ssoxy runs.",
            browser_name(kind)
        );
    }
    pids.into_iter()
        .find(|&pid| is_frontmost(pid))
        .with_context(|| {
            format!(
                "{} is not the frontmost app, so ssoxy did not type anything. Focus its window and \
                 keep it focused while ssoxy runs.",
                browser_name(kind)
            )
        })
}

/// The PIDs of running `kind` browser processes, by the path of their executable. The kernel lists
/// them fresh on every call, so a browser restarted while ssoxy runs is still found; AppKit's
/// running-application lists update only on a main run loop, which this process never runs.
pub fn browser_pids(kind: BrowserKind) -> Vec<i32> {
    let exe = format!("/{0}.app/Contents/MacOS/{0}", app_name(kind));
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
        usize::try_from(len).is_ok_and(|len| name[..len] == *app_name(kind).as_bytes())
    });
    pids
}

/// The title of app `pid`'s focused window, or `None` if it has none (yet).
fn window_title(pid: i32) -> Option<String> {
    let window = copy_attr(&app(pid), "AXFocusedWindow")?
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
/// caller judge where the browser ended up. Any view-source page counts, including one on another
/// host, so a redirect to a login page settles and reads as logged out instead of timing out.
fn wait_for_stable_title(target: &Url, pid: i32, deadline: Instant) -> Option<String> {
    let mut prev: Option<String> = None;
    loop {
        let shown = window_title(pid).filter(|t| title_shows(target, t).is_some());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_bar_wait_lasts_until_the_deadline_it_is_given() {
        limit_ax_wait();
        // macOS PIDs stop at 99999, so no app has this one and nothing in it ever has focus.
        let start = Instant::now();
        let err = wait_for_address_bar(i32::MAX, start + Duration::from_secs(3)).unwrap_err();
        let waited = start.elapsed();
        assert!(waited >= Duration::from_secs(3), "gave up after {waited:?}");
        assert!(waited < Duration::from_secs(5), "overran to {waited:?}");
        assert!(err.to_string().contains("focus is on nothing"), "{err}");
    }

    #[test]
    fn pid_is_read_from_lsappinfo_info() {
        let info = r#""Google Chrome" ASN:0x0-0x5a05a:
    bundleID="com.google.Chrome"
    executable path="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    pid = 1234 type="Foreground" flavor=3 Version="158.0.8127.37" fileType="APPL" Arch=ARM64
    parentASN="loginwindow" ASN:0x0-0x1d01d:
"#;
        assert_eq!(pid_in(info), Some(1234));
        assert_eq!(pid_in(""), None);
    }

    /// Runs on CI's macOS runner, which has a logged-in desktop, so the parse meets real output.
    #[test]
    #[ignore = "needs a logged-in macOS desktop"]
    fn launch_services_names_a_front_app() {
        assert!(front_pid().is_some_and(|pid| pid > 0));
    }
}
