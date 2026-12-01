//! Windows driver for the visible capture, as measured on Chrome 158 in the e2e VM (ADR 0007).
//!
//! It types with `enigo` into a browser window it owns (one it launched, or a new window it opened
//! in the running browser), and reads and drives DevTools through UI Automation, where Chrome puts
//! DevTools' content once a UIA client asks for its render widget. The request row is found there,
//! its own context menu opened with UIA's ShowContextMenu, "Copy as cURL (bash)" chosen by name in
//! Chrome's native menu, and the command read off the clipboard. No mouse is involved.
use crate::capture::{
    CaptureOptions, Captured, ClipboardGuard, browser_name, has_class, is_browser_process,
    is_copy_as_curl_bash, is_show_network,
};
use crate::curl;
use anyhow::{Result, anyhow, bail};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use ssoxy_ui::screen::{arm_sentinel, windows as ui};
use std::cell::RefCell;
use std::collections::HashSet;
use std::process::Child;
use std::time::{Duration, Instant};
use uiautomation::controls::ControlType;
use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern};
use uiautomation::types::{Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::{BOOL, PWSTR};

const POLL: Duration = Duration::from_millis(100);

pub(crate) fn capture(opts: &CaptureOptions) -> Result<Captured> {
    // DevTools' copy carries none of the formats that keep a copy off the cloud clipboard, so with
    // automatic sync Windows would upload the session cookies the moment DevTools copies them,
    // before ssoxy could clear anything.
    if ui::cloud_clipboard_uploads_copies() {
        bail!(
            "Windows syncs everything you copy to your other devices, and the capture copies your \
             session cookies through the clipboard. Turn off \"Automatically sync text that I \
             copy\" in Settings > System > Clipboard > Clipboard history across your devices \
             (\"Manually sync\" or off both work), then try again"
        );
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
            "{}'s capture window lost the foreground, so ssoxy stopped rather than send keys \
             or open menus elsewhere; leave the window alone while the capture runs",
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
    let known: Vec<isize> = render_widgets(window);
    let windows_before: HashSet<isize> =
        top_level_windows().iter().map(|w| w.0.0 as isize).collect();
    confirm_foreground(window, opts)?;
    press(Key::F12)?;
    let (devtools_window, widget) = wait_for(Instant::now() + step, || {
        if let Some(w) = render_widgets(window)
            .into_iter()
            .find(|w| !known.contains(w))
        {
            return Some((window, w));
        }
        let undocked = top_level_windows().into_iter().find(|&(w, p)| {
            p == pid
                && !windows_before.contains(&(w.0 as isize))
                && window_title(w).starts_with("DevTools")
        })?;
        render_widgets(undocked.0)
            .into_iter()
            .next()
            .map(|w| (undocked.0, w))
    })
    .ok_or_else(|| {
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
             (DeveloperToolsAvailability), which this method needs",
            opts.timeout
        )
    })?;

    // From here on DevTools is read through UI Automation: asked for its render widget's element,
    // Chrome builds web-content accessibility and DevTools' own tree shows up, tabs, panels and the
    // Network log's rows included. Each wait below watches that tree instead of sleeping.
    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    let devtools = Devtools {
        auto: &auto,
        widget,
        table: RefCell::new(None),
    };
    devtools
        .wait(step, ControlType::TabItem, &["tabbed-pane-header-tab"])
        .ok_or_else(|| anyhow!("DevTools did not finish loading within {}s", opts.timeout))?;
    show_network_panel(&devtools, devtools_window, opts, step)?;

    // Shift+F5 in DevTools hard-reloads the inspected page (`inspector-main.hard-reload`), past the
    // cache and any service worker, so the request is recorded from its start with the headers the
    // browser sent rather than provisional ones. After a redirect that is the page the capture URL
    // led to.
    confirm_foreground(devtools_window, opts)?;
    chord(&[Key::Shift], Key::F5)?;
    let row = || match devtools.navigation() {
        Row::Found(cell) => Some(cell),
        _ => None,
    };
    let deadline = Instant::now() + step;
    loop {
        match devtools.navigation() {
            Row::Found(_) => break,
            Row::Untyped => bail!(
                "DevTools' Network log hides its Type column, which ssoxy needs to tell the page's \
                 own request from the others; show it again (right-click a column header, then \
                 Type) and try again"
            ),
            Row::Missing if Instant::now() >= deadline => bail!(
                "found no request in DevTools' Network panel for {} within {}s",
                opts.capture_url,
                opts.timeout
            ),
            Row::Missing => {}
        }
        // DevTools builds elements only for the rows on screen, and keeps the log scrolled to its
        // newest request while it sits at the end (`ViewportDataGrid.keepScrollingToBottom`), so
        // the page's row can be off screen: on a page that keeps sending requests, or when the
        // log keeps earlier requests ("Preserve log"). With the grid focused, ArrowDown selects
        // the first row when nothing is selected, else the next one, and scrolls to it
        // (`DataGrid.keyDown`, `reveal`), which also stops the scrolling to the end. So ssoxy
        // walks down the log a row at a time until the page's row is on screen.
        if let Some(grid) = devtools.find(ControlType::Pane, &["network-log-grid"])
            && grid.set_focus().is_ok()
        {
            confirm_foreground(devtools_window, opts)?;
            press(Key::DownArrow)?;
        }
        std::thread::sleep(POLL);
    }

    // The command holds the session cookies: the guard clears the clipboard however this ends, and
    // removes what it read from clipboard history.
    let mut clip = ClipboardGuard::new()?;
    copy_first_row(&auto, &mut clip, devtools_window, pid, &row, opts, step)
}

/// Open the Network panel with the command menu's "Show Network", wherever DevTools was left. Every
/// burst re-checks the foreground: if DevTools lacked focus, Ctrl+Shift+P is the browser's print
/// dialog, which takes the foreground and so stops the capture before anything is typed into it.
/// The command menu runs whichever command is selected when Enter arrives, even while it is still
/// filtering (`FilteredListWidget.onEnter`), so Enter waits until "Show Network" is the selected
/// one.
fn show_network_panel(
    devtools: &Devtools,
    devtools_window: HWND,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<()> {
    confirm_foreground(devtools_window, opts)?;
    chord(&[Key::Control, Key::Shift], Key::Unicode('p'))?;
    devtools
        .wait(step, ControlType::ComboBox, &["filtered-list-widget"])
        .ok_or_else(|| anyhow!("DevTools' command menu did not open"))?;
    confirm_foreground(devtools_window, opts)?;
    type_text("Show Network")?;
    let chosen = wait_for(Instant::now() + step, || {
        devtools
            .find_all(ControlType::ListItem, &["selected"])
            .into_iter()
            .find(|e| e.get_name().is_ok_and(|n| is_show_network(&n)))
    });
    confirm_foreground(devtools_window, opts)?;
    if chosen.is_none() {
        // Close the menu without running anything: Escape is safe while it is open.
        press(Key::Escape)?;
        bail!("DevTools' command menu did not offer \"Show Network\" (is DevTools in English?)");
    }
    press(Key::Return)?;
    // The panel's root, there even while its log is empty (an empty log shows a placeholder
    // instead of the request grid).
    devtools
        .wait(step, ControlType::Group, &["panel", "network"])
        .map(|_| ())
        .ok_or_else(|| anyhow!("DevTools did not show the Network panel"))
}

/// DevTools' content on UI Automation, under its render widget's window.
struct Devtools<'a> {
    auto: &'a UIAutomation,
    widget: isize,
    /// The Network log's table, once found.
    table: RefCell<Option<UIElement>>,
}

impl Devtools<'_> {
    /// DevTools' document. Chrome builds web-content accessibility only once a UIA client asks for
    /// a render widget's element, so the first ask turns it on and the document fills in on a later
    /// one (measured: an empty document first, DevTools' whole tree the next time); callers poll.
    /// The document is a child of the widget's window in UIA's raw view only.
    fn document(&self) -> Option<UIElement> {
        let host = self
            .auto
            .element_from_handle(Handle::from(self.widget))
            .ok()?;
        self.auto
            .get_raw_view_walker()
            .ok()?
            .get_first_child(&host)
            .ok()
    }

    /// DevTools' elements of `kind` whose class list holds all of `classes`, in document order. The
    /// classes are DevTools' own CSS classes, which Chrome reports as the UIA class name.
    fn find_all(&self, kind: ControlType, classes: &[&str]) -> Vec<UIElement> {
        let Some(doc) = self.document() else {
            return Vec::new();
        };
        let Ok(cond) = self.auto.create_property_condition(
            UIProperty::ControlType,
            Variant::from(kind as i32),
            None,
        ) else {
            return Vec::new();
        };
        doc.find_all(TreeScope::Descendants, &cond)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| {
                let list = e.get_classname().unwrap_or_default();
                classes.iter().all(|c| has_class(&list, c))
            })
            .collect()
    }

    fn find(&self, kind: ControlType, classes: &[&str]) -> Option<UIElement> {
        self.find_all(kind, classes).into_iter().next()
    }

    fn wait(&self, timeout: Duration, kind: ControlType, classes: &[&str]) -> Option<UIElement> {
        wait_for(Instant::now() + timeout, || self.find(kind, classes))
    }

    /// The Name cell of the first request on screen whose Type cell reads "document": the page's
    /// own request, the navigation the reload made. Background fetches and beacons are of other
    /// types, and since DevTools opens after the page has loaded, its log holds no earlier
    /// navigation, kept log or not. The row is told by its type, not its name: for a JSON page the
    /// Name cell's UIA name came with an icon's label ("Document echo") and the page's document
    /// reported no URL to name it by. The column headers are data items with the same
    /// `name-column` class (plus `sortable`), so cells are only taken from body rows
    /// (`data-grid-data-grid-node`). Rows are walked one by one under the log's table; DevTools
    /// builds only the ones on screen, which bounds the walk.
    fn navigation(&self) -> Row {
        let Ok(cell) = self.auto.create_property_condition(
            UIProperty::ControlType,
            Variant::from(ControlType::DataItem as i32),
            None,
        ) else {
            return Row::Missing;
        };
        let column =
            |c: &UIElement, class| has_class(&c.get_classname().unwrap_or_default(), class);
        let Ok(walker) = self.auto.get_raw_view_walker() else {
            return Row::Missing;
        };
        // The table is looked up once and again only if it went away.
        let cached = self.table.borrow().clone();
        let mut row = match cached.and_then(|t| walker.get_first_child(&t).ok()) {
            Some(r) => Some(r),
            None => {
                let Some(table) = self.find(ControlType::Table, &["data"]) else {
                    return Row::Missing;
                };
                let first = walker.get_first_child(&table).ok();
                *self.table.borrow_mut() = Some(table);
                first
            }
        };
        // The header row holds a `type-column` cell exactly when the Type column is shown. Body
        // rows are no evidence: DevTools rebuilds a row's cells as its request loads, and a look
        // in between finds none.
        let mut header_typed = None;
        while let Some(r) = row {
            let cells = r.find_all(TreeScope::Children, &cell).unwrap_or_default();
            if column(&r, "data-grid-data-grid-node") {
                if cells.iter().any(|c| {
                    column(c, "type-column") && c.get_name().is_ok_and(|n| n == "document")
                }) && let Some(name) = cells.into_iter().find(|c| column(c, "name-column"))
                {
                    return Row::Found(name);
                }
            } else if cells.iter().any(|c| column(c, "sortable")) {
                header_typed = Some(cells.iter().any(|c| column(c, "type-column")));
            }
            row = walker.get_next_sibling(&r).ok();
        }
        if header_typed == Some(false) {
            Row::Untyped
        } else {
            Row::Missing
        }
    }
}

/// What a look at the Network log found.
enum Row {
    /// The Name cell of the page's request.
    Found(UIElement),
    /// No such row on screen yet.
    Missing,
    /// The log's header has no Type column: the user hid it.
    Untyped,
}

/// Open the context menu of the page's row and copy it, the reloaded page's request, as
/// cURL. Its cookies are the capture if it stayed on the capture URL's site; if the site sent the
/// browser elsewhere, the session is logged out.
fn copy_first_row(
    auto: &UIAutomation,
    clip: &mut ClipboardGuard,
    devtools_window: HWND,
    pid: u32,
    row: &dyn Fn() -> Option<UIElement>,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    let mut recopied = false;
    let mut menus = 0;
    loop {
        confirm_foreground(devtools_window, opts)?;
        // UIA's ShowContextMenu has Chrome open the element's own context menu, the one a
        // right-click on the row opens, with no mouse involved. It is that row's menu even when
        // another row is selected (measured: with `login` selected, the menu opened on
        // `favicon.ico`'s cell copied `favicon.ico`). Chrome opens it where the row is
        // drawn, and while DevTools lays the log out the row moves: in the VM a menu opened right
        // after the row appeared was the column header's. So it waits until the row holds still
        // across two looks. The row is looked up afresh each time, as DevTools re-renders it.
        let mut last = None;
        let target = wait_for(Instant::now() + step, || {
            let r = row()?;
            let at = r.get_bounding_rectangle().ok()?;
            let still = last == Some(at);
            last = Some(at);
            still.then_some(r)
        })
        .ok_or_else(|| anyhow!("DevTools' request row did not settle"))?;
        menus += 1;
        // DevTools rebuilds a row's cells as its request loads (`DataGridNode.refresh`), which
        // leaves the cell found a moment ago without a live element: the action then fails or no
        // menu opens. The row is looked up again and the menu asked for once more.
        let opened = target.show_context_menu().is_ok();
        let Some(items) = opened
            .then(|| {
                wait_for(Instant::now() + Duration::from_secs(2), || {
                    menu_items(auto, pid)
                })
            })
            .flatten()
        else {
            if menus < 3 {
                continue;
            }
            bail!("the request's context menu did not open");
        };
        // Only a request row's menu has a "Copy" submenu; a text field's "Copy" is a plain item
        // named "Copy Ctrl+C", and the table header's menu has none.
        let names: Vec<String> = items.iter().filter_map(|e| e.get_name().ok()).collect();
        let Some(copy) = items.into_iter().find(|e| {
            e.get_name().is_ok_and(|n| n == "Copy")
                && e.get_pattern::<UIExpandCollapsePattern>().is_ok()
        }) else {
            // Close it: a menu is open, so Escape cannot toggle DevTools' drawer.
            press(Key::Escape)?;
            if menus < 3 {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            bail!(
                "the request row's context menu had no Copy submenu (is DevTools in English?); \
                 it had: {}",
                names.join(" | ")
            );
        };

        let sentinel = arm_sentinel(&mut clip.clipboard)?;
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
        let copied = clip
            .wait_for_copy(&sentinel, Instant::now() + step)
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
/// draws into.
fn render_widgets(window: HWND) -> Vec<isize> {
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` carries the &mut Vec kept alive across the EnumChildWindows call below.
        let out = unsafe { &mut *(l.0 as *mut Vec<isize>) };
        let mut class = [0u16; 64];
        let n = unsafe { GetClassNameW(w, &mut class) } as usize;
        if String::from_utf16_lossy(&class[..n]) == "Chrome_RenderWidgetHostHWND"
            && unsafe { IsWindowVisible(w) }.as_bool()
        {
            out.push(w.0 as isize);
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
