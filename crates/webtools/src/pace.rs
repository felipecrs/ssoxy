//! What every ssoxy process of this user shares about a host (ADR 0109), in files in the data
//! folder: `<host>`, locked while one of its paced pages loads and written when the load ends, and
//! `<host>.check`, written when a bot check on it reached the user. Their times are the state.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// How long searches that name no engine leave one alone after its bot check reached the user. A
/// judgment: nothing documents how long a site stays wary.
pub(crate) const REST: Duration = Duration::from_secs(30 * 60);

/// How often a load that waits for its turn looks again.
const LOOK: Duration = Duration::from_millis(200);

/// One load's turn at a host: no other ssoxy process loads a paced page of it until this drops,
/// which writes when the load ended.
pub(crate) struct Turn {
    file: File,
    used: bool,
}

impl Turn {
    /// Gives the turn back as it was: nothing was loaded.
    pub(crate) fn unused(mut self) {
        self.used = false;
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.used {
            let _ = self.file.write_all(b".");
        }
    }
}

/// Waits for a turn at `host` that starts `gap` after the last one ended. `None`, without a wait,
/// when the file can't be used: the page still loads, at the process's own pace.
// shortcut: no queue, so whoever looks first after a release goes next; add one if calls starve.
pub(crate) async fn turn(dir: &Path, host: &str, gap: Duration) -> Option<Turn> {
    let file = open(dir, host)?;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => tokio::time::sleep(LOOK).await,
            Err(TryLockError::Error(_)) => return None,
        }
    }
    // A call that gives up during this wait drops `file`, not a `Turn`: nothing was loaded.
    if let Some(since) = since(&file) {
        tokio::time::sleep(gap.saturating_sub(since)).await;
    }
    Some(Turn { file, used: true })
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

fn open(dir: &Path, name: &str) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    options.open(dir.join(name)).ok()
}

/// How long ago `file` was last written; `None` when it never was.
fn since(file: &File) -> Option<Duration> {
    let meta = file.metadata().ok().filter(|m| m.len() > 0)?;
    let at = meta.modified().ok()?;
    Some(SystemTime::now().duration_since(at).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::Instant;

    const GAP: Duration = Duration::from_secs(10);

    /// Each call opens the file anew, so the two lock it as two processes do.
    #[tokio::test(start_paused = true)]
    async fn one_load_at_a_time_and_a_gap_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let began = Instant::now();
        let first = turn(dir.path(), "a.example", GAP).await.unwrap();
        assert_eq!(began.elapsed(), Duration::ZERO, "nothing came before it");
        let second = turn(dir.path(), "a.example", GAP);
        tokio::pin!(second);
        let waited = tokio::time::timeout(GAP * 3, &mut second).await;
        assert!(waited.is_err(), "the first load is still on");
        // Another host has a turn of its own.
        assert!(turn(dir.path(), "b.example", GAP).await.is_some());
        drop(first);
        let released = Instant::now();
        second.await.unwrap();
        // The file's time is the real clock's, which barely moved.
        assert!(released.elapsed() > GAP / 2, "{:?}", released.elapsed());
        // A turn given back unused leaves the last load's time as it was.
        turn(dir.path(), "c.example", GAP).await.unwrap().unused();
        let again = Instant::now();
        turn(dir.path(), "c.example", GAP).await.unwrap();
        assert_eq!(again.elapsed(), Duration::ZERO);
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
}
