//! Linux driver for the visible capture, on Wayland desktops (ADR 0009): the steps of the Windows
//! and macOS drivers (ADR 0007), with keys sent through the desktop's RemoteDesktop portal and
//! DevTools read and driven over AT-SPI, where Chrome puts DevTools' content as it does a page's.
//!
//! The one step that differs is the last. Windows and macOS copy the request as cURL and read the
//! clipboard; here DevTools' Headers pane is read over AT-SPI instead, which shows the same request
//! headers, `Cookie` included. So the session never passes through the clipboard, where KDE's
//! clipboard history (Klipper, on by default) would keep it, and the portal session needs no
//! clipboard access.
use crate::capture::{CaptureOptions, Captured, has_class, is_show_network, request_name};
use anyhow::{Result, anyhow, bail};
use ssoxy_ui::screen::linux::a11y::{self, A11y, Node};
use ssoxy_ui::screen::linux::input::{self, Keyboard};
use ssoxy_ui::screen::linux::{self as ui, Driver, Window};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use url::Url;

const POLL: Duration = Duration::from_millis(200);

/// Called on a blocking thread of the proxy's tokio runtime, which the D-Bus connections run on.
pub(crate) fn capture(opts: &CaptureOptions) -> Result<Captured> {
    tokio::runtime::Handle::current().block_on(capture_async(opts))
}

async fn capture_async(opts: &CaptureOptions) -> Result<Captured> {
    // AT-SPI first: once the portal session starts, every way out must close it.
    let a11y = A11y::connect().await?;
    // Attach mode can see no window of a browser that is not on the bus, so it says so before it
    // asks the desktop for the keyboard.
    if !opts.launch {
        ui::running_on_bus(&a11y, opts.browser).await?;
    }
    let keys = Keyboard::start().await?;
    let step = Duration::from_secs(opts.timeout.max(1));
    let mut child: Option<Child> = None;
    let mut opened = false;
    let mut window: Option<Window> = None;
    let result = async {
        let w = if opts.launch {
            let c = child.insert(ui::launch(opts.browser, opts.user_data_dir.as_deref())?);
            Window::launched(&a11y, c, opts.browser, Instant::now() + step).await?
        } else {
            let w = open_window_in_running_browser(&a11y, opts, step).await?;
            opened = true;
            w
        };
        let driver = Driver {
            a11y: &a11y,
            keys: &keys,
            window: w,
            deadline: Instant::now() + step,
        };
        let captured = drive(&driver, opts, step).await;
        window = Some(driver.window);
        captured
    }
    .await;
    // Attach mode closes the window it opened, DevTools docked in it included, and only while that
    // window is the active one; launch mode ends the browser it started.
    if opened
        && let Some(w) = &window
        && w.ensure(&a11y).await.is_ok()
    {
        let _ = keys
            .chord(&[input::CONTROL, input::SHIFT], 'W' as i32)
            .await;
    }
    keys.close().await;
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate the window to the capture URL, open DevTools on the Network panel, reload so the request
/// is recorded with the headers actually sent, and read that request's `Cookie` header.
async fn drive(d: &Driver<'_>, opts: &CaptureOptions, step: Duration) -> Result<Captured> {
    let name = opts.browser.name();
    let a11y = d.a11y;
    d.drive_address_bar(opts.capture_url.as_str()).await?;
    // The page the browser landed on, after any redirect: the capture URL, or wherever the site sent
    // the browser. Its document says when the navigation has committed and loaded, which the window
    // title, a page's to set, only suggests.
    let page = wait_for_page(d, Instant::now() + step)
        .await
        .ok_or_else(|| {
            anyhow!(
                "{name} did not finish loading {} within {}s",
                opts.capture_url,
                opts.timeout
            )
        })?;
    if !matches!(page.scheme(), "http" | "https") {
        bail!(
            "{name} could not load {} (it shows {page})",
            opts.capture_url
        );
    }

    // F12 opens DevTools. It is found by its document's `devtools://` URL in this window, docked, which
    // also tells ssoxy DevTools is allowed. A DevTools open in another of the user's windows is never
    // taken for it.
    let frames_before = a11y.children(&d.window.app).await.unwrap_or_default();
    d.window.ensure(a11y).await?;
    d.keys.tap(input::F12).await?;
    let devtools = wait_for(Instant::now() + step, || async {
        if let Some(doc) = devtools_in(a11y, &d.window.frame).await {
            return Some(Ok(doc));
        }
        // Undocked, DevTools is a window of its own and takes the focus, so the capture window is
        // no longer the active one and no key could be sent safely.
        for frame in a11y.children(&d.window.app).await.unwrap_or_default() {
            if !frames_before.contains(&frame) && devtools_in(a11y, &frame).await.is_some() {
                return Some(Err(anyhow!(
                    "DevTools opened in a window of its own, which ssoxy does not drive on Linux. \
                     Dock it to the browser window (in DevTools: the three-dot menu, Dock side) and \
                     run this again"
                )));
            }
        }
        None
    })
    .await
    .ok_or_else(|| {
        anyhow!(
            "DevTools did not open in {name} within {}s. It may be turned off by policy \
             (DeveloperToolsAvailability), which this method needs",
            opts.timeout
        )
    })??;
    // Chrome reports each element's CSS classes as its `class` attribute, so DevTools' parts are
    // found by the classes DevTools gives them, as on Windows and macOS. It has loaded once its panel
    // tabs are in.
    wait_for(Instant::now() + step, || async {
        first_with_class(a11y, &devtools, "tabbed-pane-header-tab").await
    })
    .await
    .ok_or_else(|| anyhow!("DevTools did not finish loading within {}s", opts.timeout))?;
    show_network_panel(d, &devtools, step).await?;

    // Shift+F5 in DevTools hard-reloads the inspected page, past the cache and any service worker,
    // so the request is recorded from its start with the headers the browser sent. Its row is found
    // by the name DevTools gives the page's request, so a background request the page sends is
    // never taken for it.
    let name = request_name(&page);
    let old_rows = name_cells(a11y, &devtools).await;
    d.window.ensure(a11y).await?;
    d.keys.chord(&[input::SHIFT], input::F5).await?;
    // AT-SPI's click on the row's Name cell selects the row, which opens its Headers pane, with no
    // pointer involved. The click counts once that pane shows the page's own navigation, and the
    // next row of that name is tried otherwise: a request the page makes to its own URL has the
    // same name. Each try looks the cells up afresh: DevTools re-renders a row as its request finishes,
    // and builds elements only for the rows on screen while it keeps the log scrolled to the newest
    // request. So on a page that keeps sending requests the page's row left the tree within half a
    // second, at times between being found and clicked, and a click on a row just redrawn opened
    // nothing (measured on GNOME and KDE). With the grid focused and nothing selected, Down
    // selects the first row and scrolls up to it, which stops that, as on Windows and macOS.
    let deadline = Instant::now() + step;
    loop {
        let rows = name_cells(a11y, &devtools).await;
        let mut selected = false;
        for row in &rows {
            if a11y.name(row).await.is_ok_and(|n| shows_request(&n, &name))
                && a11y.act(row, "click").await.unwrap_or(false)
                && wait_for(Instant::now() + Duration::from_secs(2), || async {
                    navigation_rows(a11y, &devtools, &page).await
                })
                .await
                .is_some()
            {
                selected = true;
                break;
            }
        }
        if selected {
            break;
        }
        if Instant::now() >= deadline {
            bail!(
                "found no request in DevTools' Network panel for {} within {}s",
                opts.capture_url,
                opts.timeout
            );
        }
        // Down waits until every row on screen is new since the reload, which drops the rows logged
        // before it (a new row is a new element, so a new AT-SPI object). Sent sooner, one Down left
        // the grid marked as having a selection with no selected row on screen, so no later Down
        // was sent and the log went on following new requests (measured on KDE: in 6 runs of 6).
        if !rows.is_empty() && rows.iter().all(|r| !old_rows.contains(r)) {
            reveal_first_row(d, &devtools).await?;
        }
        tokio::time::sleep(POLL).await;
    }
    // As on Windows and macOS, the reloaded request decides: its cookies are the capture only if it
    // went to the capture URL's site. A page on another origin, usually the site's login page, means
    // the session is logged out.
    if page.origin() != opts.capture_url.origin() {
        return Ok(Captured::Redirected(page.origin()));
    }
    read_cookie(a11y, &devtools, &page, opts, step).await
}

/// Press Down in the Network log while it has no selection, once the grid has the focus, so Down
/// never goes anywhere else.
async fn reveal_first_row(d: &Driver<'_>, devtools: &Node) -> Result<()> {
    let a11y = d.a11y;
    let Some(grid) = first_with_class(a11y, devtools, "network-log-grid").await else {
        return Ok(());
    };
    let unselected = a11y
        .class(&grid)
        .await
        .is_some_and(|c| has_class(&c, "no-selection"));
    if !unselected || !a11y.grab_focus(&grid).await.unwrap_or(false) {
        return Ok(());
    }
    let focused = wait_for(Instant::now() + Duration::from_secs(1), || async {
        a11y.has_state(&grid, a11y::STATE_FOCUSED)
            .await
            .unwrap_or(false)
            .then_some(())
    })
    .await;
    if focused.is_some() {
        d.window.ensure(a11y).await?;
        d.keys.tap(input::DOWN).await?;
    }
    Ok(())
}

/// Open the Network panel with the command menu's "Show Network", wherever DevTools was left. The
/// command menu runs whichever command is selected when Enter arrives, even while it is still
/// filtering (`FilteredListWidget.onEnter`), so Enter waits until "Show Network" is the selected
/// one. Every burst re-checks the window: if DevTools lacked focus, Ctrl+Shift+P is the browser's
/// print dialog, which takes the focus and so stops the capture before anything is typed into it.
async fn show_network_panel(d: &Driver<'_>, devtools: &Node, step: Duration) -> Result<()> {
    let a11y = d.a11y;
    d.window.ensure(a11y).await?;
    d.keys
        .chord(&[input::CONTROL, input::SHIFT], 'P' as i32)
        .await?;
    wait_for(Instant::now() + step, || async {
        first_with_class(a11y, devtools, "filtered-list-widget").await
    })
    .await
    .ok_or_else(|| anyhow!("DevTools' command menu did not open"))?;
    d.window.ensure(a11y).await?;
    d.keys.type_text("Show Network").await?;
    wait_for(Instant::now() + step, || async {
        for item in find_with_class(a11y, devtools, "filtered-list-widget-item", usize::MAX).await {
            if a11y
                .class(&item)
                .await
                .is_some_and(|c| has_class(&c, "selected"))
                && a11y.name(&item).await.is_ok_and(|n| is_show_network(&n))
            {
                return Some(());
            }
        }
        None
    })
    .await
    .ok_or_else(|| {
        anyhow!("DevTools' command menu did not offer \"Show Network\" (is DevTools in English?)")
    })?;
    d.window.ensure(a11y).await?;
    d.keys.tap(input::RETURN).await?;
    wait_for(Instant::now() + step, || async {
        for panel in find_with_class(a11y, devtools, "network", usize::MAX).await {
            if a11y
                .class(&panel)
                .await
                .is_some_and(|c| has_class(&c, "panel"))
            {
                return Some(());
            }
        }
        None
    })
    .await
    .ok_or_else(|| anyhow!("DevTools' Network panel did not open"))
}

/// The rows of DevTools' Headers pane, if it shows the browser's navigation to `page` (see
/// [`is_navigation`]). Everything read from the pane comes from one such snapshot, so a Cookie
/// header is never taken from another request than the one checked.
async fn navigation_rows(
    a11y: &A11y,
    devtools: &Node,
    page: &Url,
) -> Option<Vec<(String, String)>> {
    let rows = headers(a11y, devtools).await;
    is_navigation(&rows, page).then_some(rows)
}

/// Whether Headers pane `rows` are those of the browser's navigation to `page`: the General
/// section's "Request URL" reads `page` (a request has no fragment), and where the browser sends
/// Fetch Metadata, `Sec-Fetch-Dest` reads `document`. A request the page itself makes to its own URL
/// has another destination, and one made without credentials would otherwise read as no session.
fn is_navigation(rows: &[(String, String)], page: &Url) -> bool {
    let mut page = page.clone();
    page.set_fragment(None);
    value_of(rows, "request url").is_some_and(|u| Url::parse(u).is_ok_and(|u| u == page))
        && (!sends_fetch_metadata(&page) || value_of(rows, "sec-fetch-dest") == Some("document"))
}

/// Whether the browser sends Fetch Metadata (`Sec-Fetch-*`) with a request to `url`: only when the
/// URL is potentially trustworthy, which for a web page means HTTPS or the loopback host (Fetch
/// Metadata, "append the Fetch metadata headers"; Secure Contexts, "potentially trustworthy URL").
/// A plain-HTTP intranet page gets none, so there the Request URL alone identifies the page.
fn sends_fetch_metadata(url: &Url) -> bool {
    url.scheme() == "https"
        || match url.host() {
            Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

/// Read the `Cookie` header from the selected request's Headers pane, from a snapshot that still
/// shows the page's navigation. The request headers are in once User-Agent is, which every request
/// carries. A request still showing provisional headers has no Cookie yet, so a missing one is read
/// once more after a second, as the other drivers copy once more.
async fn read_cookie(
    a11y: &A11y,
    devtools: &Node,
    page: &Url,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    let complete = || async {
        navigation_rows(a11y, devtools, page)
            .await
            .filter(|rows| value_of(rows, "user-agent").is_some())
    };
    let rows = wait_for(Instant::now() + step, complete)
        .await
        .ok_or_else(|| {
            anyhow!(
                "DevTools showed no request headers for {} within {}s",
                opts.capture_url,
                opts.timeout
            )
        })?;
    if let Some(cookie) = value_of(&rows, "cookie") {
        return Ok(Captured::Cookies(cookie.to_owned()));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let rows = complete()
        .await
        .ok_or_else(|| anyhow!("DevTools stopped showing the page's request headers"))?;
    Ok(match value_of(&rows, "cookie") {
        Some(cookie) => Captured::Cookies(cookie.to_owned()),
        None => Captured::NoCookies,
    })
}

/// The rows DevTools' Headers pane shows for the selected request, as (name, value), in one walk.
/// Each is a `header-name` element and the node after it (front_end/panels/network/components/
/// HeaderSectionRow.ts): a `header-value` element, or its text alone where Chromium leaves the
/// element out of the tree, as it did for most request headers. The value is the full header as
/// sent. The General section's "Request URL" is a row of the same kind.
async fn headers(a11y: &A11y, devtools: &Node) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    // The request log holds a row per request, most of DevTools' tree on a busy page, and no
    // headers, so the walk leaves it out.
    let keys = walk(a11y, devtools, usize::MAX, |class| {
        if has_class(class, "network-log-grid") {
            Visit::Skip
        } else if has_class(class, "header-name") {
            Visit::Take
        } else {
            Visit::Descend
        }
    })
    .await;
    for key in keys {
        let Some(parent) = a11y.parent(&key).await else {
            continue;
        };
        let siblings = a11y.children(&parent).await.unwrap_or_default();
        let Some(cell) = siblings
            .iter()
            .position(|s| *s == key)
            .and_then(|at| siblings.get(at + 1))
        else {
            continue;
        };
        if a11y
            .class(cell)
            .await
            .is_some_and(|c| has_class(&c, "header-name"))
        {
            continue;
        }
        let name = a11y.text(&key).await.unwrap_or_default();
        let value = a11y.text(cell).await.unwrap_or_default();
        rows.push((
            name.trim().to_owned(),
            value.replace('\u{fffc}', "").trim().to_owned(),
        ));
    }
    rows
}

/// The value of header `name` among `rows`, if it is there and not empty. `Set-Cookie` is a
/// response header, so the exact name match never takes it for `Cookie`.
fn value_of<'a>(rows: &'a [(String, String)], name: &str) -> Option<&'a str> {
    rows.iter()
        .find(|(n, v)| n.eq_ignore_ascii_case(name) && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

/// The Name cells of the log's rows on screen: table cells with DevTools' `name-column` class. The
/// column header has that class too, but it is not a cell.
async fn name_cells(a11y: &A11y, devtools: &Node) -> Vec<Node> {
    let mut cells = Vec::new();
    for cell in find_with_class(a11y, devtools, "name-column", usize::MAX).await {
        if a11y.role(&cell).await.ok() == Some(a11y::ROLE_TABLE_CELL) {
            cells.push(cell);
        }
    }
    cells
}

/// Whether a Name cell's accessible name is request `name`'s. Chromium puts the request's type, and
/// a failure, before the name (measured: "Document echo", "Other request failed favicon.ico").
fn shows_request(cell_name: &str, name: &str) -> bool {
    cell_name == name
        || cell_name
            .strip_suffix(name)
            .is_some_and(|head| head.ends_with(' '))
}

/// DevTools' document under `frame`, by its `devtools://` URL.
async fn devtools_in(a11y: &A11y, frame: &Node) -> Option<Node> {
    for doc in ui::documents(a11y, frame).await {
        if a11y
            .document_url(&doc)
            .await
            .is_some_and(|u| u.starts_with("devtools://"))
        {
            let _ = a11y.wake(&doc).await;
            return Some(doc);
        }
    }
    None
}

/// What a tree walk does with a node, decided from its `class` attribute.
enum Visit {
    /// Keep the node, and look under it too.
    Take,
    /// Look under it.
    Descend,
    /// Leave it and everything under it out.
    Skip,
}

/// Up to `limit` nodes under `root` that `visit` takes, in document order. The walk stops at the
/// limit.
async fn walk(a11y: &A11y, root: &Node, limit: usize, visit: impl Fn(&str) -> Visit) -> Vec<Node> {
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    for _ in 0..20_000 {
        let Some(node) = stack.pop() else { break };
        let class = a11y.class(&node).await.unwrap_or_default();
        match visit(&class) {
            Visit::Skip => continue,
            Visit::Take => {
                found.push(node.clone());
                if found.len() >= limit {
                    break;
                }
            }
            Visit::Descend => {}
        }
        let mut children = a11y.children(&node).await.unwrap_or_default();
        children.reverse();
        stack.extend(children);
    }
    found
}

/// Up to `limit` nodes under `root` whose `class` attribute holds `class`, in document order.
async fn find_with_class(a11y: &A11y, root: &Node, class: &str, limit: usize) -> Vec<Node> {
    walk(a11y, root, limit, |c| {
        if has_class(c, class) {
            Visit::Take
        } else {
            Visit::Descend
        }
    })
    .await
}

async fn first_with_class(a11y: &A11y, root: &Node, class: &str) -> Option<Node> {
    find_with_class(a11y, root, class, 1).await.pop()
}

/// The page's URL once its navigation has committed and its document has loaded: no longer the
/// about:blank the window opened on, not busy (Chromium marks a document busy while it loads), and
/// the same document and URL across two polls, so a redirect the page makes as it loads settles.
async fn wait_for_page(d: &Driver<'_>, deadline: Instant) -> Option<Url> {
    let mut prev: Option<(Node, Url)> = None;
    loop {
        let now = match ui::page_document(d.a11y, &d.window.frame).await {
            Some((doc, url))
                if url.as_str() != "about:blank"
                    && !d
                        .a11y
                        .has_state(&doc, a11y::STATE_BUSY)
                        .await
                        .unwrap_or(true) =>
            {
                Some((doc, url))
            }
            _ => None,
        };
        if now.is_some() && now == prev {
            return now.map(|(_, url)| url);
        }
        prev = now;
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Poll `f` until it returns `Some`, or the deadline passes.
async fn wait_for<T, F: Future<Output = Option<T>>>(
    deadline: Instant,
    mut f: impl FnMut() -> F,
) -> Option<T> {
    loop {
        if let Some(v) = f().await {
            return Some(v);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Attach mode: ask the running browser for a new window by starting it again with `--new-window`
/// (and the same `--user-data-dir`, if it runs on one), which hands the request to the running
/// instance. No key goes into any window of the user's. The new window is the browser's frame that
/// was not there before and has become the active one.
async fn open_window_in_running_browser(
    a11y: &A11y,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Window> {
    let name = opts.browser.name();
    let apps = ui::running_on_bus(a11y, opts.browser).await?;
    let mut before = Vec::new();
    for app in &apps {
        before.extend(a11y.children(app).await.unwrap_or_default());
    }
    let mut cmd = std::process::Command::new(ui::browser_exe(opts.browser)?);
    cmd.arg("--new-window");
    if let Some(dir) = &opts.user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    // Spawned, not waited on: a launcher that hands the request to the running browser exits at
    // once, but one that starts a browser of its own runs until that browser is closed.
    let mut launcher = cmd
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow!("asking {name} for a new window: {e}"))?;
    let found = wait_for(Instant::now() + step, || async {
        for app in ui::browser_apps(a11y, opts.browser).await {
            if let Some(frame) = ui::active_frame(a11y, &app).await
                && !before.contains(&frame)
            {
                return Some(Window {
                    app,
                    frame,
                    browser: opts.browser,
                });
            }
        }
        None
    })
    .await;
    // The launcher execs the browser, so a window whose process is the launcher's belongs to a
    // second browser instance, on a profile directory other than the running browser's: it has
    // none of the user's session. It is closed, like a launcher still running with no window.
    let second_instance = match &found {
        Some(w) => a11y.pid(&w.app).await.ok() == Some(launcher.id()),
        None => true,
    };
    if second_instance {
        let _ = launcher.kill();
        let _ = launcher.wait();
    } else {
        std::thread::spawn(move || launcher.wait());
    }
    found.filter(|_| !second_instance).ok_or_else(|| {
        anyhow!(
            "{name} did not open a new window in the running browser within {}s; if it opened \
             one that did not become the active window, ssoxy left it open. If {name} runs on a \
             profile directory other than its default, pass that directory with --user-data-dir.",
            opts.timeout
        )
    })
}

/// Open `login_url` in the browser the capture reads, handed to the running one or started on the
/// `--user-data-dir` profile, rather than the system default browser.
pub(crate) fn open_login(opts: &CaptureOptions, login_url: &Url) {
    let Ok(exe) = ui::browser_exe(opts.browser) else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    if let Some(dir) = &opts.user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    // Reaped on a thread of its own: the launcher exits once it hands the URL to the running
    // browser, or runs as the browser it started until the user closes it.
    if let Ok(mut child) = cmd
        .arg(login_url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_navigation_to_the_page_counts() {
        let rows = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect()
        };
        let page = Url::parse("http://127.0.0.1:8765/login#top").unwrap();
        let navigation = rows(&[
            ("Request URL", "http://127.0.0.1:8765/login"),
            ("Sec-Fetch-Dest", "document"),
        ]);
        let refetch = rows(&[
            ("Request URL", "http://127.0.0.1:8765/login"),
            ("Sec-Fetch-Dest", "empty"),
        ]);
        let other = rows(&[
            ("Request URL", "http://127.0.0.1:8765/echo"),
            ("Sec-Fetch-Dest", "document"),
        ]);
        assert!(is_navigation(&navigation, &page));
        assert!(!is_navigation(&refetch, &page));
        assert!(!is_navigation(&other, &page));
        assert!(!is_navigation(&rows(&[]), &page));
        // No Fetch Metadata on a plain-HTTP intranet page: the Request URL alone decides.
        let intranet = Url::parse("http://intranet.example/app").unwrap();
        let untagged = rows(&[("Request URL", "http://intranet.example/app")]);
        assert!(is_navigation(&untagged, &intranet));
    }

    #[test]
    fn fetch_metadata_goes_to_https_and_loopback_only() {
        let sends = |u: &str| sends_fetch_metadata(&Url::parse(u).unwrap());
        assert!(sends("https://app.example/"));
        assert!(sends("http://127.0.0.1:8765/login"));
        assert!(sends("http://127.1.2.3/"));
        assert!(sends("http://[::1]:8080/"));
        assert!(sends("http://localhost:3000/"));
        assert!(sends("http://app.localhost/"));
        assert!(!sends("http://intranet.example/"));
        assert!(!sends("http://10.0.0.5/"));
        assert!(!sends("http://localhost.example/"));
    }

    #[test]
    fn a_name_cell_shows_its_request_after_the_type() {
        assert!(shows_request("echo", "echo"));
        assert!(shows_request("Document echo", "echo"));
        assert!(shows_request(
            "Other request failed favicon.ico",
            "favicon.ico"
        ));
        assert!(!shows_request("Document reecho", "echo"));
        assert!(!shows_request(
            "Name - Sortable column. Press enter to sort.",
            "echo"
        ));
    }
}
