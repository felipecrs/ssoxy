//! The audit log of actions, the `action` events of ssoxy's local log (`log.jsonl` in its data
//! folder, ADR 0042) or of the file the caller names: an `acting` line before each page load and
//! click, and one line per item an action ran on, whatever came of it (a cancelled one too: it
//! counts toward the daily limit). It holds no cookies and none of the keys or codes a store
//! hands out: those go only to the user, in the result.
use anyhow::{Context, Result};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// How the user said yes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Confirmed {
    /// The MCP host's form (elicitation).
    Form,
    /// ssoxy's own dialog.
    Dialog,
    /// A prompt in the terminal that ran `ssoxy web actions run`.
    Terminal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub at: Timestamp,
    /// The site's catalog id, such as `gog`.
    pub site: String,
    pub action: String,
    pub item: String,
    pub url: String,
    /// The agent's values, as the user confirmed them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, String>,
    pub confirmed: Confirmed,
    /// The MCP host's name, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// `done`, `needs_user` or `failed`; [`ACTING`] before a page load or click.
    pub outcome: String,
    pub detail: String,
    /// What a guard matched when it stopped the item for the user: an element (a captcha's
    /// frame address), a path or a title, or the recipe's sign-in mark, and the page or frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// The item ran once more, after the user answered the page that stopped it: it counted
    /// toward the daily limit the first time only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

/// The outcome of a line written before a page load or click, saying which.
pub const ACTING: &str = "acting";

/// The `event` of an action's line in the local log.
pub const EVENT: &str = "action";

pub struct Log {
    path: PathBuf,
}

impl Log {
    pub fn new(path: impl Into<PathBuf>) -> Log {
        Log { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one line. A line is written whole, before the next item runs.
    pub fn append(&self, e: &Entry) -> Result<()> {
        ssoxy_core::log::append(&self.path, EVENT, e)
    }

    /// Holds `site`'s lock until the file is dropped, so that one process at a time counts the
    /// day's items and acts: two ssoxy processes can't both take the last one.
    pub async fn lock(&self, site: &str) -> Result<std::fs::File> {
        let path = self.path.with_file_name(format!("actions-{site}.lock"));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        tokio::task::spawn_blocking(move || f.lock().map(|()| f))
            .await?
            .with_context(|| format!("locking {}", path.display()))
    }

    /// Items acted on for `site` on `now`'s day (UTC). Lines it can't read count too: better to
    /// stop early than to let a damaged log lift the limit.
    pub fn today(&self, site: &str, now: Timestamp) -> usize {
        let Ok(f) = std::fs::File::open(&self.path) else {
            return 0;
        };
        let day = |t: Timestamp| t.as_second().div_euclid(86_400);
        std::io::BufReader::new(f)
            .lines()
            .map_while(Result::ok)
            .filter(|l| match serde_json::from_str::<Entry>(l) {
                Ok(e) => {
                    ssoxy_core::log::event(l).as_deref() == Some(EVENT)
                        && e.site == site
                        && day(e.at) == day(now)
                        && e.outcome != ACTING
                        && !e.again
                }
                // Another event's line, which `Entry` can't read, is no action of this site's.
                Err(_) => ssoxy_core::log::event(l).is_none() && !l.trim().is_empty(),
            })
            .count()
    }

    /// How many more items `site` may be acted on today, under a limit of `per_day`, so a loop
    /// can't keep acting or retrying.
    pub fn left(&self, site: &str, now: Timestamp, per_day: u32) -> usize {
        (per_day as usize).saturating_sub(self.today(site, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn entry(site: &str, at: &str) -> Entry {
        Entry {
            at: at.parse().unwrap(),
            site: site.into(),
            action: "claim_free_games".into(),
            item: "Game".into(),
            url: "https://www.gog.com/".into(),
            params: Default::default(),
            confirmed: Confirmed::Form,
            host: Some("claude-code".into()),
            outcome: "done".into(),
            detail: "done".into(),
            cause: None,
            again: false,
        }
    }

    #[test]
    fn counts_a_sites_items_per_utc_day() {
        let dir = std::env::temp_dir().join(format!("ssoxy-actions-log-{}", std::process::id()));
        let log = Log::new(dir.join("actions.jsonl"));
        let _ = std::fs::remove_file(log.path());
        log.append(&entry("gog", "2026-12-04T01:00:00Z")).unwrap();
        log.append(&entry("gog", "2026-12-04T23:59:00Z")).unwrap();
        log.append(&entry("gog", "2026-12-03T23:59:00Z")).unwrap();
        log.append(&entry("epic", "2026-12-04T12:00:00Z")).unwrap();
        let mut acting = entry("gog", "2026-12-04T12:00:00Z");
        acting.outcome = ACTING.into();
        log.append(&acting).unwrap();
        let now: Timestamp = "2026-12-04T12:00:00Z".parse().unwrap();
        assert_eq!(log.today("gog", now), 2);
        assert_eq!(log.left("gog", now, 20), 18);
        // The same item run again once the user answered its page: it counted the first time.
        let mut again = entry("gog", "2026-12-04T13:00:00Z");
        again.again = true;
        log.append(&again).unwrap();
        assert_eq!(log.today("gog", now), 2, "a rerun counts once");
        let line = std::fs::read_to_string(log.path()).unwrap();
        assert!(
            line.lines()
                .next()
                .unwrap()
                .contains("\"confirmed\":\"form\"")
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(log.path())
            .unwrap()
            .write_all(b"{broken\n")
            .unwrap();
        assert_eq!(log.today("gog", now), 3, "an unreadable line counts");
        // A line another event wrote is no action of this site's.
        let other = serde_json::json!({"at": "2026-12-04T12:00:00Z", "site": "gog"});
        ssoxy_core::log::append(log.path(), "other", &other).unwrap();
        assert_eq!(
            log.today("gog", now),
            3,
            "another event's line is no action"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn one_holder_of_a_sites_lock_at_a_time() {
        let dir = std::env::temp_dir().join(format!("ssoxy-actions-lock-{}", std::process::id()));
        let log = Log::new(dir.join("actions.jsonl"));
        let held = log.lock("gog").await.unwrap();
        let path = dir.join("actions-gog.lock");
        let other = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(other.try_lock().is_err(), "a second holder waits");
        assert!(
            log.lock("epic").await.is_ok(),
            "another site's lock is free"
        );
        drop(held);
        assert!(other.try_lock().is_ok());
        drop(other);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
