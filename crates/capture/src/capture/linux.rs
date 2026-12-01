//! Linux driver for the visible capture, on Wayland desktops (ADR 0009): the steps of the Windows
//! and macOS drivers (ADR 0007), with keys sent through the desktop's RemoteDesktop portal and
//! DevTools read and driven over AT-SPI, where Chrome puts DevTools' content as it does a page's.
//!
//! The one step that differs is the last. Windows and macOS copy the request as cURL and read the
//! clipboard; here DevTools' Headers pane is read over AT-SPI instead, which shows the same request
//! headers, `Cookie` included. So the session never passes through the clipboard, where KDE's
//! clipboard history (Klipper, on by default) would keep it, and the portal session needs no
//! clipboard access.
use crate::capture::{
    CaptureOptions, Captured, browser_name, has_class, is_show_network, request_name,
};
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
    let keys = Keyboard::start().await?;
    let a11y = A11y::connect().await?;
    let step = Duration::from_secs(opts.timeout.max(1));
    let mut child: Option<Child> = None;
    let mut opened = false;
    let mut window: Option<Window> = None;
    let result = async {
        let w = if opts.launch {
            let c = ui::launch(opts.browser, opts.user_data_dir.as_deref())?;
            let pid = c.id();
            child = Some(c);
            Window::launched(&a11y, pid, opts.browser, Instant::now() + step).await?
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
    let name = browser_name(opts.browser);
    let a11y = d.a11y;
    let before = d.title().await.unwrap_or_default();
    d.drive_address_bar(opts.capture_url.as_str()).await?;
    wait_for_new_stable_title(d, &before, Instant::now() + step)
        .await
        .ok_or_else(|| {
            anyhow!(
                "{name} did not finish loading {} within {}s",
                opts.capture_url,
                opts.timeout
            )
        })?;

    // F12 opens DevTools. It is found by its document's `devtools://` URL, docked in this window or
    // in a window of its own; that also tells ssoxy DevTools is allowed.
    d.window.ensure(a11y).await?;
    d.keys.tap(input::F12).await?;
    let devtools = wait_for(Instant::now() + step, || find_devtools(a11y, &d.window))
        .await
        .ok_or_else(|| {
            anyhow!(
                "DevTools did not open in {name} within {}s. It may be turned off by policy \
                 (DeveloperToolsAvailability), which this method needs",
                opts.timeout
            )
        })?;
    // Chrome reports each element's CSS classes as its `class` attribute, so DevTools' parts are
    // found by the classes DevTools gives them, as on Windows and macOS. It has loaded once its panel
    // tabs are in.
    wait_for(Instant::now() + step, || async {
        first_with_class(a11y, &devtools, "tabbed-pane-header-tab").await
    })
    .await
    .ok_or_else(|| anyhow!("DevTools did not finish loading within {}s", opts.timeout))?;
    show_network_panel(d, &devtools, step).await?;

    // The page's URL after the first load: the capture URL, or wherever the site sent the browser.
    // Its cookies are the capture only if the page stayed on the capture URL's site; if the site
    // sent the browser elsewhere, usually its login page, the session is logged out.
    let page = page_url(a11y, &d.window)
        .await
        .ok_or_else(|| anyhow!("could not read the page's URL"))?;
    if page.origin() != opts.capture_url.origin() {
        return Ok(Captured::Redirected(page.origin()));
    }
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
                && shows_navigation_to(a11y, &devtools, &page).await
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
    read_cookie(a11y, &devtools, opts, step).await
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
        for item in with_class(a11y, devtools, "filtered-list-widget-item").await {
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
        for panel in with_class(a11y, devtools, "network").await {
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

/// Whether DevTools' Headers pane shows the browser's navigation to `page`, within two seconds: the
/// "Request URL" row of its General section reads `page` (a request has no fragment), and where the
/// browser sends Fetch Metadata, `Sec-Fetch-Dest` reads `document`. A request the page itself makes
/// to its own URL has another destination, and one made without credentials would otherwise read
/// as no session.
async fn shows_navigation_to(a11y: &A11y, devtools: &Node, page: &Url) -> bool {
    let mut page = page.clone();
    page.set_fragment(None);
    let tagged = sends_fetch_metadata(&page);
    wait_for(Instant::now() + Duration::from_secs(2), || async {
        header(a11y, devtools, "request url")
            .await
            .filter(|u| Url::parse(u).is_ok_and(|u| u == page))?;
        if !tagged {
            return Some(());
        }
        header(a11y, devtools, "sec-fetch-dest")
            .await
            .filter(|dest| dest == "document")
            .map(drop)
    })
    .await
    .is_some()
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

/// Read the `Cookie` header from the selected request's Headers pane. The request headers are in
/// once User-Agent is, which every request carries. A request still showing provisional headers
/// has no Cookie yet, so a missing one is read once more after a second, as the other drivers copy
/// once more.
async fn read_cookie(
    a11y: &A11y,
    devtools: &Node,
    opts: &CaptureOptions,
    step: Duration,
) -> Result<Captured> {
    wait_for(Instant::now() + step, || async {
        header(a11y, devtools, "user-agent").await
    })
    .await
    .ok_or_else(|| {
        anyhow!(
            "DevTools showed no request headers for {} within {}s",
            opts.capture_url,
            opts.timeout
        )
    })?;
    if let Some(cookie) = header(a11y, devtools, "cookie").await {
        return Ok(Captured::Cookies(cookie));
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    Ok(match header(a11y, devtools, "cookie").await {
        Some(cookie) => Captured::Cookies(cookie),
        None => Captured::NoCookies,
    })
}

/// The value of the request header `name` in DevTools' Headers pane. Each header is a row of a
/// `header-name` element and a `header-value` one (front_end/panels/network/components/
/// HeaderSectionRow.ts), and the value is the full header as sent. `Set-Cookie` is a response
/// header, so the exact name match never takes it.
async fn header(a11y: &A11y, devtools: &Node, name: &str) -> Option<String> {
    for key in with_class(a11y, devtools, "header-name").await {
        let text = a11y.text(&key).await.unwrap_or_default();
        if !text.trim().eq_ignore_ascii_case(name) {
            continue;
        }
        // The value is the node right after the name: a `header-value` element, or its text alone
        // where Chromium leaves the element out of the tree, as it did for most request headers.
        let siblings = a11y.children(&a11y.parent(&key).await?).await.ok()?;
        let at = siblings.iter().position(|s| *s == key)?;
        let cell = siblings.get(at + 1)?;
        if a11y
            .class(cell)
            .await
            .is_some_and(|c| has_class(&c, "header-name"))
        {
            continue;
        }
        let value = a11y.text(cell).await.ok()?;
        let value = value.replace('\u{fffc}', "").trim().to_owned();
        return (!value.is_empty()).then_some(value);
    }
    None
}

/// The Name cells of the log's rows on screen: table cells with DevTools' `name-column` class. The
/// column header has that class too, but it is not a cell.
async fn name_cells(a11y: &A11y, devtools: &Node) -> Vec<Node> {
    let mut cells = Vec::new();
    for cell in with_class(a11y, devtools, "name-column").await {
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

/// DevTools' document, by its `devtools://` URL: in this window when docked, or in a window of its
/// own (another frame of the same browser) when not.
async fn find_devtools(a11y: &A11y, window: &Window) -> Option<Node> {
    for frame in a11y.children(&window.app).await.ok()? {
        for doc in documents(a11y, &frame).await {
            if a11y
                .document_url(&doc)
                .await
                .is_some_and(|u| u.starts_with("devtools://"))
            {
                let _ = a11y.wake(&doc).await;
                return Some(doc);
            }
        }
    }
    None
}

/// The URL of the page in `window`, which after a redirect is not the one typed.
async fn page_url(a11y: &A11y, window: &Window) -> Option<Url> {
    for doc in documents(a11y, &window.frame).await {
        if let Some(url) = a11y.document_url(&doc).await
            && !url.starts_with("devtools://")
            && let Ok(url) = Url::parse(&url)
        {
            return Some(url);
        }
    }
    None
}

/// The web documents under `frame`, the page and DevTools, which sit a few levels down in the
/// browser's own interface. Their content is never descended into.
async fn documents(a11y: &A11y, frame: &Node) -> Vec<Node> {
    let mut found = Vec::new();
    let mut stack = vec![frame.clone()];
    for _ in 0..2000 {
        let Some(node) = stack.pop() else { break };
        if a11y.role(&node).await.ok() == Some(a11y::ROLE_DOCUMENT_WEB) {
            found.push(node);
            continue;
        }
        stack.extend(a11y.children(&node).await.unwrap_or_default());
    }
    found
}

/// The nodes under `root` whose `class` attribute holds `class`, in document order.
async fn with_class(a11y: &A11y, root: &Node, class: &str) -> Vec<Node> {
    let mut found = Vec::new();
    let mut stack = vec![root.clone()];
    for _ in 0..20_000 {
        let Some(node) = stack.pop() else { break };
        if a11y
            .class(&node)
            .await
            .is_some_and(|c| has_class(&c, class))
        {
            found.push(node.clone());
        }
        let mut children = a11y.children(&node).await.unwrap_or_default();
        children.reverse();
        stack.extend(children);
    }
    found
}

async fn first_with_class(a11y: &A11y, root: &Node, class: &str) -> Option<Node> {
    with_class(a11y, root, class).await.into_iter().next()
}

/// The page finished loading when the title has moved off `before` and holds across two polls.
async fn wait_for_new_stable_title(
    d: &Driver<'_>,
    before: &str,
    deadline: Instant,
) -> Option<String> {
    let mut prev: Option<String> = None;
    loop {
        let title = d.title().await.filter(|t| t != before);
        if title.is_some() && title == prev {
            return title;
        }
        prev = title;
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
    let name = browser_name(opts.browser);
    let apps = ui::browser_apps(a11y, opts.browser).await;
    if apps.is_empty() {
        bail!(
            "{name} is not running, or not on the accessibility bus, so there is no session to copy. \
             Start {name} with accessibility on (on GNOME: gsettings set \
             org.gnome.desktop.interface toolkit-accessibility true), log in, and run this again."
        );
    }
    let mut before = Vec::new();
    for app in &apps {
        before.extend(a11y.children(app).await.unwrap_or_default());
    }
    let mut cmd = std::process::Command::new(ui::browser_exe(opts.browser)?);
    cmd.arg("--new-window");
    if let Some(dir) = &opts.user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| anyhow!("asking {name} for a new window: {e}"))?;
    wait_for(Instant::now() + step, || async {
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
    .await
    .ok_or_else(|| {
        anyhow!(
            "{name} did not open a new active window within {}s. If it runs on a profile directory \
             other than its default, pass that directory with --user-data-dir.",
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
    let _ = cmd
        .arg(login_url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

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
