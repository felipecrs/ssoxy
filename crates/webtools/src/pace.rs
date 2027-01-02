//! What every ssoxy process of this user shares about a host (ADR 0109), in files in the data
//! folder: `<host>`, locked while one of its paced pages loads and written when the load ends,
//! `<host>.check`, written when a bot check on it reached the user, and `<host>.ask`, locked while
//! a check waits for the user and written when they gave no answer (ADR 0111). Their times, locks
//! and lengths are the state.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// How long searches that name no engine leave one alone after its bot check reached the user. A
/// judgment: nothing documents how long a site stays wary.
pub(crate) const REST: Duration = Duration::from_secs(30 * 60);

/// How often a load that waits for another's turn looks again.
pub(crate) const LOOK: Duration = Duration::from_millis(200);

/// How far ahead of the clock a file's time may be. Past it the clock was set back, and the time
/// counts for nothing rather than stretch a wait or a rest by as much.
const AHEAD: Duration = Duration::from_secs(60);

/// The failure of a load that gave way to a bot check (`Load::give_way`).
#[derive(Debug)]
pub(crate) struct Rested;

impl std::fmt::Display for Rested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a bot check rested the host while the load waited for its turn")
    }
}

impl std::error::Error for Rested {}

/// One load's turn at a host: no other ssoxy process loads a paced page of it until this drops,
/// which writes when the load ended.
pub(crate) struct Turn {
    file: File,
    used: AtomicBool,
}

impl Turn {
    /// Gives the turn back as it was: nothing was loaded.
    pub(crate) fn unused(&self) {
        self.used.store(false, Ordering::Relaxed);
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if *self.used.get_mut() {
            let _ = self.file.write_all(b".");
        }
    }
}

/// The turn at `host`, when no other load has it and `gap` has passed since the last one ended;
/// else how long to wait before looking again. It never waits itself, so a caller may hold a tab
/// meanwhile. `Ok(None)` when the file can't be used: the page still loads, at the process's own
/// pace.
// shortcut: no queue, so whoever looks first after a release goes next; add one if calls starve.
pub(crate) fn turn(dir: &Path, host: &str, gap: Duration) -> Result<Option<Turn>, Duration> {
    let Some(file) = open(dir, host) else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(LOOK),
        Err(TryLockError::Error(_)) => return Ok(None),
    }
    // An early return drops `file`, which lets go of the lock.
    match since(&file).map(|ago| gap.saturating_sub(ago)) {
        Some(left) if !left.is_zero() => Err(left),
        _ => Ok(Some(Turn {
            file,
            used: AtomicBool::new(true),
        })),
    }
}

/// Notes that a bot check on `host` reached the user.
pub(crate) fn checked(dir: &Path, host: &str) {
    if let Some(mut file) = open(dir, &format!("{host}.check")) {
        let _ = file.write_all(b".");
    }
}

/// How much longer `host` rests after the last bot check that reached the user, while it does.
pub(crate) fn resting(dir: &Path, host: &str) -> Option<Duration> {
    let file = File::open(dir.join(format!("{host}.check"))).ok()?;
    REST.checked_sub(since(&file)?)
        .filter(|left| !left.is_zero())
}

/// A bot check of a host while it waits for the user, in this process or another: paced loads of
/// the host wait for that one answer instead of opening a tab of their own (ADR 0111). Dropping it
/// says the wait is over, and they load.
pub(crate) struct Asking(File);

impl Asking {
    /// Marks `host`'s check as waiting. None when another one already is, or the file can't be
    /// used.
    pub(crate) fn start(dir: &Path, host: &str) -> Option<Asking> {
        let file = open(dir, &format!("{host}.ask"))?;
        file.try_lock().ok()?;
        file.set_len(0).ok()?;
        Some(Asking(file))
    }

    /// The user gave no answer: the loads that waited give up too.
    pub(crate) fn unanswered(mut self) {
        let _ = self.0.write_all(b".");
    }
}

/// Whether a check of `host` waits for the user now.
pub(crate) fn asking(dir: &Path, host: &str) -> bool {
    File::open(dir.join(format!("{host}.ask")))
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

/// Whether the last check of `host` that waited got no answer.
pub(crate) fn unanswered(dir: &Path, host: &str) -> bool {
    std::fs::metadata(dir.join(format!("{host}.ask"))).is_ok_and(|m| m.len() > 0)
}

fn open(dir: &Path, name: &str) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    options.open(dir.join(name)).ok()
}

/// How long ago `file` was last written; `None` when it never was, or says a time more than
/// [`AHEAD`] of the clock. A time less ahead than that is now.
fn since(file: &File) -> Option<Duration> {
    let meta = file.metadata().ok().filter(|m| m.len() > 0)?;
    match SystemTime::now().duration_since(meta.modified().ok()?) {
        Ok(ago) => Some(ago),
        Err(ahead) => (ahead.duration() <= AHEAD).then_some(Duration::ZERO),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: Duration = Duration::from_secs(10);

    /// Each call opens the file anew, so the two lock it as two processes do.
    #[test]
    fn one_load_at_a_time_and_a_gap_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let first = turn(dir.path(), "a.example", GAP).unwrap();
        assert!(first.is_some(), "nothing came before it");
        let on = turn(dir.path(), "a.example", GAP).err();
        assert_eq!(on, Some(LOOK), "the first load is on");
        // Another host has a turn of its own.
        assert!(turn(dir.path(), "b.example", GAP).unwrap().is_some());
        drop(first);
        let left = turn(dir.path(), "a.example", GAP).err().unwrap();
        assert!(left > GAP / 2 && left <= GAP, "{left:?}");
    }

    #[test]
    fn a_host_rests_after_a_check_and_not_for_good() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resting(dir.path(), "a.example"), None);
        checked(dir.path(), "a.example");
        assert!(resting(dir.path(), "a.example").unwrap() > REST - GAP);
        assert_eq!(resting(dir.path(), "b.example"), None);
        let file = open(dir.path(), "a.example.check").unwrap();
        file.set_modified(SystemTime::now() - REST - GAP).unwrap();
        assert_eq!(resting(dir.path(), "a.example"), None);
    }

    /// Each call opens the file anew, so the two lock it as two processes do.
    #[test]
    fn one_check_of_a_host_waits_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!asking(dir.path(), "a.example"));
        let first = Asking::start(dir.path(), "a.example").unwrap();
        assert!(asking(dir.path(), "a.example"));
        assert!(asking(dir.path(), "a.example"), "looking takes nothing");
        assert!(!asking(dir.path(), "b.example"));
        assert!(Asking::start(dir.path(), "a.example").is_none());
        first.unanswered();
        assert!(!asking(dir.path(), "a.example"));
        assert!(unanswered(dir.path(), "a.example"));
        // The next one starts clean, and one that ends answered leaves nothing behind.
        drop(Asking::start(dir.path(), "a.example").unwrap());
        assert!(!unanswered(dir.path(), "a.example"));
    }

    /// A clock set back would otherwise stretch a rest, and a wait, by as much.
    #[test]
    fn a_time_far_ahead_of_the_clock_counts_for_nothing() {
        let dir = tempfile::tempdir().unwrap();
        checked(dir.path(), "a.example");
        drop(turn(dir.path(), "a.example", GAP));
        for name in ["a.example", "a.example.check"] {
            let file = open(dir.path(), name).unwrap();
            file.set_modified(SystemTime::now() + AHEAD * 10).unwrap();
        }
        assert_eq!(resting(dir.path(), "a.example"), None);
        assert!(turn(dir.path(), "a.example", GAP).unwrap().is_some());
    }
}
