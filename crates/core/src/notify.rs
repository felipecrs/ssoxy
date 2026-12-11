//! Tell the user what they must know while ssoxy runs: that an on-screen method is about to take the
//! keyboard, that it gave it back and what it got, and that they must act (log in, quit the browser,
//! allow DevTools, ...).
//!
//! An MCP host starts ssoxy in the background and usually hides its stderr. So every message is a
//! line on stderr, always, and also a notice card on the overlay ([`crate::overlay`]) unless
//! `--notify` / `SSOXY_NOTIFY` turns them off (`auto`, the default, turns them off when `CI` is set,
//! and when there is no desktop to draw on). Only `run` notifies: the other subcommands are
//! diagnostics run from a terminal, which shows their stderr.
//!
//! The card is the same on every OS; the overlay process draws it (ADR 0057). A message that is
//! part of a wait with its own phases (renewing a session, waiting for a sign-in) is a card of that
//! wait instead, which the code that waits shows through [`crate::overlay`] itself.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Whether ssoxy shows desktop notifications.
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Notify {
    /// On, except when the `CI` environment variable is set or the session has no desktop to draw on.
    Auto,
    // The usual spellings of a switch, since an unknown value stops ssoxy before it can say why
    // anywhere but stderr, which an MCP host hides.
    #[value(aliases = ["on", "true", "1"])]
    Always,
    #[value(aliases = ["off", "false", "0"])]
    Never,
}

/// How long a heads-up gives the user to let go of the keyboard and mouse, counted from when it is on
/// screen. The card is taken down before ssoxy starts typing, so it never covers the takeover.
pub const COUNTDOWN: Duration = Duration::from_secs(5);

/// The longest [`flush`] waits for notifications still going out when ssoxy exits: one that is slow
/// to start the overlay must not hold the exit.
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
    // `auto` is off where nothing can draw a card, so a server does not warn about it on every start.
    let on = enabled(mode, std::env::var_os("CI").is_some())
        && (mode == Notify::Always || ssoxy_overlay::window::display_available());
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

/// Whether notice cards are on, so that a line ssoxy tells the user reaches their desktop. `--notify never` and `CI` turn them off.
pub fn is_on() -> bool {
    on()
}

/// Print `msg` to stderr and, when notifications are on, show it on the overlay under a title made of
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
        // forward. On a thread of its own: closing the card is a message to the overlay, which can wait
        // up to two seconds.
        std::thread::spawn(move || shown.hide());
    }
}

/// Show `msg` on the overlay only, when notifications are on. It goes out on a thread of its own, so
/// an overlay that is slow to start never holds up the caller; [`flush`] waits for it.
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
    #[cfg(test)]
    let here = crate::overlay::tests::here();
    let thread = std::thread::spawn(move || {
        #[cfg(test)]
        crate::overlay::tests::set_notice_thread(here);
        let shown = show(&title, &body);
        if let Err(e) = &shown
            // Once: a machine with no notification service would otherwise repeat it every time.
            && !WARNED.swap(true, Ordering::Relaxed)
        {
            eprintln!(
                "ssoxy: could not show the overlay card ({e:#}); pass --notify never to stop trying"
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

/// A card on the overlay; [`Shown::hide`] takes it down.
struct Shown(Box<dyn FnOnce() + Send>);

impl Shown {
    fn hide(self) {
        (self.0)();
    }
}

/// Put a notice card on the overlay. Tests get a fake overlay instead ([`crate::overlay::tests`]),
/// so no test ever opens a window.
fn show(title: &str, body: &str) -> anyhow::Result<Shown> {
    use std::sync::atomic::AtomicU64;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = format!("notice-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let card = ssoxy_overlay::Card::new(
        &id,
        "",
        "",
        ssoxy_overlay::Phase::Notice {
            title: title.to_owned(),
            text: body.to_owned(),
        },
    );
    anyhow::ensure!(
        crate::overlay::show(&card),
        "no display to draw it on, or the overlay did not start"
    );
    Ok(Shown(Box::new(move || crate::overlay::close(&id))))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::overlay::tests::{Fake, fake, with};
    use clap::ValueEnum;
    use ssoxy_overlay::Phase;

    /// The notice cards the fake overlay was shown, as `title: text`.
    fn notices() -> Vec<String> {
        with(|o| {
            o.shown
                .iter()
                .filter_map(|c| match &c.phase {
                    Phase::Notice { title, text } => Some(format!("{title}: {text}")),
                    _ => None,
                })
                .collect()
        })
    }

    #[test]
    fn a_heads_up_shown_too_late_is_taken_down() {
        let _overlay = fake(Fake {
            delay: COUNTDOWN + Duration::from_millis(300),
            ..Fake::default()
        });
        init(Notify::Always);
        let start = Instant::now();
        heads_up("a slow warning");
        let waited = start.elapsed();
        assert!(
            waited < COUNTDOWN + Duration::from_secs(1),
            "it gave up after one countdown, not two: {waited:?}"
        );
        flush_within(Duration::from_secs(5));
        let (shown, closed) = with(|o| (o.shown.clone(), o.closed.clone()));
        let late = shown
            .iter()
            .find(|c| matches!(&c.phase, Phase::Notice { text, .. } if text == "A slow warning"))
            .expect("shown");
        assert!(closed.contains(&late.id), "{closed:?}");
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
        let _overlay = fake(Fake::default());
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
        let _overlay = fake(Fake {
            down: true,
            ..Fake::default()
        });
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
        let _overlay = fake(Fake::default());
        init(Notify::Always);
        let code = crate::run::exit(Err(anyhow::anyhow!(
            "log in to the site first\nevery profile that was checked"
        )));
        assert_eq!(
            format!("{code:?}"),
            format!("{:?}", std::process::ExitCode::from(70))
        );
        let shown = notices();
        assert!(
            shown
                .iter()
                .any(|n| n.ends_with(" stopped: Log in to the site first")),
            "{shown:?}"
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
