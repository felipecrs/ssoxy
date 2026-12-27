//! Actions: things an agent does in the user's signed-in session, each one confirmed by the user.
//! A recipe, as data, says how to do one thing on one site; `ssoxy web` keeps recipes in its
//! site catalog and drives the browser. See docs/adr/0019-agent-actions.md.
//!
//! - [`recipe`]: the format, data only: no script and no typing.
//! - [`list`]: what an action could be done to now, read-only.
//! - [`confirm`]: the question the user answers, and the plan the answer binds to.
//! - [`run`]: the steps, in a [`run::Tab`], with [`guard`]'s checks before every click.
//! - [`log`]: the audit log and the daily limit.
pub mod confirm;
pub mod guard;
pub mod list;
pub mod log;
pub mod recipe;
pub mod run;

use anyhow::Context;
pub use jiff::Timestamp;
use list::Item;
use log::{ACTING, Confirmed, Entry, Log};
use recipe::Action;
use run::{Outcome, Tab};
use serde::Serialize;
use std::collections::BTreeMap;
pub use tokio_util::sync::CancellationToken;

/// One confirmed run: which action, on which site, with which values, and how the user said yes.
pub struct Job<'a> {
    /// The site's catalog id, such as `meliuz`, which the log and the daily limit count by.
    pub site: &'a str,
    /// The site's name as people know it, for messages.
    pub name: &'a str,
    /// The action's id in the site's catalog entry, and the action.
    pub action: &'a str,
    pub recipe: &'a Action,
    pub params: &'a BTreeMap<String, String>,
    pub confirmed: Confirmed,
    /// The MCP host's name, when it gave one.
    pub host: Option<&'a str>,
    /// Whether the recipe is ssoxy's own: only then may a purchase button be clicked, and only
    /// at a total of zero.
    pub built_in: bool,
}

/// What came of one item.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Acted {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(flatten)]
    pub outcome: Outcome,
    /// It ended by handing the user to another site, in the tab ssoxy leaves them.
    #[serde(skip)]
    pub handed: bool,
    /// The page of its first click that went out, or may have: running it again carries it on.
    #[serde(skip)]
    pub clicked: Option<String>,
}

/// Runs a confirmed job on `items`, one after another, logging each, under the site's lock.
/// Stops early at the action's daily limit, when an item needs the user (the rest would too),
/// when the log can't be written, and when `stop` is cancelled: the item running then ends where
/// it is, and is logged as stopped. `before` is how the first item ended when it stopped for the
/// user: it was counted then, and a click made then stays made.
pub async fn act<T: Tab>(
    job: &Job<'_>,
    items: &[Item],
    tab: &mut T,
    log: &Log,
    stop: &CancellationToken,
    before: Option<&Acted>,
) -> Vec<Acted> {
    let mut out = Vec::new();
    // One process at a time counts the day's items and acts: two can't both take the last one.
    let lock = log.lock(job.site).await;
    let mut halt: Option<String> = lock
        .as_ref()
        .err()
        .map(|e| format!("not run: the audit log can't be locked ({e:#})"));
    let per_day = job.recipe.per_day();
    let mut left = log.left(job.site, Timestamp::now(), per_day);
    for (n, item) in items.iter().enumerate() {
        let before = before.filter(|_| n == 0);
        let counted = before.is_some();
        let mut clicked = before.and_then(|b| b.clicked.clone());
        let mut handed = false;
        let outcome = match &halt {
            Some(why) => Outcome::Failed { why: why.clone() },
            None if !item.is_open() => Outcome::Failed {
                why: format!("not run: it is `{}`, not `open`", item.state),
            },
            // Not begun, so not logged, and it doesn't count.
            None if stop.is_cancelled() => Outcome::Failed {
                why: "not run: the run was cancelled".into(),
            },
            None if left == 0 && !counted => Outcome::Failed {
                why: format!(
                    "this action runs on at most {per_day} items a day on {}; try again tomorrow",
                    job.name
                ),
            },
            None => {
                let o = tokio::select! {
                    biased;
                    () = stop.cancelled() => Outcome::Failed {
                        why: "stopped: the run was cancelled".into(),
                    },
                    o = one(job, item, tab, log, &mut clicked) => o,
                };
                // A cancel drops `one` wherever it is, past a click too.
                let o = o.after_click(clicked.as_deref());
                // Every item begun is logged with how it ended, a cancelled one too: it counts.
                if !counted {
                    left -= 1;
                }
                let line = Entry {
                    again: counted,
                    ..entry(job, item, &o)
                };
                if let Err(e) = log.append(&line) {
                    halt = Some(format!("not run: the audit log can't be written ({e:#})"));
                }
                if stop.is_cancelled() {
                    halt = Some("not run: the run was cancelled".into());
                }
                if matches!(o, Outcome::NeedsUser { .. }) {
                    halt = Some("not run: an earlier item needs you first".into());
                }
                // Done, and off the action's sites right after: the hand-off, not a `stop_if`
                // done (which stays on them) nor a stop by the guard (which isn't done).
                // The extension's hand-off gives the tab away as the click lands, done or not,
                // and then refuses to say where it is.
                if tab.handed() {
                    handed = true;
                } else if matches!(o, Outcome::Done { .. }) && job.recipe.hands_off() {
                    handed = tab.url().await.is_ok_and(|u| !job.recipe.allows(&u));
                }
                // The next item would take that tab away from the user.
                if handed {
                    halt = Some(
                        "not run: the item before handed you a tab to finish in; run the action \
                         again for this one"
                            .into(),
                    );
                }
                o
            }
        };
        out.push(Acted {
            id: item.id.clone(),
            title: item.title.clone(),
            url: item.url.clone(),
            // One not run again after a click isn't `failed` either.
            outcome: outcome.after_click(clicked.as_deref()),
            handed,
            clicked,
        });
    }
    out
}

/// The log line for `item`, with how it ended.
fn entry(job: &Job<'_>, item: &Item, o: &Outcome) -> Entry {
    let (kind, detail, cause) = match o {
        Outcome::Done { detail } => ("done", detail.clone(), None),
        Outcome::NeedsUser { why, cause, .. } => ("needs_user", why.clone(), cause.clone()),
        Outcome::Failed { why } => ("failed", why.clone(), None),
        Outcome::Unknown { why, .. } => ("unknown", why.clone(), None),
    };
    Entry {
        outcome: kind.into(),
        detail,
        cause,
        ..acting(job, item, "")
    }
}

/// The line written before a page load or click on `item`.
fn acting(job: &Job<'_>, item: &Item, what: &str) -> Entry {
    Entry {
        at: Timestamp::now(),
        site: job.site.to_owned(),
        action: job.action.to_owned(),
        item: item.title.clone(),
        url: item.url.clone().unwrap_or_default(),
        params: job.params.clone(),
        confirmed: job.confirmed,
        host: job.host.map(str::to_owned),
        outcome: ACTING.into(),
        detail: what.to_owned(),
        cause: None,
        again: false,
    }
}

/// Runs the job on one item, writing each step to the log before it acts.
async fn one<T: Tab>(
    job: &Job<'_>,
    item: &Item,
    tab: &mut T,
    log: &Log,
    clicked: &mut Option<String>,
) -> Outcome {
    let acting = |what: &str| {
        log.append(&acting(job, item, what))
            .context("not done: the audit log can't be written")
    };
    run::run(job, item, tab, &acting, clicked).await
}

#[cfg(test)]
mod tests;
