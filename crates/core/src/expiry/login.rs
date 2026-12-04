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
}

impl Default for SignIn {
    fn default() -> Self {
        Self {
            browser: "your browser".to_owned(),
            then: None,
            after: None,
            takes_screen: false,
            settles: Duration::ZERO,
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

/// Opens the login page with `open` and asks the user in a dialog to sign in, then click
/// Continue. Continue re-reads the session with `reread`: until it is renewed, the dialog shows
/// again with what went wrong. `held` is this wrapper's claim from [`start`], and the cooldown
/// starts again when the dialog closes, so a closed dialog does not come back at once. Blocking.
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
) -> Guide {
    if !no_open {
        open();
    }
    with(&RENEWED, |r| r.store(false, Ordering::Relaxed));
    with(&GUIDING, |g| g.store(true, Ordering::Relaxed));
    let host = target.host_str().unwrap_or_default();
    let steps = instructions(how, login_url, !no_open);
    let (mut heading, mut text) = (format!("Sign in to {host}"), steps.clone());
    let guided = loop {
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

/// The test hook behind `--state-dir`: where ssoxy keeps its dedupe files and locks.
pub const STATE_DIR_ENV: &str = "SSOXY_STATE_DIR";

/// `dir` if given, else [`STATE_DIR_ENV`], else `<cache>/ssoxy`. Core's own tests keep state only
/// in a folder they name: none in the user's, and none left behind.
pub(crate) fn cache_base(dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(test) && dir.is_none() {
        return None;
    }
    base(dir, std::env::var_os(STATE_DIR_ENV))
}

/// [`cache_base`] with `env` as [`STATE_DIR_ENV`]'s value.
fn base(dir: Option<&Path>, env: Option<std::ffi::OsString>) -> Option<PathBuf> {
    match (dir, env.filter(|d| !d.is_empty())) {
        (Some(d), _) => Some(d.to_path_buf()),
        (None, Some(d)) => Some(d.into()),
        (None, None) => Some(dirs::cache_dir()?.join("ssoxy")),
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

    /// Runs [`guide`] for `https://app.test/api`, with `reread` as Continue's read.
    fn run_guide(dir: &Path, how: &SignIn, reread: impl FnMut() -> Refresh) -> Guide {
        let target = Url::parse("https://app.test/api").unwrap();
        let login = Url::parse("https://app.test/login").unwrap();
        let Start::Here(held) = start(&target, Some(dir)) else {
            panic!("another guide holds the site");
        };
        let guided = guide(held, &target, &login, Some(dir), false, how, || {}, reread);
        assert!(!guiding(), "the guide is over");
        guided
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
    fn the_state_dir_is_the_one_named_then_the_env_s_then_the_user_s() {
        let (named, env) = (Path::new("named"), Some("env".into()));
        assert_eq!(base(Some(named), env.clone()), Some(named.into()));
        assert_eq!(base(None, env), Some("env".into()));
        let theirs = dirs::cache_dir().map(|d| d.join("ssoxy"));
        assert_eq!(base(None, Some("".into())), theirs);
        assert_eq!(base(None, None), theirs);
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
}
