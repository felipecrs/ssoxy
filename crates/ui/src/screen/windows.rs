//! Windows implementation of the screen method: drive the address bar with `enigo` to
//! `view-source:<url>`, then read the raw body with the browser's own select-all + copy and the
//! clipboard (`arboard`). Chrome does not expose the page body to UI Automation, but its window
//! title carries the current page's URL, so the title is read to confirm the page and settle the
//! load. See ADR 0006.
//!
//! The title is read from the window ssoxy types into, never found by title: the window it launched,
//! or in attach mode the window in the foreground when the read starts. So a redirect to a login page
//! on another host reads as logged out instead of timing out.
use crate::screen::{
    Fetched, LEAVE_URL, Read, ScreenOptions, arm_sentinel, interpret, title_shows,
    uploads_every_copy, view_source_url, wait_for_copy,
};
use anyhow::{Context, Result, anyhow, bail};
use arboard::Clipboard;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};
use url::Url;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE,
    SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, PWSTR};

/// Poll interval while waiting for the page to load and the clipboard to fill.
const POLL: Duration = Duration::from_millis(300);

/// Fetch `target` through the browser and return its validated body (or a logged-out signal).
pub(crate) fn fetch(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    let host = target
        .host_str()
        .ok_or_else(|| anyhow!("target URL has no host"))?
        .to_owned();

    // Launch mode opens its own window to drive; attach mode uses whatever window the user focused.
    // Both then type `view-source:<url>` into the address bar: Chrome ignores `view-source:` passed
    // as a command-line argument, so it has to go through the omnibox either way.
    let mut child: Option<Child> = None;
    let result = (|| -> Result<Fetched> {
        // Launch mode owns the window it opened: it brings it to the foreground and reclaims the
        // foreground if something takes it. Attach mode drives the window in the foreground now,
        // and before each keystroke burst only checks that it still is (see `ScreenOptions::browser`).
        let front = if opts.launch {
            let c = child.insert(launch(opts.browser, opts.user_data_dir.as_deref())?);
            // Let the new window come up before we foreground it.
            std::thread::sleep(Duration::from_millis(1500));
            // enigo types into the foreground window, so bring ours there and confirm it, rather
            // than typing into whatever else had focus (which is why the read timed out on CI).
            Front {
                hwnd: focus_launched_window(c, &browser_exe(opts.browser)?, &host, opts.timeout)?,
                reclaim: true,
            }
        } else {
            // SAFETY: no preconditions; a null handle means no window is in the foreground.
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.is_invalid() {
                bail!(
                    "no window is in the foreground, so ssoxy did not type anything. Focus your \
                     {} window and keep it focused while ssoxy runs.",
                    opts.browser.name()
                );
            }
            Front {
                hwnd,
                reclaim: false,
            }
        };
        drive_and_read(target, &host, opts, front)
    })();

    // Launch mode cleans up the window it opened. With a throwaway --user-data-dir this closes only
    // that profile's window; without one it opened your normal profile, so this closes a window of
    // your real browser. Attach mode launches nothing and touches no window here.
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    result
}

/// Navigate to the view-source page, confirm the browser settled on it, then copy the body.
fn drive_and_read(target: &Url, host: &str, opts: &ScreenOptions, front: Front) -> Result<Fetched> {
    let timeout_secs = opts.timeout;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(1));
    if !opts.launch {
        leave_page(target, front, deadline)?;
    }
    front.ensure()?;
    drive_address_bar(&view_source_url(target), front)?;

    // No page-load event is visible from outside, so a title that holds steady across two reads is
    // the heuristic for "the navigation finished".
    let Some(settled) = wait_for_stable_title(target, front.hwnd, deadline) else {
        bail!(
            "{host}: {} did not show the page in its window title within {timeout_secs}s (the \
             title is {:?}). Is the browser window focused?",
            opts.browser.name(),
            window_title(front.hwnd).unwrap_or_default()
        );
    };
    // Trust the read only if the title shows the exact view-source page requested. A redirect to
    // another host (a login page) or any other page is a logged-out session, never a stale body.
    if title_shows(target, &settled) != Some(true) {
        return Ok(Fetched::LoggedOut);
    }

    // Copy the raw body off the view-source page. A stable title does not mean the body finished
    // streaming, and a large body can copy partially, so retry select-all + copy and re-read until
    // the clipboard parses as a complete body (or a login page), or time runs out.
    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    let mut copied = Vec::new();
    let since = std::time::SystemTime::now();
    let read = copy_until_complete(&mut clip, front, deadline, &mut copied);
    // Don't leave this session-gated body on the clipboard, even when the read failed partway.
    let _ = clip.clear();
    // A copy still queued in a slow browser can land after that clear when the read failed, so
    // clear again once the last attempt's copy has had its time.
    if !matches!(read, Ok(Read::Body(_) | Read::LoggedOut)) {
        std::thread::sleep(Duration::from_secs(2));
        let _ = clip.clear();
    }
    // Clearing leaves clipboard history (Win+V), which may have recorded the browser's copy.
    forget_in_history(&copied, since, "the response body");

    match read? {
        Read::Body(body) => Ok(Fetched::Body(body)),
        Read::LoggedOut => Ok(Fetched::LoggedOut),
        Read::Incomplete => bail!(
            "{host}: could not read a complete JSON body from {} within {timeout_secs}s. The body may \
             not be JSON, or the window did not keep focus for the copy.",
            opts.browser.name()
        ),
    }
}

/// Attach mode: when the tab shows a view-source page, move it to [`LEAVE_URL`] before typing the
/// view-source URL. The browser keeps a page's title until the next page commits, so on a slow
/// server the old title could settle first: a false logged-out, or this URL's previous body. A tab
/// on any other page needs none of this: its title never passes for a view-source page.
///
/// The wait for the title to leave the view-source page also tells when this navigation has
/// committed: a URL typed before that comes out mangled, as the commit resets the address bar.
fn leave_page(target: &Url, front: Front, deadline: Instant) -> Result<()> {
    let view_source = |t: &str| title_shows(target, t).is_some();
    if window_title(front.hwnd).is_some_and(|t| !view_source(&t)) {
        return Ok(());
    }
    front.ensure()?;
    drive_address_bar(LEAVE_URL, front)?;
    while window_title(front.hwnd).is_none_or(|t| view_source(&t)) {
        if Instant::now() >= deadline {
            bail!("the browser did not leave the view-source page it showed in time for the read");
        }
        std::thread::sleep(POLL);
    }
    // Let the address bar settle after the commit before the next Ctrl+L.
    std::thread::sleep(POLL);
    Ok(())
}

/// Select-all + copy, then read the clipboard, retrying until the copied text is a complete body or
/// a login page, or the deadline passes (then the last reading, `Incomplete`, is returned). Each
/// attempt arms a fresh sentinel so a copy that silently does nothing cannot pass a previous
/// request's body off as this one, and re-confirms focus so the keystrokes land in the right window.
/// Every text read is added to `copied`, for [`forget_in_history`].
fn copy_until_complete(
    clip: &mut Clipboard,
    front: Front,
    deadline: Instant,
    copied: &mut Vec<String>,
) -> Result<Read> {
    loop {
        let sentinel = arm_sentinel(clip)?;
        front.ensure()?;
        select_all_copy()?;
        // A copy that never lands (a dropped keystroke) is retried after a couple of seconds rather
        // than waited on until the overall deadline.
        let attempt = deadline.min(Instant::now() + Duration::from_secs(2));
        if let Some(text) = wait_for_copy(clip, &sentinel, attempt) {
            let read = interpret(&text);
            copied.push(text);
            match read {
                // A partial copy mid-stream: let the body finish and try again.
                Read::Incomplete => {}
                done => return Ok(done),
            }
        }
        if Instant::now() >= deadline {
            return Ok(Read::Incomplete);
        }
        std::thread::sleep(POLL);
    }
}

/// Type `Ctrl+L`, the URL, then Enter into the foreground window. In launch mode that is the window
/// ssoxy just opened; in attach mode the user must have focused their browser first. The window is
/// checked again before Enter, since typing the URL takes a moment. This is the visible, watchable
/// step that is the point of the method.
///
/// Chrome passes `Ctrl+L` to the page before it focuses the address bar, so when the page is slow to
/// answer, as just after a navigation, the first keys typed after it reach the page instead. In the
/// Windows VM the address bar then held the URL without its first characters, and Enter sent that to
/// the search engine. So the address bar's text is copied back first, and Enter is pressed only on
/// the exact URL; otherwise Escape puts the address bar back and it is typed again.
pub fn drive_address_bar(url: &str, front: Front) -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("could not start input injection: {e}"))?;
    let key = |e: &mut Enigo, k: Key, d: Direction| {
        e.key(k, d)
            .map_err(|err| anyhow!("key event failed: {err}"))
    };
    let mut clip = Clipboard::new().map_err(|e| anyhow!("clipboard unavailable: {e}"))?;
    // The address bar's text goes through the clipboard too, so its copies leave history as well.
    let since = std::time::SystemTime::now();
    let mut copied = Vec::new();
    let result = (|| {
        for _ in 0..3 {
            key(&mut enigo, Key::Control, Direction::Press)?;
            key(&mut enigo, Key::Unicode('l'), Direction::Click)?;
            key(&mut enigo, Key::Control, Direction::Release)?;
            enigo
                .text(url)
                .map_err(|e| anyhow!("typing the URL failed: {e}"))?;
            let sentinel = arm_sentinel(&mut clip)?;
            front.ensure()?;
            select_all_copy()?;
            let shown = wait_for_copy(
                &mut clip,
                &sentinel,
                Instant::now() + Duration::from_secs(2),
            );
            let _ = clip.clear();
            copied.extend(shown.clone());
            front.ensure()?;
            if shown.as_deref().map(str::trim) == Some(url) {
                return key(&mut enigo, Key::Return, Direction::Click);
            }
            key(&mut enigo, Key::Escape, Direction::Click)?;
            std::thread::sleep(POLL);
        }
        bail!(
            "the browser's address bar did not take the URL typed into it, so ssoxy did not press \
             Enter"
        )
    })();
    forget_in_history(&copied, since, "the URL ssoxy typed");
    result
}

/// `Ctrl+A` then `Ctrl+C` into the focused window. After Enter in the omnibox the browser moves
/// focus to the page, so this selects and copies the rendered `view-source` text.
fn select_all_copy() -> Result<()> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("could not start input injection: {e}"))?;
    let chord = |e: &mut Enigo, c: char| -> Result<()> {
        e.key(Key::Control, Direction::Press)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        e.key(Key::Unicode(c), Direction::Click)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        e.key(Key::Control, Direction::Release)
            .map_err(|err| anyhow!("key event failed: {err}"))?;
        Ok(())
    };
    chord(&mut enigo, 'a')?;
    std::thread::sleep(Duration::from_millis(100));
    chord(&mut enigo, 'c')?;
    Ok(())
}

/// Open a blank browser window to drive (launch mode). With a `user_data_dir` it is a throwaway
/// profile clear of the real session; without one it opens the user's normal profile.
pub fn launch(kind: BrowserKind, user_data_dir: Option<&std::path::Path>) -> Result<Child> {
    let exe = browser_exe(kind)?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("about:blank")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window")
        // Keep the browser's own output off ssoxy's streams.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = user_data_dir {
        cmd.arg(format!("--user-data-dir={}", dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("launching {}", exe.display()))
}

/// Bring the window of the browser we launched (process `pid`) to the foreground and confirm it is
/// there, so the `Ctrl+L`/typing lands in it. `enigo` injects into the foreground window, and a
/// freshly launched window does not reliably take focus, so without this the keystrokes go to
/// whatever else had focus and the navigation never happens (the read then times out reading the
/// title). Fails with a clear error if the window cannot be foregrounded, rather than typing into
/// the void; a headless or locked desktop session (as on a hosted CI runner) is where that happens.
pub fn focus_launched_window(
    browser: &mut Child,
    exe: &std::path::Path,
    host: &str,
    timeout_secs: u64,
) -> Result<HWND> {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(timeout_secs.max(1));
    let pid = browser.id();
    // What the browser's process showed while ssoxy waited, for the error if no window came: it
    // once exited with code 0 and no window in CI, and probes never reproduced it.
    let mut seen: Vec<String> = Vec::new();
    let hwnd = loop {
        let windows = top_windows(|p| p == pid);
        if let Some(w) = windows.iter().find(|w| w.visible && w.titled) {
            break w.hwnd;
        }
        let now = windows
            .iter()
            .map(|w| format!("{}{}", w.class, if w.visible { "" } else { " (hidden)" }))
            .collect::<Vec<_>>()
            .join(", ");
        if !now.is_empty() && !seen.contains(&now) {
            seen.push(now);
        }
        // Tells a slow start from a browser that quit, which no wait would change.
        let what = match browser.try_wait() {
            Ok(Some(status)) => Some(format!(
                "exited ({status}) {:.1}s after it started, without a window to drive",
                started.elapsed().as_secs_f64()
            )),
            Ok(None) => (Instant::now() >= deadline).then(|| {
                format!(
                    "never showed a window to drive within {timeout_secs}s and is still running"
                )
            }),
            Err(e) => Some(format!(
                "never showed a window to drive; its state is unknown ({e})"
            )),
        };
        if let Some(what) = what {
            let seen = match seen.as_slice() {
                [] => "it had no window".to_owned(),
                seen => format!("its windows: [{}]", seen.join("; ")),
            };
            let after = if browser.try_wait().is_ok_and(|s| s.is_some()) {
                after_exit(exe)
            } else {
                String::new()
            };
            bail!(
                "{host}: the launched browser (process {pid}) {what}; {seen}{after}; in front: {}",
                foreground_class()
            );
        }
        std::thread::sleep(POLL);
    };
    loop {
        bring_to_foreground(hwnd);
        if is_foreground(hwnd) {
            return Ok(hwnd);
        }
        if Instant::now() >= deadline {
            bail!(
                "{host}: could not bring the launched browser window to the foreground within \
                 {timeout_secs}s, so the typed URL would not reach it. This desktop session may not \
                 allow foregrounding a window (common on hosted CI runners)."
            );
        }
        std::thread::sleep(POLL);
    }
}

/// Chrome also exits 0 when it hands the launch to a running instance
/// (`NORMAL_EXIT_PROCESS_NOTIFIED`) or relaunches itself as another process: to swap in a staged
/// update (`new_chrome.exe` beside it, `new_msedge.exe` for Edge) or to drop admin rights (see `IsNormalResultCode` in
/// Chromium's `chrome_result_codes.cc`). The window then comes from another process, so after a
/// moment this lists the visible windows of the other processes running the same exe (class and
/// process only, never titles) and whether an update is staged.
fn after_exit(exe: &std::path::Path) -> String {
    std::thread::sleep(Duration::from_secs(2));
    let same_exe =
        |p: u32| image_of_pid(p).is_some_and(|i| i.eq_ignore_ascii_case(&exe.to_string_lossy()));
    let others = top_windows(|_| true)
        .into_iter()
        .filter(|w| w.visible && same_exe(w.pid))
        .map(|w| format!("{} (process {})", w.class, w.pid))
        .collect::<Vec<_>>();
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    // Chrome stages `new_chrome.exe`, Edge `new_msedge.exe`.
    let staged = exe.with_file_name(format!("new_{name}")).exists();
    format!(
        "; 2s later, other {name} processes' windows: [{}]; new_{name} beside it: {}",
        others.join(", "),
        if staged { "yes" } else { "no" }
    )
}

/// A top-level window, as [`top_windows`] lists it.
struct TopWindow {
    hwnd: HWND,
    pid: u32,
    class: String,
    visible: bool,
    titled: bool,
}

/// The top-level windows of the processes `keep` accepts. Chrome's real browser window is visible
/// and titled; its helper windows are not.
fn top_windows(keep: impl Fn(u32) -> bool) -> Vec<TopWindow> {
    let mut all: Vec<(HWND, u32)> = Vec::new();
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` carries the &mut Vec that `top_windows` keeps alive across the whole
        // EnumWindows call.
        let all = unsafe { &mut *(lparam.0 as *mut Vec<(HWND, u32)>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        all.push((hwnd, pid));
        BOOL(1) // keep going
    }
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut all as *mut _ as isize)) };
    all.into_iter()
        .filter(|&(_, pid)| keep(pid))
        .map(|(hwnd, pid)| TopWindow {
            hwnd,
            pid,
            class: class_name(hwnd),
            visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
            titled: unsafe { GetWindowTextLengthW(hwnd) } > 0,
        })
        .collect()
}

/// The full path of the exe process `pid` runs, if ssoxy may read it.
pub fn image_of_pid(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed after the one query that uses it.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let image = image_of(h);
    let _ = unsafe { CloseHandle(h) };
    image
}

fn image_of(process: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `len` holds the buffer's length, and the call writes at most that.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0)])
}

/// The foreground window's class and process, for an error. Never its title, which can name what
/// the user has open.
fn foreground_class() -> String {
    // SAFETY: plain Win32 lookups.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return "no window".into();
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    format!("{} (process {pid})", class_name(fg))
}

/// The background-process foreground dance: a process that is not itself in the foreground cannot
/// just call `SetForegroundWindow`, so attach our input queue to the current foreground thread's
/// first, which lets the call through.
pub fn bring_to_foreground(hwnd: HWND) {
    unsafe {
        let our = GetCurrentThreadId();
        let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let attach = fg_thread != 0 && fg_thread != our;
        if attach {
            let _ = AttachThreadInput(our, fg_thread, true);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attach {
            let _ = AttachThreadInput(our, fg_thread, false);
        }
    }
}

pub fn is_foreground(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd }
}

/// The browser window the keystrokes go to, and whether ssoxy may bring it back to the foreground.
#[derive(Clone, Copy)]
pub struct Front {
    pub hwnd: HWND,
    /// Launch mode owns the window it opened, so it may take the foreground back after a transient
    /// focus steal. Attach mode never moves focus itself.
    pub reclaim: bool,
}

impl Front {
    /// Make sure the window is still in the foreground before a keystroke burst: enigo injects into
    /// whatever is foregrounded, so a focus change between steps would send the keystrokes to
    /// another window. Launch mode reclaims the foreground once before giving up; attach mode just
    /// stops. Attach mode does not check that the window it started with is the browser (see
    /// [`ScreenOptions::browser`]).
    pub fn ensure(self) -> Result<()> {
        super::hands::check()?;
        if is_foreground(self.hwnd) {
            return Ok(());
        }
        if self.reclaim {
            bring_to_foreground(self.hwnd);
            std::thread::sleep(POLL);
            if is_foreground(self.hwnd) {
                return Ok(());
            }
        }
        bail!(
            "the browser window is no longer in the foreground, so ssoxy stopped rather than send \
             keystrokes to another window"
        );
    }
}

/// Window `hwnd`'s title, or `None` if it has none. Chrome titles its window with the tab's title
/// plus the browser name (`view-source:<host/path> - Google Chrome`), which is what
/// [`title_shows`] reads. For another process's window this returns the stored caption without
/// sending it a message, so a busy browser cannot block the poll.
fn window_title(hwnd: HWND) -> Option<String> {
    // SAFETY: both calls only read the caption; a stale handle yields 0.
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    let mut buf = vec![0u16; usize::try_from(len).ok()? + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let copied = usize::try_from(copied).ok().filter(|&n| n > 0)?;
    Some(String::from_utf16_lossy(&buf[..copied]))
}

/// Poll window `hwnd`'s title until it shows a view-source page and holds steady across two reads,
/// or time runs out. Returns the last such title seen, so a timed-out poll still lets the caller
/// judge where the browser ended up. Any view-source page counts, including one on another host, so
/// a redirect to a login page settles and reads as logged out instead of timing out.
fn wait_for_stable_title(target: &Url, hwnd: HWND, deadline: Instant) -> Option<String> {
    let mut prev: Option<String> = None;
    loop {
        let shown = window_title(hwnd).filter(|t| title_shows(target, t).is_some());
        if let Some(title) = shown {
            if prev.as_deref() == Some(title.as_str()) {
                return Some(title);
            }
            prev = Some(title);
        }
        if Instant::now() >= deadline {
            return prev;
        }
        std::thread::sleep(POLL);
    }
}

/// Under load history listed a copy 1.7 s late, and a later one gets no warning (ADR 0007).
const HISTORY_WAIT: Duration = Duration::from_secs(2);

/// Delete the clipboard history (Win+V) entries that hold one of `texts`, the browser's copies ssoxy
/// read, and that history added at or after `since`, so an identical entry of the user's own is
/// never touched; `what` names them in the warning. The browser writes those copies, and Chrome marks only
/// password and incognito copies as excluded from history (`ScopedClipboardWriter::MarkAsConfidential`,
/// `MarkAsOffTheRecord`), so with history on Windows may record them, and clearing the clipboard
/// leaves the history entry. History reads the clipboard a moment after it changes (ADR 0007 has
/// the timing), so a copy ssoxy clears at once often never reaches history. This looks again until
/// each copy has had its entry deleted, identical copies counted one by one, or [`HISTORY_WAIT`]
/// is up; a copy history lists only after that stays without a warning. With history off it
/// returns at once. A warning on stderr is left for what may really remain ([`sweep`]), a failed
/// listing, or no answer. It is not an error: the clipboard is already cleared, and this only
/// shortens what history keeps.
pub fn forget_in_history(texts: &[String], since: std::time::SystemTime, what: &str) {
    if texts.is_empty() {
        return;
    }
    let pending = texts.to_vec();
    let (done, outcome) = std::sync::mpsc::channel();
    // WinRT's Clipboard refuses a multithreaded apartment (measured: 0x8000001D, "Activating a
    // single-threaded class from MTA is not supported"), and UI Automation makes the caller's
    // thread one, so this runs on a thread of its own. A WinRT call that never returns must not hold
    // ssoxy up, so the answer is awaited with a timeout and a stuck thread is left behind.
    std::thread::spawn(move || {
        let _ = done.send(delete_from_history(pending, since));
    });
    let problem = match outcome.recv_timeout(HISTORY_WAIT + Duration::from_secs(3)) {
        Ok(Ok(0)) => return,
        Ok(Ok(1)) => "1 entry added to it during the run was left in place: ssoxy could not \
                      check or delete it"
            .to_owned(),
        Ok(Ok(left)) => format!(
            "{left} entries added to it during the run were left in place: ssoxy could not check \
             or delete them"
        ),
        Ok(Err(e)) => e.message().to_string(),
        Err(_) => "clipboard history did not answer".to_owned(),
    };
    ssoxy_core::eprintln!(
        "ssoxy: warning: Windows clipboard history (Win+V) may still hold {what} ({problem}); \
         delete it there by hand"
    );
}

/// Delete the history entries holding one of `texts`. Returns how many entries added since `since`
/// may still hold a copy ([`sweep`]); 0 also when history is off.
fn delete_from_history(
    texts: Vec<String>,
    since: std::time::SystemTime,
) -> windows::core::Result<usize> {
    use windows::ApplicationModel::DataTransfer::{Clipboard, ClipboardHistoryItemsResultStatus};
    use windows::Foundation::{DateTime, TimeSpan};
    sta()?;
    // A second early: history stamps an entry when it records the copy, which can be a moment
    // before ssoxy's clock reading.
    let since = DateTime::try_from(since).map_or(DateTime::MIN, |t| {
        t.saturating_sub(TimeSpan::from_seconds(1))
    });
    let deadline = Instant::now() + HISTORY_WAIT;
    let mut deleted = Vec::new();
    loop {
        let history = Clipboard::GetHistoryItemsAsync()?.join()?;
        match history.Status()? {
            ClipboardHistoryItemsResultStatus::Success => {}
            ClipboardHistoryItemsResultStatus::ClipboardHistoryDisabled => return Ok(0),
            other => {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_ACCESSDENIED,
                    format!("listing it answered {other:?}"),
                ));
            }
        }
        let added = history.Items()?.into_iter().filter_map(|item| {
            if item.Timestamp().is_ok_and(|t| t < since) {
                return None;
            }
            let text = item.Content().and_then(|c| c.GetTextAsync()?.join());
            Some((text.ok().map(|t| t.to_string_lossy()), item))
        });
        let left = sweep(
            &texts,
            added,
            |item| Clipboard::DeleteItemFromHistory(&item),
            &mut deleted,
        )?;
        if all_deleted(&texts, &deleted) || Instant::now() >= deadline {
            return Ok(left);
        }
        std::thread::sleep(POLL);
    }
}

/// One pass over the history entries added since the copying began, each with its text if it
/// could be read: delete every entry holding one of `texts`, adding its text to `deleted`, and
/// count the entries that may still hold a copy. Those are an entry that would not delete, and one
/// whose text cannot be read or is none of `texts`, since it may be a copy ssoxy never read (one
/// a slow browser wrote after the read); such an entry is never deleted. A copy history has not
/// listed is not counted: usually it was cleared before history read it.
fn sweep<T>(
    texts: &[String],
    added: impl IntoIterator<Item = (Option<String>, T)>,
    mut delete: impl FnMut(T) -> windows::core::Result<bool>,
    deleted: &mut Vec<String>,
) -> windows::core::Result<usize> {
    let mut left = 0;
    for (text, entry) in added {
        match text.filter(|t| texts.contains(t)) {
            Some(text) if delete(entry)? => deleted.push(text),
            _ => left += 1,
        }
    }
    Ok(left)
}

/// Whether each copy in `texts` has had an entry deleted, identical copies counted one by one, so
/// the second of two identical copies is still looked for after the first is deleted.
fn all_deleted(texts: &[String], deleted: &[String]) -> bool {
    let count = |of: &[String], text: &String| of.iter().filter(|t| *t == text).count();
    texts.iter().all(|t| count(texts, t) <= count(deleted, t))
}

/// Whether Windows uploads every copy to the cloud clipboard ([`uploads_every_copy`]). Sync is on
/// when WinRT's `Clipboard.IsRoamingEnabled` says so, which also covers the machine policy; if that
/// call fails, the user's `EnableCloudClipboard` setting decides.
pub fn cloud_clipboard_uploads_copies() -> bool {
    use windows::ApplicationModel::DataTransfer::Clipboard;
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(sta().and_then(|()| Clipboard::IsRoamingEnabled()));
    });
    let key = windows::core::w!(r"Software\Microsoft\Clipboard");
    let roaming = answer
        .recv_timeout(Duration::from_secs(5))
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| user_dword(key, windows::core::w!("EnableCloudClipboard")) == Some(1));
    uploads_every_copy(
        roaming,
        user_dword(key, windows::core::w!("CloudClipboardAutomaticUpload")),
    )
}

/// Make this thread a single-threaded apartment, which WinRT's `Clipboard` needs.
fn sta() -> windows::core::Result<()> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    // SAFETY: called once on a fresh thread, which is never uninitialized before it exits.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()
}

/// A DWORD under `HKEY_CURRENT_USER`, or `None` when it is not there.
fn user_dword(key: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `data` and `size` outlive the call and match RRF_RT_REG_DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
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

/// First existing executable for `kind` among its standard install locations.
// Ignores SSOXY_BROWSER_PATH like the other screen backends, which match the browser by name.
pub fn browser_exe(kind: BrowserKind) -> Result<PathBuf> {
    ssoxy_core::browser::installed(kind).with_context(|| {
        format!(
            "could not find {} in its standard install locations; the screen method's launch \
                 mode needs it on disk",
            kind.name()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_that_quits_without_a_window_is_reported_at_once() {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        let mut quits =
            std::process::Command::new(std::env::var("ComSpec").expect("ComSpec is set"))
                .args(["/d", "/c", "exit 0"])
                .stdin(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn()
                .expect("start cmd");
        // Gone before the wait starts, as a quick hand-off is after the callers' 1.5 s sleep.
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let cmd = std::path::PathBuf::from(std::env::var("ComSpec").expect("ComSpec is set"));
        let err = focus_launched_window(&mut quits, &cmd, "example.com", 30)
            .expect_err("no window to drive")
            .to_string();
        assert!(started.elapsed() < Duration::from_secs(10), "{err}");
        assert!(err.contains("exited (exit code: 0)"), "{err}");
        assert!(err.contains("it had no window"), "{err}");
        assert!(err.contains("other cmd.exe processes' windows: ["), "{err}");
        assert!(err.contains("new_cmd.exe beside it: no"), "{err}");
    }

    /// [`sweep`] over entries given as (text, whether deleting it works): what it leaves, the texts
    /// it deleted, and the entries (by index) it asked to delete.
    fn sweep_of(
        texts: &[&str],
        added: &[(Option<&str>, bool)],
    ) -> (usize, Vec<String>, Vec<usize>) {
        let texts: Vec<String> = texts.iter().map(|t| (*t).to_owned()).collect();
        let mut deleted = Vec::new();
        let mut asked = Vec::new();
        let entries = added
            .iter()
            .enumerate()
            .map(|(i, (t, works))| (t.map(str::to_owned), (i, *works)));
        let delete = |(i, works)| {
            asked.push(i);
            Ok(works)
        };
        let left = sweep(&texts, entries, delete, &mut deleted).unwrap();
        (left, deleted, asked)
    }

    #[test]
    fn a_copy_history_never_listed_is_not_left_behind() {
        assert_eq!(sweep_of(&["url"], &[]), (0, vec![], vec![]));
    }

    #[test]
    fn a_listed_copy_is_deleted() {
        assert_eq!(
            sweep_of(&["url"], &[(Some("url"), true)]),
            (0, vec!["url".into()], vec![0])
        );
    }

    #[test]
    fn a_listed_copy_that_would_not_delete_is_left_behind() {
        assert_eq!(
            sweep_of(&["url"], &[(Some("url"), false)]),
            (1, vec![], vec![0])
        );
    }

    #[test]
    fn identical_copies_count_once_per_entry() {
        // Two entries of one body (a retried copy): one failed delete stays counted.
        let added = [(Some("body"), true), (Some("body"), false)];
        assert_eq!(
            sweep_of(&["body", "body"], &added),
            (1, vec!["body".into()], vec![0, 1])
        );
        assert_eq!(
            sweep_of(&["body", "body"], &[(Some("body"), false)]),
            (1, vec![], vec![0])
        );
    }

    #[test]
    fn an_entry_it_cannot_read_or_match_is_left_and_never_deleted() {
        let added = [(None, true), (Some("url "), true), (Some("url"), true)];
        assert_eq!(sweep_of(&["url"], &added), (2, vec!["url".into()], vec![2]));
    }

    #[test]
    fn it_looks_for_each_identical_copy() {
        let texts = ["body".to_owned(), "body".to_owned()];
        assert!(!all_deleted(&texts, &["body".to_owned()]));
        assert!(all_deleted(&texts, &["body".to_owned(), "body".to_owned()]));
        assert!(!all_deleted(&["url".to_owned()], &[]));
    }
}
