//! Windows driver for the visible capture. It types and clicks with `enigo` into a browser window it
//! owns (one it launched, or a new window it opened in the running browser), finds the DevTools
//! context-menu items with UI Automation (Chrome's native menus are on UIA even though page and
//! DevTools content are not), and reads DevTools' "Copy as cURL (bash)" off the clipboard.
use crate::capture::{
    CaptureOptions, browser_name, clipboard_history_on, clipboard_sentinel, is_browser_process,
    is_copy_as_curl_bash,
};
use crate::curl;
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use enigo::{Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use ssoxy_ui::screen::windows as ui;
use std::collections::HashSet;
use std::process::Child;
use std::time::{Duration, Instant};
use uiautomation::controls::ControlType;
use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern};
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, w};

const POLL: Duration = Duration::from_millis(300);
/// How many network-log rows to try before giving up on finding the capture URL's request. The
/// capture reloads one page, so its request is the first row; the rest is slack for sort orders.
const MAX_ROWS: usize = 8;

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
    // Attach mode closes only the window it opened; launch mode ends the browser it started.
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
    let target = Some(window);

    let before = window_title(window);
    ui::ensure_foreground(target)?;
    ui::drive_address_bar(opts.capture_url.as_str())?;
    wait_for_new_stable_title(window, &before, Instant::now() + step).ok_or_else(|| {
        anyhow!(
            "{name} did not finish loading {} within {}s",
            opts.capture_url,
            opts.timeout
        )
    })?;

    // DevTools gets its own render-widget window; remember the page's so the new one can be found.
    let pages: Vec<isize> = render_widgets(window).into_iter().map(|w| w.0).collect();
    ui::ensure_foreground(target)?;
    press(Key::F12)?;
    let devtools = wait_for(Instant::now() + step, || {
        render_widgets(window)
            .into_iter()
            .find(|w| !pages.contains(&w.0))
            .map(|w| w.1)
    })
    .ok_or_else(|| {
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
             (DeveloperToolsAvailability), which this method needs",
            opts.timeout
        )
    })?;
    std::thread::sleep(Duration::from_millis(2000));

    // Command menu, "Show Network": the Network panel, wherever the user left DevTools last time.
    ui::ensure_foreground(target)?;
    chord(&[Key::Control, Key::Shift], Key::Unicode('p'))?;
    std::thread::sleep(Duration::from_millis(800));
    type_text("Show Network")?;
    std::thread::sleep(Duration::from_millis(800));
    press(Key::Return)?;
    std::thread::sleep(Duration::from_millis(1500));
    // F5 in DevTools reloads the inspected page, so its request is recorded from the start.
    ui::ensure_foreground(target)?;
    press(Key::F5)?;
    std::thread::sleep(Duration::from_millis(2500));

    // Click the empty lower part of the request table to focus it, then go to its first row.
    let (x, y) = (
        (devtools.left + devtools.right) / 2,
        devtools.top + (devtools.bottom - devtools.top) * 3 / 4,
    );
    ui::ensure_foreground(target)?;
    click(x, y)?;
    std::thread::sleep(Duration::from_millis(500));
    for _ in 0..MAX_ROWS + 2 {
        press(Key::UpArrow)?;
    }

    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let result = copy_rows(&auto, &mut clip, target, opts, step);
    // The command holds the session cookies: never leave it on the clipboard.
    let _ = clip.clear();
    result
}

/// Copy the selected row as cURL, and move down a row until the copied request is the capture
/// URL's. Returns its `Cookie` header (`None` if it carried none).
fn copy_rows(
    auto: &UIAutomation,
    clip: &mut Clipboard,
    target: Option<HWND>,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Option<String>> {
    let mut seen = Vec::new();
    for _ in 0..MAX_ROWS {
        let sentinel = clipboard_sentinel();
        clip.set_text(sentinel.as_str())
            .context("could not arm the clipboard sentinel")?;
        ui::ensure_foreground(target)?;
        chord(&[Key::Shift], Key::F10)?;
        copy_as_curl_from_menu(auto, step)?;
        let copied = wait_for(Instant::now() + step, || {
            clip.get_text()
                .ok()
                .filter(|t| t != &sentinel && !t.trim().is_empty())
        })
        .ok_or_else(|| anyhow!("DevTools' Copy as cURL put nothing on the clipboard"))?;
        let request = curl::parse(&copied)?;
        if curl::is_request_for(&request, &opts.capture_url) {
            return Ok(request.cookie_header);
        }
        seen.push(request.url.to_string());
        press(Key::DownArrow)?;
    }
    bail!(
        "could not find the request for {} in DevTools' network log; copied instead: {}",
        opts.capture_url,
        seen.join(", ")
    )
}

/// In the open context menu, open "Copy" and choose "Copy as cURL (bash)", found by name.
fn copy_as_curl_from_menu(auto: &UIAutomation, step: Duration) -> Result<()> {
    let deadline = Instant::now() + step;
    let copy = wait_for(deadline, || find_menu_item(auto, |n| n == "Copy")).ok_or_else(|| {
        anyhow!("DevTools' request context menu did not show a Copy item (is DevTools in English?)")
    })?;
    if let Ok(p) = copy.get_pattern::<UIExpandCollapsePattern>() {
        p.expand()
            .map_err(|e| anyhow!("opening the Copy submenu: {e}"))?;
    } else {
        click_element(&copy)?;
    }
    let item = wait_for(deadline, || find_menu_item(auto, is_copy_as_curl_bash))
        .ok_or_else(|| anyhow!("the Copy submenu had no \"Copy as cURL (bash)\" item"))?;
    if let Ok(p) = item.get_pattern::<UIInvokePattern>() {
        p.invoke()
            .map_err(|e| anyhow!("choosing Copy as cURL: {e}"))?;
    } else {
        click_element(&item)?;
    }
    Ok(())
}

fn find_menu_item(auto: &UIAutomation, matches: impl Fn(&str) -> bool) -> Option<UIElement> {
    let root = auto.get_root_element().ok()?;
    auto.create_matcher()
        .from(root)
        .control_type(ControlType::MenuItem)
        .timeout(500)
        .find_all()
        .ok()?
        .into_iter()
        .find(|e| e.get_name().is_ok_and(|n| matches(&n)))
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
    ui::bring_to_foreground(first);
    wait_for(deadline, || ui::is_foreground(first).then_some(())).ok_or_else(|| {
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
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
            out.push((w, pid));
        }
        BOOL(1)
    }
    let mut out = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize)) };
    out
}

/// The render-widget child windows of `window` and their screen rectangles: one per page or
/// DevTools view docked in it.
fn render_widgets(window: HWND) -> Vec<(isize, RECT)> {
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
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn reg_dword(
    root: windows::Win32::System::Registry::HKEY,
    key: PCWSTR,
    value: PCWSTR,
) -> Option<u32> {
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

fn click(x: i32, y: i32) -> Result<()> {
    let mut e = enigo()?;
    e.move_mouse(x, y, Coordinate::Abs)
        .map_err(|err| anyhow!("mouse move failed: {err}"))?;
    e.button(Button::Left, Direction::Click)
        .map_err(|err| anyhow!("mouse click failed: {err}"))
}

fn click_element(el: &UIElement) -> Result<()> {
    let r = el
        .get_bounding_rectangle()
        .map_err(|e| anyhow!("menu item has no position: {e}"))?;
    click(
        (r.get_left() + r.get_right()) / 2,
        (r.get_top() + r.get_bottom()) / 2,
    )
}
