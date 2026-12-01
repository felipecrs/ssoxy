//! Windows driver for the visible capture, as measured on Chrome 158 in the e2e VM (ADR 0007).
//!
//! It types and clicks with `enigo` into a browser window it owns (one it launched, or a new window
//! it opened in the running browser). DevTools content is not on UI Automation, but Chrome's native
//! context menus are, so the request row is found by right-clicking down DevTools' Name column until
//! a menu with a "Copy" submenu opens; "Copy as cURL (bash)" is then chosen by name and the command
//! read off the clipboard.
use crate::capture::{
    CaptureOptions, Captured, ClipboardGuard, Rect, browser_name, clipboard_history_on,
    devtools_area, is_browser_process, is_copy_as_curl_bash, scan_points,
};
use crate::curl;
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use ssoxy_ui::screen::{clipboard_sentinel, windows as ui};
use std::collections::HashSet;
use std::process::Child;
use std::time::{Duration, Instant};
use uiautomation::controls::ControlType;
use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern};
use uiautomation::types::{TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    SetCursorPos, WM_CLOSE, WindowFromPoint,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

const POLL: Duration = Duration::from_millis(300);
/// How long a right-click gets to open a menu before the scan moves on.
const MENU_WAIT: Duration = Duration::from_millis(700);

pub(crate) fn capture(opts: &CaptureOptions) -> Result<Captured> {
    if clipboard_history_on(
        reg_dword(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Policies\Microsoft\Windows\System"),
            w!("AllowClipboardHistory"),
        ),
        reg_dword(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Clipboard"),
            w!("EnableClipboardHistory"),
        ),
    ) {
        bail!(
            "Windows clipboard history is on. The capture copies your session cookies through the \
             clipboard, and history (and its cloud sync) would keep them after ssoxy clears it. \
             Turn it off in Settings > System > Clipboard, then try again"
        );
    }
    // Window rectangles, UI Automation and the cursor then all speak physical pixels, so clicks land
    // where they are aimed on a scaled display. It fails harmlessly if the awareness is already set.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let host = opts
        .capture_url
        .host_str()
        .ok_or_else(|| anyhow!("the capture URL has no host"))?
        .to_owned();
    let mut child: Option<Child> = None;
    let mut opened: Option<HWND> = None;
    let result = (|| -> Result<Captured> {
        let window = if opts.launch {
            let c = ui::launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = c.id();
            child = Some(c);
            // Let the new window come up before foregrounding it.
            std::thread::sleep(Duration::from_millis(1500));
            ui::focus_launched_window(pid, &host, opts.timeout)?
        } else {
            open_window_in_running_browser(opts, &mut opened)?
        };
        drive(window, opts)
    })();
    // Attach mode closes only the window it opened (and the DevTools docked in it); launch mode
    // ends the browser it started.
    if let Some(w) = opened {
        unsafe {
            let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Confirm `w` is in the foreground before a burst of input. Launch mode owns its window and
/// reclaims the foreground once if something took it. Attach mode runs on the user's desktop, where
/// a lost foreground means the user is working elsewhere: it stops rather than pull the focus back
/// under their typing.
fn confirm_foreground(w: HWND, opts: &CaptureOptions) -> Result<()> {
    if opts.launch {
        return ui::Front {
            hwnd: w,
            reclaim: true,
        }
        .ensure();
    }
    if !ui::is_foreground(w) {
        bail!(
            "{}'s capture window lost the foreground, so ssoxy stopped rather than send keys or \
             clicks elsewhere; leave the window alone while the capture runs",
            browser_name(opts.browser)
        );
    }
    Ok(())
}

/// Navigate `window` to the capture URL, open DevTools on the Network panel, reload so the request
/// is recorded with the headers actually sent, and copy that request as cURL.
fn drive(window: HWND, opts: &CaptureOptions) -> Result<Captured> {
    let name = browser_name(opts.browser);
    let step = Duration::from_secs(opts.timeout.max(1));
    let pid = window_pid(window);

    let before = window_title(window);
    confirm_foreground(window, opts)?;
    // It checks the address bar holds the exact URL before pressing Enter, and the foreground
    // before each burst: reclaimed in launch mode, a stop in attach mode.
    let front = ui::Front {
        hwnd: window,
        reclaim: opts.launch,
    };
    ui::drive_address_bar(opts.capture_url.as_str(), front)?;
    wait_for_new_stable_title(window, &before, Instant::now() + step).ok_or_else(|| {
        anyhow!(
            "{name} did not finish loading {} within {}s",
            opts.capture_url,
            opts.timeout
        )
    })?;

    // DevTools gets a render-widget window of its own: a new one in the capture window when docked,
    // or a new top-level "DevTools" window of the browser when not. Only those two places count, so
    // a widget appearing in one of the user's other windows (a tab switch) is never taken for it.
    let known: Vec<isize> = render_widgets(window).iter().map(|w| w.0).collect();
    let windows_before: HashSet<isize> =
        top_level_windows().iter().map(|w| w.0.0 as isize).collect();
    confirm_foreground(window, opts)?;
    press(Key::F12)?;
    let (devtools_window, devtools_widget) = wait_for(Instant::now() + step, || {
        if let Some(w) = render_widgets(window)
            .into_iter()
            .find(|w| !known.contains(&w.0))
        {
            return Some((window, w.0));
        }
        let undocked = top_level_windows().into_iter().find(|&(w, p)| {
            p == pid
                && !windows_before.contains(&(w.0 as isize))
                && window_title(w).starts_with("DevTools")
        })?;
        render_widgets(undocked.0)
            .into_iter()
            .next()
            .map(|w| (undocked.0, w.0))
    })
    .ok_or_else(|| {
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
             (DeveloperToolsAvailability), which this method needs",
            opts.timeout
        )
    })?;
    std::thread::sleep(Duration::from_millis(2000));

    // The command menu's "Show Network" opens the Network panel wherever DevTools was left. Every
    // burst re-checks the foreground: if DevTools lacked focus, Ctrl+Shift+P is the browser's print
    // dialog, which takes the foreground and so stops the capture before anything is typed into it.
    confirm_foreground(devtools_window, opts)?;
    chord(&[Key::Control, Key::Shift], Key::Unicode('p'))?;
    std::thread::sleep(Duration::from_millis(800));
    confirm_foreground(devtools_window, opts)?;
    type_text("Show Network")?;
    std::thread::sleep(Duration::from_millis(800));
    confirm_foreground(devtools_window, opts)?;
    press(Key::Return)?;
    std::thread::sleep(Duration::from_millis(1500));
    // Shift+F5 in DevTools hard-reloads the inspected page (`inspector-main.hard-reload`), past the
    // cache and any service worker, so the request is recorded from its start with the headers the
    // browser sent rather than provisional ones. After a redirect that is the page the capture URL
    // led to.
    confirm_foreground(devtools_window, opts)?;
    chord(&[Key::Shift], Key::F5)?;
    std::thread::sleep(Duration::from_millis(2500));

    // The reload can replace the page's widget, so measure DevTools' area only now.
    let widgets = render_widgets(devtools_window);
    let dt = widgets
        .iter()
        .find(|w| w.0 == devtools_widget)
        .map(|w| w.1)
        .ok_or_else(|| anyhow!("DevTools closed during the capture"))?;
    let page = widgets
        .iter()
        .filter(|w| w.0 != devtools_widget)
        .map(|w| w.1)
        .max_by_key(|r| i64::from(r.right - r.left) * i64::from(r.bottom - r.top));
    let area = devtools_area(dt, page);

    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    // The command holds the session cookies: the guard clears the clipboard however this ends.
    let mut clip = ClipboardGuard::new()?;
    copy_first_row(&auto, &mut clip.0, devtools_window, pid, area, opts, step)
}

/// Right-click down the Name column until a request row's menu opens and copy that row, the
/// reloaded page's request, as cURL. Its cookies are the capture if it stayed on the capture URL's
/// site; if the site sent the browser elsewhere, the session is logged out.
fn copy_first_row(
    auto: &UIAutomation,
    clip: &mut Clipboard,
    devtools_window: HWND,
    pid: u32,
    area: Rect,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    let points: Vec<_> = scan_points(area).collect();
    let mut recopied = false;
    let mut i = 0;
    while let Some(&(x, y)) = points.get(i) {
        confirm_foreground(devtools_window, opts)?;
        // Only click where DevTools' own window is on top: never into an overlay or another app. A
        // menu of the browser's that opened late can sit there; close it once before giving up.
        let on_top = || unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
        let mut hit = on_top();
        if hit != devtools_window && window_pid(hit) == pid {
            press(Key::Escape)?;
            std::thread::sleep(Duration::from_millis(300));
            hit = on_top();
        }
        if hit != devtools_window {
            bail!("another window covers DevTools, so ssoxy stopped rather than click into it");
        }
        right_click(x, y)?;
        let Some(items) = wait_for(Instant::now() + MENU_WAIT, || menu_items(auto, pid)) else {
            // Nothing there to open a menu (toolbar, blank space): keep going down.
            i += 1;
            continue;
        };
        // Only a request row's menu has a "Copy" submenu; a text field's "Copy" is a plain item
        // named "Copy Ctrl+C", and the table header's menu has none.
        let Some(copy) = items.into_iter().find(|e| {
            e.get_name().is_ok_and(|n| n == "Copy")
                && e.get_pattern::<UIExpandCollapsePattern>().is_ok()
        }) else {
            // Close it. Escape only now: with no menu open, Escape toggles DevTools' drawer.
            press(Key::Escape)?;
            std::thread::sleep(Duration::from_millis(200));
            i += 1;
            continue;
        };

        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        copy.get_pattern::<UIExpandCollapsePattern>()
            .and_then(|p| p.expand())
            .map_err(|e| anyhow!("opening DevTools' Copy submenu: {e}"))?;
        let item = wait_for(Instant::now() + step, || {
            menu_items(auto, pid)?
                .into_iter()
                .find(|e| e.get_name().is_ok_and(|n| is_copy_as_curl_bash(&n)))
        })
        .ok_or_else(|| {
            anyhow!(
                "DevTools' Copy submenu had no \"Copy as cURL (bash)\" (is DevTools in English?)"
            )
        })?;
        item.get_pattern::<UIInvokePattern>()
            .and_then(|p| p.invoke())
            .map_err(|e| anyhow!("choosing Copy as cURL: {e}"))?;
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
            // DevTools shows provisional headers, without the cookies, until the network stack
            // reports what it sent. Copy the same row once more before concluding there are none.
            None if !recopied => {
                recopied = true;
                std::thread::sleep(Duration::from_secs(1));
            }
            None => return Ok(Captured::NoCookies),
        }
    }
    bail!(
        "found no request in DevTools' Network panel for {}",
        opts.capture_url
    )
}

/// The browser's own menu items open on screen, or `None` if there are none. Only the browser's
/// process is searched, so another app's menu is never touched, and only items of Chrome's native
/// menus (class `MenuItemView`, as measured), so a page's own menu items, on UIA when a screen
/// reader is running, are never mistaken for them. It uses UIA's own descendant search: the
/// `uiautomation` crate's tree-walking matcher stops at depth 7 and found none of these in the VM.
fn menu_items(auto: &UIAutomation, pid: u32) -> Option<Vec<UIElement>> {
    let mine = auto
        .create_property_condition(UIProperty::ProcessId, Variant::from(pid as i32), None)
        .ok()?;
    let item = auto
        .create_and_condition(
            auto.create_property_condition(
                UIProperty::ControlType,
                Variant::from(ControlType::MenuItem as i32),
                None,
            )
            .ok()?,
            auto.create_property_condition(
                UIProperty::ClassName,
                Variant::from("MenuItemView"),
                None,
            )
            .ok()?,
        )
        .ok()?;
    let items: Vec<UIElement> = auto
        .get_root_element()
        .ok()?
        .find_all(TreeScope::Children, &mine)
        .ok()?
        .into_iter()
        .filter_map(|top| top.find_all(TreeScope::Descendants, &item).ok())
        .flatten()
        .collect();
    (!items.is_empty()).then_some(items)
}

/// Attach mode: ask the running browser for a new window by starting it again with
/// `--new-window` (and the same `--user-data-dir`, if it runs on one), which hands the request to the
/// running instance. No key goes into any window of the user's. Returns the new window, which ssoxy
/// then owns; `opened` is set as soon as it exists so the caller closes it whatever happens next.
fn open_window_in_running_browser(
    opts: &CaptureOptions,
    opened: &mut Option<HWND>,
) -> Result<HWND> {
    let name = browser_name(opts.browser);
    let existing = browser_windows(opts);
    if existing.is_empty() {
        bail!("{name} is not running with a window open; start it and log in, or use --launch");
    }
    let known: HashSet<isize> = existing.iter().map(|w| w.0.0 as isize).collect();
    let mut handoff = ui::launch(opts.browser, opts.user_data_dir.as_deref())?;
    let deadline = Instant::now() + Duration::from_secs(opts.timeout.max(1));
    let new = wait_for(deadline, || {
        browser_windows(opts)
            .into_iter()
            .find(|w| !known.contains(&(w.0.0 as isize)))
            .map(|w| w.0)
    })
    .ok_or_else(|| anyhow!("{name} did not open a new window for the capture"));
    // A hand-off exits at once. A window owned by the process ssoxy started means the browser
    // started a second instance instead, on a profile directory with no session: stop it.
    if new.as_ref().is_ok_and(|&w| window_pid(w) == handoff.id()) {
        let _ = handoff.kill();
        let _ = handoff.wait();
        bail!(
            "{name} started a second instance instead of opening a window in the running one; \
             pass --user-data-dir with the profile directory the running {name} uses"
        );
    }
    let new = new?;
    *opened = Some(new);
    // The new window should take the foreground on its own; make sure before typing into it.
    wait_for(deadline, || {
        ui::bring_to_foreground(new);
        ui::is_foreground(new).then_some(())
    })
    .ok_or_else(|| anyhow!("{name}'s new window did not come to the foreground"))?;
    Ok(new)
}

/// Visible, titled top-level windows of `opts.browser`'s process, front to back, skipping
/// undocked DevTools windows.
fn browser_windows(opts: &CaptureOptions) -> Vec<(HWND, u32)> {
    top_level_windows()
        .into_iter()
        .filter(|&(w, pid)| {
            let title = window_title(w);
            !title.is_empty()
                && !title.starts_with("DevTools")
                && process_image(pid).is_some_and(|p| is_browser_process(opts.browser, &p))
        })
        .collect()
}

fn top_level_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` carries the &mut Vec kept alive across the EnumWindows call below.
        let out = unsafe { &mut *(l.0 as *mut Vec<(HWND, u32)>) };
        if unsafe { IsWindowVisible(w) }.as_bool() && unsafe { GetWindowTextLengthW(w) } > 0 {
            out.push((w, window_pid(w)));
        }
        BOOL(1)
    }
    let mut out = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize)) };
    out
}

/// The visible Chromium render widgets in `window`, the child windows each page or DevTools view
/// draws into, with their screen rectangles.
fn render_widgets(window: HWND) -> Vec<(isize, Rect)> {
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` carries the &mut Vec kept alive across the EnumChildWindows call below.
        let out = unsafe { &mut *(l.0 as *mut Vec<(isize, Rect)>) };
        let mut class = [0u16; 64];
        let n = unsafe { GetClassNameW(w, &mut class) } as usize;
        let mut r = RECT::default();
        if String::from_utf16_lossy(&class[..n]) == "Chrome_RenderWidgetHostHWND"
            && unsafe { IsWindowVisible(w) }.as_bool()
            && unsafe { GetWindowRect(w, &mut r) }.is_ok()
            && r.right > r.left
        {
            let rect = Rect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            };
            out.push((w.0 as isize, rect));
        }
        BOOL(1)
    }
    let mut out = Vec::new();
    let _ = unsafe {
        EnumChildWindows(
            Some(window),
            Some(each),
            LPARAM(&mut out as *mut _ as isize),
        )
    };
    out
}

fn window_pid(w: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    pid
}

fn window_title(w: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(w, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The page finished loading when the title has moved off `before` and holds across two polls.
fn wait_for_new_stable_title(window: HWND, before: &str, deadline: Instant) -> Option<String> {
    let mut prev: Option<String> = None;
    wait_for(deadline, || {
        let now = window_title(window);
        let settled = (now != before && prev.as_deref() == Some(now.as_str())).then(|| now.clone());
        prev = Some(now);
        settled
    })
}

fn process_image(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn reg_dword(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            key,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(data)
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

fn enigo() -> Result<Enigo> {
    Enigo::new(&Settings::default()).map_err(|e| anyhow!("could not start input injection: {e}"))
}

fn press(key: Key) -> Result<()> {
    enigo()?
        .key(key, Direction::Click)
        .map_err(|e| anyhow!("key event failed: {e}"))
}

fn chord(modifiers: &[Key], key: Key) -> Result<()> {
    let mut e = enigo()?;
    let fail = |err| anyhow!("key event failed: {err}");
    for m in modifiers {
        e.key(*m, Direction::Press).map_err(fail)?;
    }
    let r = e.key(key, Direction::Click).map_err(fail);
    for m in modifiers.iter().rev() {
        let _ = e.key(*m, Direction::Release);
    }
    r
}

fn type_text(text: &str) -> Result<()> {
    enigo()?
        .text(text)
        .map_err(|e| anyhow!("typing failed: {e}"))
}

/// Right-click at a physical screen point. The cursor is placed with `SetCursorPos`, which covers
/// every monitor, and only the button goes through `enigo`.
fn right_click(x: i32, y: i32) -> Result<()> {
    unsafe { SetCursorPos(x, y) }.map_err(|e| anyhow!("moving the mouse failed: {e}"))?;
    enigo()?
        .button(Button::Right, Direction::Click)
        .map_err(|e| anyhow!("mouse click failed: {e}"))
}

/// Open `login_url` in the browser the capture reads: handed to the running one, or started on the
/// `--user-data-dir` profile, so logging in there is what the next capture sees. The system default
/// browser may be a different one.
pub(crate) fn open_login(opts: &CaptureOptions, login_url: &url::Url) {
    let Ok(exe) = ui::browser_exe(opts.browser) else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(login_url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(dir) = &opts.user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    // The browser outlives ssoxy; nothing waits on it.
    drop(cmd.spawn());
}
