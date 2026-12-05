//! Before a screen method (`ssoxy-ui`, `ssoxy-capture`) takes the keyboard and mouse: one ssoxy
//! process at a time, and only once the user agreed in a dialog. If the user then types or clicks,
//! the method stops ([`Interrupted`]) and asks whether to try again. See docs/adr/0011-dialogs.md.
use crate::{
    ask::{self, Answer, Question},
    notify,
};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the question waits for an answer; no answer counts as Not now.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// After a Not now, how long a takeover fails at once instead of asking again: the once-a-minute
/// rhythm of ssoxy's other prompts, so a client retrying in a loop cannot pop a dialog per call.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(60);
/// How long a takeover waits for another ssoxy process to give the screen back: its question and
/// a few reads.
const WAIT_FOR_SCREEN: Duration = Duration::from_secs(180);

/// When the user last declined, in this process, and the error that said so.
static DECLINED: Mutex<Option<(Instant, String)>> = Mutex::new(None);
/// Whether the user just agreed to a takeover in another dialog (the sign-in guide's Continue).
static GRANTED: AtomicBool = AtomicBool::new(false);

/// The screen, held: no other ssoxy process takes it until this drops.
pub struct Screen(#[cfg_attr(not(test), expect(dead_code))] Option<File>);

/// Waits for any other ssoxy process to finish with the screen, and holds it. The lock is in `dir`
/// (`--state-dir`) if given, else in the cache directory; without one, it goes ahead unlocked, as
/// ssoxy did before it locked.
pub fn lock(dir: Option<&Path>) -> anyhow::Result<Screen> {
    let Some(dir) = crate::expiry::login::cache_base(dir) else {
        return Ok(Screen(None));
    };
    let _ = std::fs::create_dir_all(&dir);
    lock_in(&dir, WAIT_FOR_SCREEN)
}

fn lock_in(dir: &Path, wait: Duration) -> anyhow::Result<Screen> {
    let Ok(file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("screen.lock"))
    else {
        return Ok(Screen(None));
    };
    let deadline = Instant::now() + wait;
    let mut told = false;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Screen(Some(file))),
            Err(TryLockError::WouldBlock) if crate::ask::closing() => {
                anyhow::bail!("ssoxy is stopping")
            }
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                if !std::mem::replace(&mut told, true) {
                    eprintln!("ssoxy: waiting for another ssoxy process to finish with the screen");
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(TryLockError::WouldBlock) => anyhow::bail!(
                "another ssoxy process kept the screen for {} seconds; retry once it is done",
                wait.as_secs()
            ),
            // A file system without locks: go ahead, as ssoxy did before it locked.
            Err(TryLockError::Error(_)) => return Ok(Screen(None)),
        }
    }
}

/// The user declined a takeover: the method left the screen alone.
#[derive(Debug)]
pub struct Declined(pub String);

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Declined {}

/// Asks whether the method may take the screen to do `what` (such as `read https://app.test`),
/// with `text` saying what it does there. Call it holding the [`lock`]. Returns whether the user
/// answered a dialog. Without one, it shows `heads_up` and counts down as before
/// ([`notify::heads_up`]) and returns false. Blocking.
pub fn consent(what: &str, text: &str, heads_up: &str) -> Result<bool, Declined> {
    if GRANTED.swap(false, Ordering::Relaxed) {
        return Ok(true);
    }
    let program = notify::program();
    let mut declined = DECLINED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, why)) = &*declined
        && at.elapsed() < ASK_AGAIN_AFTER
    {
        return Err(Declined(why.clone()));
    }
    let heading = format!("Can {program} use your screen?");
    let answer = ask::question(&Question {
        heading: &heading,
        text,
        yes: "Use the screen",
        no: "Not now",
        yes_by_default: false,
        warning: true,
        wait: ANSWER_WITHIN,
        done: || false,
    });
    match answer {
        Some(Answer::Yes) => Ok(true),
        None => {
            notify::heads_up(heads_up);
            Ok(false)
        }
        Some(answer) => {
            let when = if answer == Answer::No {
                "you chose Not now when"
            } else {
                "nobody answered within a minute when"
            };
            let why = format!(
                "{program} did not {what}: {when} it asked to use your screen. It asks again on a \
                 request a minute later"
            );
            *declined = Some((Instant::now(), why.clone()));
            eprintln!("ssoxy: left the screen alone, as you answered");
            Err(Declined(why))
        }
    }
}

/// The user typed or clicked while a screen method drove the browser, so it stopped before its
/// next keys could land in what they were doing.
#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped because you used the keyboard or mouse while ssoxy was typing")
    }
}

impl std::error::Error for Interrupted {}

/// After an [`Interrupted`] takeover, asks whether to try again, with `text` saying what that
/// does. Try again counts as the user's consent. Cancel or no answer fails the request, and the
/// takeovers of the next minute, as Not now does ([`consent`]); without a dialog only this request
/// fails. Blocking.
pub fn try_again(what: &str, text: &str) -> Result<(), Declined> {
    let program = notify::program();
    let heading = format!("{program} stopped when you used the keyboard or mouse");
    let answer = ask::question(&Question {
        heading: &heading,
        text,
        yes: "Try again",
        no: "Cancel",
        yes_by_default: false,
        warning: true,
        wait: ANSWER_WITHIN,
        done: || false,
    });
    let stopped = format!(
        "{program} did not {what}: it stopped when you used the keyboard or mouse, so its keys \
         would not land in what you were doing"
    );
    let when = match answer {
        Some(Answer::Yes) => return Ok(()),
        None => {
            return Err(Declined(format!(
                "{stopped}. Retry once you can leave them alone for a few seconds"
            )));
        }
        Some(Answer::No) => "you chose Cancel",
        Some(Answer::Unanswered) => "nobody answered within a minute",
    };
    let why = format!("{stopped}, and {when}. It asks again on a request a minute later");
    *DECLINED.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), why.clone()));
    Err(Declined(why))
}

/// The user just agreed to the next takeover in another dialog (the sign-in guide's Continue):
/// [`consent`] lets one through without asking again while the [`Grant`] lives.
pub fn grant() -> Grant {
    GRANTED.store(true, Ordering::Relaxed);
    Grant(())
}

/// Consent given in another dialog. It lapses when dropped, so a read that never reached the
/// screen (the lock timed out, ssoxy is stopping) leaves none behind for a later takeover.
#[must_use]
pub struct Grant(());

impl Drop for Grant {
    fn drop(&mut self) {
        GRANTED.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::tests::{answering, asked};

    /// The tests below share the process-wide answers.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn one_process_at_a_time_holds_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock_in(dir.path(), Duration::ZERO).unwrap();
        assert!(held.0.is_some());
        let e = lock_in(dir.path(), Duration::from_millis(300))
            .err()
            .expect("a second holder waits, then gives up");
        assert!(e.to_string().contains("another ssoxy process"), "{e}");
        drop(held);
        assert!(lock_in(dir.path(), Duration::ZERO).unwrap().0.is_some());
    }

    #[test]
    fn a_not_now_holds_for_a_minute_without_asking_again() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        answering(&[Answer::No, Answer::Yes]);
        *DECLINED.lock().unwrap() = None;
        let e = consent("read S", "text", "heads-up").unwrap_err();
        assert!(e.0.contains("did not read S: you chose Not now"), "{}", e.0);
        assert!(consent("read S", "text", "heads-up").is_err());
        assert_eq!(asked().len(), 1, "the second call fails without a dialog");
        // A minute on, it asks again.
        *DECLINED.lock().unwrap() = Some((Instant::now() - ASK_AGAIN_AFTER, String::new()));
        assert!(consent("read S", "text", "heads-up").unwrap());
        assert_eq!(asked().len(), 2);
    }

    #[test]
    fn a_grant_lets_one_takeover_through_unasked() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        answering(&[Answer::No, Answer::No]);
        *DECLINED.lock().unwrap() = None;
        let granted = grant();
        assert!(consent("read S", "text", "heads-up").unwrap());
        assert!(asked().is_empty());
        assert!(consent("read S", "text", "heads-up").is_err(), "only one");
        drop(granted);
        // A grant whose read never reached the screen lapses with it.
        *DECLINED.lock().unwrap() = None;
        drop(grant());
        assert!(consent("read S", "text", "heads-up").is_err());
        assert_eq!(asked().len(), 2, "asked again, since the grant had lapsed");
        *DECLINED.lock().unwrap() = None;
    }

    #[test]
    fn try_again_goes_on_and_cancel_holds_for_a_minute() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        answering(&[Answer::Yes, Answer::No]);
        *DECLINED.lock().unwrap() = None;
        assert!(try_again("read S", "text").is_ok());
        let e = try_again("read S", "text").unwrap_err();
        assert!(
            e.0.contains("did not read S: it stopped when you used the keyboard"),
            "{}",
            e.0
        );
        assert!(e.0.contains("you chose Cancel"), "{}", e.0);
        assert_eq!(asked().len(), 2);
        // The next takeover fails without a dialog, saying why.
        let again = consent("read S", "text", "heads-up").unwrap_err();
        assert_eq!(again.0, e.0);
        assert_eq!(asked().len(), 2);
        *DECLINED.lock().unwrap() = None;
    }
}
