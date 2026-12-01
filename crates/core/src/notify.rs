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
    Always,
    Never,
}

/// How long a heads-up gives the user to let go of the keyboard and mouse, counted from when it is on
/// screen. Windows shows a notification for 5 seconds by default, so the heads-up has usually left
/// the screen before ssoxy starts typing, and cannot catch a click meant for the browser.
pub const COUNTDOWN: Duration = Duration::from_secs(5);

/// The longest [`flush`] waits for notifications still going out when ssoxy exits. zbus sets no
/// timeout on a D-Bus call, so a stuck notification daemon would otherwise hold the exit forever.
pub const FLUSH: Duration = Duration::from_secs(5);

static ON: AtomicBool = AtomicBool::new(false);
static WARNED: AtomicBool = AtomicBool::new(false);
/// The threads showing notifications, so [`flush`] can wait for them before the process exits.
static SENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());
/// A report waiting for its moment (see [`hold`]), as (status, message).
static HELD: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Turn desktop notifications on or off for this process. Core's run entry points call it, and a
/// method that can fail before reaching them calls it first, so that failure is shown too.
pub fn init(mode: Notify) {
    ON.store(
        enabled(mode, std::env::var_os("CI").is_some()),
        Ordering::Relaxed,
    );
}

fn enabled(mode: Notify, ci: bool) -> bool {
    match mode {
        Notify::Always => true,
        Notify::Never => false,
        Notify::Auto => !ci,
    }
}

/// Print `msg` to stderr and, when notifications are on, show it on the desktop under a title made of
/// the program's name and `status`, such as `ssoxy-capture is done`.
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
    if let Some(sent) = send(&status, msg)
        && let Ok(Some(shown)) = sent.recv_timeout(COUNTDOWN)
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
    send(status, msg);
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
    release();
    let deadline = Instant::now() + FLUSH;
    let sending = std::mem::take(&mut *lock(&SENDING));
    for thread in sending {
        while !thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Start showing a notification; the receiver gets it once it is on the desktop, or `None` if it
/// could not be shown.
fn send(status: &str, msg: &str) -> Option<mpsc::Receiver<Option<Shown>>> {
    if !ON.load(Ordering::Relaxed) {
        return None;
    }
    let title = format!("{} {status}", program());
    let body = capitalized(msg);
    let (sent, rx) = mpsc::channel();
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
        let _ = sent.send(shown.ok());
    });
    let mut sending = lock(&SENDING);
    sending.retain(|t| !t.is_finished());
    sending.push(thread);
    Some(rx)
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

/// The running binary's name, such as `ssoxy-ui`.
fn program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "ssoxy".to_owned())
}

/// stderr lines read `ssoxy: lowercase clause`; a notification body reads as a sentence.
fn capitalized(msg: &str) -> String {
    let mut chars = msg.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A toast on the desktop, which [`Shown::hide`] takes down.
#[cfg(windows)]
struct Shown {
    notifier: windows::UI::Notifications::ToastNotifier,
    toast: windows::UI::Notifications::ToastNotification,
}

#[cfg(windows)]
impl Shown {
    fn hide(self) {
        let _ = self.notifier.Hide(&self.toast);
    }
}

#[cfg(windows)]
fn show(title: &str, body: &str) -> anyhow::Result<Shown> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::HSTRING;
    // The Windows App SDK registers an unpackaged app for notifications with this key and a
    // DisplayName, the name the toast shows (RegisterAssets in
    // https://github.com/microsoft/WindowsAppSDK/blob/main/dev/AppNotifications/AppNotificationUtility.cpp).
    // Without it the shell drops the toast. Rewritten every time: it is cheap and repairs a deleted key.
    const AUMID: &str = "felipecrs.ssoxy";
    windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{AUMID}"))?
        .set_string("DisplayName", "ssoxy")?;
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
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
    notifier.Show(&toast)?;
    Ok(Shown { notifier, toast })
}

/// `osascript` leaves nothing to take a banner down with; macOS hides it after about 5 seconds.
#[cfg(target_os = "macos")]
struct Shown;

#[cfg(target_os = "macos")]
impl Shown {
    fn hide(self) {}
}

#[cfg(target_os = "macos")]
fn show(title: &str, body: &str) -> anyhow::Result<Shown> {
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
    Ok(Shown)
}

/// A notification on the desktop, which [`Shown::hide`] closes.
#[cfg(all(unix, not(target_os = "macos")))]
struct Shown(notify_rust::NotificationHandle);

#[cfg(all(unix, not(target_os = "macos")))]
impl Shown {
    fn hide(self) {
        self.0.close();
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn show(title: &str, body: &str) -> anyhow::Result<Shown> {
    let handle = notify_rust::Notification::new()
        .appname("ssoxy")
        .summary(title)
        .body(body)
        .show()?;
    Ok(Shown(handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_turns_notifications_off_on_ci_only() {
        assert!(enabled(Notify::Auto, false));
        assert!(!enabled(Notify::Auto, true));
        assert!(enabled(Notify::Always, true));
        assert!(!enabled(Notify::Never, false));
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
