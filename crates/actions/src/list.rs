//! The read-only half of an action: what it could do right now, from a page or a JSON endpoint.
use crate::guard::{Snapshot, matches};
use crate::recipe::{Action, Cond, Field, JsonList, PageList, fill};
use dom_query::{Document, NodeRef, Selection};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

/// Something the action could act on: a game to claim.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub url: String,
    /// When the offer ends, as the site writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The site's own words on what acting implies, such as GOG's marketing opt-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
    pub state: State,
    /// Every field the recipe read, for its steps' templates.
    #[serde(skip)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The action can be run on it.
    Open,
    /// The user already has it.
    Done,
}

/// What the list read, and whether the user is signed in, where the page tells.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Listed {
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
}

/// Reads a rendered page. The list's `url` is the page's base for relative links.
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
        let done = list
            .done
            .as_ref()
            .is_some_and(|t| matches(&Selection::from(*node), t) > 0);
        if let Some(item) = item(fields, if done { State::Done } else { State::Open })
            // The same game shows in several rows of some pages (Luna's "top" and "all").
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
                // A template with a field the item lacks makes no URL.
                if !v.contains('{') {
                    fields.insert(name.clone(), v);
                }
            }
            item(fields, State::Open)
        })
        .collect();
    Listed {
        items,
        signed_in: None,
    }
}

fn item(fields: BTreeMap<String, String>, state: State) -> Option<Item> {
    Some(Item {
        id: fields.get("id")?.clone(),
        title: fields.get("title")?.clone(),
        url: fields.get("url")?.clone(),
        until: fields.get("until").cloned(),
        terms: fields.get("terms").cloned(),
        state,
        fields,
    })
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
