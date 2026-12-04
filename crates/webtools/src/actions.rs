//! Actions: things an agent does in the user's signed-in session, each one confirmed by the user.
//! A recipe, as data, says how to do one thing on one site; ssoxy-webtools keeps recipes in its
//! site catalog and drives the browser. See docs/adr/0019-agent-actions.md.
//!
//! - [`recipe`]: the format, data only: no script, and typing only the agent's declared params.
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

pub use jiff::Timestamp;
use list::Item;
use log::{Confirmed, Entry, Log};
use recipe::Action;
use run::{Outcome, Pace, Tab};
use serde::Serialize;
use std::collections::BTreeMap;

/// One confirmed run: which action, on which site, with which values, and how the user said yes.
pub struct Job<'a> {
    /// The site's catalog id, such as `gog`, which the log and the daily limit count by.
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
}

/// Runs a confirmed job on `items`, one after another, logging each. Stops early at the action's
/// daily limit, when an item needs the user (the rest would too), and when the log can't be
/// written.
pub async fn act<T: Tab>(
    job: &Job<'_>,
    items: &[Item],
    tab: &mut T,
    pace: &Pace,
    log: &Log,
) -> Vec<Acted> {
    let mut out = Vec::new();
    let mut stop: Option<String> = None;
    for item in items {
        let outcome = match &stop {
            Some(why) => Outcome::Failed { why: why.clone() },
            None if !item.is_open() => Outcome::Failed {
                why: format!("not run: it is `{}`, not `open`", item.state),
            },
            None if log.left(job.site, Timestamp::now(), job.recipe.per_day()) == 0 => {
                Outcome::Failed {
                    why: format!(
                        "this action runs on at most {} items a day on {}; try again tomorrow",
                        job.recipe.per_day(),
                        job.name
                    ),
                }
            }
            None => {
                let o = run::run(job.name, job.recipe, item, job.params, tab, pace).await;
                let (kind, detail) = match &o {
                    Outcome::Done { detail } => ("done", detail.clone()),
                    Outcome::NeedsYou { why, .. } => ("needs_you", why.clone()),
                    Outcome::Failed { why } => ("failed", why.clone()),
                };
                let entry = Entry {
                    at: Timestamp::now(),
                    site: job.site.to_owned(),
                    action: job.action.to_owned(),
                    item: item.title.clone(),
                    url: item.url.clone().unwrap_or_default(),
                    params: job.params.clone(),
                    confirmed: job.confirmed,
                    host: job.host.map(str::to_owned),
                    outcome: kind.into(),
                    detail,
                };
                if let Err(e) = log.append(&entry) {
                    stop = Some(format!("not run: the audit log can't be written ({e:#})"));
                }
                if matches!(o, Outcome::NeedsYou { .. }) {
                    stop = Some("not run: an earlier item needs you first".into());
                }
                o
            }
        };
        out.push(Acted {
            id: item.id.clone(),
            title: item.title.clone(),
            url: item.url.clone(),
            outcome,
        });
    }
    out
}

#[cfg(test)]
mod tests;
