//! Open the login page in the browser, deduped across wrappers, and guide the user through signing
//! in.
use crate::{
    ask::{self, Answer, Question},
    notify,
    overlay::{self, Event},
    takeover,
    upstream::Refresh,
};
use ssoxy_overlay::{ButtonKind, Card, Phase};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const COOLDOWN_SECS: i64 = 60;
/// How long the sign-in dialog waits for Continue: time to find the window and sign in, with a
/// second factor.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(600);
/// How long the sign-in card watches before it says that no cookie looks like a login yet.
const NO_COOKIE_AFTER: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(30)
};
/// The pause between Continue's reads while a sign-in settles: the proxy's own least gap.
const PAUSE: Duration = if cfg!(test) {
    Duration::from_millis(1)
} else {
    crate::cookie::REREAD_AFTER
};

/// Whether this process is guiding the user through signing in, and whether a request found the
/// session working meanwhile ([`renewed`]). Per thread in tests, which share the process.
#[cfg(not(test))]
static GUIDING: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static RENEWED: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
thread_local! {
    static GUIDING: AtomicBool = const { AtomicBool::new(false) };
    static RENEWED: AtomicBool = const { AtomicBool::new(false) };
}

#[cfg(not(test))]
fn with<R>(flag: &'static AtomicBool, f: impl FnOnce(&AtomicBool) -> R) -> R {
    f(flag)
}

#[cfg(test)]
fn with<R>(
    flag: &'static std::thread::LocalKey<AtomicBool>,
    f: impl FnOnce(&AtomicBool) -> R,
) -> R {
    flag.with(f)
}

/// Runs `open` to open the login page unless another wrapper opened one for `target` within the
/// cooldown. The method supplies `open` (which browser, which profile); `no_open` suppresses it
/// for tests. Returns true if this call won the dedupe (and, unless `no_open`, ran `open`).
pub fn open_once(target: &Url, dir: Option<&Path>, no_open: bool, open: impl FnOnce()) -> bool {
    if !claim(target, dir, "login") {
        return false;
    }
    if !no_open {
        open();
    }
    true
}

/// How a method's user signs in, for the sign-in dialog.
#[derive(Clone, Debug)]
pub struct SignIn {
    /// Where the login page opens, such as `Chrome`.
    pub browser: String,
    /// What the user does after signing in, before Continue, such as `quit Chrome`.
    pub then: Option<String>,
    /// A sentence on what happens after Continue, when the user has a part in it.
    pub after: Option<String>,
    /// Whether Continue has the method take the screen to read the session. Continue then counts
    /// as the user's consent to it, and Enter does not press it.
    pub takes_screen: bool,
    /// How long a sign-in can take to reach what the method reads: after Continue, ssoxy keeps
    /// reading until it shows up or this much time has passed.
    pub settles: Duration,
    /// How long ssoxy waits, after opening the site, for the site to renew the session by itself
    /// (single sign-on sites do it on a page load) before it asks the user to sign in, reading the
    /// session every [`SignIn::polls_every`]. Zero where a read cannot happen without the user,
    /// such as the capture method's, which takes the screen only after the user clicks Continue.
    pub renews_within: Duration,
    /// The pause between those reads. Zero is [`PAUSE`], for a read that shows and asks nothing;
    /// a method whose read can prompt (a keychain, a browser to inject into) sets a longer one,
    /// since nobody is there to answer.
    pub polls_every: Duration,
}

impl Default for SignIn {
    fn default() -> Self {
        Self {
            browser: "your browser".to_owned(),
            then: None,
            after: None,
            takes_screen: false,
            settles: Duration::ZERO,
            renews_within: Duration::ZERO,
            polls_every: Duration::ZERO,
        }
    }
}

/// Who guides the user to sign in to a site now, from [`start`].
#[derive(Debug)]
pub enum Start {
    /// This wrapper: pass it to [`guide`]. Holds the site's sign-in lock across wrappers.
    Here(File),
    /// Another wrapper's dialog for the site is open.
    Elsewhere,
    /// A dialog or login page for the site closed or opened within the cooldown, or there is
    /// nowhere to record one: the caller says to log in, as ssoxy did before it asked.
    Skip,
}

/// Claims the sign-in to `target` for this wrapper, deduped as [`open_once`] dedupes. Quick, so a
/// caller knows at once whether a dialog is guiding the user.
pub fn start(target: &Url, dir: Option<&Path>) -> Start {
    let Some(file) = path(target, dir, "signin.lock").and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(p)
            .ok()
    }) else {
        return Start::Skip;
    };
    match file.try_lock() {
        Ok(()) if claim(target, dir, "login") => Start::Here(file),
        Err(std::fs::TryLockError::WouldBlock) => Start::Elsewhere,
        _ => Start::Skip,
    }
}

/// What [`guide`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Guide {
    /// The site renewed its own session after ssoxy opened it: no dialog showed.
    Renewed,
    /// The dialog showed until the user signed in, gave up, or did not answer.
    Shown,
    /// No dialog could show. The login page opened (unless `no_open`): the caller tells the user
    /// as ssoxy did before it asked.
    Unshown,
}

/// Whether this process is guiding the user to sign in, in [`guide`].
pub fn guiding() -> bool {
    with(&GUIDING, |g| g.load(Ordering::Relaxed))
}

/// A request worked with a session it read again itself: the user signed in without clicking
/// Continue. This process's sign-in dialog closes, if one is open.
pub fn renewed() {
    with(&RENEWED, |r| r.store(true, Ordering::Relaxed));
}

/// Whether the user is signing in to `target`'s site through a dialog: this process's
/// ([`guiding`]) or another wrapper's, which holds the site's lock ([`start`]).
pub fn signing_in(target: &Url, dir: Option<&Path>) -> bool {
    guiding()
        || path(target, dir, "signin.lock")
            .and_then(|p| File::open(p).ok())
            .is_some_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
}

pub(crate) fn was_renewed() -> bool {
    with(&RENEWED, |r| r.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn set_guiding(on: bool) {
    with(&GUIDING, |g| g.store(on, Ordering::Relaxed));
}

/// Opens the login page with `open`. If the method can read the session without the user
/// ([`SignIn::renews_within`]), it gives the site that long to renew the session by itself, as
/// [`renew`] does, and shows no dialog when it does. Otherwise it asks the user in a dialog to sign
/// in, then click Continue, with the page already open (never a second one), and says first why
/// the wait ended if a read failed. Continue re-reads the session with `reread`: until it is
/// renewed, the dialog shows again with what went wrong. `held` is this wrapper's claim from
/// [`start`], and the cooldown starts again when the dialog closes, so a closed dialog does not
/// come back at once. `settled` is called when the wait for the site is over. Blocking.
#[expect(clippy::too_many_arguments)]
pub fn guide(
    held: File,
    target: &Url,
    login_url: &Url,
    dir: Option<&Path>,
    no_open: bool,
    how: &SignIn,
    mut open: impl FnMut(),
    mut reread: impl FnMut() -> Refresh,
    settled: impl FnOnce(),
) -> Guide {
    if !no_open {
        open();
    }
    let began = Instant::now();
    with(&RENEWED, |r| r.store(false, Ordering::Relaxed));
    with(&GUIDING, |g| g.store(true, Ordering::Relaxed));
    let waited = (!no_open && !how.renews_within.is_zero())
        .then(|| renew(target, login_url, dir, how, &mut reread));
    settled();
    let host = target.host_str().unwrap_or_default();
    // From here on the process waits for you to sign in, as a card or a dialog asks, until this
    // returns: the log says so for the dashboard (ADR 0059). A site that renewed by itself asks no one.
    let _waiting = (waited != Some(Renew::Back) && !was_renewed())
        .then(|| crate::log::wait(crate::log::WaitFor::SignIn, host));
    // Where the session can be read with nobody there and no screen taken, the card watches for the
    // sign-in itself and no one has to click Continue. Elsewhere the dialog asks.
    // Not under `--no-open` or `SSOXY_NO_OPEN`: `overlay::available()` is false then, and nothing of
    // ssoxy's shows on the desktop.
    let tracked = if waited != Some(Renew::Back)
        && !was_renewed()
        && !how.takes_screen
        && !how.renews_within.is_zero()
        && overlay::available()
    {
        Some(track(target, how, began, &mut open, &mut reread))
    } else {
        None
    };
    if waited.is_some()
        && waited != Some(Renew::Back)
        && !matches!(tracked, Some(t) if t != Tracked::Unavailable)
    {
        overlay::close(&card_id(target));
    }
    let steps = instructions(how, login_url, !no_open);
    let (mut heading, mut text) = (format!("Sign in to {host}"), steps.clone());
    if let Some(Renew::Failed(why)) = &waited {
        text = format!(
            "{steps}\n\nssoxy could not read your session meanwhile: {why}.",
            why = why.trim_end_matches('.')
        );
    }
    let guided = loop {
        if matches!(tracked, Some(t) if t != Tracked::Unavailable) {
            break Guide::Shown;
        }
        if waited == Some(Renew::Back) {
            break Guide::Renewed;
        }
        if was_renewed() {
            break Guide::Shown;
        }
        // Not over another ssoxy process's takeover, where it could catch the keys it types.
        #[cfg(not(test))]
        drop(takeover::lock(dir));
        let answer = ask::question(&Question {
            heading: &heading,
            text: &text,
            yes: "Continue",
            no: "Cancel",
            yes_by_default: !how.takes_screen,
            warning: false,
            wait: SIGN_IN_WITHIN,
            done: was_renewed,
        });
        match answer {
            Some(Answer::Yes) => {}
            Some(_) => break Guide::Shown,
            None => break Guide::Unshown,
        }
        // Continue's consent lasts for its own reads only.
        let granted = how.takes_screen.then(takeover::grant);
        let continued = Instant::now();
        let read = loop {
            let read = reread();
            if read != Refresh::LoggedOut
                || continued.elapsed() + PAUSE > how.settles
                || ask::closing()
                || was_renewed()
            {
                break read;
            }
            std::thread::sleep(PAUSE);
        };
        drop(granted);
        match read {
            Refresh::Renewed => break Guide::Shown,
            Refresh::LoggedOut | Refresh::Stale(_) => {
                heading = format!("Still not signed in to {host}");
                text = format!("ssoxy found no session for {host} yet. {steps}");
            }
            Refresh::Failed(why) | Refresh::Declined(why) => {
                heading = format!("ssoxy could not read your session for {host}");
                text = format!("{}.\n\nThen click Continue.", notify::capitalized(&why));
            }
        }
    };
    with(&GUIDING, |g| g.store(false, Ordering::Relaxed));
    stamp(target, dir, "login");
    drop(held);
    guided
}

/// The id of the card for the wait on `target`'s site: one at a time, so each phase replaces the
/// last.
fn card_id(target: &Url) -> String {
    overlay::card_id("signin", target.host_str().unwrap_or("site"))
}

fn done_card(target: &Url, browser: &str, note: &str) -> Card {
    Card::new(
        &card_id(target),
        target.host_str().unwrap_or_default(),
        browser,
        Phase::Done {
            note: note.to_owned(),
        },
    )
}

/// How the card's wait for a sign-in ended ([`track`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Tracked {
    /// The session showed up: the card says so.
    Signed,
    /// The user stopped waiting (the card's button, its ×, or Esc), or ssoxy is stopping.
    Stopped,
    /// [`SIGN_IN_WITHIN`] passed.
    TimedOut,
    /// The card could not be shown, so the dialog asks instead.
    Unavailable,
}

/// The wait for a sign-in on the overlay: a card that says ssoxy watches for it, reads the session every
/// [`SignIn::polls_every`], says when no cookie looks like a login after [`NO_COOKIE_AFTER`], offers
/// to open the sign-in page again or to stop waiting, and turns green when the session shows up. The
/// card only reports clicks: what they do is done here.
fn track(
    target: &Url,
    how: &SignIn,
    began: Instant,
    open: &mut impl FnMut(),
    reread: &mut impl FnMut() -> Refresh,
) -> Tracked {
    let id = card_id(target);
    let host = target.host_str().unwrap_or_default();
    let every = if how.polls_every.is_zero() {
        PAUSE
    } else {
        how.polls_every
    };
    let card = |phase: Phase| {
        let mut card = Card::new(&id, host, &how.browser, phase);
        card.waited_ms = began.elapsed().as_millis() as u64;
        card
    };
    // What the user did with an earlier card for this site (a × on the one that said it was done)
    // is not what this wait is told.
    overlay::forget(&id);
    let mut phase = Phase::WaitingSignIn;
    if !overlay::show(&card(phase.clone())) {
        return Tracked::Unavailable;
    }
    let change = |now: &mut Phase, to: Phase| {
        if *now != to {
            *now = to.clone();
            overlay::show(&card(to));
        }
    };
    let mut told_gone = false;
    loop {
        // The overlay exited or crashed, and its card with it: show it again (which starts one if it
        // can), and while that fails say so once on stderr, where the wait goes on.
        if !overlay::alive() {
            if overlay::show(&card(phase.clone())) {
                told_gone = false;
            } else if !told_gone {
                told_gone = true;
                eprintln!(
                    "ssoxy: the overlay card went away; still watching for your sign-in to {host} \
                     in {}",
                    how.browser
                );
            }
        }
        match overlay::wait_event(&id, every) {
            Some(Event::Clicked(ButtonKind::OpenSignIn | ButtonKind::OpenPage)) => open(),
            Some(Event::Clicked(ButtonKind::StopWaiting) | Event::Dismissed) => {
                // The card is the wait's, so it goes with it (a × already took it away).
                overlay::close(&id);
                return Tracked::Stopped;
            }
            Some(Event::Clicked(_)) | None => {}
        }
        if was_renewed() {
            break;
        }
        if ask::closing() {
            overlay::close(&id);
            return Tracked::Stopped;
        }
        match reread() {
            Refresh::Renewed => break,
            Refresh::LoggedOut | Refresh::Stale(_) if began.elapsed() >= NO_COOKIE_AFTER => change(
                &mut phase,
                Phase::NoCookie {
                    looked_for: format!("cookies of {host} in {}", how.browser),
                },
            ),
            Refresh::LoggedOut | Refresh::Stale(_) => {}
            // What the user has to fix first (a browser to quit, a locked keychain): the same wait.
            Refresh::Failed(why) | Refresh::Declined(why) => change(
                &mut phase,
                Phase::NeedsYou {
                    reason: why
                        .lines()
                        .next()
                        .map(|l| notify::capitalized(l.trim_end_matches('.')) + ".")
                        .unwrap_or_default(),
                },
            ),
        }
        if began.elapsed() > SIGN_IN_WITHIN {
            overlay::show(&card(Phase::TimedOut));
            return Tracked::TimedOut;
        }
    }
    overlay::show(&done_card(
        target,
        &how.browser,
        "Cookies found. Carrying on.",
    ));
    Tracked::Signed
}

/// What ssoxy tells the user when it opens `opened` in `browser` by itself. Only the host: no path
/// or query, which can hold tokens (ADR 0044).
fn renewing_notice(opened: &Url, browser: &str) -> String {
    let host = opened.host_str().unwrap_or_default();
    format!(
        "ssoxy opened {host} in {browser} to renew the session. It asks you to sign in only if \
         that does not work."
    )
}

/// How the wait for a site to renew its own session ended ([`renew`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Renew {
    /// The session is back: read again with other cookies than the expired ones, or found working
    /// by a request.
    Back,
    /// The time ran out, or ssoxy is stopping.
    Waited,
    /// Reading failed for another reason than a session not there yet (a locked keychain, a
    /// browser to quit, a refused screen), which waiting does not fix: holds why.
    Failed(String),
}

/// After ssoxy opened `opened` in the browser for `target`'s site: tells the user why, then reads
/// the session every [`SignIn::polls_every`] for up to [`SignIn::renews_within`]. Blocking.
///
/// - A first read that fails ends the wait at once: a prompt or a refusal would come again, with no
///   one there. After a read that worked, one failure is tried again (a database locked while the
///   browser writes it), and a second in a row ends it.
/// - While it waits, a marker file says so ([`renewing_elsewhere`]), so another wrapper's requests
///   tell the user to retry instead of to sign in.
pub fn renew(
    target: &Url,
    opened: &Url,
    dir: Option<&Path>,
    how: &SignIn,
    reread: impl FnMut() -> Refresh,
) -> Renew {
    let started = Instant::now();
    renew_on(target, opened, dir, how, reread, std::thread::sleep, || {
        started.elapsed()
    })
}

/// [`renew`] with its clock in the caller's hands: `pause` waits and `elapsed` says how long the
/// wait has taken, so a test counts reads where a runner's sleeps would make them vary.
fn renew_on(
    target: &Url,
    opened: &Url,
    dir: Option<&Path>,
    how: &SignIn,
    mut reread: impl FnMut() -> Refresh,
    mut pause: impl FnMut(Duration),
    elapsed: impl Fn() -> Duration,
) -> Renew {
    with(&RENEWED, |r| r.store(false, Ordering::Relaxed));
    let every = if how.polls_every.is_zero() {
        PAUSE
    } else {
        how.polls_every
    };
    let id = card_id(target);
    eprintln!("ssoxy: {}", renewing_notice(opened, &how.browser));
    overlay::show(&Card::new(
        &id,
        target.host_str().unwrap_or_default(),
        &how.browser,
        Phase::Renewing,
    ));
    let marker = path(target, dir, "renewing");
    // Whole seconds, so a second for the clock's rounding and one for the last read.
    let until = now_unix() + how.renews_within.as_secs() as i64 + 2;
    let mark = |until: i64| {
        if let Some(m) = &marker {
            let _ = std::fs::write(m, until.to_string());
        }
    };
    mark(until);
    let (mut reads, mut failures) = (0, 0);
    let found = loop {
        // The page needs time to load and redirect before a read can find anything.
        pause(every);
        if was_renewed() {
            break Renew::Back;
        }
        if ask::closing() {
            break Renew::Waited;
        }
        match reread() {
            Refresh::Renewed => break Renew::Back,
            Refresh::LoggedOut | Refresh::Stale(_) => failures = 0,
            Refresh::Declined(why) => break Renew::Failed(why),
            Refresh::Failed(why) if reads == 0 || failures > 0 => break Renew::Failed(why),
            Refresh::Failed(_) => failures += 1,
        }
        reads += 1;
        if elapsed() + every > how.renews_within {
            break Renew::Waited;
        }
    };
    mark(0);
    if found == Renew::Back {
        overlay::show(&done_card(
            target,
            &how.browser,
            "Your session is back. Carrying on.",
        ));
    }
    found
}

/// Whether a wrapper of this site (this process too) is waiting for the site to renew its session
/// now, by its marker ([`renew`]). One that crashed leaves a marker that runs out by itself.
pub fn renewing_elsewhere(target: &Url, dir: Option<&Path>) -> bool {
    path(target, dir, "renewing")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.trim().parse::<i64>().ok())
        .is_some_and(|until| until > now_unix())
}

/// The whole attempt where no dialog can show: opens the page with `open`, waits as [`renew`]
/// does, and starts the cooldown again, so a site that needs a real sign-in is not opened again at
/// once. `held` is this wrapper's claim from [`start`].
pub fn renew_alone(
    held: File,
    target: &Url,
    opened: &Url,
    dir: Option<&Path>,
    how: &SignIn,
    open: impl FnOnce(),
    reread: impl FnMut() -> Refresh,
) -> Renew {
    open();
    let found = renew(target, opened, dir, how, reread);
    if found != Renew::Back {
        overlay::close(&card_id(target));
    }
    stamp(target, dir, "login");
    drop(held);
    found
}

/// The sign-in steps, the same for every method but where and what to do after.
fn instructions(how: &SignIn, login_url: &Url, opened: bool) -> String {
    let then = how
        .then
        .as_ref()
        .map(|t| format!(", then {t}"))
        .unwrap_or_default();
    let after = how
        .after
        .as_ref()
        .map(|a| format!(" {a}"))
        .unwrap_or_default();
    let browser = &how.browser;
    if opened {
        format!(
            "ssoxy opened {login_url} in {browser}. Sign in there{then}, and click Continue.{after}"
        )
    } else {
        format!("Sign in at {login_url} in {browser}{then}, and click Continue.{after}")
    }
}

/// Whether this wrapper is the first to do `what` for `target` within the cooldown, across every
/// wrapper of the same user: a timestamp file per site and `what` under the OS cache dir (`dir`
/// overrides it for tests). Records the claim when it wins.
pub fn claim(target: &Url, dir: Option<&Path>, what: &str) -> bool {
    let Some(path) = path(target, dir, what) else {
        return false;
    };
    let now = now_unix();
    // shortcut: best-effort read-then-write dedupe (same-user, same-machine). A rare concurrent
    // interleaving may open two tabs; harmless. Upgrade to O_EXCL claiming if that ever bites.
    if let Ok(prev) = std::fs::read_to_string(&path)
        && let Ok(ts) = prev.trim().parse::<i64>()
        && now - ts < COOLDOWN_SECS
    {
        return false;
    }
    std::fs::write(&path, now.to_string()).is_ok()
}

/// Starts the cooldown of `what` for `target` again, from now.
fn stamp(target: &Url, dir: Option<&Path>, what: &str) {
    if let Some(path) = path(target, dir, what) {
        let _ = std::fs::write(path, now_unix().to_string());
    }
}

/// The file for `what` for `target`, its directory created.
pub(crate) fn path(target: &Url, dir: Option<&Path>, what: &str) -> Option<PathBuf> {
    let base = cache_base(dir)?;
    std::fs::create_dir_all(&base).ok()?;
    Some(base.join(format!("{}.{what}", encode_origin(target))))
}

/// Where ssoxy keeps its dedupe files, the screen lock and `serve`'s tokens: `dir` if given, else
/// `state` in its data folder, which `SSOXY_HOME` moves. Core's own tests keep state only in a
/// folder they name: none in the user's, and none left behind.
pub(crate) fn cache_base(dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) && dir.is_none() {
        return None;
    }
    match dir {
        Some(d) => Some(d.to_path_buf()),
        None => Some(crate::settings::Paths::data_dir().ok()?.join("state")),
    }
}

/// Filesystem-safe encoding of the target origin, so distinct targets get distinct files: letters,
/// digits, `.` and `-` stay, and any other byte (`_` too, so no two origins meet) becomes `_` and
/// its hex, as `https_3a_2f_2fapp.test`.
fn encode_origin(target: &Url) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in target.origin().ascii_serialization().bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-') {
            out.push(b.into());
        } else {
            let _ = write!(out, "_{b:02x}");
        }
    }
    out
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::tests::{answering, asked};
    use std::cell::Cell;

    /// Runs [`guide`] for `https://app.test/api`, with `reread` as Continue's read.
    fn run_guide(dir: &Path, how: &SignIn, reread: impl FnMut() -> Refresh) -> Guide {
        run_guide_opening(dir, how, false, &Cell::new(0), reread)
    }

    /// [`run_guide`] that counts the pages it opens in `opened`.
    fn run_guide_opening(
        dir: &Path,
        how: &SignIn,
        no_open: bool,
        opened: &Cell<u32>,
        reread: impl FnMut() -> Refresh,
    ) -> Guide {
        let target = Url::parse("https://app.test/api").unwrap();
        let login = Url::parse("https://app.test/login").unwrap();
        let Start::Here(held) = start(&target, Some(dir)) else {
            panic!("another guide holds the site");
        };
        let open = || opened.set(opened.get() + 1);
        let guided = guide(
            held,
            &target,
            &login,
            Some(dir),
            no_open,
            how,
            open,
            reread,
            || {},
        );
        assert!(!guiding(), "the guide is over");
        guided
    }

    /// A method that reads the session without the user and gives the site `within` to renew it.
    fn renewing(within: Duration) -> SignIn {
        SignIn {
            browser: "Chrome".into(),
            renews_within: within,
            ..SignIn::default()
        }
    }

    #[test]
    fn continue_rereads_until_the_session_is_back() {
        answering(&[Answer::Yes, Answer::Yes, Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn {
            browser: "Chrome".into(),
            then: Some("quit Chrome".into()),
            ..SignIn::default()
        };
        let mut rereads = vec![
            Refresh::LoggedOut,
            Refresh::Failed("quit Chrome first".into()),
            Refresh::Renewed,
        ];
        assert_eq!(
            run_guide(dir.path(), &how, || rereads.remove(0)),
            Guide::Shown
        );
        assert!(rereads.is_empty());
        assert_eq!(
            asked(),
            [
                "Sign in to app.test: ssoxy opened https://app.test/login in Chrome. Sign in \
                 there, then quit Chrome, and click Continue.",
                "Still not signed in to app.test: ssoxy found no session for app.test yet. ssoxy \
                 opened https://app.test/login in Chrome. Sign in there, then quit Chrome, and \
                 click Continue.",
                "ssoxy could not read your session for app.test: Quit Chrome first.\n\nThen \
                 click Continue.",
            ]
        );
    }

    /// The dashboard's strip of what waits for you reads the log: while the dialog is up, the log
    /// says that the process waits for you to sign in, on the site's host, and when the guide is
    /// over it says the process runs again.
    #[test]
    fn the_log_says_the_guide_waits_for_a_sign_in_until_it_is_over() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(crate::log::FILE);
        crate::log::record_waits_to(file.clone(), "run");
        let last = || {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let line = text.lines().last().unwrap_or("null").to_owned();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let mut during = serde_json::Value::Null;
        let read = || {
            during = last();
            Refresh::Renewed
        };
        assert_eq!(
            run_guide(dir.path(), &SignIn::default(), read),
            Guide::Shown
        );
        assert_eq!(during["outcome"], "waiting", "{during}");
        assert_eq!(during["waiting"], "sign_in", "{during}");
        assert_eq!(during["host"], "app.test", "{during}");
        assert!(during["since"].is_string(), "{during}");
        assert_eq!(last()["outcome"], "running");
    }

    #[test]
    fn continue_waits_for_a_sign_in_to_settle() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn {
            settles: Duration::from_secs(30),
            ..SignIn::default()
        };
        let mut rereads = vec![Refresh::LoggedOut, Refresh::LoggedOut, Refresh::Renewed];
        assert_eq!(
            run_guide(dir.path(), &how, || rereads.remove(0)),
            Guide::Shown
        );
        assert!(rereads.is_empty());
        assert_eq!(asked().len(), 1);
    }

    #[test]
    fn a_request_that_finds_the_session_back_closes_the_dialog() {
        // A request read the session first, so Continue's read finds nothing newer: the dialog
        // still closes, without saying the user is not signed in.
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn {
            settles: Duration::from_secs(30),
            ..SignIn::default()
        };
        let mut reads = 0;
        let read = || {
            reads += 1;
            renewed();
            Refresh::LoggedOut
        };
        assert_eq!(run_guide(dir.path(), &how, read), Guide::Shown);
        assert_eq!(reads, 1);
        assert_eq!(asked().len(), 1);
    }

    #[test]
    fn one_guide_per_site_and_minute() {
        answering(&[Answer::No]);
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn::default();
        assert_eq!(run_guide(dir.path(), &how, || unreachable!()), Guide::Shown);
        // Cancelled: the next expiry within the cooldown leaves the user alone.
        let target = Url::parse("https://app.test/").unwrap();
        assert!(matches!(start(&target, Some(dir.path())), Start::Skip));
        assert_eq!(asked().len(), 1);
    }

    #[test]
    fn two_sites_that_differ_by_a_dot_or_a_dash_keep_their_own_state() {
        answering(&[]);
        let dir = tempfile::tempdir().unwrap();
        let dir = Some(dir.path());
        let url = |s: &str| Url::parse(s).unwrap();
        let sites = [
            "https://my-app.example.com",
            "https://my.app.example.com",
            "https://my_app.example.com",
            "http://my-app.example.com",
            "https://my-app.example.com:8443",
        ];
        let files: std::collections::HashSet<_> = sites
            .iter()
            .map(|s| path(&url(s), dir, "login").unwrap())
            .collect();
        assert_eq!(files.len(), sites.len(), "{files:?}");
        // One site's cooldown and open dialog leave the other alone.
        let held = start(&url(sites[0]), dir);
        assert!(matches!(held, Start::Here(_)));
        assert!(matches!(start(&url(sites[1]), dir), Start::Here(_)));
        assert!(matches!(start(&url(sites[0]), dir), Start::Elsewhere));
    }

    #[test]
    fn a_test_that_names_no_folder_keeps_no_state() {
        assert_eq!(cache_base(None), None);
    }

    #[test]
    fn a_guide_open_elsewhere_holds_the_site() {
        answering(&[]);
        let dir = tempfile::tempdir().unwrap();
        let target = Url::parse("https://app.test/").unwrap();
        let other = start(&target, Some(dir.path()));
        assert!(matches!(other, Start::Here(_)));
        assert!(matches!(start(&target, Some(dir.path())), Start::Elsewhere));
    }

    #[test]
    fn without_a_dialog_the_caller_tells_the_user() {
        answering(&[]);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            run_guide(dir.path(), &SignIn::default(), || unreachable!()),
            Guide::Unshown
        );
    }

    #[test]
    fn a_site_that_renews_itself_shows_no_dialog() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let (opened, reads) = (Cell::new(0), Cell::new(0));
        // The page needs a moment: the first read finds the expired session, the second the
        // renewal.
        let read = || {
            reads.set(reads.get() + 1);
            if reads.get() < 2 {
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        let how = renewing(Duration::from_secs(30));
        let guided = run_guide_opening(dir.path(), &how, false, &opened, read);
        assert_eq!(guided, Guide::Renewed);
        assert_eq!((opened.get(), reads.get()), (1, 2));
        assert!(asked().is_empty(), "no dialog: {:?}", asked());
        // The cooldown starts at once, as after a dialog, so the other wrappers of the site leave
        // the user alone, and an expiry again within a minute does not open ten tabs.
        let target = Url::parse("https://app.test/").unwrap();
        assert!(matches!(start(&target, Some(dir.path())), Start::Skip));
    }

    #[test]
    fn a_site_that_does_not_renew_shows_the_dialog_once_in_the_page_already_open() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let (opened, reads) = (Cell::new(0), Cell::new(0));
        // Quiet while the dialog is not up, then the sign-in Continue reads.
        let read = || {
            reads.set(reads.get() + 1);
            if asked().is_empty() {
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        let how = SignIn {
            polls_every: Duration::from_millis(10),
            ..renewing(Duration::from_millis(100))
        };
        let guided = run_guide_opening(dir.path(), &how, false, &opened, read);
        assert_eq!(guided, Guide::Shown);
        assert_eq!(
            opened.get(),
            1,
            "the dialog reuses the page the attempt opened"
        );
        assert_eq!(
            asked(),
            [
                "Sign in to app.test: ssoxy opened https://app.test/login in Chrome. Sign in \
                 there, and click Continue."
            ]
        );
        // The attempt read at least once before the dialog, and no more than once per pause in the
        // time (a sleep is never shorter than asked); the count is exact in the test below.
        let silent = reads.get() - 1;
        assert!((1..=10).contains(&silent), "{silent} reads in 100 ms");
    }

    #[test]
    fn the_wait_ends_at_once_when_a_read_fails_for_another_reason() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let mut rereads = vec![
            Refresh::Failed("quit Chrome first".into()),
            Refresh::Renewed,
        ];
        let how = renewing(Duration::from_secs(3600));
        let started = Instant::now();
        let guided = run_guide(dir.path(), &how, || rereads.remove(0));
        assert_eq!(guided, Guide::Shown);
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "it did not wait the hour"
        );
        assert!(rereads.is_empty());
        assert_eq!(asked().len(), 1);
    }

    #[test]
    fn a_request_that_finds_the_session_working_ends_the_wait() {
        answering(&[]);
        let dir = tempfile::tempdir().unwrap();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            renewed();
            Refresh::LoggedOut
        };
        let how = renewing(Duration::from_secs(3600));
        assert_eq!(run_guide(dir.path(), &how, read), Guide::Renewed);
        assert_eq!(reads.get(), 1);
        assert!(asked().is_empty());
    }

    #[test]
    fn without_opening_the_page_nothing_waits_for_the_site() {
        // `SSOXY_NO_OPEN`: ssoxy opens nothing, so nothing can renew: the dialog as before, and the
        // only read is Continue's.
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let (opened, reads) = (Cell::new(0), Cell::new(0));
        let read = || {
            reads.set(reads.get() + 1);
            Refresh::Renewed
        };
        let how = renewing(Duration::from_secs(3600));
        let guided = run_guide_opening(dir.path(), &how, true, &opened, read);
        assert_eq!(guided, Guide::Shown);
        assert_eq!((opened.get(), reads.get()), (0, 1));
        assert_eq!(
            asked(),
            [
                "Sign in to app.test: Sign in at https://app.test/login in Chrome, and click \
              Continue."
            ]
        );
    }

    #[test]
    fn a_method_that_cannot_read_without_the_user_does_not_wait() {
        // The capture method takes the screen only after Continue: no silent read.
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn {
            takes_screen: true,
            ..SignIn::default()
        };
        let mut rereads = vec![Refresh::Renewed];
        assert_eq!(
            run_guide(dir.path(), &how, || rereads.remove(0)),
            Guide::Shown
        );
        assert_eq!(asked().len(), 1);
    }

    /// [`renew`] for `https://app.test/`, reading as `reads` says in turn.
    fn renew_reading(how: &SignIn, mut reads: Vec<Refresh>) -> Renew {
        let target = Url::parse("https://app.test/").unwrap();
        renew(&target, &target, None, how, || reads.remove(0))
    }

    #[test]
    fn the_wait_is_bounded_by_the_time_and_the_pause() {
        let how = SignIn {
            renews_within: Duration::from_millis(100),
            polls_every: Duration::from_millis(10),
            ..SignIn::default()
        };
        let target = Url::parse("https://app.test/").unwrap();
        // A clock the test turns: each pause is exactly the time asked, each read free.
        let (now, reads) = (Cell::new(Duration::ZERO), Cell::new(0));
        let found = renew_on(
            &target,
            &target,
            None,
            &how,
            || {
                reads.set(reads.get() + 1);
                Refresh::LoggedOut
            },
            |pause| now.set(now.get() + pause),
            || now.get(),
        );
        assert_eq!(found, Renew::Waited);
        // A read at 10 ms, 20 ms ... 100 ms, and none that the time leaves no pause for.
        assert_eq!((reads.get(), now.get()), (10, Duration::from_millis(100)));
        // Where a read takes time, it counts: the Chromium case of a keychain read.
        let (now, reads) = (Cell::new(Duration::ZERO), Cell::new(0));
        let found = renew_on(
            &target,
            &target,
            None,
            &how,
            || {
                reads.set(reads.get() + 1);
                now.set(now.get() + Duration::from_millis(40));
                Refresh::LoggedOut
            },
            |pause| now.set(now.get() + pause),
            || now.get(),
        );
        assert_eq!((found, reads.get()), (Renew::Waited, 2));
    }

    #[test]
    fn a_first_read_that_fails_ends_the_wait_and_a_later_one_gets_a_second_try() {
        let how = renewing(Duration::from_secs(3600));
        let failed = |why: &str| Refresh::Failed(why.into());
        // A prompt or a refusal would come again with no one there.
        let found = renew_reading(&how, vec![failed("unlock the keychain")]);
        assert_eq!(found, Renew::Failed("unlock the keychain".into()));
        let declined = Refresh::Declined("no".into());
        assert_eq!(
            renew_reading(&how, vec![Refresh::LoggedOut, declined]),
            Renew::Failed("no".into())
        );
        // A database locked while the browser writes it is not one.
        let once = vec![Refresh::LoggedOut, failed("locked"), Refresh::Renewed];
        assert_eq!(renew_reading(&how, once), Renew::Back);
        let two = vec![Refresh::LoggedOut, failed("locked"), failed("again")];
        assert_eq!(renew_reading(&how, two), Renew::Failed("again".into()));
        // Not "in all": a read that worked in between starts the count again.
        let spaced = vec![
            Refresh::LoggedOut,
            failed("locked"),
            Refresh::LoggedOut,
            failed("locked"),
            Refresh::Renewed,
        ];
        assert_eq!(renew_reading(&how, spaced), Renew::Back);
    }

    #[test]
    fn a_failed_read_is_the_dialog_s_first_word() {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        let mut rereads = vec![
            Refresh::Failed("quit Chrome first.".into()),
            Refresh::Renewed,
        ];
        let how = renewing(Duration::from_secs(30));
        let guided = run_guide(dir.path(), &how, || rereads.remove(0));
        assert_eq!(guided, Guide::Shown);
        assert_eq!(
            asked(),
            [
                "Sign in to app.test: ssoxy opened https://app.test/login in Chrome. Sign in \
                 there, and click Continue.\n\nssoxy could not read your session meanwhile: quit \
                 Chrome first."
            ]
        );
    }

    #[test]
    fn a_wrapper_says_it_waits_and_the_cooldown_starts_when_the_wait_ends() {
        let dir = tempfile::tempdir().unwrap();
        let target = Url::parse("https://app.test/api").unwrap();
        let Start::Here(held) = start(&target, Some(dir.path())) else {
            panic!("nothing else holds the site");
        };
        assert!(!renewing_elsewhere(&target, Some(dir.path())));
        let how = renewing(Duration::from_millis(30));
        let (seen, opened) = (Cell::new(false), Cell::new(false));
        let found = renew_alone(
            held,
            &target,
            &target,
            Some(dir.path()),
            &how,
            || opened.set(true),
            || {
                seen.set(seen.get() || renewing_elsewhere(&target, Some(dir.path())));
                Refresh::LoggedOut
            },
        );
        assert_eq!(found, Renew::Waited);
        assert!(
            opened.get() && seen.get(),
            "told the others while it waited"
        );
        assert!(
            !renewing_elsewhere(&target, Some(dir.path())),
            "and when it ended"
        );
        // The cooldown counts from the end, and the lock is free: no tab per wrapper and minute.
        assert!(matches!(start(&target, Some(dir.path())), Start::Skip));
    }

    #[test]
    fn the_notice_names_the_host_actually_opened_and_nothing_else_of_the_address() {
        let opened = Url::parse("https://sso.test:8443/login/start?token=s3cret#x").unwrap();
        assert_eq!(
            renewing_notice(&opened, "Chrome"),
            "ssoxy opened sso.test in Chrome to renew the session. It asks you to sign in only \
             if that does not work."
        );
    }

    /// Runs a guide that finds the session back at the first read, with notifications `mode`, and
    /// returns the phases of the cards shown.
    fn notified(mode: crate::notify::Notify, no_open: bool) -> Vec<Phase> {
        answering(&[]);
        let dir = tempfile::tempdir().unwrap();
        let _overlay = crate::overlay::tests::fake(Default::default());
        crate::notify::init(mode);
        let how = renewing(Duration::from_secs(30));
        run_guide_opening(dir.path(), &how, no_open, &Cell::new(0), || {
            Refresh::Renewed
        });
        phases()
    }

    #[test]
    fn the_user_is_told_why_the_browser_opened_unless_notifications_are_off() {
        use crate::notify::Notify;
        let shown = notified(Notify::Always, false);
        assert!(
            matches!(&shown[..], [Phase::Renewing, Phase::Done { .. }]),
            "{shown:?}"
        );
        assert!(notified(Notify::Never, false).is_empty(), "--notify never");
        assert!(
            !notified(Notify::Always, true).contains(&Phase::Renewing),
            "nothing opened, nothing to explain"
        );
    }

    /// The phases of the cards the fake overlay was shown, in order.
    fn phases() -> Vec<Phase> {
        crate::overlay::tests::with(|o| o.shown.iter().map(|c| c.phase.clone()).collect())
    }

    fn card() -> String {
        crate::overlay::card_id("signin", "app.test")
    }

    #[test]
    fn the_card_waits_for_the_sign_in_and_turns_green_without_a_click() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            if reads.get() < 3 {
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            read,
        );
        assert_eq!(guided, Guide::Shown);
        assert_eq!(reads.get(), 3);
        // What the user did with an earlier card of this site is dropped before the new wait.
        crate::overlay::tests::with(|o| assert_eq!(o.forgotten, [card()]));
        assert!(asked().is_empty(), "no dialog: {:?}", asked());
        let shown = phases();
        assert_eq!(shown.first(), Some(&Phase::WaitingSignIn));
        assert!(
            matches!(shown.last(), Some(Phase::Done { .. })),
            "{shown:?}"
        );
    }

    #[test]
    fn the_card_says_when_no_cookie_looks_like_a_login() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            // The second read comes after the card has waited past the point it says so.
            std::thread::sleep(NO_COOKIE_AFTER + Duration::from_millis(10));
            if reads.get() < 3 {
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            read,
        );
        let shown = phases();
        assert!(
            shown.iter().any(|p| matches!(p, Phase::NoCookie { looked_for } if looked_for == "cookies of app.test in Chrome")),
            "{shown:?}"
        );
        assert!(
            matches!(shown.last(), Some(Phase::Done { .. })),
            "{shown:?}"
        );
    }

    #[test]
    fn a_read_that_needs_the_user_says_what_and_the_wait_goes_on() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let mut reads = vec![
            Refresh::Failed("the browser has to be closed.\nthe profile that was checked".into()),
            Refresh::Renewed,
        ];
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            || reads.remove(0),
        );
        assert_eq!(guided, Guide::Shown);
        let shown = phases();
        assert!(
            shown.contains(&Phase::NeedsYou {
                reason: "The browser has to be closed.".into()
            }),
            "{shown:?}"
        );
    }

    #[test]
    fn the_buttons_open_the_page_again_or_stop_the_wait() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(crate::overlay::tests::Fake {
            events: [(card(), Event::Clicked(ButtonKind::OpenSignIn))].into(),
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let (opened, reads) = (Cell::new(0), Cell::new(0));
        let read = || {
            reads.set(reads.get() + 1);
            // Stop waiting, clicked while the second read is still going.
            crate::overlay::tests::with(|o| {
                o.events
                    .push_back((card(), Event::Clicked(ButtonKind::StopWaiting)))
            });
            Refresh::LoggedOut
        };
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &opened,
            read,
        );
        assert_eq!(guided, Guide::Shown);
        assert_eq!(opened.get(), 1, "the first click opened the page again");
        assert_eq!(reads.get(), 1, "then the second stopped the wait");
        assert!(asked().is_empty());
        crate::overlay::tests::with(|o| {
            assert_eq!(o.closed, [card()], "the card went with the wait")
        });
    }

    #[test]
    fn a_site_s_card_gets_an_id_the_overlay_hands_back_whatever_the_host() {
        let long = "grafana-prod.monitoring.eu.corp.example.com".repeat(3);
        let id = crate::overlay::card_id("signin", &long);
        assert!(id.len() <= 32, "{id}");
        assert!(id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        assert_ne!(id, crate::overlay::card_id("signin", "grafana.example.com"));
        assert_ne!(id, crate::overlay::card_id("allow", &long));
    }

    #[test]
    fn with_no_open_no_card_shows_and_the_dialog_is_the_only_way() {
        answering(&[Answer::Yes]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        // `--no-open` alone (no `SSOXY_NO_OPEN`): the overlay is on, and still no card shows.
        crate::overlay::tests::forbid_windows(true);
        let dir = tempfile::tempdir().unwrap();
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            || Refresh::Renewed,
        );
        assert_eq!(guided, Guide::Shown);
        assert_eq!(phases(), [], "no card under --no-open");
    }

    #[test]
    fn dismissing_the_card_stops_the_wait() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(crate::overlay::tests::Fake {
            events: [(card(), Event::Dismissed)].into(),
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            || unreachable!(),
        );
        assert_eq!(guided, Guide::Shown);
    }

    #[test]
    fn without_an_overlay_the_dialog_asks_as_before() {
        answering(&[Answer::Yes]);
        let _overlay = crate::overlay::tests::fake(crate::overlay::tests::Fake {
            down: true,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let guided = run_guide_opening(
            dir.path(),
            &renewing(Duration::from_secs(30)),
            true,
            &Cell::new(0),
            || Refresh::Renewed,
        );
        assert_eq!(guided, Guide::Shown);
        assert_eq!(asked().len(), 1, "{:?}", asked());
    }

    #[test]
    fn a_method_that_takes_the_screen_still_asks_in_the_dialog() {
        answering(&[Answer::Yes]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let how = SignIn {
            takes_screen: true,
            ..renewing(Duration::from_secs(30))
        };
        let guided = run_guide_opening(dir.path(), &how, true, &Cell::new(0), || Refresh::Renewed);
        assert_eq!(guided, Guide::Shown);
        assert_eq!(
            asked().len(),
            1,
            "Continue is the consent, so it is a dialog"
        );
        assert!(
            !phases().contains(&Phase::WaitingSignIn),
            "the card does not wait for a method that needs Continue"
        );
    }

    #[test]
    fn a_site_that_renews_itself_shows_the_card_green_and_no_dialog() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let guided = run_guide(dir.path(), &renewing(Duration::from_secs(30)), || {
            Refresh::Renewed
        });
        assert_eq!(guided, Guide::Renewed);
        let shown = phases();
        assert_eq!(shown.first(), Some(&Phase::Renewing));
        assert!(
            matches!(shown.last(), Some(Phase::Done { .. })),
            "{shown:?}"
        );
        assert!(asked().is_empty());
    }

    #[test]
    fn a_card_whose_overlay_died_is_shown_again_and_said_on_stderr_if_it_cannot_be() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                // The overlay exits while the sign-in is being watched.
                crate::overlay::tests::with(|o| o.dead = true);
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        let how = renewing(Duration::from_secs(30));
        let guided = run_guide_opening(dir.path(), &how, true, &Cell::new(0), read);
        assert_eq!(guided, Guide::Shown);
        let waiting = phases()
            .iter()
            .filter(|p| **p == Phase::WaitingSignIn)
            .count();
        assert_eq!(waiting, 2, "the card came back: {:?}", phases());
    }

    #[test]
    fn without_a_way_to_show_it_again_the_wait_goes_on_by_itself() {
        answering(&[]);
        let _overlay = crate::overlay::tests::fake(Default::default());
        let dir = tempfile::tempdir().unwrap();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                crate::overlay::tests::with(|o| {
                    o.dead = true;
                    o.down = true;
                });
                Refresh::LoggedOut
            } else {
                Refresh::Renewed
            }
        };
        let how = renewing(Duration::from_secs(30));
        let guided = run_guide_opening(dir.path(), &how, true, &Cell::new(0), read);
        assert_eq!(guided, Guide::Shown);
        assert_eq!(reads.get(), 2, "it kept reading with no card");
        assert_eq!(phases(), [Phase::WaitingSignIn], "and showed nothing more");
    }
}
