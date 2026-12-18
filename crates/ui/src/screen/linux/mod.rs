//! Linux helpers for the capture method, on Wayland desktops: type into the browser through the
//! desktop's RemoteDesktop portal ([`input`]), and find its window, address bar and page through
//! the browser's accessibility tree ([`a11y`]). See ADR 0009.
//!
//! Wayland lets no program see another's windows or focus, so AT-SPI, the accessibility bus screen
//! readers use, is how this knows that the browser window is the one in front (its frame is
//! `active`) before every burst of keys, and where the keys went.
pub mod a11y;
pub mod input;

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

/// A browser window found on the accessibility bus: its application and its frame. the capture method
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

/// One read's moving parts, also what the capture method drives the address bar with.
pub struct Driver<'a> {
    pub a11y: &'a A11y,
    pub keys: &'a Keyboard,
    pub window: Window,
    pub deadline: Instant,
}

impl Driver<'_> {
    pub async fn title(&self) -> Option<String> {
        self.a11y.name(&self.window.frame).await.ok()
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
        // Brave Origin's executable is named as Brave's: where it is installed tells which it is.
        let origin = exe
            .as_deref()
            .is_some_and(|e| ssoxy_core::browser::is_brave_origin(&e.to_string_lossy()));
        if file.is_some_and(|f| exe_names(browser).contains(&f.as_str()))
            && origin == (browser == BrowserKind::BraveOrigin)
        {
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

/// The browser's launcher on `PATH` (see [`ssoxy_core::browser::linux_launchers`]).
// Ignores SSOXY_BROWSER_PATH: the browser is found by its app_name and exe_names only.
pub fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    ssoxy_core::browser::installed(kind).ok_or_else(|| {
        anyhow!(
            "could not find {} on PATH (tried {}); the screen method's launch mode needs it",
            kind.name(),
            ssoxy_core::browser::linux_launchers(kind).join(", ")
        )
    })
}

/// The browser process's executable file name, behind the launcher script.
fn exe_names(kind: BrowserKind) -> &'static [&'static str] {
    match kind {
        BrowserKind::Chrome => &["chrome"],
        BrowserKind::Edge => &["msedge"],
        BrowserKind::Brave | BrowserKind::BraveOrigin => &["brave"],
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
        // Its `IDS_PRODUCT_NAME`, where Brave's is "Brave" (brave-core app/brave_origin_strings.grd).
        BrowserKind::BraveOrigin => "Brave Origin",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}
