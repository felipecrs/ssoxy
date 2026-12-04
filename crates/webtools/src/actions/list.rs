//! The read-only half of an action: what it could be done to right now, from a rendered page or
//! a public JSON endpoint, with each item's state as the recipe defines it.
use crate::actions::guard::{Snapshot, matches};
use crate::actions::recipe::{Action, Cond, Field, JsonList, List, PageList, fill, fill_url};
use anyhow::Result;
use dom_query::{Document, NodeRef, Selection};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

/// The state of an item the action can be run on. Recipes name the others (`done`, `none`).
pub const OPEN: &str = "open";

/// One thing the action could be done to: a game to claim, a store's cashback.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Item {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Until when the item can be acted on, as the site writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The site's own words about what acting implies, such as GOG's marketing opt-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// `open` when the action can be run on it; otherwise the recipe's name for why not.
    pub state: String,
    /// Every field the recipe read, for its steps' templates.
    #[serde(skip)]
    pub fields: BTreeMap<String, String>,
}

impl Item {
    pub fn is_open(&self) -> bool {
        self.state == OPEN
    }

    /// The one item of an action without a list: the action itself.
    pub fn once(action: &Action) -> Item {
        Item {
            id: "once".into(),
            title: action.title.clone(),
            url: None,
            until: None,
            notes: None,
            state: OPEN.into(),
            fields: BTreeMap::new(),
        }
    }
}

/// What the list read, and whether the user is signed in, where the page tells.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Listed {
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
}

/// The URL the list reads, with the params filled in.
pub fn url(list: &List, params: &BTreeMap<String, String>) -> Result<Url> {
    let t = match list {
        List::Page(p) => &p.url,
        List::Json(j) => &j.url,
    };
    fill_url(t, &BTreeMap::new(), params)
}

/// Reads a rendered page; relative links resolve against the page's URL.
pub fn from_page(action: &Action, list: &PageList, page: &Snapshot) -> Listed {
    let doc = Document::from(page.html.as_str());
    let mut items: Vec<Item> = Vec::new();
    for node in doc.select(&list.each).nodes() {
        let mut fields = BTreeMap::new();
        for (name, f) in &list.fields {
            if let Some(v) = read(node, f, &page.url) {
                fields.insert(name.clone(), v);
            }
        }
        let here = Selection::from(*node);
        let state = list
            .states
            .iter()
            .find(|(_, t)| matches(&here, t) > 0)
            .map_or(OPEN, |(s, _)| s.as_str());
        if let Some(item) = item(fields, state)
            // The same thing shows in several rows of some pages (Luna's "top" and "all").
            && !items.iter().any(|i| i.id == item.id)
        {
            items.push(item);
        }
    }
    Listed {
        items,
        signed_in: signed_in(action, &doc),
    }
}

/// Whether the page shows the user signed in, by the recipe's `signed_in` or `signed_out` mark.
pub fn signed_in(action: &Action, doc: &Document) -> Option<bool> {
    let root = doc.select("html");
    if let Some(t) = &action.signed_in {
        return Some(matches(&root, t) > 0);
    }
    action.signed_out.as_ref().map(|t| matches(&root, t) == 0)
}

/// Reads a public JSON endpoint's answer, keeping the items whose conditions hold at `now`.
pub fn from_json(list: &JsonList, body: &Value, now: Timestamp) -> Listed {
    let rows = body
        .pointer(&list.each)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let items = rows
        .iter()
        .filter(|row| list.when.iter().all(|c| holds(c, row, now)))
        .filter_map(|row| {
            let mut fields = BTreeMap::new();
            for (name, pointers) in &list.fields {
                if let Some(v) = pointers.iter().find_map(|p| scalar(row.pointer(p)?)) {
                    fields.insert(name.clone(), v);
                }
            }
            for (name, t) in &list.templates {
                let v = fill(t, &fields);
                // A template with a field the item lacks makes nothing.
                if !v.contains('{') {
                    fields.insert(name.clone(), v);
                }
            }
            let state = list
                .states
                .iter()
                .find(|(_, conds)| conds.iter().all(|c| holds(c, row, now)))
                .map_or(OPEN, |(s, _)| s.as_str());
            item(fields, state)
        })
        .collect();
    Listed {
        items,
        signed_in: None,
    }
}

fn item(fields: BTreeMap<String, String>, state: &str) -> Option<Item> {
    let shown = |k: &str| fields.get(k).map(|v| no_bidi(v));
    let id = fields.get("id")?.clone();
    // The id is often the url: saying it twice costs the agent tokens.
    let url = fields.get("url").filter(|u| **u != id).cloned();
    Some(Item {
        title: shown("title")?,
        until: shown("until"),
        notes: shown("notes"),
        id,
        url,
        state: state.to_owned(),
        fields,
    })
}

/// Text from a page without bidi controls, which could make it read otherwise in the user's
/// confirmation than it is.
pub fn no_bidi(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

fn read(node: &NodeRef, f: &Field, base: &Url) -> Option<String> {
    let (css, attr, strip) = match f {
        Field::Text(css) => (Some(css.as_str()), None, None),
        Field::Full { css, attr, strip } => (css.as_deref(), attr.as_deref(), strip.as_deref()),
    };
    let found: Vec<NodeRef> = match css {
        None => vec![*node],
        Some(css) => Selection::from(*node).select(css).nodes().to_vec(),
    };
    found.iter().find_map(|n| {
        let v = match attr {
            Some(a) => {
                let v = n.attr(a)?.trim().to_owned();
                if matches!(a, "href" | "src") {
                    base.join(&v).ok()?.to_string()
                } else {
                    v
                }
            }
            None => squash(&n.text()),
        };
        let v = strip
            .map_or(v.as_str(), |s| v.strip_suffix(s).unwrap_or(&v))
            .trim();
        (!v.is_empty()).then(|| v.to_owned())
    })
}

/// Text with runs of whitespace collapsed to one space.
pub fn squash(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c == '\u{a0}')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn holds(c: &Cond, row: &Value, now: Timestamp) -> bool {
    let v = row.pointer(&c.pointer).filter(|v| !v.is_null());
    if let Some(want) = c.exists
        && v.is_some() != want
    {
        return false;
    }
    if let Some(want) = &c.equals
        && v != Some(want)
    {
        return false;
    }
    if let Some(past) = c.past {
        let Some(at) = v
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Timestamp>().ok())
        else {
            return false;
        };
        if (at <= now) != past {
            return false;
        }
    }
    true
}
