//! Windows driver for the visible capture, as measured on Chrome 158 in the e2e VM (ADR 0007).
//!
//! It types and clicks with `enigo` into a browser window it owns (one it launched, or a new window
//! it opened in the running browser). DevTools content is not on UI Automation, but Chrome's native
//! context menus are, so the request row is found by right-clicking down DevTools' Name column until
//! a menu with a "Copy" submenu opens; "Copy as cURL (bash)" is then chosen by name and the command
//! read off the clipboard.
use crate::capture::{
    CaptureOptions, Rect, browser_name, clipboard_history_on, clipboard_sentinel, devtools_area,
    is_browser_process, is_copy_as_curl_bash, scan_points,
};
use crate::curl;
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use ssoxy_ui::screen::windows as ui;
use std::collections::HashSet;
use std::process::Child;
use std::time::{Duration, Instant};
use uiautomation::controls::ControlType;
use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern};
use uiautomation::types::{TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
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
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SetCursorPos,
    WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

const POLL: Duration = Duration::from_millis(300);
/// How long a right-click gets to open a menu before the scan moves on.
const MENU_WAIT: Duration = Duration::from_millis(700);

pub(crate) fn capture(opts: &CaptureOptions) -> Result<Option<String>> {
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
    let result = (|| -> Result<Option<String>> {
        let window = if opts.launch {
            let c = ui::launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = c.id();
            child = Some(c);
            // Let the new window come up before foregrounding it.
            std::thread::sleep(Duration::from_millis(1500));
            ui::focus_launched_window(pid, &host, opts.timeout)?
        } else {
            let w = open_window_in_running_browser(opts)?;
            opened = Some(w);
            w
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

/// Navigate `window` to the capture URL, open DevTools on the Network panel, reload so the request
/// is recorded with the headers actually sent, and copy that request as cURL.
fn drive(window: HWND, opts: &CaptureOptions) -> Result<Option<String>> {
    let name = browser_name(opts.browser);
    let step = Duration::from_secs(opts.timeout.max(1));
    let pid = window_pid(window);

    let before = window_title(window);
    ui::ensure_foreground(Some(window))?;
    ui::drive_address_bar(opts.capture_url.as_str())?;
    wait_for_new_stable_title(window, &before, Instant::now() + step).ok_or_else(|| {
        anyhow!(
            "{name} did not finish loading {} within {}s",
            opts.capture_url,
            opts.timeout
        )
    })?;

    // DevTools gets a render-widget window of its own, docked or not: the one that is new after F12.
    let known: Vec<isize> = render_widgets(pid).iter().map(|w| w.hwnd).collect();
    ui::ensure_foreground(Some(window))?;
    press(Key::F12)?;
    let devtools = wait_for(Instant::now() + step, || {
        render_widgets(pid)
            .into_iter()
            .find(|w| !known.contains(&w.hwnd))
    })
    .ok_or_else(|| {
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
             (DeveloperToolsAvailability), which this method needs",
            opts.timeout
        )
    })?;
    // Keys go to the window DevTools is in: the browser window when docked, its own when not.
    let keys_to = Some(HWND(devtools.top as _));
    std::thread::sleep(Duration::from_millis(2000));

    // The command menu's "Show Network" opens the Network panel wherever DevTools was left.
    ui::ensure_foreground(keys_to)?;
    chord(&[Key::Control, Key::Shift], Key::Unicode('p'))?;
    std::thread::sleep(Duration::from_millis(800));
    type_text("Show Network")?;
    std::thread::sleep(Duration::from_millis(800));
    press(Key::Return)?;
    std::thread::sleep(Duration::from_millis(1500));
    // F5 in DevTools reloads the inspected page, so the request is recorded from its start, with
    // the headers the browser sent rather than provisional ones.
    ui::ensure_foreground(keys_to)?;
    press(Key::F5)?;
    std::thread::sleep(Duration::from_millis(2500));

    // The reload can replace the page's widget, so measure DevTools' area only now.
    let widgets = render_widgets(pid);
    let dt = widgets
        .iter()
        .find(|w| w.hwnd == devtools.hwnd)
        .ok_or_else(|| anyhow!("DevTools closed during the capture"))?;
    let page = widgets
        .iter()
        .filter(|w| w.hwnd != dt.hwnd && w.top == dt.top)
        .map(|w| w.rect)
        .max_by_key(|r| i64::from(r.right - r.left) * i64::from(r.bottom - r.top));
    let area = devtools_area(dt.rect, page);

    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let result = find_and_copy(&auto, &mut clip, keys_to, pid, area, opts, step);
    // The command holds the session cookies: never leave it on the clipboard.
    let _ = clip.clear();
    result
}

/// Right-click down the Name column until a request row's menu opens, copy that row as cURL, and
/// carry on down until the copied request is the capture URL's. Returns its `Cookie` header
/// (`None` if it carried none).
fn find_and_copy(
    auto: &UIAutomation,
    clip: &mut Clipboard,
    keys_to: Option<HWND>,
    pid: u32,
    area: Rect,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Option<String>> {
    let points: Vec<_> = scan_points(area).collect();
    let mut seen: Vec<String> = Vec::new();
    let mut recopied = false;
    let mut i = 0;
    while let Some(&(x, y)) = points.get(i) {
        ui::ensure_foreground(keys_to)?;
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
        if curl::is_request_for(&request, &opts.capture_url) {
            // DevTools shows provisional headers, without the cookies, until the network stack
            // reports what it sent. Copy the same row once more before concluding there are none.
            if request.cookie_header.is_none() && !recopied {
                recopied = true;
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            return Ok(request.cookie_header);
        }
        let url = request.url.to_string();
        if !seen.contains(&url) {
            seen.push(url);
        }
        i += 1;
    }
    bail!(
        "could not find the request for {} in DevTools' Network panel{}",
        opts.capture_url,
        if seen.is_empty() {
            String::new()
        } else {
            format!("; it listed only: {}", seen.join(", "))
        }
    )
}

/// The menu items open on screen that belong to the browser's process, or `None` if there are
/// none: another app's menu is never touched. UIA's own descendant search, since Chrome's popup
/// menu items sit deeper than the crate's tree-walking matcher looks by default (it found none in
/// the VM, while this query found them).
fn menu_items(auto: &UIAutomation, pid: u32) -> Option<Vec<UIElement>> {
    let condition = auto
        .create_and_condition(
            auto.create_property_condition(
                UIProperty::ControlType,
                Variant::from(ControlType::MenuItem as i32),
                None,
            )
            .ok()?,
            auto.create_property_condition(UIProperty::ProcessId, Variant::from(pid as i32), None)
                .ok()?,
        )
        .ok()?;
    let items = auto
        .get_root_element()
        .ok()?
        .find_all(TreeScope::Descendants, &condition)
        .ok()?;
    (!items.is_empty()).then_some(items)
}

/// Attach mode: bring the running browser's most recent window to the front and open a new window
/// there (Ctrl+N, a key pages cannot intercept). Returns the new window, which ssoxy then owns.
fn open_window_in_running_browser(opts: &CaptureOptions) -> Result<HWND> {
    let name = browser_name(opts.browser);
    let existing = browser_windows(opts);
    let Some(&(first, pid)) = existing.first() else {
        bail!("{name} is not running with a window open; start it and log in, or use --launch");
    };
    let deadline = Instant::now() + Duration::from_secs(opts.timeout.max(1));
    wait_for(deadline, || {
        ui::bring_to_foreground(first);
        ui::is_foreground(first).then_some(())
    })
    .ok_or_else(|| {
        anyhow!("could not bring {name}'s window to the foreground, so no keys were sent")
    })?;
    let known: HashSet<isize> = existing.iter().map(|w| w.0.0 as isize).collect();
    ui::ensure_foreground(Some(first))?;
    chord(&[Key::Control], Key::Unicode('n'))?;
    let new = wait_for(deadline, || {
        browser_windows(opts)
            .into_iter()
            .find(|w| w.1 == pid && !known.contains(&(w.0.0 as isize)))
            .map(|w| w.0)
    })
    .ok_or_else(|| anyhow!("{name} did not open a new window for the capture"))?;
    // A new browser window takes the foreground; confirm before typing into it.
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

/// A Chromium render widget: the child window one page or DevTools view draws into.
struct RenderWidget {
    hwnd: isize,
    /// The top-level window it sits in.
    top: isize,
    rect: Rect,
}

/// The visible render widgets in `pid`'s top-level windows.
fn render_widgets(pid: u32) -> Vec<RenderWidget> {
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` carries the &mut Vec kept alive across the EnumChildWindows call below.
        let out = unsafe { &mut *(l.0 as *mut Vec<(isize, RECT)>) };
        let mut class = [0u16; 64];
        let n = unsafe { GetClassNameW(w, &mut class) } as usize;
        let mut rect = RECT::default();
        if String::from_utf16_lossy(&class[..n]) == "Chrome_RenderWidgetHostHWND"
            && unsafe { IsWindowVisible(w) }.as_bool()
            && unsafe { GetWindowRect(w, &mut rect) }.is_ok()
            && rect.right > rect.left
        {
            out.push((w.0 as isize, rect));
        }
        BOOL(1)
    }
    let mut widgets = Vec::new();
    for (top, _) in top_level_windows().into_iter().filter(|w| w.1 == pid) {
        let mut kids: Vec<(isize, RECT)> = Vec::new();
        let _ = unsafe {
            EnumChildWindows(Some(top), Some(each), LPARAM(&mut kids as *mut _ as isize))
        };
        widgets.extend(kids.into_iter().map(|(hwnd, r)| RenderWidget {
            hwnd,
            top: top.0 as isize,
            rect: Rect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            },
        }));
    }
    widgets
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
