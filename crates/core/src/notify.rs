//! Tell the user what they must know while ssoxy runs: that an on-screen method is about to take the
//! keyboard, that it gave it back and what it got, and that they must act (log in, quit the browser,
//! allow DevTools, ...).
//!
//! An MCP host starts ssoxy in the background and usually hides its stderr. So every message is a
//! line on stderr, always, and also a desktop notification unless `--notify` / `SSOXY_NOTIFY` turns
//! them off (`auto`, the default, turns them off when `CI` is set). Only `run` notifies: the other
//! subcommands are diagnostics run from a terminal, which shows their stderr.
//!
//! Each OS shows them its own way:
//!
//! - Windows: a toast, through WinRT's `ToastNotificationManager`. The shell shows toasts only for an
//!   AppUserModelID it knows, and an unpackaged program has none, so ssoxy registers one under
//!   `HKCU\Software\Classes\AppUserModelId`, the key the Windows App SDK writes for unpackaged apps.
//! - macOS: AppleScript's `display notification`, run through `osascript`. The modern
//!   `UNUserNotificationCenter` needs an app bundle and ssoxy is a bare binary.
//! - Linux and the BSDs: the `org.freedesktop.Notifications` service on the session D-Bus.
//!
//! See docs/adr/0008-notifications.md.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Whether ssoxy shows desktop notifications.
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Notify {
    /// On, except when the `CI` environment variable is set.
    Auto,
    // The usual spellings of a switch, since an unknown value stops ssoxy before it can say why
    // anywhere but stderr, which an MCP host hides.
    #[value(aliases = ["on", "true", "1"])]
    Always,
    #[value(aliases = ["off", "false", "0"])]
    Never,
}

/// How long a heads-up gives the user to let go of the keyboard and mouse, counted from when it is on
/// screen. Windows shows a notification for 5 seconds by default, so the heads-up has usually left
/// the screen before ssoxy starts typing, and cannot catch a click meant for the browser.
pub const COUNTDOWN: Duration = Duration::from_secs(5);

/// The longest [`flush`] waits for notifications still going out when ssoxy exits. zbus sets no
/// timeout on a D-Bus call, so a stuck notification daemon would otherwise hold the exit forever.
pub const FLUSH: Duration = Duration::from_secs(5);

#[cfg(not(test))]
static ON: AtomicBool = AtomicBool::new(false);
// Per thread in tests: the crate's other tests start runs, which turn notifications off for the
// whole process, while the tests below check what a heads-up shows.
#[cfg(test)]
thread_local! {
    static ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static WARNED: AtomicBool = AtomicBool::new(false);
/// The threads showing notifications, so [`flush`] can wait for them before the process exits.
static SENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());
/// A report waiting for its moment (see [`hold`]), as (status, message).
static HELD: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Turn desktop notifications on or off for this process. Core's run entry points call it, and a
/// method that can fail before reaching them calls it first, so that failure is shown too.
pub fn init(mode: Notify) {
    let on = enabled(mode, std::env::var_os("CI").is_some());
    #[cfg(not(test))]
    ON.store(on, Ordering::Relaxed);
    #[cfg(test)]
    ON.set(on);
}

fn on() -> bool {
    #[cfg(not(test))]
    return ON.load(Ordering::Relaxed);
    #[cfg(test)]
    return ON.get();
}

fn enabled(mode: Notify, ci: bool) -> bool {
    match mode {
        Notify::Always => true,
        Notify::Never => false,
        Notify::Auto => !ci,
    }
}

/// Whether desktop notifications are on, so that a line ssoxy tells the user reaches their
/// desktop. `--notify never` and `CI` turn them off.
pub fn is_on() -> bool {
    on()
}

/// Print `msg` to stderr and, when notifications are on, show it on the desktop under a title made of
/// the program's name and `status`, such as `ssoxy is done`.
pub fn tell(status: &str, msg: &str) {
    eprintln!("ssoxy: {msg}");
    desktop(status, msg);
}

/// Warn that ssoxy is about to take the keyboard, then, once the warning is on the desktop, wait
/// [`COUNTDOWN`] so the user can let go. Blocking. With notifications off, or when the warning could
/// not be shown, it does not wait: stderr has the line and nobody saw a countdown.
pub fn heads_up(msg: &str) {
    eprintln!("ssoxy: {msg}");
    let status = format!("takes the keyboard in {} seconds", COUNTDOWN.as_secs());
    // A rendezvous channel: the warning is handed over only while this waits for it. Once this has
    // given up, the hand-over fails and the thread takes the late warning down itself, so it never
    // appears in the middle of the takeover.
    let (shown_to, shown) = mpsc::sync_channel(0);
    if send(&status, msg, Some(shown_to))
        && let Ok(Some(shown)) = shown.recv_timeout(COUNTDOWN)
    {
        std::thread::sleep(COUNTDOWN);
        // Its job is done, so take it down before the keyboard is taken: it then covers nothing
        // during the takeover, and on Windows it cannot be the window the shell focuses when the
        // browser window ssoxy drove closes, a focus ssoxy cannot take back to bring a browser window
        // forward. On a thread of its own: zbus sets no timeout on the D-Bus call.
        std::thread::spawn(move || shown.hide());
    }
}

/// Show `msg` on the desktop only, when notifications are on. It goes out on a thread of its own, so
/// a slow or missing notification service never holds up the caller; [`flush`] waits for it.
pub fn desktop(status: &str, msg: &str) {
    send(status, msg, None);
}

/// Keep a report to show later: when the method calls [`release`], or at exit through [`flush`],
/// whichever comes first. It replaces a report already held. For a summary that waits for a run of
/// work to settle, which the process may end before.
pub fn hold(status: &str, msg: String) {
    *lock(&HELD) = Some((status.to_owned(), msg));
}

/// Show the held report now, if one is held (see [`hold`]).
pub fn release() {
    let held = lock(&HELD).take();
    if let Some((status, msg)) = held {
        tell(&status, &msg);
    }
}

/// Before the process exits: show the held report, then give the notifications still going out up
/// to [`FLUSH`] to reach the desktop, since exiting would drop them.
pub fn flush() {
    flush_within(FLUSH);
}

fn flush_within(bound: Duration) {
    release();
    let deadline = Instant::now() + bound;
    let sending = std::mem::take(&mut *lock(&SENDING));
    for thread in sending {
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Start showing a notification on a thread of its own, if notifications are on. `shown_to`, when
/// given, gets it once it is on the desktop, or `None` if it could not be shown; a notification it no
/// longer waits for is taken down.
fn send(status: &str, msg: &str, shown_to: Option<mpsc::SyncSender<Option<Shown>>>) -> bool {
    if !on() {
        return false;
    }
    let title = format!("{} {status}", program());
    let body = capitalized(msg);
    let thread = std::thread::spawn(move || {
        let shown = show(&title, &body);
        if let Err(e) = &shown
            // Once: a machine with no notification service would otherwise repeat it every time.
            && !WARNED.swap(true, Ordering::Relaxed)
        {
            eprintln!(
                "ssoxy: could not show a desktop notification ({e:#}); pass --notify never to stop \
                 trying"
            );
        }
        if let Some(to) = shown_to
            && let Err(mpsc::SendError(Some(late))) = to.send(shown.ok())
        {
            late.hide();
        }
    });
    let mut sending = lock(&SENDING);
    sending.retain(|t| !t.is_finished());
    sending.push(thread);
    true
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// An error's message up to its first line break: ssoxy's errors name the fix there and put details
/// (every profile checked, a browser's log) on the lines after, which suit stderr, not a notification.
pub fn first_line(e: &anyhow::Error) -> String {
    format!("{e:#}")
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The running binary's name, such as `ssoxy`.
pub(crate) fn program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "ssoxy".to_owned())
}

/// stderr lines read `ssoxy: lowercase clause`; a notification body reads as a sentence.
pub(crate) fn capitalized(msg: &str) -> String {
    let mut chars = msg.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A notification on the desktop; [`Shown::hide`] takes it down where the OS allows.
struct Shown(Box<dyn FnOnce() + Send>);

impl Shown {
    fn hide(self) {
        (self.0)();
    }
}

/// Put a notification on the desktop. Tests get a fake instead, so no test ever shows one.
#[cfg(not(test))]
fn show(title: &str, body: &str) -> anyhow::Result<Shown> {
    show_on_desktop(title, body)
}

#[cfg(test)]
use tests::fake_show as show;

#[cfg(windows)]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(title: &str, body: &str) -> anyhow::Result<Shown> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    };
    use windows::core::HSTRING;
    // The Windows App SDK registers an unpackaged app for notifications with this key and a
    // DisplayName, the name the toast shows (RegisterAssets in
    // https://github.com/microsoft/WindowsAppSDK/blob/main/dev/AppNotifications/AppNotificationUtility.cpp).
    // Without it the shell drops the toast. Rewritten every time: it is cheap and repairs a deleted key.
    const AUMID: &str = "felipecrs.ssoxy";
    windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{AUMID}"))?
        .set_string("DisplayName", "ssoxy")?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
    // Muted in Settings, the shell takes the toast and shows nothing, so a heads-up must not wait.
    // Until the app's first toast, Setting() fails with "Element not found" (0x80070490, seen in
    // the e2e VM); the app is listed in Settings, and so can be muted, only after that toast.
    if let Ok(setting) = notifier.Setting() {
        anyhow::ensure!(
            setting == NotificationSetting::Enabled,
            "notifications from ssoxy are turned off in Windows Settings"
        );
    }
    // The generic toast template: a bold title line and the body under it. Built as elements, so
    // the text is never parsed as XML.
    let xml = XmlDocument::new()?;
    let binding = xml.CreateElement(&HSTRING::from("binding"))?;
    binding.SetAttribute(&HSTRING::from("template"), &HSTRING::from("ToastGeneric"))?;
    for line in [title, body] {
        let text = xml.CreateElement(&HSTRING::from("text"))?;
        text.SetInnerText(&HSTRING::from(line))?;
        binding.AppendChild(&text)?;
    }
    let visual = xml.CreateElement(&HSTRING::from("visual"))?;
    visual.AppendChild(&binding)?;
    let toast = xml.CreateElement(&HSTRING::from("toast"))?;
    toast.AppendChild(&visual)?;
    xml.AppendChild(&toast)?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    notifier.Show(&toast)?;
    Ok(Shown(Box::new(move || {
        let _ = notifier.Hide(&toast);
    })))
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(title: &str, body: &str) -> anyhow::Result<Shown> {
    use std::process::{Command, Stdio};
    // The text goes in as arguments, never into the script, so no message can break out of it.
    let out = Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
            title,
            body,
        ])
        .stdin(Stdio::null())
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "osascript failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    // osascript leaves nothing to take a banner down with; macOS hides it after about 5 seconds.
    Ok(Shown(Box::new(|| {})))
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg_attr(test, expect(dead_code))]
fn show_on_desktop(title: &str, body: &str) -> anyhow::Result<Shown> {
    let handle = notify_rust::Notification::new()
        .appname("ssoxy")
        .summary(title)
        .body(&escape_markup(body))
        .show()?;
    Ok(Shown(Box::new(move || handle.close())))
}

/// The Desktop Notifications spec lets a server read the body as markup, and notify-rust sends it as
/// it is, so a page title or an error with `<` or `&` in it could be mangled or styled.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use clap::ValueEnum;

    /// The notifications the fake desktop showed, as `title: body`.
    static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// Tests that turn notifications on or wait on the threads run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    /// Stands in for the desktop: records each notification, refuses one whose body says it cannot
    /// be shown, and takes longer than the countdown over one whose body says it is slow.
    pub(super) fn fake_show(title: &str, body: &str) -> anyhow::Result<Shown> {
        anyhow::ensure!(!body.contains("unshowable"), "no notification service");
        if body.contains("slow") {
            std::thread::sleep(COUNTDOWN + Duration::from_millis(300));
        }
        let shown = format!("{title}: {body}");
        lock(&SHOWN).push(shown.clone());
        Ok(Shown(Box::new(move || {
            lock(&SHOWN).push(format!("taken down: {shown}"))
        })))
    }

    /// Runs `f` on this thread with notifications in `mode`, and returns what the fake desktop
    /// showed meanwhile, as `title: body`.
    pub(crate) fn shown_during(mode: Notify, f: impl FnOnce()) -> Vec<String> {
        let _serial = lock(&SERIAL);
        let before = lock(&SHOWN).len();
        init(mode);
        f();
        flush_within(Duration::from_secs(5));
        lock(&SHOWN)[before..].to_vec()
    }

    #[test]
    fn a_heads_up_shown_too_late_is_taken_down() {
        let _serial = lock(&SERIAL);
        init(Notify::Always);
        let start = Instant::now();
        heads_up("a slow warning");
        let waited = start.elapsed();
        assert!(
            waited < COUNTDOWN + Duration::from_secs(1),
            "it gave up after one countdown, not two: {waited:?}"
        );
        flush_within(Duration::from_secs(5));
        let shown = lock(&SHOWN);
        assert!(
            shown
                .iter()
                .any(|n| n.starts_with("taken down: ") && n.ends_with("A slow warning")),
            "{shown:?}"
        );
    }

    #[test]
    fn auto_turns_notifications_off_on_ci_only() {
        assert!(enabled(Notify::Auto, false));
        assert!(!enabled(Notify::Auto, true));
        assert!(enabled(Notify::Always, true));
        assert!(!enabled(Notify::Never, false));
    }

    #[test]
    fn the_usual_switch_spellings_are_accepted() {
        for on in ["always", "on", "true", "1"] {
            assert_eq!(Notify::from_str(on, true), Ok(Notify::Always), "{on}");
        }
        for off in ["never", "off", "false", "0", "OFF"] {
            assert_eq!(Notify::from_str(off, true), Ok(Notify::Never), "{off}");
        }
    }

    #[test]
    fn flush_waits_for_notifications_going_out_but_not_past_its_deadline() {
        let _serial = lock(&SERIAL);
        let start = Instant::now();
        lock(&SENDING).push(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(200))
        }));
        flush_within(Duration::from_secs(5));
        assert!(start.elapsed() >= Duration::from_millis(200), "it waited");

        let start = Instant::now();
        lock(&SENDING).push(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(30))
        }));
        flush_within(Duration::from_millis(300));
        let took = start.elapsed();
        assert!(
            took >= Duration::from_millis(300) && took < Duration::from_secs(3),
            "stuck notification held the exit {took:?}"
        );
    }

    #[test]
    fn a_heads_up_that_could_not_be_shown_does_not_wait() {
        let _serial = lock(&SERIAL);
        init(Notify::Always);
        let start = Instant::now();
        heads_up("an unshowable warning");
        assert!(
            start.elapsed() < COUNTDOWN,
            "waited {:?} for a warning nobody saw",
            start.elapsed()
        );
    }

    #[test]
    fn exit_shows_why_ssoxy_stopped() {
        let _serial = lock(&SERIAL);
        init(Notify::Always);
        let code = crate::run::exit(Err(anyhow::anyhow!(
            "log in to the site first\nevery profile that was checked"
        )));
        assert_eq!(
            format!("{code:?}"),
            format!("{:?}", std::process::ExitCode::from(70))
        );
        let shown = lock(&SHOWN);
        assert!(
            shown
                .iter()
                .any(|n| n.ends_with(" stopped: Log in to the site first")),
            "{shown:?}"
        );
    }

    #[test]
    fn markup_in_a_linux_body_is_escaped() {
        assert_eq!(
            escape_markup("a <b>title</b> & co"),
            "a &lt;b&gt;title&lt;/b&gt; &amp; co"
        );
    }

    #[test]
    fn capitalizes_the_first_letter_only() {
        assert_eq!(
            capitalized("session for x expired: log in"),
            "Session for x expired: log in"
        );
        assert_eq!(capitalized(""), "");
    }
}
