//! macOS driver for the visible capture, as measured on Chrome 158 on a hosted macOS runner (ADR
//! 0007). Same flow as the Windows one: own a browser window, open DevTools on the Network panel,
//! hard-reload, open the request row's context menu, and choose "Copy as cURL" by name. Unlike on
//! Windows, the row is found by its name in DevTools' accessibility tree and its menu opened with
//! `AXShowMenu`; the right-click scan down the Name column stays as the fallback.
//!
//! Keys and clicks go through `enigo`, which needs the Accessibility grant and shows the system's
//! prompt when it is missing. Everything else goes through the Accessibility API (AXUIElement):
//! the frontmost check, the window's title, and Chrome's native context menus, which are AX menus
//! even though page and DevTools content are not by default. To find where DevTools is drawn, ssoxy
//! asks Chrome to build web-content accessibility (`AXEnhancedUserInterface`, as VoiceOver does);
//! DevTools' web area then shows up with its `devtools://` URL and frame, and the page's beside it.
use crate::capture::{
    CaptureOptions, Captured, Rect, browser_name, devtools_area, is_copy_as_curl_bash,
    request_name, scan_points,
};
use crate::curl;
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, NewConError, Settings};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFRetained, CFString, CFType, CFURL, CGPoint, CGSize,
};
use ssoxy_core::config::BrowserKind;
use ssoxy_ui::screen::clipboard_sentinel;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(300);
/// How long a right-click gets to open a menu before the scan moves on. A walk of the app's
/// accessibility tree takes a few hundred milliseconds on the hosted runner, and 700 ms missed menus
/// there; a missed menu left open would then catch the next right-click.
const MENU_WAIT: Duration = Duration::from_millis(2000);

pub(crate) fn capture(opts: &CaptureOptions) -> Result<Captured> {
    // Without the Accessibility grant macOS drops synthetic input silently, so stop here.
    input()?;
    limit_ax_wait();
    let mut child: Option<Child> = None;
    let mut opened: Option<CFRetained<AXUIElement>> = None;
    let mut attached: Option<i32> = None;
    let result = (|| -> Result<Captured> {
        let front = if opts.launch {
            let c = launch(opts.browser, opts.user_data_dir.as_deref(), "about:blank")?;
            let pid = i32::try_from(c.id()).context("browser PID out of range")?;
            child = Some(c);
            // Let the new window come up before bringing it to the front.
            std::thread::sleep(Duration::from_millis(1500));
            focus_launched_app(pid, opts)?;
            Front { pid, reclaim: true }
        } else {
            let pid = open_window_in_running_browser(opts, &mut opened)?;
            attached = Some(pid);
            Front {
                pid,
                reclaim: false,
            }
        };
        set_web_accessibility(front.pid, true);
        drive(front, opts)
    })();
    // Attach mode closes the window it opened and turns web accessibility back off in the user's
    // browser; launch mode ends the browser it started.
    if let Some(w) = opened {
        press(&w, "AXCloseButton");
    }
    if let Some(pid) = attached {
        set_web_accessibility(pid, false);
    }
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate the frontmost window to the capture URL, open DevTools on the Network panel, reload so
/// the request is recorded with the headers actually sent, and copy that request as cURL.
fn drive(front: Front, opts: &CaptureOptions) -> Result<Captured> {
    let name = browser_name(opts.browser);
    let step = Duration::from_secs(opts.timeout.max(1));
    let window =
        focused_window(front.pid).ok_or_else(|| anyhow!("{name} has no window to drive"))?;

    let before = title(&window).unwrap_or_default();
    front.ensure()?;
    command(&[Key::Meta], 'l')?;
    type_text(opts.capture_url.as_str())?;
    // Typing takes a moment: check again before Return, which in a terminal would run a command.
    front.ensure()?;
    tap(Key::Return)?;
    wait_for_new_stable_title(&window, &before, Instant::now() + step).ok_or_else(|| {
        anyhow!(
            "{name} did not finish loading {} within {}s",
            opts.capture_url,
            opts.timeout
        )
    })?;

    // Cmd+Option+I opens DevTools. It is found by its web area's `devtools://` URL, docked in this
    // window or in a window of its own; that also tells ssoxy DevTools is allowed.
    front.ensure()?;
    command(&[Key::Meta, Key::Option], 'i')?;
    let (devtools_window, devtools) =
        wait_for(Instant::now() + step, || find_devtools(front.pid, &window)).ok_or_else(|| {
            anyhow!(
                "DevTools did not open in {name} within {}s. It may be turned off by policy \
                 (DeveloperToolsAvailability), which this method needs",
                opts.timeout
            )
        })?;
    std::thread::sleep(Duration::from_millis(2000));

    // The command menu's "Show Network" opens the Network panel wherever DevTools was left, and
    // Cmd+Shift+R in DevTools hard-reloads the inspected page, past the cache and any service
    // worker, so the request is recorded from its start with the headers the browser sent. Its row
    // is then found by the name DevTools gives it, for the capture URL or, after a redirect, the
    // page's URL. On the hosted runner DevTools sometimes stayed on Elements, or the log stayed
    // empty after a reload, so with no such row both steps run again.
    // The row is looked up afresh each time it is needed: DevTools re-renders a row as its request
    // finishes, and on the runner an element found a moment earlier was already gone (AXShowMenu
    // answered kAXErrorInvalidUIElement).
    let find_rows = || {
        let mut names = vec![request_name(&opts.capture_url)];
        names.extend(page_url(&window).map(|u| request_name(&u)));
        texts_reading(&devtools, &names)
    };
    let mut found = false;
    for _ in 0..3 {
        front.ensure()?;
        command(&[Key::Meta, Key::Shift], 'p')?;
        std::thread::sleep(Duration::from_millis(800));
        front.ensure()?;
        type_text("Show Network")?;
        std::thread::sleep(Duration::from_millis(800));
        front.ensure()?;
        tap(Key::Return)?;
        std::thread::sleep(Duration::from_millis(1500));
        front.ensure()?;
        command(&[Key::Meta, Key::Shift], 'r')?;
        found = wait_for(Instant::now() + Duration::from_secs(5), || {
            (!find_rows().is_empty()).then_some(())
        })
        .is_some();
        if found {
            break;
        }
    }

    // Measure only now: the reload replaces the page's web area.
    let dt = frame(&devtools).ok_or_else(|| anyhow!("DevTools closed during the capture"))?;
    let page = web_areas(&devtools_window)
        .into_iter()
        .filter(|a| !is_devtools(a))
        .filter_map(|a| frame(&a))
        .max_by_key(|r| i64::from(r.right - r.left) * i64::from(r.bottom - r.top));
    let area = devtools_area(dt, page);

    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let rows: &dyn Fn() -> Vec<CFRetained<AXUIElement>> =
        if found { &find_rows } else { &Vec::new };
    let result = copy_first_row(&mut clip, front, &devtools_window, rows, area, opts, step);
    // The command holds the session cookies: never leave it on the clipboard. Universal Clipboard
    // may have offered it to the user's other devices for that moment; clearing withdraws it.
    let _ = clip.clear();
    result
}

/// Where a context menu is opened: on the nth row `rows` lists, through AX, or at a point on screen.
enum Target {
    Row(usize),
    Point(i32, i32),
}

/// Open the context menu of the request's row, on what `rows` lists, else by
/// right-clicking down the Name column until a request row's menu opens, and copy that row, the
/// reloaded page's request, as cURL. Same decisions as on Windows.
fn copy_first_row(
    clip: &mut Clipboard,
    front: Front,
    devtools_window: &AXUIElement,
    rows: &dyn Fn() -> Vec<CFRetained<AXUIElement>>,
    area: Rect,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    let app = app(front.pid);
    let listed = rows().len();
    let targets: Vec<_> = (0..listed)
        .map(Target::Row)
        .chain(scan_points(area).map(|(x, y)| Target::Point(x, y)))
        .collect();
    let mut recopied = false;
    // What each menu the scan opened started with, for the error if no row turns up.
    let mut seen: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(target) = targets.get(i) {
        front
            .ensure()
            .with_context(|| format!("the menus opened so far: [{}]", seen.join("; ")))?;
        // A menu that opened too late to be seen is closed first.
        if let Some(open) = menu_items(&app) {
            cancel(&open);
            std::thread::sleep(Duration::from_millis(300));
        }
        let (at, wait) = match *target {
            // AXShowMenu has Chrome open the element's own context menu, as the keyboard's menu
            // key would, so no screen position is involved. On the runner the AX frames of
            // DevTools' content were about 24 px above where it was drawn, so a click at them
            // missed the row. Its menu is known to be coming, so it gets the full timeout.
            Target::Row(n) => {
                let mut shown = AXError::InvalidUIElement;
                for _ in 0..3 {
                    let Some(e) = rows().into_iter().nth(n) else {
                        break;
                    };
                    // SAFETY: a plain action call on a live element.
                    shown = unsafe { e.perform_action(&CFString::from_static_str("AXShowMenu")) };
                    if shown != AXError::InvalidUIElement {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                if shown != AXError::Success {
                    seen.push(format!("row: AXShowMenu failed ({shown:?})"));
                    i += 1;
                    continue;
                }
                ("row".to_owned(), step)
            }
            Target::Point(x, y) => {
                // Only click where DevTools' own window is on top: never into an overlay, another
                // app, or an open menu, where a right-button release would choose an item.
                if !window_at(x, y).is_some_and(|w| *w == *devtools_window) {
                    bail!(
                        "another window covers DevTools, so ssoxy stopped rather than click into it"
                    );
                }
                right_click(x, y)?;
                (format!("y={y}"), MENU_WAIT)
            }
        };
        std::thread::sleep(Duration::from_millis(400));
        let Some(items) = wait_for(Instant::now() + wait, || menu_items(&app)) else {
            i += 1;
            continue;
        };
        // Only a request row's menu has a "Copy" submenu holding "Copy as cURL"; a text field's
        // "Copy" is a plain item, and an Elements node's "Copy" submenu has no cURL. A closed
        // submenu's items are already in the AX tree, so this is known before opening it.
        let Some(copy) = items
            .iter()
            .find(|e| title(e).as_deref() == Some("Copy") && !children(e).is_empty())
            .filter(|_| {
                items
                    .iter()
                    .any(|e| title(e).is_some_and(|t| is_copy_as_curl_bash(&t)))
            })
        else {
            // A "Copy" submenu without cURL is listed with its items, to tell whose menu it was.
            let copy_items = items
                .iter()
                .find(|e| title(e).as_deref() == Some("Copy") && !children(e).is_empty())
                .map(|c| {
                    let mut titles = Vec::new();
                    let mut stack = children(c);
                    while let Some(e) = stack.pop() {
                        titles.extend(title(&e).filter(|t| !t.is_empty()));
                        stack.extend(children(&e));
                    }
                    format!(
                        " (Copy: {})",
                        titles.into_iter().take(5).collect::<Vec<_>>().join("/")
                    )
                })
                .unwrap_or_default();
            seen.push(format!(
                "{at}: {}{copy_items}",
                items
                    .iter()
                    .filter_map(|e| title(e))
                    .filter(|t| !t.is_empty())
                    .take(2)
                    .collect::<Vec<_>>()
                    .join("/")
            ));
            // Close it through AX: Escape with no menu open would toggle DevTools' drawer.
            cancel(&items);
            std::thread::sleep(Duration::from_millis(200));
            i += 1;
            continue;
        };

        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        // SAFETY: plain action calls on live menu items.
        let pressed = unsafe { copy.perform_action(&CFString::from_static_str("AXPress")) };
        if pressed != AXError::Success {
            bail!("opening DevTools' Copy submenu failed ({pressed:?})");
        }
        let item = wait_for(Instant::now() + step, || {
            menu_items(&app)?
                .into_iter()
                .find(|e| title(e).is_some_and(|t| is_copy_as_curl_bash(&t)))
        })
        .ok_or_else(|| {
            anyhow!("DevTools' Copy submenu had no \"Copy as cURL\" (is DevTools in English?)")
        })?;
        let pressed = unsafe { item.perform_action(&CFString::from_static_str("AXPress")) };
        if pressed != AXError::Success {
            bail!("choosing Copy as cURL failed ({pressed:?})");
        }
        let copied = wait_for(Instant::now() + step, || {
            clip.get_text()
                .ok()
                .filter(|t| t != &sentinel && !t.trim().is_empty())
        })
        .ok_or_else(|| anyhow!("DevTools' Copy as cURL put nothing on the clipboard"))?;
        let request = curl::parse(&copied)?;
        if !curl::is_same_origin(&request, &opts.capture_url) {
            return Ok(Captured::Redirected(request.url.origin()));
        }
        match request.cookie_header {
            Some(header) => return Ok(Captured::Cookies(header)),
            // Provisional headers until the network stack reports what it sent: copy it once more.
            None if !recopied => {
                recopied = true;
                std::thread::sleep(Duration::from_secs(1));
            }
            None => return Ok(Captured::NoCookies),
        }
    }
    bail!(
        "found no request in DevTools' Network panel for {} (rows listed under its name: \
         {listed}) after {} context menus, right-clicks from y={} to y={}; the menus that opened: \
         [{}]",
        opts.capture_url,
        targets.len(),
        area.top,
        area.bottom,
        seen.join("; ")
    )
}

/// The items of the context menus the browser has open, or `None` if it has none. They are not
/// direct children of the app (measured: a search there found none on the runner), so this walks the
/// app's tree as the probe did, but never into the menu bar or a web area, where page content lives,
/// so a page's own menu items are never mistaken for the browser's.
fn menu_items(app: &AXUIElement) -> Option<Vec<CFRetained<AXUIElement>>> {
    let mut items = Vec::new();
    let mut stack: Vec<(CFRetained<AXUIElement>, u32)> =
        children(app).into_iter().map(|c| (c, 1)).collect();
    while let Some((e, depth)) = stack.pop() {
        match role(&e).as_deref() {
            Some("AXMenuBar" | "AXWebArea") => continue,
            Some("AXMenuItem") => items.push(e.clone()),
            _ => {}
        }
        if depth < 12 {
            stack.extend(children(&e).into_iter().map(|c| (c, depth + 1)));
        }
    }
    (!items.is_empty()).then_some(items)
}

/// DevTools' web area and the window it is in: the capture window when docked, or a window titled
/// "DevTools" when not.
fn find_devtools(
    pid: i32,
    window: &AXUIElement,
) -> Option<(CFRetained<AXUIElement>, CFRetained<AXUIElement>)> {
    let windows = copy_attr(&app(pid), "AXWindows")
        .and_then(|v| v.downcast::<CFArray>().ok())
        .map(|a| unsafe { a.cast_unchecked::<AXUIElement>() }.to_vec())
        .unwrap_or_default();
    windows
        .into_iter()
        .filter(|w| **w == *window || title(w).is_some_and(|t| t.starts_with("DevTools")))
        .find_map(|w| {
            let dt = web_areas(&w).into_iter().find(is_devtools)?;
            Some((w, dt))
        })
}

fn is_devtools(area: &CFRetained<AXUIElement>) -> bool {
    copy_attr(area, "AXURL")
        .and_then(|v| v.downcast::<CFURL>().ok())
        .is_some_and(|u| u.string().to_string().starts_with("devtools://"))
}

/// DevTools' texts that read exactly one of `names`, top first, at most three. For a request's
/// name that is its Name cell in the Network log, which shows the name as the cell's text
/// (front_end/panels/network/NetworkDataGridNode.ts).
fn texts_reading(devtools: &AXUIElement, names: &[String]) -> Vec<CFRetained<AXUIElement>> {
    let mut found: Vec<(i32, CFRetained<AXUIElement>)> = Vec::new();
    let mut stack: Vec<(CFRetained<AXUIElement>, u32)> =
        children(devtools).into_iter().map(|c| (c, 1)).collect();
    while let Some((e, depth)) = stack.pop() {
        if role(&e).as_deref() == Some("AXStaticText")
            && string_attr(&e, "AXValue").is_some_and(|v| names.iter().any(|n| v.trim() == n))
        {
            found.push((frame(&e).map_or(i32::MAX, |r| r.top), e));
            continue;
        }
        if depth < 80 {
            stack.extend(children(&e).into_iter().map(|c| (c, depth + 1)));
        }
    }
    found.sort_by_key(|(top, _)| *top);
    found.into_iter().take(3).map(|(_, e)| e).collect()
}

/// The URL the page in `window` shows, which after a redirect is not the one typed.
fn page_url(window: &AXUIElement) -> Option<url::Url> {
    web_areas(window)
        .into_iter()
        .filter(|a| !is_devtools(a))
        .find_map(|a| {
            let u = copy_attr(&a, "AXURL")?.downcast::<CFURL>().ok()?;
            url::Url::parse(&u.string().to_string()).ok()
        })
}

/// The web areas (pages, DevTools) under `window`. They sit a few groups deep, and DevTools' own
/// content is never descended into.
fn web_areas(window: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    let mut found = Vec::new();
    let mut stack: Vec<(CFRetained<AXUIElement>, u32)> =
        children(window).into_iter().map(|c| (c, 1)).collect();
    while let Some((e, depth)) = stack.pop() {
        if role(&e).as_deref() == Some("AXWebArea") {
            found.push(e);
        } else if depth < 12 {
            stack.extend(children(&e).into_iter().map(|c| (c, depth + 1)));
        }
    }
    found
}

/// Ask Chrome to build (or drop) web-content accessibility, as an assistive app would. Measured on
/// the hosted runner, DevTools' web area appeared only after this.
fn set_web_accessibility(pid: i32, on: bool) {
    let app = app(pid);
    for attr in ["AXManualAccessibility", "AXEnhancedUserInterface"] {
        // SAFETY: both attributes take a CFBoolean; an app that does not know one ignores it.
        let _ = unsafe { app.set_attribute_value(&CFString::from_str(attr), CFBoolean::new(on)) };
    }
}

/// Attach mode: ask the running browser for a new window by starting it again with `--new-window`
/// (and the same `--user-data-dir`, if it runs on one), which hands the request to the running
/// instance, then bring that window to the front. No key goes into any window of the user's.
fn open_window_in_running_browser(
    opts: &CaptureOptions,
    opened: &mut Option<CFRetained<AXUIElement>>,
) -> Result<i32> {
    let name = browser_name(opts.browser);
    // Listed a few times before giving up: in some runner runs one listing missed a browser that
    // was running.
    let pids = wait_for(Instant::now() + Duration::from_secs(3), || {
        Some(browser_pids(opts.browser)).filter(|p| !p.is_empty())
    })
    .ok_or_else(|| anyhow!("{name} is not running; start it and log in, or use --launch"))?;
    let known: Vec<_> = pids.iter().flat_map(|&p| windows_of(p)).collect();
    let mut handoff = launch(opts.browser, opts.user_data_dir.as_deref(), "about:blank")?;
    let deadline = Instant::now() + Duration::from_secs(opts.timeout.max(1));
    let new = wait_for(deadline, || {
        browser_pids(opts.browser).into_iter().find_map(|p| {
            windows_of(p)
                .into_iter()
                .find(|w| !known.contains(w))
                .map(|w| (p, w))
        })
    })
    .ok_or_else(|| anyhow!("{name} did not open a new window for the capture"));
    // A hand-off exits at once. A window owned by the process ssoxy started means the browser
    // started a second instance instead, on a profile directory with no session: stop it.
    if new
        .as_ref()
        .is_ok_and(|(p, _)| u32::try_from(*p).is_ok_and(|p| p == handoff.id()))
    {
        let _ = handoff.kill();
        let _ = handoff.wait();
        bail!(
            "{name} started a second instance instead of opening a window in the running one; \
             pass --user-data-dir with the profile directory the running {name} uses"
        );
    }
    let (pid, window) = new?;
    *opened = Some(window.clone());
    // Let the hand-off process exit before taking the front: while it lives it is an app of its
    // own, and on the runner it left another app in front as it went.
    let _ = wait_for(deadline, || handoff.try_wait().ok().flatten());
    // SAFETY: AXRaise on a live window; AXFrontmost takes a CFBoolean.
    let _ = unsafe { window.perform_action(&CFString::from_static_str("AXRaise")) };
    wait_for(deadline, || {
        bring_to_front(pid);
        (is_frontmost(pid) && focused_window(pid).is_some_and(|f| f == window)).then_some(())
    })
    .ok_or_else(|| anyhow!("{name}'s new window did not come to the front"))?;
    Ok(pid)
}

fn windows_of(pid: i32) -> Vec<CFRetained<AXUIElement>> {
    copy_attr(&app(pid), "AXWindows")
        .and_then(|v| v.downcast::<CFArray>().ok())
        .map(|a| unsafe { a.cast_unchecked::<AXUIElement>() }.to_vec())
        .unwrap_or_default()
}

/// Open `login_url` in the browser the capture reads, handed to the running one or started on the
/// `--user-data-dir` profile, rather than the system default browser.
pub(crate) fn open_login(opts: &CaptureOptions, login_url: &url::Url) {
    if let Ok(mut c) = launch(
        opts.browser,
        opts.user_data_dir.as_deref(),
        login_url.as_str(),
    ) {
        let _ = c.try_wait();
    }
}

/// The browser app the keys go to, and whether ssoxy may bring it back to the front.
#[derive(Clone, Copy)]
struct Front {
    pid: i32,
    /// Launch mode owns the browser it opened, so it may take the front back after a transient
    /// focus steal. Attach mode runs on the user's desktop and just stops.
    reclaim: bool,
}

impl Front {
    #[track_caller]
    fn ensure(self) -> Result<()> {
        let at = std::panic::Location::caller().line();
        if in_front(self.pid) {
            return Ok(());
        }
        if self.reclaim {
            bring_to_front(self.pid);
            std::thread::sleep(POLL);
            if in_front(self.pid) {
                return Ok(());
            }
        }
        let (name, pid) = front_app().unwrap_or_else(|| ("another app".to_owned(), 0));
        bail!(
            "the browser (pid {}) is no longer the frontmost app, {name} (pid {pid}) is, so ssoxy \
             stopped rather than send keys or clicks to another app; leave it alone while the \
             capture runs (check at macos.rs:{at})",
            self.pid,
        );
    }
}

/// Whether app `pid` is in front. `AXFrontmost` answers fast, but a busy browser can miss the
/// one-second AX timeout: on the runner it reported Chrome as not frontmost while Launch Services
/// named that same Chrome, pid included, as the app in front. So a "no" is checked there.
fn in_front(pid: i32) -> bool {
    is_frontmost(pid) || front_app().is_some_and(|(_, p)| p == pid)
}

/// The app in front, by name and pid, as Launch Services (`lsappinfo`) sees it. AppKit's frontmost
/// app goes stale in a process with no run loop.
fn front_app() -> Option<(String, i32)> {
    let run = |args: &[&str]| {
        std::process::Command::new("lsappinfo")
            .args(args)
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
    };
    let info = run(&["info", run(&["front"])?.trim()])?;
    // The first line is `"<name>" ASN:…`; a later one holds `pid = <n>`.
    let name = info.split('"').nth(1)?.to_owned();
    let pid = info
        .split("pid = ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some((name, pid))
}

/// An input injector, or a clear error when macOS has not granted Accessibility. `enigo` shows the
/// system's own permission prompt the first time; ssoxy never grants or bypasses it.
fn input() -> Result<Enigo> {
    Enigo::new(&Settings::default()).map_err(|e| match e {
        NewConError::NoPermission => anyhow!(
            "macOS has not given this program the Accessibility permission, which driving the \
             browser needs. Allow the app you run ssoxy-capture from (your terminal) in System \
             Settings > Privacy & Security > Accessibility, then run it again."
        ),
        e => anyhow!("could not start input injection: {e}"),
    })
}

/// Press `key` with `modifiers` held. enigo sends the modifiers as real key events, so they are
/// released afterwards (a modifier sent as a flag alone stays "held" for later keys).
fn command(modifiers: &[Key], key: char) -> Result<()> {
    let mut e = input()?;
    let fail = |err| anyhow!("key event failed: {err}");
    for m in modifiers {
        e.key(*m, Direction::Press).map_err(fail)?;
    }
    let r = e.key(Key::Unicode(key), Direction::Click).map_err(fail);
    for m in modifiers.iter().rev() {
        let _ = e.key(*m, Direction::Release);
    }
    r
}

fn tap(key: Key) -> Result<()> {
    input()?
        .key(key, Direction::Click)
        .map_err(|e| anyhow!("key event failed: {e}"))
}

fn type_text(text: &str) -> Result<()> {
    input()?
        .text(text)
        .map_err(|e| anyhow!("typing failed: {e}"))
}

/// Right-click at a point in screen coordinates, the ones AX frames use.
fn right_click(x: i32, y: i32) -> Result<()> {
    let mut e = input()?;
    e.move_mouse(x, y, Coordinate::Abs)
        .map_err(|err| anyhow!("moving the mouse failed: {err}"))?;
    e.button(Button::Right, Direction::Click)
        .map_err(|err| anyhow!("mouse click failed: {err}"))
}

/// The window on screen at a point, through the accessibility element there and its parents. An
/// open menu is not in any window, so a point over one has none.
fn window_at(x: i32, y: i32) -> Option<CFRetained<AXUIElement>> {
    let mut found: *const AXUIElement = std::ptr::null();
    // SAFETY: the system-wide element is always valid; on success `found` holds a +1 reference.
    let err = unsafe {
        AXUIElement::new_system_wide().copy_element_at_position(
            x as f32,
            y as f32,
            NonNull::from(&mut found),
        )
    };
    if err != AXError::Success {
        return None;
    }
    let mut element = unsafe { CFRetained::from_raw(NonNull::new(found.cast_mut())?) };
    for _ in 0..80 {
        if role(&element).as_deref() == Some("AXWindow") {
            return Some(element);
        }
        element = copy_attr(&element, "AXParent")?
            .downcast::<AXUIElement>()
            .ok()?;
    }
    None
}

/// Close the menu `items` belong to, through AX rather than Escape.
fn cancel(items: &[CFRetained<AXUIElement>]) {
    if let Some(any) = items.first() {
        // SAFETY: a plain action call on a live element.
        let _ = unsafe { any.perform_action(&CFString::from_static_str("AXCancel")) };
    }
}

/// Start the browser binary inside its app bundle directly (not through `open`), so the child's PID
/// is the browser process when it starts a new instance.
fn launch(kind: BrowserKind, user_data_dir: Option<&Path>, url: &str) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(url)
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

/// Wait for the launched browser to show a window, then bring it to the front.
fn focus_launched_app(pid: i32, opts: &CaptureOptions) -> Result<()> {
    let name = browser_name(opts.browser);
    let deadline = Instant::now() + Duration::from_secs(opts.timeout.max(1));
    wait_for(deadline, || focused_window(pid))
        .ok_or_else(|| anyhow!("the launched {name} never showed a window to drive"))?;
    wait_for(deadline, || {
        bring_to_front(pid);
        is_frontmost(pid).then_some(())
    })
    .ok_or_else(|| anyhow!("could not bring the launched {name} to the front"))
}

/// The accessibility object for app `pid`.
fn app(pid: i32) -> CFRetained<AXUIElement> {
    // SAFETY: AXUIElementCreateApplication accepts any PID; a dead one yields failing calls.
    unsafe { AXUIElement::new_application(pid) }
}

/// Cut the accessibility messaging timeout to one second process-wide, so a busy browser cannot
/// hold a poll past its deadline.
fn limit_ax_wait() {
    // SAFETY: the system-wide element is always valid, and this is a plain setter.
    let _ = unsafe { AXUIElement::new_system_wide().set_messaging_timeout(1.0) };
}

/// Ask app `pid` to become frontmost through its `AXFrontmost`.
fn bring_to_front(pid: i32) {
    // SAFETY: AXFrontmost takes a CFBoolean.
    let _ = unsafe {
        app(pid).set_attribute_value(
            &CFString::from_static_str("AXFrontmost"),
            CFBoolean::new(true),
        )
    };
}

/// Whether app `pid` is frontmost, asked of the app itself (the system-wide focused app failed on
/// the hosted runner; see `ssoxy-ui`'s macOS backend).
fn is_frontmost(pid: i32) -> bool {
    copy_attr(&app(pid), "AXFrontmost")
        .and_then(|v| v.downcast::<CFBoolean>().ok())
        .is_some_and(|v| v.as_bool())
}

fn focused_window(pid: i32) -> Option<CFRetained<AXUIElement>> {
    copy_attr(&app(pid), "AXFocusedWindow")?
        .downcast::<AXUIElement>()
        .ok()
}

/// The PIDs of running `kind` browser processes, by the path of their executable (libproc).
fn browser_pids(kind: BrowserKind) -> Vec<i32> {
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
        usize::try_from(len).is_ok_and(|len| path[..len].ends_with(exe.as_bytes()))
    });
    pids
}

/// The page finished loading when the window title has moved off `before` and holds across two
/// polls.
fn wait_for_new_stable_title(window: &AXUIElement, before: &str, deadline: Instant) -> Option<()> {
    let mut prev: Option<String> = None;
    wait_for(deadline, || {
        let now = title(window).unwrap_or_default();
        let settled = now != before && prev.as_deref() == Some(now.as_str());
        prev = Some(now);
        settled.then_some(())
    })
}

/// An attribute's value, or `None` when the element has no such attribute or no value for it.
fn copy_attr(element: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out-pointer; on success it holds a +1 reference that `from_raw`
    // takes ownership of.
    let err = unsafe {
        element.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value))
    };
    if err != AXError::Success {
        return None;
    }
    NonNull::new(value.cast_mut()).map(|v| unsafe { CFRetained::from_raw(v) })
}

fn children(element: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    copy_attr(element, "AXChildren")
        .and_then(|v| v.downcast::<CFArray>().ok())
        // SAFETY: AXChildren is an array of AXUIElements.
        .map(|a| unsafe { a.cast_unchecked::<AXUIElement>() }.to_vec())
        .unwrap_or_default()
}

fn string_attr(element: &AXUIElement, name: &str) -> Option<String> {
    copy_attr(element, name)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
}

fn title(element: &AXUIElement) -> Option<String> {
    string_attr(element, "AXTitle")
}

fn role(element: &AXUIElement) -> Option<String> {
    string_attr(element, "AXRole")
}

/// Press the window's own button named `subrole_button` (`AXCloseButton`), if it has one.
fn press(window: &AXUIElement, button: &str) {
    if let Some(b) = copy_attr(window, button).and_then(|v| v.downcast::<AXUIElement>().ok()) {
        // SAFETY: a plain action call on a live button.
        let _ = unsafe { b.perform_action(&CFString::from_static_str("AXPress")) };
    }
}

/// An element's screen frame, from its `AXPosition` and `AXSize`.
fn frame(element: &AXUIElement) -> Option<Rect> {
    let pos = copy_attr(element, "AXPosition")?
        .downcast::<AXValue>()
        .ok()?;
    let size = copy_attr(element, "AXSize")?.downcast::<AXValue>().ok()?;
    let mut p = CGPoint::default();
    let mut s = CGSize::default();
    // SAFETY: each pointer matches the value type asked for.
    let ok = unsafe {
        pos.value(AXValueType::CGPoint, NonNull::from(&mut p).cast())
            && size.value(AXValueType::CGSize, NonNull::from(&mut s).cast())
    };
    ok.then_some(Rect {
        left: p.x as i32,
        top: p.y as i32,
        right: (p.x + s.width) as i32,
        bottom: (p.y + s.height) as i32,
    })
}

/// Poll `f` until it returns `Some`, or the deadline passes.
fn wait_for<T>(deadline: Instant, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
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
                "could not find {} in /Applications or ~/Applications",
                browser_name(kind)
            )
        })
}
