//! Tell the user what they must know while ssoxy runs: that an on-screen method is about to take the
//! keyboard and mouse, that it gave them back and what it got, and that they must act (log in, quit
//! the browser, allow DevTools, ...).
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
use std::thread::JoinHandle;
use std::time::Duration;

/// Whether ssoxy shows desktop notifications.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Notify {
    /// On, except when the `CI` environment variable is set.
    #[default]
    Auto,
    Always,
    Never,
}

/// How long a heads-up gives the user to let go of the keyboard and mouse. Windows shows a
/// notification for 5 seconds by default, so the heads-up has usually left the screen before ssoxy
/// starts clicking, and cannot catch a click meant for the browser.
pub const COUNTDOWN: Duration = Duration::from_secs(5);

static ON: AtomicBool = AtomicBool::new(false);
static WARNED: AtomicBool = AtomicBool::new(false);

/// Turn desktop notifications on or off for this process. Core's run entry points call it.
pub fn init(mode: Notify) {
    let on = match mode {
        Notify::Always => true,
        Notify::Never => false,
        Notify::Auto => std::env::var_os("CI").is_none(),
    };
    ON.store(on, Ordering::Relaxed);
}

/// Print `msg` to stderr and, when notifications are on, show it on the desktop under a title made of
/// the program's name and `status`, such as `ssoxy-capture is done`. Returns the thread that shows it
/// (see [`desktop`]).
pub fn tell(status: &str, msg: &str) -> Option<JoinHandle<()>> {
    eprintln!("ssoxy: {msg}");
    desktop(status, msg)
}

/// Warn that ssoxy is about to take the keyboard and mouse, then, when the warning went to the
/// desktop, wait [`COUNTDOWN`] so the user can let go. Blocking.
pub fn heads_up(msg: &str) {
    let status = format!(
        "takes the keyboard and mouse in {} seconds",
        COUNTDOWN.as_secs()
    );
    if tell(&status, msg).is_some() {
        std::thread::sleep(COUNTDOWN);
    }
}

/// Show `msg` on the desktop only, when notifications are on. It goes out on a thread of its own, so
/// a slow or missing notification service never holds up the caller; a caller about to exit joins
/// the returned thread so the notification is not lost.
pub fn desktop(status: &str, msg: &str) -> Option<JoinHandle<()>> {
    if !ON.load(Ordering::Relaxed) {
        return None;
    }
    let title = format!("{} {status}", program());
    let body = capitalized(msg);
    Some(std::thread::spawn(move || {
        if let Err(e) = show(&title, &body) {
            // Once: a machine with no notification service would otherwise repeat it every time.
            if !WARNED.swap(true, Ordering::Relaxed) {
                eprintln!(
                    "ssoxy: could not show a desktop notification ({e:#}); pass --notify never to \
                     stop trying"
                );
            }
        }
    }))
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

#[cfg(windows)]
fn show(title: &str, body: &str) -> anyhow::Result<()> {
    use tauri_winrt_notification::Toast;
    // The Windows App SDK registers an unpackaged app for notifications with this key and a
    // DisplayName, the name the toast shows (RegisterAssets in
    // https://github.com/microsoft/WindowsAppSDK/blob/main/dev/AppNotifications/AppNotificationUtility.cpp).
    // Without it the shell drops the toast. Rewritten every time: it is cheap and repairs a deleted key.
    const AUMID: &str = "felipecrs.ssoxy";
    windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{AUMID}"))?
        .set_string("DisplayName", "ssoxy")?;
    Toast::new(AUMID).title(title).text1(body).show()?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn show(title: &str, body: &str) -> anyhow::Result<()> {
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
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn show(title: &str, body: &str) -> anyhow::Result<()> {
    notify_rust::Notification::new()
        .appname("ssoxy")
        .summary(title)
        .body(body)
        .show()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::capitalized;

    #[test]
    fn capitalizes_the_first_letter_only() {
        assert_eq!(
            capitalized("session for x expired: log in"),
            "Session for x expired: log in"
        );
        assert_eq!(capitalized(""), "");
    }
}
