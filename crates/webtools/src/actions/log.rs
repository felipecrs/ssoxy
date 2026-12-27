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
    /// The site's catalog id, such as `meliuz`.
    pub site: String,
    pub action: String,
    pub item: String,
    pub url: String,
    /// The agent's values, as the user confirmed them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, String>,
    pub confirmed: Confirmed,
    /// The MCP host's name, when it gave one. It was `host` until the local log named the site's
    /// host `host` in every event.
    #[serde(
        default,
        rename = "client",
        alias = "host",
        skip_serializing_if = "Option::is_none"
    )]
    pub host: Option<String>,
    /// `done`, `needs_user`, `failed` or `unknown`; [`ACTING`] before a page load or click.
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

    /// Appends one line. A line is written whole, before the next item runs. The page's address
    /// loses its query, and what the page said is cut: the log is a record of what ssoxy did, not
    /// a copy of a page.
    pub fn append(&self, e: &Entry) -> Result<()> {
        use ssoxy_core::log::{clip, redact_url, redact_urls};
        let note = |text: &str| clip(&redact_urls(text), 300);
        let kept = Entry {
            url: redact_url(&e.url),
            detail: note(&e.detail),
            // A frame's address, a path, a title or a mark, and the page.
            cause: e.cause.as_deref().map(note),
            ..e.clone()
        };
        ssoxy_core::log::append(&self.path, EVENT, &kept)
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
        let day = |t: Timestamp| t.as_second().div_euclid(86_400);
        // A rotation sets the log aside as a whole, and today's items may be in either half.
        // Both files are opened before either is read, the current one first: a rotation in
        // between then moves what we hold open into `.1`, and a line may count twice (the safe
        // way), never be missed.
        let current = std::fs::File::open(&self.path);
        let older = std::fs::File::open(ssoxy_core::log::older(&self.path));
        [older, current]
            .into_iter()
            .filter_map(Result::ok)
            .flat_map(|f| std::io::BufReader::new(f).lines().map_while(Result::ok))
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
            action: "activate_coupons".into(),
            item: "Game".into(),
            url: "https://shop.test/".into(),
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
        log.append(&entry("shop", "2026-12-04T01:00:00Z")).unwrap();
        log.append(&entry("shop", "2026-12-04T23:59:00Z")).unwrap();
        log.append(&entry("shop", "2026-12-03T23:59:00Z")).unwrap();
        log.append(&entry("mall", "2026-12-04T12:00:00Z")).unwrap();
        let mut acting = entry("shop", "2026-12-04T12:00:00Z");
        acting.outcome = ACTING.into();
        log.append(&acting).unwrap();
        let now: Timestamp = "2026-12-04T12:00:00Z".parse().unwrap();
        assert_eq!(log.today("shop", now), 2);
        assert_eq!(log.left("shop", now, 20), 18);
        // The same item run again once the user answered its page: it counted the first time.
        let mut again = entry("shop", "2026-12-04T13:00:00Z");
        again.again = true;
        log.append(&again).unwrap();
        assert_eq!(log.today("shop", now), 2, "a rerun counts once");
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
        assert_eq!(log.today("shop", now), 3, "an unreadable line counts");
        // A line another event wrote is no action of this site's.
        let other = serde_json::json!({"at": "2026-12-04T12:00:00Z", "site": "shop"});
        ssoxy_core::log::append(log.path(), "other", &other).unwrap();
        assert_eq!(
            log.today("shop", now),
            3,
            "another event's line is no action"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn one_holder_of_a_sites_lock_at_a_time() {
        let dir = std::env::temp_dir().join(format!("ssoxy-actions-lock-{}", std::process::id()));
        let log = Log::new(dir.join("actions.jsonl"));
        let held = log.lock("shop").await.unwrap();
        let path = dir.join("actions-shop.lock");
        let other = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(other.try_lock().is_err(), "a second holder waits");
        assert!(
            log.lock("mall").await.is_ok(),
            "another site's lock is free"
        );
        drop(held);
        assert!(other.try_lock().is_ok());
        drop(other);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_log_keeps_an_address_without_its_query_and_a_page_note_short() {
        let dir = tempfile::tempdir().unwrap();
        let log = Log::new(dir.path().join("log.jsonl"));
        let mut e = entry("shop", "2026-12-04T01:00:00Z");
        e.url = "https://shop.test/coupons?code=SECRET#x".into();
        e.detail = "x".repeat(1000);
        e.cause = Some("mark `x` on https://shop.test/frame?token=SECRET".into());
        log.append(&e).unwrap();
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
        assert!(
            text.contains(r#""url":"https://shop.test/coupons?…""#),
            "{text}"
        );
        assert!(text.contains(r#""client":"claude-code""#), "{text}");
        assert!(text.len() < 700, "{} bytes", text.len());
        // A line an older version wrote, with the client under its old name, still reads.
        let old = text.replace(r#""client""#, r#""host""#);
        assert_eq!(
            serde_json::from_str::<Entry>(&old).unwrap().host.as_deref(),
            Some("claude-code")
        );
    }

    #[test]
    fn the_daily_limit_counts_what_a_rotation_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let log = Log::new(dir.path().join("log.jsonl"));
        log.append(&entry("shop", "2026-12-04T01:00:00Z")).unwrap();
        std::fs::rename(log.path(), ssoxy_core::log::older(log.path())).unwrap();
        log.append(&entry("shop", "2026-12-04T02:00:00Z")).unwrap();
        let now: Timestamp = "2026-12-04T12:00:00Z".parse().unwrap();
        assert_eq!(log.today("shop", now), 2);
    }
}
