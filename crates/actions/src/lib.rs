//! Actions: things an agent does in the user's signed-in session, each one confirmed by the user.
//! A recipe, as data, says how to do one thing on one site. See docs/adr/0019-agent-actions.md.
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

use anyhow::{Context, Result};
use jiff::Timestamp;
use list::Item;
use log::{Confirmed, Entry, Log};
use recipe::Actions;
use run::{Outcome, Pace, Tab};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A site and its actions.
#[derive(Debug, Clone)]
pub struct Site {
    /// The catalog id: `epic`, `gog`.
    pub id: String,
    /// As people know it: "Epic Games Store".
    pub name: String,
    pub actions: Actions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteFile {
    #[serde(rename = "$schema", default)]
    _schema: Option<String>,
    name: String,
    actions: Actions,
}

/// The built-in sites, one file each in `recipes/`, in the same format any site file uses.
// TODO: move into #89's site catalog once its format lands, as its `actions` member.
const BUILTIN: &[(&str, &str)] = &[
    ("epic", include_str!("../recipes/epic.json")),
    ("gog", include_str!("../recipes/gog.json")),
    ("indiegala", include_str!("../recipes/indiegala.json")),
    ("luna", include_str!("../recipes/luna.json")),
    ("meliuz", include_str!("../recipes/meliuz.json")),
];

pub fn builtin() -> Vec<Site> {
    BUILTIN
        .iter()
        .map(|(id, json)| parse(id, json).expect("a built-in recipe is valid"))
        .collect()
}

/// Reads one site file and checks each action.
pub fn parse(id: &str, json: &str) -> Result<Site> {
    let f: SiteFile = serde_json::from_str(json).with_context(|| format!("reading site {id}"))?;
    for (name, a) in &f.actions {
        a.validate()
            .with_context(|| format!("site {id}, action {name}"))?;
    }
    Ok(Site {
        id: id.to_owned(),
        name: f.name,
        actions: f.actions,
    })
}

/// What came of one item.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Acted {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// Runs a confirmed action on `items` with `params`, one after another, logging each. Stops early
/// at the action's daily limit, when an item needs the user (the rest would too), and when the
/// log can't be written.
#[allow(clippy::too_many_arguments)]
pub async fn act<T: Tab>(
    site: &Site,
    action: &str,
    items: &[Item],
    params: &BTreeMap<String, String>,
    tab: &mut T,
    pace: &Pace,
    log: &Log,
    confirmed: Confirmed,
    host: Option<&str>,
) -> Vec<Acted> {
    let Some(recipe) = site.actions.get(action) else {
        return vec![];
    };
    let mut out = Vec::new();
    let mut stop: Option<String> = None;
    for item in items {
        let outcome = match &stop {
            Some(why) => Outcome::Failed { why: why.clone() },
            None if !item.is_open() => Outcome::Failed {
                why: format!("not run: it is `{}`, not `open`", item.state),
            },
            None if log.left(&site.id, Timestamp::now(), recipe.per_day()) == 0 => {
                Outcome::Failed {
                    why: format!(
                        "this action runs on at most {} items a day on {}; try again tomorrow",
                        recipe.per_day(),
                        site.name
                    ),
                }
            }
            None => {
                let o = run::run(&site.name, recipe, item, params, tab, pace).await;
                let (kind, detail) = match &o {
                    Outcome::Done { detail } => ("done", detail.clone()),
                    Outcome::NeedsYou { why, .. } => ("needs_you", why.clone()),
                    Outcome::Failed { why } => ("failed", why.clone()),
                };
                let entry = Entry {
                    at: Timestamp::now(),
                    site: site.id.clone(),
                    action: action.to_owned(),
                    item: item.title.clone(),
                    url: item.url.clone().unwrap_or_default(),
                    params: params.clone(),
                    confirmed,
                    host: host.map(str::to_owned),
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
            title: item.title.clone(),
            url: item.url.clone(),
            outcome,
        });
    }
    out
}
