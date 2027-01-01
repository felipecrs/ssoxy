//! macOS driver for the visible capture, as measured on Chrome 158 on a hosted macOS runner (ADR
//! 0007). Same flow as the Windows one: own a browser window, open DevTools on the Network panel,
//! hard-reload, open the request row's context menu, and choose "Copy as cURL" by name. The row is
//! found by its name in DevTools' accessibility tree and its menu opened with `AXShowMenu`, so no
//! mouse is involved.
//!
//! Keys go through `enigo`, which needs the Accessibility grant and shows the system's prompt when
//! it is missing. Everything else goes through the Accessibility API (AXUIElement): the frontmost
//! check, the window's title, DevTools' content and Chrome's native context menus. Page and
//! DevTools content are not on it by default, so ssoxy asks Chrome to build web-content
//! accessibility (`AXEnhancedUserInterface`, as VoiceOver does); DevTools' web area then shows up
//! with its `devtools://` URL, and each element's CSS classes as `AXDOMClassList`.
use crate::capture::{
    CaptureOptions, Captured, ClipboardGuard, is_copy_as_curl_bash, is_show_network, request_name,
};
use crate::curl;
use anyhow::{Context, Result, anyhow, bail};
use enigo::{Direction, Enigo, Key, Keyboard, NewConError, Settings};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CFURL, CGPoint};
use ssoxy_ui::screen::{arm_sentinel, hands};
// Shared with the screen method, whose browser_pids also handles a browser that updated itself
// mid-run.
use ssoxy_ui::screen::macos::{browser_pids, launch};
use std::cell::RefCell;
use std::process::Child;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(300);
/// How long a context menu gets to show after `AXShowMenu`, counted after one [`POLL`]. On the
/// runner, all 225 menus that opened in probes showed by the second look (within about 0.35 s); the
/// one that never did was on a row that had scrolled away, which the next attempt walks back to.
/// The menu gets one more look after the wait, so even a look slower than the wait (a large tree in
/// attach mode) leaves two.
const MENU_WAIT: Duration = Duration::from_secs(2);

pub(crate) fn capture(opts: &CaptureOptions) -> Result<Captured> {
    // Without the Accessibility grant macOS drops synthetic input silently, so stop here.
    input()?;
    limit_ax_wait();
    let mut child: Option<Child> = None;
    let mut opened: Option<CFRetained<AXUIElement>> = None;
    let mut attached: Option<i32> = None;
    let result = (|| -> Result<Captured> {
        let front = if opts.launch {
            let c = launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = i32::try_from(c.id()).context("browser PID out of range")?;
            child = Some(c);
            // Let the new window come up before bringing it to the front.
            std::thread::sleep(Duration::from_millis(1500));
            focus_launched_app(pid, opts)?;
            Front::new(pid, true)
        } else {
            let pid = open_window_in_running_browser(opts, &mut opened)?;
            attached = Some(pid);
            Front::new(pid, false)
        };
        set_web_accessibility(front.pid, true);
        drive(&front, opts)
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
fn drive(front: &Front, opts: &CaptureOptions) -> Result<Captured> {
    let name = opts.browser.name();
    let step = Duration::from_secs(opts.timeout.max(1));
    // The browser was just brought to the front (in launch mode, once its window showed). It once
    // had no focused window here on the runner, which probes never reproduced, so the error says
    // what the AX API answered instead.
    let window = ask_focused_window(front.pid).map_err(|asked| {
        anyhow!(
            "{name} has no window to drive (AXFocusedWindow answered {asked}; {})",
            windows_seen(front.pid)
        )
    })?;
    front.windows.borrow_mut().push(window.clone());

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
    // window or in a window of its own; that also tells ssoxy DevTools is allowed. A window of its
    // own must be new: in attach mode the user may have DevTools open for another tab, undocked.
    let known = windows_of(front.pid);
    front.ensure()?;
    command(&[Key::Meta, Key::Option], 'i')?;
    let (devtools_window, devtools) = wait_for(Instant::now() + step, || {
        find_devtools(front.pid, &window, &known)
    })
    .ok_or_else(|| {
        // What the browser showed, so that a miss says whether the keys went to another app or
        // window, opened a window, or docked DevTools whose web area never came (no titles: the
        // error reaches the AI client).
        let areas = web_areas(&window);
        let focused = focused_window(front.pid).is_some_and(|f| f == window);
        let ahead =
            front_app().map_or_else(|| "unknown".to_owned(), |(n, p)| format!("{n} (pid {p})"));
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
                 (DeveloperToolsAvailability), which this method needs. Before the keys the \
                 browser listed {} window(s); now {}. The capture window has the focus: \
                 {focused}; the app in front is {ahead}. The capture window holds {} web \
                 area(s), {} of them DevTools",
            opts.timeout,
            known.len(),
            windows_seen(front.pid),
            areas.len(),
            areas.iter().filter(|a| is_devtools(a)).count()
        )
    })?;
    // Undocked, the keys go to DevTools' window from here on.
    front.windows.borrow_mut().push(devtools_window);
    // Chrome reports each element's CSS classes as `AXDOMClassList`, so DevTools' parts are found
    // by the classes DevTools gives them, as on Windows. It has loaded once its panel tabs are in.
    wait_for(Instant::now() + step, || {
        with_classes(&devtools, &["tabbed-pane-header-tab"])
            .into_iter()
            .next()
    })
    .ok_or_else(|| anyhow!("DevTools did not finish loading within {}s", opts.timeout))?;
    show_network_panel(front, &devtools, step)?;

    // Cmd+Shift+R in DevTools hard-reloads the inspected page, past the cache and any service
    // worker, so the request is recorded from its start with the headers the browser sent. Its row
    // is then found by the name DevTools gives it, for the capture URL or, after a redirect, the
    // page's URL, so a background request the page sends is never taken for it. The row is looked
    // up afresh each time it is needed, and walked back to when it scrolls away (see
    // `copy_first_row`).
    front.ensure()?;
    command(&[Key::Meta, Key::Shift], 'r')?;
    let find_rows = || {
        let mut names = vec![request_name(&opts.capture_url)];
        names.extend(page_url(&window).map(|u| request_name(&u)));
        texts_reading(&devtools, &names)
    };
    let mut walked = 0;
    if row_on_screen(
        front,
        &devtools,
        &find_rows,
        Instant::now() + step,
        &mut walked,
    )?
    .is_none()
    {
        bail!(
            "found no request in DevTools' Network panel for {} within {}s ({})",
            opts.capture_url,
            opts.timeout,
            walk_report(walked)
        );
    }

    // The command holds the session cookies: the guard clears the clipboard however this ends.
    // Universal Clipboard may have offered it to the user's other devices for that moment;
    // clearing withdraws it.
    let mut clip = ClipboardGuard::new()?;
    copy_first_row(&mut clip, front, &devtools, &find_rows, opts, step)
}

/// Open the Network panel with the command menu's "Show Network", wherever DevTools was left. The
/// command menu runs whichever command is selected when Return arrives, even while it is still
/// filtering (`FilteredListWidget.onEnter`), so Return waits until "Show Network" is the selected
/// one. Before this wait, DevTools sometimes stayed on the Elements panel on the runner.
fn show_network_panel(front: &Front, devtools: &AXUIElement, step: Duration) -> Result<()> {
    front.ensure()?;
    command(&[Key::Meta, Key::Shift], 'p')?;
    wait_for(Instant::now() + step, || {
        with_classes(devtools, &["filtered-list-widget"])
            .into_iter()
            .next()
    })
    .ok_or_else(|| anyhow!("DevTools' command menu did not open"))?;
    front.ensure()?;
    type_text("Show Network")?;
    let chosen = wait_for(Instant::now() + step, || {
        with_classes(devtools, &["filtered-list-widget-item", "selected"])
            .into_iter()
            .find(|e| is_show_network(&text_of(e)))
    });
    front.ensure()?;
    if chosen.is_none() {
        // Close the menu without running anything: Escape is safe while it is open.
        tap(Key::Escape)?;
        bail!("DevTools' command menu did not offer \"Show Network\" (is DevTools in English?)");
    }
    tap(Key::Return)?;
    // The panel's root, there even while its log is empty.
    wait_for(Instant::now() + step, || {
        with_classes(devtools, &["panel", "network"])
            .into_iter()
            .next()
    })
    .map(|_| ())
    .ok_or_else(|| anyhow!("DevTools did not show the Network panel"))
}

/// Open the context menu of the request's row, on what `rows` lists, and copy that row, the
/// reloaded page's request, as cURL. Same decisions as on Windows.
fn copy_first_row(
    clip: &mut ClipboardGuard,
    front: &Front,
    devtools: &AXUIElement,
    rows: &dyn Fn() -> Vec<CFRetained<AXUIElement>>,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    let app = app(front.pid);
    let mut recopied = false;
    // What each menu that opened started with, for the error if no row's menu turns up.
    let mut seen: Vec<String> = Vec::new();
    let mut attempts = 0;
    // Whether a failed attempt opened a menu, for which error to give.
    let mut any_menu = false;
    // ArrowDowns tapped to walk the log back to the row, for the error if it never came back.
    let mut walked = 0;
    // One deadline for every attempt, so the keys tapped to walk the log stay within one step.
    let deadline = Instant::now() + step;
    loop {
        front
            .ensure()
            .with_context(|| format!("the menus opened so far: [{}]", seen.join("; ")))?;
        // A menu that opened too late to be seen is closed first.
        if let Some(open) = menu_items(&app) {
            cancel(&open);
            std::thread::sleep(POLL);
        }
        // AXShowMenu has Chrome open the element's own context menu, so no screen position is
        // involved. Blink handles it as UIA's ShowContextMenu (`OnNativeShowContextMenuAction`),
        // which on Windows opened the row's own menu even with another row selected. On the runner the AX frames of DevTools'
        // content were about 24 px above where it was drawn, so a click at them missed the row.
        attempts += 1;
        // On a page that keeps sending requests the log keeps growing and scrolling to its newest
        // one, so the row found a moment ago can scroll off screen, where DevTools drops its
        // element (on the runner the busy page's row was gone and the log showed only later
        // requests): AXShowMenu then answers kAXErrorInvalidUIElement, or opens nothing. A stale
        // row is looked up again, and a row off screen is walked back to, as after the reload.
        let mut shown = None;
        while let Some(row) = row_on_screen(front, devtools, rows, deadline, &mut walked)? {
            // SAFETY: a plain action call on a live element.
            let menu = unsafe { row.perform_action(&CFString::from_static_str("AXShowMenu")) };
            shown = Some(menu);
            if menu != AXError::InvalidUIElement || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(POLL);
        }
        let Some(shown) = shown else {
            bail!(
                "lost the request's row in DevTools' Network panel: it went off screen and did not \
                 come back within {}s ({}); earlier attempts: [{}]",
                opts.timeout,
                walk_report(walked),
                seen.join("; ")
            );
        };
        let items = (shown == AXError::Success)
            .then(|| {
                // A menu is seldom up at once, so the first look, which can be slow, waits a poll.
                std::thread::sleep(POLL);
                wait_for(Instant::now() + MENU_WAIT, || menu_items(&app))
                    .or_else(|| menu_items(&app))
            })
            .flatten();
        // Only a request row's menu has a "Copy" submenu holding "Copy as cURL"; a text field's
        // "Copy" is a plain item, and an Elements node's "Copy" submenu has no cURL. A closed
        // submenu's items are already in the AX tree, so this is known before opening it.
        let copy = items.as_ref().and_then(|items| {
            items
                .iter()
                .find(|e| title(e).as_deref() == Some("Copy") && !children(e).is_empty())
                .filter(|_| {
                    items
                        .iter()
                        .any(|e| title(e).is_some_and(|t| is_copy_as_curl_bash(&t)))
                })
                .cloned()
        });
        let Some(copy) = copy else {
            any_menu |= items.is_some();
            seen.push(match &items {
                Some(items) => items
                    .iter()
                    .filter_map(|e| title(e))
                    .filter(|t| !t.is_empty())
                    .take(3)
                    .collect::<Vec<_>>()
                    .join("/"),
                None => format!("AXShowMenu {shown:?}"),
            });
            if let Some(items) = &items {
                // Close it through AX: Escape with no menu open would toggle DevTools' drawer.
                cancel(items);
            }
            if attempts < 3 {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            if !any_menu {
                bail!(
                    "the request row's context menu did not open: [{}]",
                    seen.join("; ")
                );
            }
            bail!(
                "the request row's context menu had no Copy submenu (is DevTools in English?); \
                 the menus that opened: [{}]",
                seen.join("; ")
            );
        };

        let sentinel = arm_sentinel(&mut clip.clipboard)?;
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
        let copied = clip
            .wait_for_copy(&sentinel, Instant::now() + step)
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
}

/// The request's row, walking down DevTools' Network log while `rows` finds none on screen, or
/// `None` once `deadline` passes. DevTools builds elements only for the rows on screen and, until a
/// row is selected, keeps the log scrolled to its newest request, so the page's row can be off
/// screen: on a page that keeps sending requests, or when the log keeps earlier requests ("Preserve
/// log"). With the grid focused, ArrowDown selects the first row when nothing is selected, else the
/// next one, and scrolls to it, so each poll walks one row further down (as on Windows).
fn row_on_screen(
    front: &Front,
    devtools: &AXUIElement,
    rows: &dyn Fn() -> Vec<CFRetained<AXUIElement>>,
    deadline: Instant,
    walked: &mut u32,
) -> Result<Option<CFRetained<AXUIElement>>> {
    loop {
        if let Some(row) = rows().into_iter().next() {
            return Ok(Some(row));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        if let Some(grid) = with_classes(devtools, &["network-log-grid"])
            .into_iter()
            .next()
        {
            // SAFETY: AXFocused takes a CFBoolean.
            let focused = unsafe {
                grid.set_attribute_value(
                    &CFString::from_static_str("AXFocused"),
                    CFBoolean::new(true),
                )
            };
            if focused == AXError::Success {
                front.ensure()?;
                tap(Key::DownArrow)?;
                *walked += 1;
            }
        }
        std::thread::sleep(POLL);
    }
}

/// How many times [`row_on_screen`] pressed ArrowDown in the log, for an error: none means the log's
/// grid was not found or not focusable, or no time was left to walk.
fn walk_report(walked: u32) -> String {
    match walked {
        0 => "the log was not walked: its grid was not found or not focusable, or no time was left"
            .into(),
        n => format!("pressed ArrowDown {n} times in the log"),
    }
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

/// DevTools' window and web area: the capture window when docked, or else a window titled
/// "DevTools" that is not one of the `known` windows from before ssoxy opened it.
fn find_devtools(
    pid: i32,
    window: &AXUIElement,
    known: &[CFRetained<AXUIElement>],
) -> Option<(CFRetained<AXUIElement>, CFRetained<AXUIElement>)> {
    windows_of(pid)
        .into_iter()
        .filter(|w| {
            **w == *window
                || (!known.contains(w) && title(w).is_some_and(|t| t.starts_with("DevTools")))
        })
        .find_map(|w| {
            let area = web_areas(&w).into_iter().find(is_devtools)?;
            Some((w, area))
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
            found.push((top(&e).unwrap_or(i32::MAX), e));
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

/// Ask Chrome to build (or drop) web-content accessibility, as VoiceOver does. Measured on the
/// hosted runner, DevTools' web area appeared only after this. (`AXManualAccessibility`, Electron's
/// switch, was rejected there as unsupported.)
fn set_web_accessibility(pid: i32, on: bool) {
    // SAFETY: AXEnhancedUserInterface takes a CFBoolean.
    let _ = unsafe {
        app(pid).set_attribute_value(
            &CFString::from_static_str("AXEnhancedUserInterface"),
            CFBoolean::new(on),
        )
    };
}

/// Attach mode: ask the running browser for a new window by starting it again with `--new-window`
/// (and the same `--user-data-dir`, if it runs on one), which hands the request to the running
/// instance, then bring that window to the front. No key goes into any window of the user's.
fn open_window_in_running_browser(
    opts: &CaptureOptions,
    opened: &mut Option<CFRetained<AXUIElement>>,
) -> Result<i32> {
    let name = opts.browser.name();
    // Listed a few times before giving up: in some runner runs one listing missed a browser that
    // was running.
    let pids = wait_for(Instant::now() + Duration::from_secs(3), || {
        Some(browser_pids(opts.browser)).filter(|p| !p.is_empty())
    })
    .ok_or_else(|| anyhow!("{name} is not running; start it and log in, or use --launch"))?;
    let known: Vec<_> = pids.iter().flat_map(|&p| windows_of(p)).collect();
    let mut handoff = launch(opts.browser, opts.user_data_dir.as_deref())?;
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

/// The browser app and windows the keys go to, and whether ssoxy may bring the app back to the
/// front.
struct Front {
    pid: i32,
    /// Launch mode owns the browser it opened, so it may take the front back after a transient
    /// focus steal. Attach mode runs on the user's desktop and just stops.
    reclaim: bool,
    /// The windows ssoxy drives: the capture window, then DevTools' own window if it opens in one.
    /// Keys go to the browser's focused window, which in attach mode could be one of the user's,
    /// such as their own undocked DevTools.
    windows: RefCell<Vec<CFRetained<AXUIElement>>>,
}

impl Front {
    fn new(pid: i32, reclaim: bool) -> Self {
        Self {
            pid,
            reclaim,
            windows: RefCell::default(),
        }
    }

    /// Whether the browser is the frontmost app with one of ssoxy's windows focused, the check
    /// before each burst of keys or clicks. A focused window the AX API can't name (it answers
    /// within a one-second timeout) is asked for once more, then stops the capture: the keys could
    /// reach one of the user's windows.
    #[track_caller]
    fn ensure(&self) -> Result<()> {
        hands::check()?;
        let at = std::panic::Location::caller().line();
        let app_in_front = in_front(self.pid)
            || (self.reclaim && {
                bring_to_front(self.pid);
                std::thread::sleep(POLL);
                in_front(self.pid)
            });
        if !app_in_front {
            let (name, pid) = front_app().unwrap_or_else(|| ("another app".to_owned(), 0));
            bail!(
                "the browser (pid {}) is no longer the frontmost app, {name} (pid {pid}) is, so \
                 ssoxy stopped rather than send keys or clicks to another app; leave it alone \
                 while the capture runs (check at macos.rs:{at})",
                self.pid,
            );
        }
        let focused = ask_focused_window(self.pid).or_else(|_| {
            std::thread::sleep(POLL);
            ask_focused_window(self.pid)
        });
        match focused {
            Ok(f) if self.windows.borrow().contains(&f) => Ok(()),
            Ok(_) => bail!(
                "another window of the browser (pid {}) has the focus, not one ssoxy opened, so \
                 ssoxy stopped rather than send keys or clicks to it; leave the browser alone \
                 while the capture runs (check at macos.rs:{at})",
                self.pid,
            ),
            Err(asked) => bail!(
                "the browser (pid {}) did not say which of its windows has the focus \
                 (AXFocusedWindow answered {asked}), so ssoxy stopped rather than send keys or \
                 clicks that could reach another window; try again (check at macos.rs:{at})",
                self.pid,
            ),
        }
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
        std::process::Command::new("/usr/bin/lsappinfo")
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
    hands::check()?;
    Enigo::new(&Settings::default()).map_err(|e| match e {
        NewConError::NoPermission => anyhow!(
            "macOS has not given this program the Accessibility permission, which driving the \
             browser needs. Allow the app you run ssoxy from (your terminal) in System \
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

/// Close the menu `items` belong to, through AX rather than Escape.
fn cancel(items: &[CFRetained<AXUIElement>]) {
    if let Some(any) = items.first() {
        // SAFETY: a plain action call on a live element.
        let _ = unsafe { any.perform_action(&CFString::from_static_str("AXCancel")) };
    }
}

/// Wait for the launched browser to show a window, then bring it to the front.
fn focus_launched_app(pid: i32, opts: &CaptureOptions) -> Result<()> {
    let name = opts.browser.name();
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
/// the hosted runner).
fn is_frontmost(pid: i32) -> bool {
    copy_attr(&app(pid), "AXFrontmost")
        .and_then(|v| v.downcast::<CFBoolean>().ok())
        .is_some_and(|v| v.as_bool())
}

fn focused_window(pid: i32) -> Option<CFRetained<AXUIElement>> {
    ask_focused_window(pid).ok()
}

/// App `pid`'s focused window, or what the AX API answered instead, for the errors: `error -25204`
/// is a browser that did not answer in time, `error -25212` one with no value to give.
fn ask_focused_window(pid: i32) -> Result<CFRetained<AXUIElement>, String> {
    match attr(&app(pid), "AXFocusedWindow") {
        Ok(Some(v)) => v
            .downcast::<AXUIElement>()
            .map_err(|_| "something that is not a window".into()),
        Ok(None) => Err("no value".into()),
        Err(e) => Err(format!("error {}", e.0)),
    }
}

/// The most windows `windows_seen` describes: a browser may list dozens, and each costs the
/// accessibility calls below.
const WINDOWS_SHOWN: usize = 8;

/// What app `pid` showed of its windows, for the errors that need to say where the browser stood:
/// how many it lists, the role, subrole and minimized state of the first few, and whether the app
/// is frontmost. No titles: the error reaches the AI client, and titles would show the user's pages.
fn windows_seen(pid: i32) -> String {
    let listed = windows_of(pid);
    let windows: Vec<String> = listed
        .iter()
        .take(WINDOWS_SHOWN)
        .map(|w| {
            let minimized = copy_attr(w, "AXMinimized")
                .and_then(|v| v.downcast::<CFBoolean>().ok())
                .is_some_and(|v| v.as_bool());
            format!(
                "{}/{}{}",
                role(w).unwrap_or_default(),
                string_attr(w, "AXSubrole").unwrap_or_default(),
                if minimized { " minimized" } else { "" }
            )
        })
        .collect();
    format!(
        "{} window(s) listed {windows:?}{}, frontmost: {}",
        listed.len(),
        if listed.len() > windows.len() {
            format!(" (the first {} shown)", windows.len())
        } else {
            String::new()
        },
        is_frontmost(pid)
    )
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
    attr(element, name).ok().flatten()
}

/// An attribute's value, or the AX error that asking for it answered.
fn attr(element: &AXUIElement, name: &str) -> Result<Option<CFRetained<CFType>>, AXError> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out-pointer; on success it holds a +1 reference that `from_raw`
    // takes ownership of.
    let err = unsafe {
        element.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value))
    };
    if err != AXError::Success {
        return Err(err);
    }
    Ok(NonNull::new(value.cast_mut()).map(|v| unsafe { CFRetained::from_raw(v) }))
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

/// The top of an element on screen, from its `AXPosition`.
fn top(element: &AXUIElement) -> Option<i32> {
    let pos = copy_attr(element, "AXPosition")?
        .downcast::<AXValue>()
        .ok()?;
    let mut p = CGPoint::default();
    // SAFETY: the pointer matches the value type asked for.
    let ok = unsafe { pos.value(AXValueType::CGPoint, NonNull::from(&mut p).cast()) };
    ok.then_some(p.y as i32)
}

/// The CSS classes of a web element, which Chrome reports as `AXDOMClassList`
/// (`ax_platform_node_cocoa.mm`).
fn dom_classes(element: &AXUIElement) -> Vec<String> {
    copy_attr(element, "AXDOMClassList")
        .and_then(|v| v.downcast::<CFArray>().ok())
        // SAFETY: AXDOMClassList is an array of strings.
        .map(|a| {
            unsafe { a.cast_unchecked::<CFString>() }
                .to_vec()
                .iter()
                .map(|c| c.to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The elements under `root` whose class list holds all of `classes`, in document order.
fn with_classes(root: &AXUIElement, classes: &[&str]) -> Vec<CFRetained<AXUIElement>> {
    let mut found = Vec::new();
    let mut stack: Vec<(CFRetained<AXUIElement>, u32)> =
        children(root).into_iter().rev().map(|c| (c, 1)).collect();
    while let Some((e, depth)) = stack.pop() {
        let list = dom_classes(&e);
        if classes.iter().all(|c| list.iter().any(|l| l == c)) {
            found.push(e.clone());
        }
        if depth < 80 {
            stack.extend(children(&e).into_iter().rev().map(|c| (c, depth + 1)));
        }
    }
    found
}

/// What an element reads: its static texts in order, joined. DevTools splits a command-menu entry
/// into the command, the part that matched what was typed, and its category.
fn text_of(element: &AXUIElement) -> String {
    let mut parts = Vec::new();
    let mut stack: Vec<CFRetained<AXUIElement>> = children(element).into_iter().rev().collect();
    while let Some(e) = stack.pop() {
        if role(&e).as_deref() == Some("AXStaticText") {
            parts.extend(string_attr(&e, "AXValue"));
        } else {
            stack.extend(children(&e).into_iter().rev());
        }
    }
    parts.join(" ")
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
