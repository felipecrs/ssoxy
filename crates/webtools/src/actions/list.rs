//! The read-only half of an action: what it could be done to right now, from a rendered page or
//! a public JSON endpoint, with each item's state as the recipe defines it.
use crate::actions::guard::{self, Snapshot, matches};
use crate::actions::recipe::{Action, Cond, Field, JsonList, List, PageList, fill, fill_url};
use anyhow::Result;
use dom_query::{Document, NodeRef, Selection};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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

/// Reads a rendered page; relative links resolve against the page's URL. Open items and the
/// rest are capped apart, so a page of items done already can't keep open ones off the list.
pub fn from_page(action: &Action, list: &PageList, page: &Snapshot) -> Listed {
    let doc = Document::from(page.html.as_str());
    let rows = doc.select(&list.each);
    let nodes = rows.nodes();
    let mut items: Vec<Item> = Vec::new();
    let (mut open, mut other) = (0, 0);
    for (node, id) in nodes.iter().zip(ids(list, nodes, &page.url)) {
        let mut fields = BTreeMap::new();
        for (name, f) in &list.fields {
            if let Some(v) = read(node, f, &page.url) {
                fields.insert(name.clone(), v);
            }
        }
        // A distinct repeat: its number goes on the title too, so the user tells them apart.
        let mut number = None;
        if let (Some(id), Some(raw)) = (id, fields.get("id"))
            && let Some(n) = id.strip_prefix(raw.as_str()).filter(|n| !n.is_empty())
        {
            number = Some(n.to_owned());
            fields.insert("id".into(), id);
        }
        let here = Selection::from(*node);
        let state = list
            .states
            .iter()
            .find(|(_, t)| matches(&here, t) > 0)
            .map_or(OPEN, |(s, _)| s.as_str());
        let count = if state == OPEN { &mut open } else { &mut other };
        if *count < MAX_ITEMS
            && let Some(mut item) = item(fields, state)
            // The same thing shows in several rows of some pages (Luna's "top" and "all").
            // By the id the page gave, not the one shown: two cut alike are still two.
            && !items.iter().any(|i| i.fields.get("id") == item.fields.get("id"))
        {
            // After the cut, so a long title keeps its number.
            if let Some(n) = number {
                item.title.push_str(&n);
            }
            *count += 1;
            items.push(item);
        }
        if open == MAX_ITEMS && other == MAX_ITEMS {
            break;
        }
    }
    Listed {
        items,
        signed_in: signed_in(action, &doc),
    }
}

/// Each row's `id` as the list gives it: with `distinct`, a repeat gets ` #2`, ` #3` in page
/// order, skipping a number whose id another row has already.
fn ids(list: &PageList, nodes: &[NodeRef], url: &Url) -> Vec<Option<String>> {
    let field = list.fields.get("id");
    let raw: Vec<Option<String>> = nodes.iter().map(|n| read(n, field?, url)).collect();
    if !list.distinct {
        return raw;
    }
    let mut taken: BTreeSet<String> = raw.iter().flatten().cloned().collect();
    let mut seen = BTreeSet::new();
    raw.into_iter()
        .map(|id| {
            let id = id?;
            if seen.insert(id.clone()) {
                return Some(id);
            }
            (2..)
                .map(|k| format!("{id} #{k}"))
                .find(|n| taken.insert(n.clone()))
        })
        .collect()
}

/// Where an item's own row is on its list page: the first of the list's `each` elements whose
/// `id` reads as the item's (rows with the same id show the same thing, as the list read them as
/// one item, unless the list says they are `distinct`), how many rows there are, and the row's
/// text, which the click checks again so a reordered list can't move it to another row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub index: usize,
    pub count: usize,
    pub text: String,
}

/// The row of the item whose `id` is `id` in `doc`, the page at `url`, and the row itself.
pub fn row<'a>(
    list: &PageList,
    doc: &'a Document,
    url: &Url,
    id: &str,
) -> Option<(Row, Selection<'a>)> {
    let rows = doc.select(&list.each);
    let nodes = rows.nodes();
    let index = ids(list, nodes, url)
        .iter()
        .position(|i| i.as_deref() == Some(id))?;
    let here = Selection::from(nodes[index]);
    let row = Row {
        index,
        count: nodes.len(),
        text: row_text(&here),
    };
    Some((row, here))
}

/// A row's text as the click checks it again in the browser, squashed as there.
pub fn row_text(row: &Selection) -> String {
    squash(&row.text())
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
        .take(MAX_ITEMS)
        .collect();
    Listed {
        items,
        signed_in: None,
    }
}

/// The most items a list read returns. The built-in lists hold up to 11 (Luna's).
pub const MAX_ITEMS: usize = 50;

/// The most of an item's id or link the agent reads: real links run past 200 characters
/// (Luna's reach 222), and the query can be what tells items apart.
const LINK_SHOWN: usize = 500;

fn item(fields: BTreeMap<String, String>, state: &str) -> Option<Item> {
    // One short line each: they reach the confirmation, the agent, the log and notifications.
    let shown = |k: &str, max| fields.get(k).map(|v| guard::quote(v, max));
    let id = shown("id", LINK_SHOWN)?;
    // The id is often the url: saying it twice costs the agent tokens.
    let url = shown("url", LINK_SHOWN).filter(|u| *u != id);
    Some(Item {
        title: shown("title", 120)?,
        until: shown("until", 60),
        notes: shown("notes", 400),
        id,
        url,
        state: state.to_owned(),
        fields,
    })
}

/// Text from a page as one plain line, as the agent and the user's confirmation show it:
/// control characters and line breaks become spaces, and format characters (bidi controls,
/// zero-width ones) go, so it can neither read otherwise than it is nor fake a line of its own.
/// Characters that draw as blanks (the braille blank, the Hangul fillers) count as spaces, so
/// no run of them can push text onto what looks like a line of its own.
pub fn one_line(s: &str) -> String {
    static FORMAT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\p{Cf}").expect("a valid regex"));
    let spaced: String = (FORMAT.replace_all(s, "").chars())
        .filter_map(|c| {
            match c.is_control()
                || matches!(
                    c,
                    '\u{2028}'
                        | '\u{2029}'
                        | '\u{2800}'
                        | '\u{3164}'
                        | '\u{115f}'
                        | '\u{1160}'
                        | '\u{ffa0}'
                ) {
                true => Some(' '),
                // What a site's `name` may not hold either: variation selectors and the like.
                false => (!crate::sites::hidden(c)).then_some(c),
            }
        })
        .collect();
    squash(&spaced)
}

/// `n`'s text with a space between its text nodes.
fn spaced(n: &NodeRef) -> String {
    let texts: Vec<_> = n
        .descendants_it()
        .filter(|d| d.is_text())
        .map(|d| d.text().to_string())
        .collect();
    squash(&texts.join(" "))
}

fn read(node: &NodeRef, f: &Field, base: &Url) -> Option<String> {
    let (css, attr, strip, join) = match f {
        Field::Text(css) => (Some(css.as_str()), None, None, None),
        Field::Full {
            css,
            attr,
            strip,
            join,
        } => (
            css.as_deref(),
            attr.as_deref(),
            strip.as_deref(),
            join.as_deref(),
        ),
    };
    let found: Vec<NodeRef> = match css {
        None => vec![*node],
        Some(css) => Selection::from(*node).select(css).nodes().to_vec(),
    };
    let mut values = found.iter().filter_map(|n| {
        let v = match attr {
            Some(a) => {
                let v = n.attr(a)?.trim().to_owned();
                if matches!(a, "href" | "src") {
                    base.join(&v).ok()?.to_string()
                } else {
                    v
                }
            }
            // Joined lines are often built of spans ("Compra mínima", "R$", "200"): spaced.
            None if join.is_some() => spaced(n),
            None => squash(&n.text()),
        };
        let v = strip
            .map_or(v.as_str(), |s| v.strip_suffix(s).unwrap_or(&v))
            .trim();
        (!v.is_empty()).then(|| v.to_owned())
    });
    match join {
        None => values.next(),
        Some(j) => Some(values.collect::<Vec<_>>().join(j)).filter(|v| !v.is_empty()),
    }
}

/// Text with runs of whitespace collapsed to one space.
pub fn squash(s: &str) -> String {
    // The browser's `squash` splits on the same characters: JavaScript's `\s` and U+0085.
    s.split(|c: char| c.is_whitespace() || c == '\u{feff}')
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Blank-drawing characters are spaces, and each field has its cap.
    #[test]
    fn what_a_page_says_is_short_and_has_no_blanks() {
        let pad = "\u{2800}\u{3164}\u{115f}\u{1160}\u{ffa0}".repeat(40);
        assert_eq!(one_line(&format!("a{pad}b")), "a b");
        assert_eq!(one_line("a\u{34f}\u{fe0f}\u{e0100}\u{fff0}b"), "ab");
        let long = "x".repeat(5000);
        let fields: BTreeMap<String, String> = ["id", "title", "url", "until", "notes"]
            .into_iter()
            .map(|k| (k.to_owned(), format!("{k}{long}")))
            .collect();
        let i = item(fields, OPEN).unwrap();
        let caps = [
            (i.id, LINK_SHOWN),
            (i.title, 120),
            (i.url.unwrap(), LINK_SHOWN),
            (i.until.unwrap(), 60),
            (i.notes.unwrap(), 400),
        ];
        for (shown, max) in caps {
            assert_eq!(shown.chars().count(), max, "{shown}");
        }
    }

    /// Every field the agent or the user reads comes out as one plain line.
    #[test]
    fn what_a_page_says_is_shown_as_one_line() {
        let raw = "a\nssoxy: b\u{202e}c\u{2028}\u{1b}[2J";
        let fields: BTreeMap<String, String> = ["id", "title", "url", "until", "notes"]
            .into_iter()
            .map(|k| (k.to_owned(), format!("{k} {raw}")))
            .collect();
        let i = item(fields, OPEN).unwrap();
        for shown in [
            &i.id,
            &i.title,
            &i.until.unwrap(),
            &i.notes.unwrap(),
            &i.url.unwrap(),
        ] {
            assert!(shown.ends_with(" a ssoxy: bc [2J"), "{shown:?}");
            assert!(crate::browser::tests::shown_safely(shown), "{shown:?}");
        }
    }
}
