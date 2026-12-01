//! Linux implementation of the screen method, for Wayland desktops: type `view-source:<url>` into
//! the address bar through the desktop's RemoteDesktop portal ([`input`]), and read everything back
//! through the browser's accessibility tree ([`a11y`]): the window title to confirm the page, the
//! address bar to check the typed URL before Enter, and the page text itself. See ADR 0009.
//!
//! Wayland lets no program see another's windows or focus, so AT-SPI, the accessibility bus screen
//! readers use, is how this knows that the browser window is the one in front (its frame is
//! `active`) before every burst of keys, and where the keys went. Unlike Windows and macOS, nothing
//! passes through the clipboard: the body is read from the view-source page's text, so no clipboard
//! history or manager ever sees it, and the user's clipboard is left alone.
pub mod a11y;
pub mod input;

use crate::screen::{
    Fetched, LEAVE_URL, Read, ScreenOptions, interpret, title_shows, view_source_url,
};
use a11y::{A11y, Node};
use anyhow::{Context, Result, anyhow, bail};
use input::Keyboard;
use ssoxy_core::config::BrowserKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use url::Url;

/// Poll interval while waiting for the page to load and its text to appear.
const POLL: Duration = Duration::from_millis(300);

/// Fetch `target` through the browser and return its validated body (or a logged-out signal).
/// Called from a blocking thread of the proxy's tokio runtime, which the D-Bus connections run on.
pub(crate) fn fetch(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    tokio::runtime::Handle::current().block_on(fetch_async(target, opts))
}

async fn fetch_async(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    // AT-SPI first: once the portal session starts, every way out must close it.
    let a11y = A11y::connect().await?;
    // Attach mode can see no window of a browser that is not on the bus, so it says so before it
    // asks the desktop for the keyboard.
    if !opts.launch {
        running_on_bus(&a11y, opts.browser).await?;
    }
    // Ask for the keyboard before looking at windows: the desktop's consent dialog takes the focus
    // while it is up, and gives it back when it closes. The session lasts one read, so the
    // desktop's indicator of remote control shows only while ssoxy is typing; the restore token
    // keeps later sessions from asking again.
    let keys = Keyboard::start().await?;
    // The read's time starts once the user has answered the dialog.
    let deadline = Instant::now() + Duration::from_secs(opts.timeout.max(1));

    let mut child: Option<Child> = None;
    let result = async {
        let window = if opts.launch {
            let c = child.insert(launch(opts.browser, opts.user_data_dir.as_deref())?);
            Window::launched(&a11y, c, opts.browser, deadline).await?
        } else {
            Window::frontmost(&a11y, opts.browser).await?
        };
        let driver = Driver {
            a11y: &a11y,
            keys: &keys,
            window,
            deadline,
        };
        driver.drive_and_read(target, opts).await
    }
    .await;

    keys.close().await;
    // Launch mode cleans up the browser it opened; attach mode touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// A browser window found on the accessibility bus: its application and its frame. `ssoxy-capture`
/// drives its windows through this too.
pub struct Window {
    pub app: Node,
    pub frame: Node,
    pub browser: BrowserKind,
}

impl Window {
    /// The window of the browser launched as `child`, once it is the active window. A browser
    /// started from a terminal normally gets the focus; one that does not (another window took it,
    /// or the desktop's overview is open) is not typed into. A browser already running on the same
    /// profile takes the launch over instead: the launched process exits, and the running browser
    /// opens a window of its own, which this cannot tell from the user's windows, so it stops and
    /// says so.
    pub async fn launched(
        a11y: &A11y,
        child: &mut Child,
        browser: BrowserKind,
        deadline: Instant,
    ) -> Result<Self> {
        let pid = child.id();
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                bail!(
                    "the launched {0} exited ({status}) before it showed a window. If {0} is \
                     already running on that profile, it opened an about:blank window of its own \
                     instead, which ssoxy left open: close it. To launch, pass --user-data-dir with a \
                     profile directory {0} is not running on; to use the running {0}, use attach \
                     mode.",
                    browser.name()
                );
            }
            if let Some(app) = app_of_pid(a11y, pid).await
                && let Some(frame) = active_frame(a11y, &app).await
            {
                return Ok(Self {
                    app,
                    frame,
                    browser,
                });
            }
            if Instant::now() >= deadline {
                bail!(
                    "the launched {} did not become the active window, so ssoxy did not type \
                     anything. Click its window to focus it, or close what took the focus.",
                    browser.name()
                );
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Attach mode: the active window of a running `browser`. If none of its windows is active (the
    /// user's terminal or chat app is in front), this refuses rather than type the URL there.
    pub async fn frontmost(a11y: &A11y, browser: BrowserKind) -> Result<Self> {
        let mut found_app = false;
        for app in browser_apps(a11y, browser).await {
            found_app = true;
            if let Some(frame) = active_frame(a11y, &app).await {
                return Ok(Self {
                    app,
                    frame,
                    browser,
                });
            }
        }
        if found_app {
            bail!(
                "{} is not the active window, so ssoxy did not type anything. Focus its window and \
                 keep it focused while ssoxy runs.",
                browser.name()
            );
        }
        bail!(not_on_bus(browser))
    }

    /// Make sure the window is still the active one before a burst of keys. Wayland lets no program
    /// bring a window to the front, so a lost focus always stops the read.
    pub async fn ensure(&self, a11y: &A11y) -> Result<()> {
        if a11y
            .has_state(&self.frame, a11y::STATE_ACTIVE)
            .await
            .unwrap_or(false)
        {
            return Ok(());
        }
        bail!(
            "the {} window is no longer the active window, so ssoxy stopped rather than send \
             keystrokes to another window",
            self.browser.name()
        )
    }
}

/// One read's moving parts, also what `ssoxy-capture` drives the address bar with.
pub struct Driver<'a> {
    pub a11y: &'a A11y,
    pub keys: &'a Keyboard,
    pub window: Window,
    pub deadline: Instant,
}

impl Driver<'_> {
    async fn drive_and_read(&self, target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
        let host = target.host_str().unwrap_or_default();
        let timeout_secs = opts.timeout;
        if !opts.launch {
            self.leave_page(target).await?;
        }
        self.drive_address_bar(&view_source_url(target)).await?;

        // No page-load event is visible from outside, so a title that holds steady across two
        // reads is the heuristic for "the navigation finished", as on Windows and macOS.
        let Some(settled) = self.wait_for_stable_title(target).await else {
            bail!(
                "{host}: {} did not show the page in its window title within {timeout_secs}s (the \
                 title is {:?}). Is the browser window focused?",
                opts.browser.name(),
                self.title().await.unwrap_or_default()
            );
        };
        if title_shows(target, &settled) != Some(true) {
            return Ok(Fetched::LoggedOut);
        }
        match self.read_until_complete().await? {
            Read::Body(body) => Ok(Fetched::Body(body)),
            Read::LoggedOut => Ok(Fetched::LoggedOut),
            Read::Incomplete => bail!(
                "{host}: could not read a complete JSON body from {} within {timeout_secs}s. The \
                 body may not be JSON.",
                opts.browser.name()
            ),
        }
    }

    pub async fn title(&self) -> Option<String> {
        self.a11y.name(&self.window.frame).await.ok()
    }

    /// Attach mode: when the tab shows a view-source page, move it to [`LEAVE_URL`] first, so the
    /// page it showed cannot pass for the new one (see the Windows driver's `leave_page`).
    async fn leave_page(&self, target: &Url) -> Result<()> {
        let view_source = |t: &str| title_shows(target, t).is_some();
        if self.title().await.is_some_and(|t| !view_source(&t)) {
            return Ok(());
        }
        self.drive_address_bar(LEAVE_URL).await?;
        while self.title().await.is_none_or(|t| view_source(&t)) {
            if Instant::now() >= self.deadline {
                bail!(
                    "the browser did not leave the view-source page it showed in time for the read"
                );
            }
            tokio::time::sleep(POLL).await;
        }
        tokio::time::sleep(POLL).await;
        Ok(())
    }

    /// `Ctrl+L`, the URL, then Enter. The URL is typed only once `Ctrl+L` has focused the address
    /// bar, and Enter is pressed only once the address bar holds exactly the URL, read back through
    /// AT-SPI. Chrome passes `Ctrl+L` to the page before it focuses the address bar, so keys typed
    /// too soon can land in the page; and the address bar may complete the URL from history.
    pub async fn drive_address_bar(&self, url: &str) -> Result<()> {
        let mut shown = String::new();
        for _ in 0..3 {
            let bar = self.focus_address_bar().await?;
            self.window.ensure(self.a11y).await?;
            self.keys.type_text(url).await?;
            shown = self.typed_text(&bar, |t| t.starts_with(url)).await;
            // History can complete the URL inline, with the completion selected: Delete drops it.
            // The completion is still there until the Delete arrives, so this waits for the exact URL.
            if shown.len() > url.len() && shown.starts_with(url) {
                self.window.ensure(self.a11y).await?;
                self.keys.tap(input::DELETE).await?;
                shown = self.typed_text(&bar, |t| t == url).await;
            }
            self.window.ensure(self.a11y).await?;
            if shown == url {
                return self.keys.tap(input::RETURN).await;
            }
            self.keys.tap(input::ESCAPE).await?;
            tokio::time::sleep(POLL).await;
        }
        bail!(
            "the browser's address bar did not take the URL typed into it (it held {shown:?}), so \
             ssoxy did not press Enter. {LAYOUT}"
        )
    }

    /// The address bar's text once the keys sent to it have arrived: the desktop delivers them to
    /// the browser after the calls return, so this waits, up to two seconds, for text that passes
    /// `arrived`, and otherwise returns what it last read.
    async fn typed_text(&self, bar: &Node, arrived: impl Fn(&str) -> bool) -> String {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let shown = self.a11y.text(bar).await.unwrap_or_default();
            if arrived(&shown) || Instant::now() >= until {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Press `Ctrl+L` and wait for it to focus the address bar and select its text: a focused entry
    /// in the browser's own interface, not in a web page. A window with no address bar (DevTools, an
    /// installed web app) never gets there, so nothing is typed into it. The selection tells that
    /// `Ctrl+L` itself has landed, even when the address bar had the focus already. A page that
    /// commits just after `Ctrl+L` resets the address bar, so the key is pressed again every two
    /// seconds, until the read's deadline.
    async fn focus_address_bar(&self) -> Result<Node> {
        let mut pressed: Option<Instant> = None;
        loop {
            if pressed.is_none_or(|p| p.elapsed() >= Duration::from_secs(2)) {
                self.window.ensure(self.a11y).await?;
                self.keys.ctrl('l').await?;
                pressed = Some(Instant::now());
            }
            if let Some(bar) = focused_entry(self.a11y, &self.window.frame).await
                && self.a11y.all_selected(&bar).await.unwrap_or(false)
            {
                return Ok(bar);
            }
            if Instant::now() >= self.deadline {
                bail!(
                    "Ctrl+L did not focus the browser's address bar, so ssoxy did not type the URL. \
                     The active window may be DevTools or an installed web app; focus a normal \
                     browser window. {LAYOUT}"
                );
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Poll the title until it shows a view-source page and holds steady across two reads, or time
    /// runs out; then the last such title, so a redirect to a login page settles too.
    async fn wait_for_stable_title(&self, target: &Url) -> Option<String> {
        let mut prev: Option<String> = None;
        loop {
            let shown = self
                .title()
                .await
                .filter(|t| title_shows(target, t).is_some());
            if let Some(title) = shown {
                if prev.as_deref() == Some(title.as_str()) {
                    return Some(title);
                }
                prev = Some(title);
            }
            if Instant::now() >= self.deadline {
                return prev;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Read the view-source page's text until it is a complete body or a login page.
    async fn read_until_complete(&self) -> Result<Read> {
        loop {
            let lines = source_lines(self.a11y, &self.window.frame, self.deadline).await;
            if !lines.is_empty() {
                match interpret(&lines.join("\n")) {
                    Read::Incomplete => {}
                    done => return Ok(done),
                }
            }
            if Instant::now() >= self.deadline {
                return Ok(Read::Incomplete);
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Why the address bar may not take the keys: GNOME types a key only if the active layout has it
/// (mutter's `pick_keycode_for_keyval_in_current_group_in_impl` drops the others), so with a layout
/// that has no Latin letters, `l` and the URL's letters never arrive.
const LAYOUT: &str = "If the active keyboard layout has no Latin letters (Russian, Greek, ...), \
                      switch to one that has them: the desktop types only keys the active layout \
                      has.";

/// Attach mode: the running `browser`'s applications on the accessibility bus, or an error that says
/// how to put it there. Checked before the desktop is asked for the keyboard, so a browser ssoxy
/// cannot see costs the user no dialog.
pub async fn running_on_bus(a11y: &A11y, browser: BrowserKind) -> Result<Vec<Node>> {
    let apps = browser_apps(a11y, browser).await;
    if apps.is_empty() {
        bail!(not_on_bus(browser));
    }
    Ok(apps)
}

/// The error for a browser that is not running, or runs without accessibility: Chromium joins the
/// accessibility bus only when accessibility is on at its start (ADR 0009).
fn not_on_bus(browser: BrowserKind) -> String {
    format!(
        "{0} is not running, or not on the accessibility bus, so ssoxy cannot see its windows and \
         did not type anything. Start {0} with accessibility on: with ACCESSIBILITY_ENABLED=1 in its \
         environment, or with accessibility on for the whole session (GNOME: gsettings set \
         org.gnome.desktop.interface toolkit-accessibility true; KDE Plasma and others: busctl \
         --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true), then \
         restart {0}.",
        browser.name()
    )
}

/// The application on the accessibility bus whose process is `pid`.
async fn app_of_pid(a11y: &A11y, pid: u32) -> Option<Node> {
    for app in a11y.apps().await.ok()? {
        if a11y.pid(&app).await.ok() == Some(pid) {
            return Some(app);
        }
    }
    None
}

/// The running `browser`'s applications on the accessibility bus. Each is matched by the name
/// Chromium gives it and by the executable of the process behind it, so another program cannot pass
/// for the browser by name alone.
pub async fn browser_apps(a11y: &A11y, browser: BrowserKind) -> Vec<Node> {
    let mut found = Vec::new();
    for app in a11y.apps().await.unwrap_or_default() {
        if a11y.name(&app).await.ok().as_deref() != Some(app_name(browser)) {
            continue;
        }
        let exe = match a11y.pid(&app).await {
            Ok(pid) => std::fs::read_link(format!("/proc/{pid}/exe")).ok(),
            Err(_) => None,
        };
        // A browser upgraded while it runs has its executable replaced on disk, and the kernel then
        // reports the old one's path with " (deleted)" after it.
        let file = exe.as_deref().and_then(Path::file_name).map(|f| {
            f.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned()
        });
        if file.is_some_and(|f| exe_names(browser).contains(&f.as_str())) {
            found.push(app);
        }
    }
    found
}

/// The app's frame that is the active window, if one is, with its tree woken so the address bar
/// and the page are there to read.
pub async fn active_frame(a11y: &A11y, app: &Node) -> Option<Node> {
    for frame in a11y.children(app).await.ok()? {
        if a11y.role(&frame).await.ok() == Some(a11y::ROLE_FRAME)
            && a11y
                .has_state(&frame, a11y::STATE_ACTIVE)
                .await
                .unwrap_or(false)
        {
            let _ = a11y.wake(&frame).await;
            return Some(frame);
        }
    }
    None
}

/// The focused entry in the browser's own interface under `frame`: the address bar after `Ctrl+L`.
/// Web content is skipped, so no field a page draws can pass for it.
async fn focused_entry(a11y: &A11y, frame: &Node) -> Option<Node> {
    let mut stack = vec![frame.clone()];
    // Bounded in case a tree loops.
    for _ in 0..2000 {
        let node = stack.pop()?;
        // A node that went away while this walked is skipped, not the end of the walk.
        let Ok(role) = a11y.role(&node).await else {
            continue;
        };
        match role {
            a11y::ROLE_DOCUMENT_WEB => continue,
            a11y::ROLE_ENTRY
                if a11y
                    .has_state(&node, a11y::STATE_FOCUSED)
                    .await
                    .unwrap_or(false) =>
            {
                return Some(node);
            }
            _ => {}
        }
        let mut children = a11y.children(&node).await.unwrap_or_default();
        children.reverse();
        stack.extend(children);
    }
    None
}

/// The source lines a view-source page under `frame` shows, in order: the text of its `line-content`
/// cells. The line numbers sit in cells of their own and are left out. The walk starts at the page's
/// document, not at the browser's own interface. A walk cut short by `deadline` returns the lines so
/// far, which the JSON check then rejects as incomplete.
async fn source_lines(a11y: &A11y, frame: &Node, deadline: Instant) -> Vec<String> {
    let mut lines = Vec::new();
    let Some((page, _)) = page_document(a11y, frame).await else {
        return lines;
    };
    let mut stack = vec![page];
    while Instant::now() < deadline {
        let Some(node) = stack.pop() else { break };
        let Ok(role) = a11y.role(&node).await else {
            continue;
        };
        if role == a11y::ROLE_TABLE_CELL {
            if a11y.class(&node).await.as_deref() == Some("line-content") {
                lines.push(a11y.text(&node).await.unwrap_or_default());
            }
            continue;
        }
        let mut children = a11y.children(&node).await.unwrap_or_default();
        children.reverse();
        stack.extend(children);
    }
    lines
}

/// The web documents under `frame` (the page, and DevTools when docked), which sit a few levels down
/// in the browser's own interface. Their content is never descended into.
pub async fn documents(a11y: &A11y, frame: &Node) -> Vec<Node> {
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

/// The page's document under `frame` and its URL (Chromium's document `URI` attribute), which after
/// a redirect is not the one typed. DevTools' own document is skipped.
pub async fn page_document(a11y: &A11y, frame: &Node) -> Option<(Node, Url)> {
    for doc in documents(a11y, frame).await {
        if let Some(url) = a11y.document_url(&doc).await
            && !url.starts_with("devtools://")
            && let Ok(url) = Url::parse(&url)
        {
            return Some((doc, url));
        }
    }
    None
}

/// Open a blank browser window to drive (launch mode), with accessibility on so its window and page
/// show on the accessibility bus. With a `user_data_dir` it is a throwaway profile.
pub fn launch(kind: BrowserKind, user_data_dir: Option<&Path>) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("about:blank")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window")
        // Chromium joins the accessibility bus only if it is on at start or this says so
        // (`AtkUtilAuraLinux::ShouldEnableAccessibility`).
        .env("ACCESSIBILITY_ENABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("launching {}", exe.display()))
}

/// The browser's launcher on `PATH`. Each is a script that `exec`s the browser, so the child's PID
/// is the browser's.
pub fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    launchers(kind)
        .iter()
        .flat_map(|name| std::env::split_paths(&path).map(move |dir| dir.join(name)))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            anyhow!(
                "could not find {} on PATH (tried {}); the screen method's launch mode needs it",
                kind.name(),
                launchers(kind).join(", ")
            )
        })
}

fn launchers(kind: BrowserKind) -> &'static [&'static str] {
    match kind {
        BrowserKind::Chrome => &["google-chrome-stable", "google-chrome"],
        BrowserKind::Edge => &["microsoft-edge-stable", "microsoft-edge"],
        BrowserKind::Brave => &["brave-browser-stable", "brave-browser"],
        BrowserKind::Chromium => &["chromium", "chromium-browser"],
        BrowserKind::Vivaldi => &["vivaldi-stable", "vivaldi"],
    }
}

/// The browser process's executable file name, behind the launcher script.
fn exe_names(kind: BrowserKind) -> &'static [&'static str] {
    match kind {
        BrowserKind::Chrome => &["chrome"],
        BrowserKind::Edge => &["msedge"],
        BrowserKind::Brave => &["brave"],
        BrowserKind::Chromium => &["chromium", "chromium-browser", "chrome"],
        BrowserKind::Vivaldi => &["vivaldi-bin"],
    }
}

/// The application name the browser registers on the accessibility bus.
fn app_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "Google Chrome",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}
