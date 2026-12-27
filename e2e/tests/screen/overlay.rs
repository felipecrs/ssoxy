//! The overlay's window on a real desktop (ADR 0057). The only place it may open: the Windows VM, the
//! macOS runner and the Wayland containers, where nobody sits at the screen. The test is ssoxy's
//! stand-in: it connects with the real client, which starts the real `ssoxy overlay`, shows a card for
//! each phase, and looks at what the desktop says about the window without a human:
//!
//! - the window exists, with the card's width, and the platform's own flags that make it topmost and
//!   keep it out of the taskbar;
//! - showing it did not move the keyboard focus;
//! - a click on its button, sent as the OS's own synthetic input, comes back as a `click`;
//! - **Allow** takes such a click only once its card has stood for a second;
//! - a finished card leaves, and the overlay ends after it has been idle.
//!
//! What a platform could not check, it says in the output as `NOT ASSERTED: ...`; the pull request
//! lists them. Nothing here compares pixels with the golden images: those run in the normal suite
//! (`crates/overlay/tests/golden.rs`), and a screenshot of a layered window is no assertion a desktop
//! with a wallpaper can make exactly.
use super::{SCREEN_LOCK, require_harness};
use ssoxy_overlay::{ButtonKind, Card, Phase, client::Client, ipc, protocol::FromOverlay};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

/// The width of the card's window at 100%, in pixels ([`ssoxy_overlay`]'s `WINDOW_W`).
const WINDOW_W: f64 = 380.0;
/// Where the card's "Open sign-in page" button is, from the window's top left at 100%
/// (`crates/overlay/tests/interaction.rs`).
const OPEN: (f64, f64) = (130.0, 97.0);
/// Where "Allow" is, as [`OPEN`], on a card for `grafana.example.com` (the same test file).
const ALLOW: (f64, f64) = (92.0, 127.0);
/// How long **Allow** ignores a press after its card appears or moves (`ARM` in
/// `crates/overlay/src/render.rs`).
const ARM: Duration = Duration::from_secs(1);

/// Where xtask put the `ssoxy` binary under test.
fn bin() -> PathBuf {
    std::env::var_os("SSOXY_BIN")
        .map(PathBuf::from)
        .expect("SSOXY_BIN is not set; run the e2e via `mise run e2e`")
}

/// What the desktop says about the overlay's window.
#[derive(Debug)]
struct Seen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Seen {
    /// Where a point of the card is on the screen; the window's width says the scale.
    fn point(&self, (x, y): (f64, f64)) -> (i32, i32) {
        let s = f64::from(self.width) / WINDOW_W;
        (self.x + (x * s) as i32, self.y + (y * s) as i32)
    }
}

/// Said straight to stderr, which the test harness does not capture, so that a passing run still
/// shows in the job's log what it asserted and what it could not.
fn say(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "overlay e2e: {line}");
}

fn say_not_asserted(what: &str) {
    say(&format!("NOT ASSERTED: {what}"));
}

/// Whether no overlay holds the endpoint: binding it works. Not a connection to the overlay.
fn endpoint_is_free() -> bool {
    match ipc::Listener::bind() {
        Ok(listener) => {
            // Taken away again, so that the next overlay finds it as it was.
            let _cleanup = listener.cleanup();
            true
        }
        Err(_) => false,
    }
}

/// Polls `f` for up to `within`.
fn until<T>(within: Duration, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + within;
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The next click the overlay reports within `within`, passing over its other reports.
fn next_click(rx: &mpsc::Receiver<FromOverlay>, within: Duration) -> Option<(String, ButtonKind)> {
    let end = Instant::now() + within;
    while let Ok(event) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if let FromOverlay::Click { id, button } = event {
            return Some((id, button));
        }
    }
    None
}

/// Presses at `at` at once and again after [`ARM`]: only the second press may come back, as Allow on
/// the card `id`, shown at `shown`. False when this platform could not check it.
fn only_a_late_press_allows(
    rx: &mpsc::Receiver<FromOverlay>,
    shown: Instant,
    at: (i32, i32),
    id: &str,
) -> bool {
    if let Err(why) = platform::click(at) {
        say_not_asserted(&format!("could not send a click: {why}"));
        return false;
    }
    // A runner that stalled may have sent the first press after the second was up.
    let in_time = shown.elapsed() < ARM;
    say(&format!(
        "DBG pressed {id} at {at:?}; focus {}",
        platform::focus()
    ));
    let early = next_click(rx, Duration::from_millis(500));
    assert!(
        early.is_none() || !in_time,
        "Allow took a press in its card's first second: {early:?}"
    );
    std::thread::sleep(ARM);
    if let Err(why) = platform::click(at) {
        say_not_asserted(&format!("could not send a click: {why}"));
        return false;
    }
    match next_click(rx, Duration::from_secs(5)) {
        None if platform::click_is_soft() => {
            say_not_asserted("Allow: a click sent as synthetic input did not come back");
            false
        }
        late => {
            assert_eq!(late, Some((id.to_owned(), ButtonKind::Allow)));
            if !in_time {
                say_not_asserted("Allow: the first press took over a second to send");
            }
            in_time
        }
    }
}

/// **Allow** (ADR 0095), on a card that has just appeared, and again once a second card has resized
/// the window under a still mouse.
fn allow_waits_a_second(client: &Client, rx: &mpsc::Receiver<FromOverlay>) {
    let card = |id| Card::new(id, "grafana.example.com", "Chrome", Phase::NotInAllow);
    let shown = Instant::now();
    assert!(client.show(&card("a")));
    let seen = until(Duration::from_secs(15), "the Allow card", platform::window);
    let at = seen.point(ALLOW);
    if !only_a_late_press_allows(rx, shown, at, "a") {
        return;
    }
    say("asserted: Allow ignored a press right after its card appeared, and took a later one");

    // The second card joins below. Windows and X11 hold the window by its bottom corner, so the new
    // card's Allow takes the first one's place. macOS holds the top, so the first card stays under
    // the pointer, and arms again.
    let under_pointer = if cfg!(target_os = "macos") { "a" } else { "b" };
    let shown = Instant::now();
    assert!(client.show(&card("b")));
    // For the overlay to draw it before the press.
    std::thread::sleep(Duration::from_millis(200));
    if !only_a_late_press_allows(rx, shown, at, under_pointer) {
        return;
    }
    assert!(
        platform::window().is_some_and(|w| w.height > seen.height),
        "the second card did not resize the window"
    );
    say("asserted: Allow did the same after a second card resized the window under a still mouse");
}

#[test]
fn the_overlay_card_is_a_topmost_window_that_takes_no_focus_and_hears_a_click() {
    if !require_harness() {
        return;
    }
    let _screen = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !platform::prepare() {
        return;
    }
    // The question production asks before it shows a card, from a thread that is not the main one
    // (ssoxy asks it from the threads of its own work): a desktop is there, so the answer is yes.
    assert!(
        std::thread::spawn(ssoxy_overlay::window::display_available)
            .join()
            .unwrap(),
        "the overlay finds the desktop from a worker thread"
    );
    say("asserted: display_available is true from a worker thread");
    let focus_before = platform::focus();
    let (tx, rx) = mpsc::channel();
    let client = Client::connect(
        &bin(),
        Arc::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .expect("connect to the overlay, starting `ssoxy overlay` if none runs");
    let card = |phase| Card::new("signin-app.test", "app.test", "Chrome", phase);

    assert!(client.show(&card(Phase::Renewing)));
    let seen = until(
        Duration::from_secs(15),
        "the overlay's window",
        platform::window,
    );
    // The width the desktop's own scale setting gives the card, asked of the desktop and not got
    // back from the window being measured.
    let expected = WINDOW_W * platform::desktop_scale();
    assert!(
        (expected - f64::from(seen.width)).abs() <= 2.0,
        "the window is as wide as the card at this desktop's scale ({expected}): {seen:?}"
    );
    assert!(seen.height > 60, "{seen:?}");
    assert_eq!(
        platform::focus(),
        focus_before,
        "showing the card moved the focus"
    );
    platform::assert_not_activated();
    say(&format!(
        "asserted: the window {seen:?} has the card's width, and showing it moved no focus"
    ));

    // Each phase replaces the last one on the same window.
    for phase in [
        Phase::WaitingSignIn,
        Phase::NoCookie {
            looked_for: "cookies of app.test in Chrome".into(),
        },
        Phase::NeedsYou {
            reason: "A captcha is in the way.".into(),
        },
        Phase::AllowInExtension,
        Phase::TimedOut,
        Phase::Failed {
            why: "The browser has to be closed first.".into(),
        },
        Phase::WaitingSignIn,
    ] {
        assert!(client.show(&card(phase.clone())));
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            platform::window().is_some(),
            "the window went away on {phase:?}"
        );
    }
    assert_eq!(platform::focus(), focus_before, "a phase moved the focus");
    say("asserted: eight phases on one window, no focus change");

    // A click on "Open sign-in page", sent as the OS's own input, comes back as a click.
    std::thread::sleep(Duration::from_millis(800));
    let seen = until(Duration::from_secs(5), "the window", platform::window);
    match platform::click(seen.point(OPEN)) {
        Ok(()) => match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(FromOverlay::Click { id, button }) => {
                assert_eq!(
                    (id.as_str(), button),
                    ("signin-app.test", ButtonKind::OpenSignIn)
                );
                say("asserted: a synthetic click came back as open_sign_in");
            }
            other if platform::click_is_soft() => say_not_asserted(&format!(
                "a click sent as synthetic input did not come back ({other:?}): this compositor may not deliver it"
            )),
            other => panic!("expected a click, got {other:?}"),
        },
        Err(why) => say_not_asserted(&format!("could not send a click: {why}")),
    }

    // A finished card turns green and leaves by itself.
    assert!(client.show(&card(Phase::Done {
        note: "Cookies found. Carrying on.".into()
    })));
    until(
        Duration::from_secs(10),
        "the finished card to leave",
        || platform::window().is_none().then_some(()),
    );
    say("asserted: the finished card left");

    allow_waits_a_second(&client, &rx);

    // The overlay quits ten seconds after its last card and connection. Asking whether it is still
    // there must not be a connection, which would keep it up: binding the endpoint is not one, and
    // only succeeds when no overlay holds it.
    drop(client);
    let end = Instant::now() + Duration::from_secs(40);
    while !endpoint_is_free() {
        if Instant::now() > end {
            // What is left running, for whoever reads the log.
            #[cfg(unix)]
            if let Ok(ps) = std::process::Command::new("ps")
                .args(["-axo", "pid,ppid,etime,stat,command"])
                .output()
            {
                for line in String::from_utf8_lossy(&ps.stdout).lines() {
                    if line.contains("ssoxy") {
                        say(&format!("still running: {line}"));
                    }
                    // What the overlay is doing: the stacks of its threads for one second.
                    if let Some(pid) = line
                        .split_whitespace()
                        .next()
                        .filter(|_| line.ends_with("ssoxy overlay"))
                    {
                        let sample = std::process::Command::new("sample")
                            .args([pid, "1"])
                            .output();
                        if let Ok(out) = sample {
                            for l in String::from_utf8_lossy(&out.stdout).lines().take(80) {
                                say(&format!("sample: {l}"));
                            }
                        }
                    }
                }
            }
            panic!("waited 40s for the overlay to exit when idle");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    say("asserted: the overlay exited when idle");
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows::{
        Win32::{
            Foundation::{HWND, RECT},
            UI::{
                HiDpi::GetDpiForSystem,
                Input::KeyboardAndMouse::{
                    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
                    MOUSEINPUT, SendInput,
                },
                WindowsAndMessaging::{
                    FindWindowW, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW,
                    GetWindowRect, IsWindowVisible, SetCursorPos, WS_EX_APPWINDOW, WS_EX_LAYERED,
                    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                },
            },
        },
        core::w,
    };

    pub fn prepare() -> bool {
        true
    }

    /// The system DPI over 96, which is what this process (and so the window rectangle it reads) is
    /// scaled by.
    pub fn desktop_scale() -> f64 {
        // SAFETY: a plain query.
        f64::from(unsafe { GetDpiForSystem() }) / 96.0
    }

    fn hwnd() -> Option<HWND> {
        // SAFETY: both names are static NUL-terminated strings.
        let hwnd = unsafe { FindWindowW(w!("ssoxy-overlay"), w!("ssoxy overlay")) }.ok()?;
        // SAFETY: a window handle just found.
        unsafe { IsWindowVisible(hwnd) }.as_bool().then_some(hwnd)
    }

    pub fn window() -> Option<Seen> {
        let hwnd = hwnd()?;
        let mut r = RECT::default();
        // SAFETY: the handle is valid for the call and `r` is a RECT.
        unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
        // SAFETY: as above.
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        assert!(ex & WS_EX_TOPMOST.0 != 0, "the window is topmost: {ex:#x}");
        assert!(ex & WS_EX_LAYERED.0 != 0, "the window is layered: {ex:#x}");
        assert!(
            ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0,
            "the window has no taskbar button: {ex:#x}"
        );
        let mut class = [0u16; 64];
        // SAFETY: as above.
        let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
        assert_eq!(String::from_utf16_lossy(&class[..n]), "ssoxy-overlay");
        Some(Seen {
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
        })
    }

    pub fn focus() -> String {
        // SAFETY: no arguments.
        format!("{:?}", unsafe { GetForegroundWindow() }.0)
    }

    /// The card was shown without activating it: it is not the foreground window.
    pub fn assert_not_activated() {
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() };
        assert_ne!(Some(front), hwnd(), "the card is the foreground window");
    }

    pub fn click_is_soft() -> bool {
        false
    }

    pub fn click(at: (i32, i32)) -> Result<(), String> {
        // SAFETY: plain input calls with well-formed INPUTs sized as SendInput expects.
        unsafe {
            SetCursorPos(at.0, at.1).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(150));
            for flag in [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP] {
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: flag,
                            ..Default::default()
                        },
                    },
                };
                if SendInput(&[input], size_of::<INPUT>() as i32) != 1 {
                    return Err("SendInput refused".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use x11rb::{
        connection::Connection,
        protocol::{
            xproto::{AtomEnum, ConnectionExt as _, MapState},
            xtest::ConnectionExt as _,
        },
    };

    /// The sessions of the Wayland containers export `WAYLAND_DISPLAY` and no `DISPLAY` or
    /// `XAUTHORITY`: the overlay draws through XWayland, as it does on a real GNOME or KDE session,
    /// where both are set. The first X server is `:0`, and its authority file is in the runtime
    /// directory (`.mutter-Xwaylandauth.*` for GNOME, `xauth_*` for KDE).
    pub fn prepare() -> bool {
        // SAFETY: this test holds SCREEN_LOCK and has started no thread of its own yet; the
        // environment is read by the overlay it starts, which inherits it.
        unsafe {
            if std::env::var_os("DISPLAY").is_none() {
                if !std::path::Path::new("/tmp/.X11-unix/X0").exists() {
                    // The Linux e2e runs only in the desktop containers, which have XWayland: a
                    // session without it is a broken image, and passing quietly would hide it.
                    panic!("this session has no X server (XWayland) to draw the overlay on");
                }
                std::env::set_var("DISPLAY", ":0");
            }
            if std::env::var_os("XAUTHORITY").is_none()
                && let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
                && let Ok(entries) = std::fs::read_dir(dir)
            {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(".mutter-Xwaylandauth.") || name.starts_with("xauth_") {
                        std::env::set_var("XAUTHORITY", entry.path());
                    }
                }
            }
        }
        true
    }

    fn atom(c: &impl Connection, name: &str) -> u32 {
        c.intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    /// `Xft.dpi` over 96 from the X server's resource database, as the desktop sets it (1 when it
    /// sets none), within the 1 to 4 the overlay draws at.
    pub fn desktop_scale() -> f64 {
        let (c, n) = x11rb::connect(None).expect("the X server");
        let root = c.setup().roots[n].root;
        let reply = c
            .get_property(
                false,
                root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                16384,
            )
            .ok()
            .and_then(|r| r.reply().ok());
        let text = reply.map(|r| String::from_utf8_lossy(&r.value).into_owned());
        text.as_deref()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("Xft.dpi:")))
            .and_then(|d| d.trim().parse::<f64>().ok())
            .map_or(1.0, |dpi| (dpi / 96.0).clamp(1.0, 4.0))
    }

    pub fn window() -> Option<Seen> {
        let (c, n) = x11rb::connect(None).ok()?;
        let root = c.setup().roots[n].root;
        for w in c.query_tree(root).ok()?.reply().ok()?.children {
            let name = c
                .get_property(false, w, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 32)
                .ok()?
                .reply()
                .ok()?
                .value;
            if name != b"ssoxy overlay" {
                continue;
            }
            let attrs = c.get_window_attributes(w).ok()?.reply().ok()?;
            if attrs.map_state != MapState::VIEWABLE {
                return None;
            }
            let geometry = c.get_geometry(w).ok()?.reply().ok()?;
            assert_eq!(geometry.depth, 32, "an ARGB window");
            assert!(attrs.override_redirect, "no window manager places it");
            let state = c
                .get_property(false, w, atom(&c, "_NET_WM_STATE"), AtomEnum::ATOM, 0, 16)
                .ok()?
                .reply()
                .ok()?;
            let above = atom(&c, "_NET_WM_STATE_ABOVE");
            // Mutter rewrites `_NET_WM_STATE` of the windows it composites, override-redirect ones
            // included, which drops the hint; such a window is above the others by being
            // override-redirect, so this is what the window set, and not an assertion on every desktop.
            if !state.value32().is_some_and(|mut s| s.any(|a| a == above)) {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    say_not_asserted("_NET_WM_STATE_ABOVE is not on the window: the compositor owns that property")
                });
            }
            let kind = c
                .get_property(
                    false,
                    w,
                    atom(&c, "_NET_WM_WINDOW_TYPE"),
                    AtomEnum::ATOM,
                    0,
                    4,
                )
                .ok()?
                .reply()
                .ok()?;
            let notification = atom(&c, "_NET_WM_WINDOW_TYPE_NOTIFICATION");
            assert!(
                kind.value32()
                    .is_some_and(|mut s| s.any(|a| a == notification)),
                "it is typed as a notification"
            );
            return Some(Seen {
                x: i32::from(geometry.x),
                y: i32::from(geometry.y),
                width: i32::from(geometry.width),
                height: i32::from(geometry.height),
            });
        }
        None
    }

    pub fn focus() -> String {
        let Ok((c, _)) = x11rb::connect(None) else {
            return String::new();
        };
        format!("{:?}", c.get_input_focus().unwrap().reply().unwrap().focus)
    }

    /// An override-redirect window is never given the focus by a window manager, so no focus check
    /// beyond [`focus`] is needed.
    pub fn assert_not_activated() {}

    /// XTEST through XWayland reaches an XWayland window on some compositors and not on others.
    pub fn click_is_soft() -> bool {
        true
    }

    pub fn click(at: (i32, i32)) -> Result<(), String> {
        // One connection for every click. An XWayland that hands XTEST to the compositor (KDE's)
        // stops emulating when the client disconnects, and a release sent just before that arrived
        // a second late, which is no click.
        static X: std::sync::OnceLock<Option<(x11rb::rust_connection::RustConnection, usize)>> =
            std::sync::OnceLock::new();
        let (c, n) = X
            .get_or_init(|| x11rb::connect(None).ok())
            .as_ref()
            .ok_or("could not connect to the X server")?;
        let root = c.setup().roots[*n].root;
        let fake = |kind: u8, detail: u8| {
            c.xtest_fake_input(kind, detail, 0, root, at.0 as i16, at.1 as i16, 0)
                .map_err(|e| e.to_string())
        };
        // MotionNotify, ButtonPress, ButtonRelease.
        fake(6, 0)?;
        c.flush().map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(150));
        fake(4, 1)?;
        c.flush().map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(100));
        fake(5, 1)?;
        c.flush().map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::process::Command;

    pub fn prepare() -> bool {
        true
    }

    /// The window server reports bounds in points, and the card is 380 of them on any display: a
    /// Retina screen draws more pixels into the same window.
    pub fn desktop_scale() -> f64 {
        1.0
    }

    /// The overlay's windows, from the window server: owner, layer, bounds and whether it is on
    /// screen. The window's name needs the Screen Recording permission, which a runner may not
    /// give, so the owner and the layer say which window it is.
    fn windows() -> Vec<serde_json::Value> {
        const SCRIPT: &str = r#"
            ObjC.import('CoreGraphics');
            const all = ObjC.deepUnwrap(ObjC.castRefToObject(
                $.CGWindowListCopyWindowInfo($.kCGWindowListOptionAll, $.kCGNullWindowID)));
            JSON.stringify(all.filter(w => /ssoxy/i.test(w.kCGWindowOwnerName || '')).map(w => ({
                layer: w.kCGWindowLayer, onscreen: !!w.kCGWindowIsOnscreen, alpha: w.kCGWindowAlpha,
                x: w.kCGWindowBounds.X, y: w.kCGWindowBounds.Y,
                width: w.kCGWindowBounds.Width, height: w.kCGWindowBounds.Height })));
        "#;
        let out = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", SCRIPT])
            .output()
            .expect("run osascript");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("the window list as JSON")
    }

    pub fn window() -> Option<Seen> {
        let w = windows()
            .into_iter()
            .find(|w| w["onscreen"] == true && w["width"].as_f64() > Some(100.0))?;
        // NSStatusWindowLevel: above the other apps' windows, below the screen saver.
        assert_eq!(
            w["layer"], 25,
            "the panel is at the status window level: {w}"
        );
        Some(Seen {
            x: w["x"].as_f64()? as i32,
            y: w["y"].as_f64()? as i32,
            width: w["width"].as_f64()? as i32,
            height: w["height"].as_f64()? as i32,
        })
    }

    /// The app in front, as Launch Services says: a card that took the focus would be it.
    pub fn focus() -> String {
        let run = |args: &[&str]| {
            let out = Command::new("lsappinfo").args(args).output().ok()?;
            String::from_utf8(out.stdout).ok()
        };
        run(&["front"])
            .map(|front| front.trim().to_owned())
            .unwrap_or_default()
    }

    pub fn assert_not_activated() {}

    pub fn click_is_soft() -> bool {
        false
    }

    pub fn click(at: (i32, i32)) -> Result<(), String> {
        use objc2_core_foundation::CGPoint;
        use objc2_core_graphics::{CGEvent, CGEventTapLocation, CGEventType, CGMouseButton};
        let to = CGPoint::new(f64::from(at.0), f64::from(at.1));
        for (kind, pause) in [
            (CGEventType::MouseMoved, 150),
            (CGEventType::LeftMouseDown, 100),
            (CGEventType::LeftMouseUp, 100),
        ] {
            let event = CGEvent::new_mouse_event(None, kind, to, CGMouseButton::Left)
                .ok_or("could not make a mouse event")?;
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            std::thread::sleep(Duration::from_millis(pause));
        }
        Ok(())
    }
}
