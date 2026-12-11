//! Open the login page in the browser, deduped across wrappers, and guide the user through signing
//! in.
use crate::{
    ask::{self, Answer, Question},
    notify, takeover,
    upstream::Refresh,
};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const COOLDOWN_SECS: i64 = 60;
/// How long the sign-in dialog waits for Continue: time to find the window and sign in, with a
/// second factor.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(600);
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
    open: impl FnOnce(),
    mut reread: impl FnMut() -> Refresh,
    settled: impl FnOnce(),
) -> Guide {
    if !no_open {
        open();
    }
    with(&RENEWED, |r| r.store(false, Ordering::Relaxed));
    with(&GUIDING, |g| g.store(true, Ordering::Relaxed));
    let waited = (!no_open && !how.renews_within.is_zero())
        .then(|| renew(target, login_url, dir, how, &mut reread));
    settled();
    let host = target.host_str().unwrap_or_default();
    let steps = instructions(how, login_url, !no_open);
    let (mut heading, mut text) = (format!("Sign in to {host}"), steps.clone());
    if let Some(Renew::Failed(why)) = &waited {
        text = format!(
            "{steps}\n\nssoxy could not read your session meanwhile: {why}.",
            why = why.trim_end_matches('.')
        );
    }
    let guided = loop {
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
    notify::tell(
        "is renewing your session",
        &renewing_notice(opened, &how.browser),
    );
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

/// Filesystem-safe encoding of the target origin, so distinct targets get distinct files.
fn encode_origin(target: &Url) -> String {
    target
        .origin()
        .ascii_serialization()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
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
    /// returns what was shown.
    fn notified(mode: crate::notify::Notify, no_open: bool) -> Vec<String> {
        answering(&[Answer::Yes]);
        let dir = tempfile::tempdir().unwrap();
        crate::notify::tests::shown_during(mode, || {
            let how = renewing(Duration::from_secs(30));
            let opened = Cell::new(0);
            run_guide_opening(dir.path(), &how, no_open, &opened, || Refresh::Renewed);
        })
    }

    #[test]
    fn the_user_is_told_why_the_browser_opened_unless_notifications_are_off() {
        use crate::notify::Notify;
        // Titled with the program's name, which the test binary's is not ssoxy.
        let shown = notified(Notify::Always, false);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].ends_with(
                " is renewing your session: Ssoxy opened app.test in Chrome to renew the \
                 session. It asks you to sign in only if that does not work."
            ),
            "{shown:?}"
        );
        assert!(notified(Notify::Never, false).is_empty(), "--notify never");
        assert!(
            notified(Notify::Always, true).is_empty(),
            "nothing opened, nothing to explain"
        );
    }
}
