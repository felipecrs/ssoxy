//! Windows implementation of the screen method: drive the address bar with `enigo`, read the
//! rendered body from the accessibility tree with UI Automation `TextPattern`. See ADR 0006.
use crate::screen::{Reading, ScreenOptions, classify, looks_like_login, view_source_url};
use anyhow::{Context, Result, anyhow, bail};
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};
use uiautomation::UIAutomation;
use uiautomation::controls::ControlType;
use uiautomation::patterns::UITextPattern;
use url::Url;

/// Fetch `target` through the browser and return its validated JSON body.
pub(crate) fn fetch(target: &Url, opts: &ScreenOptions) -> Result<String> {
    let host = target
        .host_str()
        .ok_or_else(|| anyhow!("target URL has no host"))?
        .to_owned();
    let window_match = opts.window.clone().unwrap_or_else(|| host.clone());

    // In attach mode (the real method) type `view-source:<url>` into the running browser's address
    // bar. In launch mode (demo and tests) open a launched window on the plain URL: Chrome blocks
    // `view-source:` passed as a command-line argument, and launch mode injects no keystrokes.
    let mut child: Option<Child> = None;
    if opts.launch {
        child = Some(launch(
            opts.browser,
            target.as_str(),
            opts.user_data_dir.as_deref(),
        )?);
    } else {
        drive_address_bar(&view_source_url(target))?;
    }

    let body = read_body(&window_match, opts.timeout, &host, opts.browser);

    // Launch mode cleans up the window it opened. With a throwaway --user-data-dir this closes only
    // that profile's window; without one it opened your normal profile, so this closes a window of
    // your real browser. Attach mode launches nothing and touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    body
}

/// Type `Ctrl+L`, the URL, then Enter into whatever window is focused. The browser must already be
/// focused by the user; this is the visible, watchable step that is the point of the method.
fn drive_address_bar(url: &str) -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("could not start input injection: {e}"))?;
    let key = |e: &mut Enigo, k: Key, d: Direction| {
        e.key(k, d)
            .map_err(|err| anyhow!("key event failed: {err}"))
    };
    key(&mut enigo, Key::Control, Direction::Press)?;
    key(&mut enigo, Key::Unicode('l'), Direction::Click)?;
    key(&mut enigo, Key::Control, Direction::Release)?;
    enigo
        .text(url)
        .map_err(|e| anyhow!("typing the URL failed: {e}"))?;
    key(&mut enigo, Key::Return, Direction::Click)?;
    Ok(())
}

/// Open a browser window on `url` with web accessibility forced on (launch mode). With a
/// `user_data_dir` it is a throwaway profile clear of the real session; without one it opens the
/// user's normal profile.
fn launch(kind: BrowserKind, url: &str, user_data_dir: Option<&std::path::Path>) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(url)
        // Chromium builds web-content accessibility lazily, only once it detects an assistive
        // client. Forcing it on is meant to make the body appear in the tree for the read. In
        // testing this alone was not enough for Chrome (see ADR 0006 and the note on read_once).
        .arg("--force-renderer-accessibility")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window");
    if let Some(dir) = user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("launching {}", exe.display()))
}

/// Poll the accessibility tree until the browser's view of the page yields a complete JSON body, or
/// time runs out. The first UIA query is also what wakes Chromium's lazy web accessibility in attach
/// mode, so an empty first read is expected; polling covers both that and the page still loading.
fn read_body(
    window_match: &str,
    timeout_secs: u64,
    host: &str,
    kind: BrowserKind,
) -> Result<String> {
    let auto = UIAutomation::new().map_err(|e| anyhow!("UI Automation unavailable: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    let mut last = String::new();
    loop {
        if let Ok(text) = read_once(&auto, window_match) {
            match classify(&text) {
                Reading::Json(body) => return Ok(body),
                Reading::NotJson => {
                    if !text.trim().is_empty() {
                        last = text;
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    if looks_like_login(&last) {
        bail!(
            "{host} answered the request with an HTML page, not JSON, so the session looks logged \
             out. Log in to {host} in {} and try again.",
            browser_name(kind)
        );
    }
    bail!(
        "could not read a complete JSON body for {host} from {}'s accessibility tree within {timeout_secs}s \
         (read {} characters). The page may still be loading, the body may not be JSON, or the browser \
         may not be exposing it to accessibility.",
        browser_name(kind),
        last.len()
    )
}

/// One read: find the browser window whose title contains `window_match`, then the document element
/// inside it, and return its full text from the Text pattern.
///
/// shortcut: on Chrome this read currently finds no document. In testing the window matched but UIA
/// exposed only the browser frame, no page content (Chrome serves web content over IAccessible2 and
/// its UIA support is limited; a background window is also throttled). The read step needs an
/// IAccessible2 reader, or the target window kept foreground, before this works on Chrome. See ADR 0006.
fn read_once(auto: &UIAutomation, window_match: &str) -> Result<String> {
    let window = auto
        .create_matcher()
        .contains_name(window_match)
        .control_type(ControlType::Window)
        .timeout(500)
        .find_first()
        .map_err(|e| anyhow!("no browser window matched {window_match:?}: {e}"))?;
    let document = auto
        .create_matcher()
        .from(window)
        .control_type(ControlType::Document)
        .timeout(500)
        .find_first()
        .map_err(|e| anyhow!("no document in the window: {e}"))?;
    let text: UITextPattern = document
        .get_pattern()
        .map_err(|e| anyhow!("document has no text pattern: {e}"))?;
    let range = text
        .get_document_range()
        .map_err(|e| anyhow!("no document range: {e}"))?;
    range
        .get_text(-1)
        .map_err(|e| anyhow!("reading the document text failed: {e}"))
}

/// First existing executable for `kind` among its standard install locations.
fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    let pf = env("ProgramFiles");
    let pf86 = env("ProgramFiles(x86)");
    let local = env("LOCALAPPDATA");
    let join =
        |base: &Option<String>, rest: &str| base.as_ref().map(|b| PathBuf::from(b).join(rest));

    let rel: &[&str] = match kind {
        BrowserKind::Chrome => &[r"Google\Chrome\Application\chrome.exe"],
        BrowserKind::Edge => &[r"Microsoft\Edge\Application\msedge.exe"],
        BrowserKind::Brave => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        BrowserKind::Chromium => &[r"Chromium\Application\chrome.exe"],
        BrowserKind::Vivaldi => &[r"Vivaldi\Application\vivaldi.exe"],
    };
    let candidates = rel.iter().flat_map(|r| {
        [join(&pf, r), join(&pf86, r), join(&local, r)]
            .into_iter()
            .flatten()
    });
    for path in candidates {
        if path.exists() {
            return Ok(path);
        }
    }
    bail!(
        "could not find {} in its standard install locations; the screen method's launch mode needs \
         it on disk",
        browser_name(kind)
    )
}

fn browser_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Edge => "Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}
