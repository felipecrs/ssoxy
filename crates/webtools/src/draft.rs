//! `ssoxy web catalog new`: a first draft of a catalog entry from a results page (ADR 0055). All of
//! it is generic: where the results are, found from what the page says about itself (schema.org
//! items, the elements a page repeats, the JSON in its scripts, the request it makes for them),
//! never from who the site is. Each draft is read back with the same code that reads the entry
//! later, so what it says about itself is what `web catalog check` would find.
use crate::dom;
use crate::embedded;
use crate::page::Page;
use crate::sites::{Kind, Sites};
use dom_query::{Document, NodeId, NodeRef, Selection};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use url::Url;

/// The most items the saved page keeps.
pub const KEPT: usize = 10;
/// The most items of a group read to find the fields.
const SAMPLE: usize = 40;
/// The groups of repeated elements tried, the best first.
const GROUPS: usize = 4;
/// The fewest items a list of results has.
const MIN_ITEMS: usize = 3;
/// A query parameter is kept in the address when its value is this short or shorter, and a word,
/// a number or an id (letters, digits, `-` and `_`): an e-mail address or a name with a dot is not.
const KEEP_VALUE: usize = 24;

/// Where a draft's results come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// schema.org items the page describes itself with.
    Schema,
    /// Elements the page repeats, one for each result.
    Markup,
    /// JSON in one of the page's scripts.
    Script,
    /// The request the page makes for its results.
    Request,
}

/// One way to read the results, before it is written as an entry.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub source: Source,
    pub kind: Kind,
    /// The entry's `each`.
    pub each: Value,
    /// The entry's `fields`, in the order they are written.
    pub fields: Vec<(String, Value)>,
    /// The entry's `ready`.
    pub ready: Option<String>,
    /// The entry's `page_request`.
    pub page_request: Option<Value>,
    /// Said about this candidate in the draft's own comments and `could_not`.
    pub notes: Vec<String>,
    /// How the saved page is made.
    saved: Saved,
}

/// How a candidate's saved page is made, from the page the browser returned.
#[derive(Clone, Debug)]
enum Saved {
    /// None can be: the data is only the browser's.
    No(&'static str),
    /// The schema.org items, as JSON-LD.
    Schema(String),
    /// The first items of a group, cut to what the fields read.
    Markup,
    /// A script of the page, with only the list the entry reads.
    Script(String),
}

/// Words for an address, an entry id and a name.
pub struct Names {
    pub id: String,
    pub name: String,
}

/// An entry's id and name from a host: `www.shopee.com.br` is `shopee`, `Shopee`.
pub fn names(host: &str) -> Names {
    let host = host.to_ascii_lowercase();
    let mut labels: Vec<&str> = host.split('.').collect();
    if labels
        .first()
        .is_some_and(|l| matches!(*l, "www" | "m" | "mobile"))
        && labels.len() > 2
    {
        labels.remove(0);
    }
    labels.pop();
    while labels.len() > 1
        && matches!(
            labels.last(),
            Some(&("com" | "co" | "org" | "net" | "gov" | "edu" | "ac"))
        )
    {
        labels.pop();
    }
    let id: String = labels
        .last()
        .copied()
        .unwrap_or("site")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let id = if id.is_empty() { "site".to_owned() } else { id };
    let mut name = id.clone();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    Names { id, name }
}

/// Whether `id` is a name Windows reserves for a device: no file can have it.
pub fn reserved(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    matches!(id.as_str(), "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            id.strip_prefix(p)
                .is_some_and(|n| matches!(n.len(), 1) && n != "0")
        })
}

/// The entry's `url`, and what was left out of it and what was kept.
pub struct Template {
    pub url: String,
    /// The names of the parameters left out.
    pub dropped: Vec<String>,
    /// The parameters kept, as `name=value`: for the person to read for anything that is theirs.
    pub kept: Vec<String>,
}

/// A parameter whose name says it is a person's or a session's: its value is never kept.
fn personal(name: &str) -> bool {
    let n = name.to_lowercase();
    n == "id"
        || n.ends_with("id")
        || [
            "user", "mail", "token", "session", "sess", "key", "auth", "pass", "secret", "sig",
            "login", "account", "phone", "name",
        ]
        .iter()
        .any(|w| n.contains(w))
}

/// The entry's `url` from the address of a results page: the text searched for becomes `{query}`
/// (or `{query:slug}`), a parameter with a short value stays, any other is left out, and so is
/// the fragment. The names of what was left out are the second part.
pub fn template(url: &Url, query: &str) -> Result<Template, String> {
    let host = url.host_str().ok_or("the address has no host")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("the address is not http or https".into());
    }
    let wanted = query.trim().to_lowercase();
    let (slug, ascii) = (
        crate::sites::slug(query, false),
        crate::sites::slug(query, true),
    );
    let mut found = false;
    let mut path = String::new();
    for seg in url.path().split('/').skip(1) {
        path.push('/');
        let plain = percent_decode(seg);
        if plain.to_lowercase() == wanted {
            found = true;
            path.push_str("{query}");
        } else if !slug.is_empty() && seg.to_lowercase() == slug {
            found = true;
            path.push_str("{query:slug}");
        } else if !ascii.is_empty() && seg.to_lowercase() == ascii {
            found = true;
            path.push_str("{query:ascii_slug}");
        } else if crate::tools::probe_mask(seg) != seg {
            return Err("the address has what looks like a token in its path".into());
        } else {
            path.push_str(seg);
        }
    }
    let (mut pairs, mut dropped, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    for (k, v) in url.query_pairs() {
        let name = url::form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>();
        if v.trim().to_lowercase() == wanted {
            found = true;
            pairs.push(format!("{name}={{query}}"));
        } else if v.chars().count() <= KEEP_VALUE
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && !crate::tools::probe_opaque(&v)
            && !personal(&k)
        {
            let value: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            pairs.push(format!("{name}={value}"));
            kept.push(format!("{k}={v}"));
        } else {
            dropped.push(k.into_owned());
        }
    }
    if !found {
        return Err(format!(
            "the address doesn't hold `{query}`: search for it on the site, and give the address \
             of the results page"
        ));
    }
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    let query = match pairs.is_empty() {
        true => String::new(),
        false => format!("?{}", pairs.join("&")),
    };
    Ok(Template {
        url: format!("{}://{host}{port}{path}{query}", url.scheme()),
        dropped,
        kept,
    })
}

fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(s.as_bytes())
        .map(|(k, v)| match v.is_empty() {
            true => k.into_owned(),
            false => format!("{k}={v}"),
        })
        .collect::<String>()
}

// ---------------------------------------------------------------------------------------------
// Reading an entry back

/// How many results of `entry` on `page` have every one of the case's fields, and how many there
/// are: what `web catalog check --saved` finds.
pub fn judged(text: &str, page: &Page, query: &str) -> Option<(usize, usize)> {
    let sites = Sites::parse(text).ok()?;
    let site = sites.iter().next()?;
    let case = site.test.as_ref()?;
    let (items, about) = site.read(page, query).ok()?;
    let v = case.judge(site, &items, &about);
    Some((v.results, v.complete))
}

/// The entry, as JSON, for a candidate.
fn entry(
    c: &Candidate,
    id: &str,
    name: &str,
    url: &str,
    min: usize,
    test_fields: &[String],
    query: &str,
) -> Value {
    let mut e = Map::new();
    e.insert("id".into(), id.into());
    e.insert("name".into(), name.into());
    e.insert(
        "kind".into(),
        match c.kind {
            Kind::Shop => "shop",
            _ => "search",
        }
        .into(),
    );
    e.insert(
        "test".into(),
        json!({ "query": query, "min": min, "fields": test_fields }),
    );
    e.insert("url".into(), url.into());
    if let Some(r) = &c.ready {
        e.insert("ready".into(), r.clone().into());
    }
    e.insert("each".into(), c.each.clone());
    e.insert(
        "fields".into(),
        Value::Object(c.fields.iter().cloned().collect()),
    );
    if let Some(r) = &c.page_request {
        e.insert("page_request".into(), r.clone());
    }
    Value::Object(e)
}

// ---------------------------------------------------------------------------------------------
// schema.org

fn schema(page: &Page) -> Option<Candidate> {
    let doc = Document::from(page.html.as_str());
    for (ty, kind) in [
        ("Product", Kind::Shop),
        ("Article", Kind::Search),
        ("NewsArticle", Kind::Search),
        ("BlogPosting", Kind::Search),
    ] {
        let objects = crate::schema::objects(&doc, ty);
        let have = |o: &Value| o.get("name").or(o.get("headline")).is_some();
        if objects.iter().filter(|o| have(o)).count() < MIN_ITEMS {
            continue;
        }
        // The fields a schema.org item has are the kind's usual ones: the entry names none.
        let kept: Vec<Value> = objects.iter().take(KEPT).map(|o| usual(o, kind)).collect();
        let script = format!(
            "<script type=\"application/ld+json\">{}</script>",
            script_safe(&serde_json::to_string(&kept).ok()?)
        );
        return Some(Candidate {
            source: Source::Schema,
            kind,
            each: json!({ "schema": ty }),
            fields: Vec::new(),
            ready: None,
            page_request: None,
            notes: Vec::new(),
            saved: Saved::Schema(format!(
                "<!doctype html><html><head><meta charset=\"utf-8\">{script}</head><body></body></html>"
            )),
        });
    }
    None
}

/// An item with only the leaves the fields of a kind of entry read, at the paths they read them
/// (`/name`, `/offers/price`), and each address of them without its query or fragment: not the
/// objects around them (a seller, reviews, a description).
fn usual(o: &Value, kind: Kind) -> Value {
    let table = match kind {
        Kind::Shop => crate::sites::PRODUCT,
        _ => crate::sites::ARTICLE,
    };
    let mut out = Value::Object(Map::new());
    match o.get("@type") {
        Some(Value::String(t)) => {
            insert(&mut out, "/@type", Value::String(t.clone()));
        }
        Some(Value::Array(all)) => {
            let types: Vec<Value> = all.iter().filter(|t| t.is_string()).cloned().collect();
            insert(&mut out, "/@type", Value::Array(types));
        }
        _ => {}
    }
    for (_, paths) in table {
        for p in *paths {
            if let Some(v) = crate::sites::lookup(o, p).and_then(leaf) {
                insert(&mut out, p, v);
            }
        }
    }
    out
}

/// A value a field reads, as a saved page may keep it: text, a number or a flag (the first of a
/// list), an address with no query or fragment. An object is not one.
fn leaf(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(Value::String(scrub(s))),
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        Value::Array(all) => all.iter().find_map(leaf),
        _ => None,
    }
}

/// `s`, when it is an address (a scheme, `//` or `/` and no space), without its query, fragment
/// and token-like parts of its path.
fn scrub(s: &str) -> String {
    let address = !s.contains(char::is_whitespace)
        && ["http://", "https://", "//", "/"]
            .iter()
            .any(|p| s.starts_with(p));
    match address {
        true => safe_url(s),
        false => s.to_owned(),
    }
}

/// JSON that can sit in a script element: no `</` inside.
fn script_safe(json: &str) -> String {
    json.replace("</", "<\\/")
}

// ---------------------------------------------------------------------------------------------
// Repeated elements

/// Elements a page repeats for each result: siblings that one selector names.
struct Group<'a> {
    nodes: Vec<NodeRef<'a>>,
    /// The selector that names them among their siblings: a tag, its classes, or an attribute.
    base: String,
}

/// The attributes that mark an element's role on the pages of sites that test them.
const ROLES: [&str; 6] = [
    "data-testid",
    "data-test",
    "data-qa",
    "data-cy",
    "data-component-type",
    "itemtype",
];

/// A class that a person wrote and a site keeps: letters, `-` and `_`, no digits.
fn stable(class: &str) -> bool {
    (3..=40).contains(&class.len())
        && class.starts_with(|c: char| c.is_ascii_alphabetic())
        && class
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_')
}

fn classes_of(node: &NodeRef) -> Vec<String> {
    let mut all: Vec<String> = node
        .class()
        .map(|c| {
            c.split_whitespace()
                .filter(|c| stable(c))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    all.sort();
    all.dedup();
    all
}

fn tag_of(node: &NodeRef) -> String {
    node.node_name()
        .map(|t| t.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Where a list is not results: navigation, headers, forms.
fn chrome(node: &NodeRef) -> bool {
    std::iter::once(*node)
        .chain(node.ancestors_it(None))
        .any(|a| a.is_element() && a.is("nav, header, footer, aside, form, [role=navigation], [role=banner], select, datalist, script, style, template, noscript"))
}

/// The first link of `node` with a title of its own: the node itself when it is one.
fn link<'a>(node: &NodeRef<'a>) -> Option<NodeRef<'a>> {
    let good = |a: &NodeRef| {
        a.attr("href").is_some_and(|h| {
            !h.is_empty() && !h.starts_with('#') && !h.to_lowercase().starts_with("javascript:")
        }) && dom::text(a).chars().count() >= 3
    };
    if node.is("a") && good(node) {
        return Some(*node);
    }
    Selection::from(*node)
        .select("a[href]")
        .nodes()
        .iter()
        .find(|a| good(a))
        .copied()
}

fn groups(doc: &Document) -> Vec<Group<'_>> {
    let mut out: Vec<Group> = Vec::new();
    let mut seen: HashSet<Vec<NodeId>> = HashSet::new();
    for parent in doc.select("body *").nodes() {
        let kids = parent.element_children();
        if kids.len() < MIN_ITEMS || chrome(parent) {
            continue;
        }
        // Each way to name a child among its siblings: its role attribute, all its classes, each
        // class, its tag. The more precise first, so one that names the same elements wins.
        let mut by: Vec<(String, Vec<NodeRef>)> = Vec::new();
        fn put<'a>(by: &mut Vec<(String, Vec<NodeRef<'a>>)>, key: String, k: NodeRef<'a>) {
            match by.iter_mut().find(|(b, _)| *b == key) {
                Some((_, v)) => v.push(k),
                None => by.push((key, vec![k])),
            }
        }
        for k in kids {
            let tag = tag_of(&k);
            if matches!(
                tag.as_str(),
                "option"
                    | "br"
                    | "hr"
                    | "source"
                    | "script"
                    | "style"
                    | "link"
                    | "meta"
                    | "template"
                    | "td"
                    | "th"
                    | "dt"
            ) {
                continue;
            }
            for attr in ROLES {
                if let Some(v) = k.attr(attr).filter(|v| {
                    (1..=40).contains(&v.len())
                        && v.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "-_:/.".contains(c))
                }) {
                    put(&mut by, format!("{tag}[{attr}='{v}']"), k);
                }
            }
            let classes = classes_of(&k);
            if classes.len() > 1 {
                put(&mut by, format!("{tag}.{}", classes.join(".")), k);
            }
            for c in &classes {
                put(&mut by, format!("{tag}.{c}"), k);
            }
            put(&mut by, tag, k);
        }
        for (base, nodes) in by {
            let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
            if nodes.len() >= MIN_ITEMS && seen.insert(ids) {
                out.push(Group { nodes, base });
            }
        }
    }
    // Cards the page keeps in separate wrappers: the elements that carry a link and the same role
    // attribute or classes, wherever they are.
    let mut all: Vec<(String, Vec<NodeRef>)> = Vec::new();
    for n in doc.select("body *").nodes() {
        let tag = tag_of(n);
        if chrome(n) || link(n).is_none() || tag == "a" {
            continue;
        }
        let mut keys = Vec::new();
        for attr in ROLES {
            if let Some(v) = n.attr(attr).filter(|v| {
                (1..=40).contains(&v.len())
                    && v.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_:/.".contains(c))
            }) {
                keys.push(format!("{tag}[{attr}='{v}']"));
            }
        }
        let classes = classes_of(n);
        if classes.len() > 1 {
            keys.push(format!("{tag}.{}", classes.join(".")));
        }
        keys.extend(classes.iter().map(|c| format!("{tag}.{c}")));
        for key in keys {
            match all.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(*n),
                None => all.push((key, vec![*n])),
            }
        }
    }
    for (base, nodes) in all {
        let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
        if (MIN_ITEMS..=200).contains(&nodes.len()) && seen.insert(ids) {
            out.push(Group { nodes, base });
        }
    }
    // Each group by the items that link somewhere with a title and a link of their own.
    let score = |g: &Group| {
        let linked: HashSet<String> = g
            .nodes
            .iter()
            .take(SAMPLE)
            .filter_map(|n| link(n)?.attr("href").map(|h| h.to_string()))
            .collect();
        (linked.len(), g.nodes.len())
    };
    out.retain(|g| score(g).0 >= MIN_ITEMS && score(g).0 * 10 >= g.nodes.len().min(SAMPLE) * 6);
    // A group that names only some of another's elements, most of them, is the results of a list
    // that has a few others (answers, ads) in it: the smaller wins.
    let ids: Vec<HashSet<NodeId>> = out
        .iter()
        .map(|g| g.nodes.iter().map(|n| n.id).collect())
        .collect();
    let keep: Vec<bool> = (0..out.len())
        .map(|b| {
            !(0..out.len()).any(|a| {
                a != b
                    && ids[a].len() < ids[b].len()
                    && ids[a].len() * 10 >= ids[b].len() * 6
                    && ids[a].is_subset(&ids[b])
            })
        })
        .collect();
    let mut k = keep.into_iter();
    out.retain(|_| k.next().unwrap_or(true));
    out.sort_by_key(|g| {
        let (linked, all) = score(g);
        // Mostly results first: a group that is those and more (every list item of a column) is
        // after the one that names only them.
        let pure = linked * 10 / g.nodes.len().min(SAMPLE);
        let text: usize = g
            .nodes
            .iter()
            .take(SAMPLE)
            .map(|n| dom::text(n).chars().count().min(400))
            .sum();
        std::cmp::Reverse((pure, linked, text, all))
    });
    out.truncate(GROUPS);
    out
}

/// Selectors for a group's items, the most precise first, each matching about as many elements
/// as the group has: the tag and its classes, then under the parent's own tag and classes.
fn each_selectors(doc: &Document, g: &Group) -> Vec<String> {
    let base = g.base.clone();
    let n = g.nodes.len();
    let near = |sel: &str| {
        let got = doc.try_select(sel).map_or(0, |s| s.length());
        got >= n && got <= n + n / 2 + 2
    };
    let mut out = Vec::new();
    if near(&base) {
        out.push(base.clone());
    }
    if let Some(parent) = g.nodes.first().and_then(|f| f.parent()) {
        for depth in 1..=2usize {
            let mut chain = vec![parent];
            chain.extend(parent.ancestors_it(Some(depth - 1)));
            let mut sel = base.clone();
            for a in chain.iter().take(depth) {
                let mut part = match a.id_attr().filter(|i| stable(i)) {
                    Some(i) => format!("#{i}"),
                    None => tag_of(a),
                };
                if !part.starts_with('#') {
                    for c in classes_of(a) {
                        part.push('.');
                        part.push_str(&c);
                    }
                }
                sel = format!("{part} > {sel}");
            }
            if near(&sel) && !out.contains(&sel) {
                out.push(sel);
            }
        }
    }
    out
}

/// Selectors for `node` among the descendants of an item: its tag and classes, from the most
/// specific.
fn within(node: &NodeRef) -> Vec<String> {
    let tag = tag_of(node);
    let classes = classes_of(node);
    let mut out = Vec::new();
    if classes.len() > 1 {
        out.push(format!("{tag}.{}", classes.join(".")));
    }
    for c in classes.iter().take(2) {
        out.push(format!("{tag}.{c}"));
        out.push(format!(".{c}"));
    }
    out.push(tag);
    out.dedup();
    out
}

/// The value of rule `css`/`attr` on an item: its text, or the attribute.
fn value_of(item: &NodeRef, css: &str, attr: Option<&str>) -> Option<String> {
    let nodes: Vec<NodeRef> = match css {
        "." => vec![*item],
        _ => Selection::from(*item).try_select(css)?.nodes().to_vec(),
    };
    nodes.iter().find_map(|n| {
        let v = match attr {
            Some(a) => n.attr(a)?.to_string(),
            None => dom::text(n),
        };
        let v = dom::squash(&v);
        (!v.is_empty()).then_some(v)
    })
}

/// The first of `selectors` that gives at least `cover` of `items` a value `ok` takes, and
/// mostly different ones: a selector that reads the same words in every item reads no field.
fn pick(
    items: &[NodeRef],
    selectors: &[String],
    attr: Option<&str>,
    cover: f64,
    ok: impl Fn(&str) -> bool,
) -> Option<String> {
    selectors.iter().find_map(|sel| {
        let values: Vec<String> = items
            .iter()
            .filter_map(|i| value_of(i, sel, attr))
            .filter(|v| ok(v))
            .collect();
        let distinct: HashSet<&String> = values.iter().collect();
        let fits = values.len() as f64 >= cover * items.len() as f64
            && distinct.len() as f64 >= 0.7 * values.len() as f64;
        fits.then(|| sel.clone())
    })
}

/// A price as a page writes it: a sign or a code with an amount above 0, in a short text.
fn priced(text: &str) -> bool {
    text.chars().count() <= 30
        && dom::money(text, dom::Style::default()).is_some_and(|(n, cur)| {
            n > 0.0 && (cur.is_some() || text.contains(['$', '€', '£', '¥']))
        })
}

/// A candidate from `group`, with the fields its items give.
fn from_group(doc: &Document, g: &Group, each: &str) -> Option<Candidate> {
    let items: Vec<NodeRef> = doc
        .try_select(each)?
        .nodes()
        .iter()
        .take(SAMPLE)
        .copied()
        .collect();
    // The title: a heading, the longest link, or an element named for it.
    let mut titles: Vec<NodeRef> = Vec::new();
    let template = items.iter().find(|i| link(i).is_some())?;
    for sel in ["h1", "h2", "h3", "h4", "h5", "h6"] {
        titles.extend(
            Selection::from(*template)
                .select(sel)
                .nodes()
                .iter()
                .copied(),
        );
    }
    let mut links: Vec<NodeRef> = Selection::from(*template)
        .select("a[href]")
        .nodes()
        .to_vec();
    links.sort_by_key(|l| std::cmp::Reverse(dom::text(l).chars().count()));
    titles.extend(links.iter().take(2).copied());
    titles.extend(
        Selection::from(*template)
            .select("[class*=title], [class*=name]")
            .nodes()
            .iter()
            .take(3)
            .copied(),
    );
    let long = |v: &str| v.chars().count() >= 3;
    let (mut title, mut title_node) = (None, None);
    for t in titles.iter().filter(|t| long(&dom::text(t))) {
        if let Some(sel) = pick(&items, &within(t), None, 0.7, long) {
            title = Some(sel);
            title_node = Some(*t);
            break;
        }
    }
    let title = title?;
    // The address: the title's own link, or the first link of the item.
    let own = title_node
        .and_then(|t| dom::closest(&t, "a[href]"))
        .or_else(|| link(template));
    let url_sel: Vec<String> = match own {
        Some(a) if a.id == template.id => vec![".".to_owned()],
        Some(a) => within(&a)
            .into_iter()
            .map(|s| format!("{s}[href]"))
            .chain(["a[href]".to_owned()])
            .collect(),
        None => Vec::new(),
    };
    let url = pick(&items, &url_sel, Some("href"), 0.7, |v| !v.is_empty())?;
    let mut fields = vec![
        ("title".to_owned(), json!(title)),
        ("url".to_owned(), json!({ "css": url, "attr": "href" })),
    ];
    // A price: the first small element of the item whose text is one.
    let mut kind = Kind::Search;
    let price_node = Selection::from(*template)
        .select("*")
        .nodes()
        .iter()
        .find(|n| n.element_children().len() <= 1 && priced(&dom::text(n)))
        .copied();
    let mut notes = Vec::new();
    if let Some(p) = price_node
        && let Some(sel) = pick(&items, &within(&p), None, 0.5, priced)
    {
        kind = Kind::Shop;
        if !items
            .iter()
            .filter_map(|i| value_of(i, &sel, None))
            .any(|v| dom::money(&v, dom::Style::default()).is_some_and(|(_, c)| c.is_some()))
        {
            notes.push(
                "the prices' sign names no currency (a bare `$`): add `currency`, such as \"USD\""
                    .to_owned(),
            );
        }
        fields.push(("price".to_owned(), json!(sel)));
    }
    if kind == Kind::Search {
        // A snippet: the longest text of the item that isn't the title.
        let snippet = Selection::from(*template)
            .select("p, div, span")
            .nodes()
            .iter()
            .filter(|n| n.element_children().is_empty() && dom::text(n).chars().count() >= 40)
            .max_by_key(|n| dom::text(n).chars().count())
            .copied();
        if let Some(n) = snippet
            && let Some(sel) = pick(&items, &within(&n), None, 0.5, |v| v.chars().count() >= 20)
        {
            fields.push(("snippet".to_owned(), json!(sel)));
        }
    }
    let _ = g;
    let saved = Saved::Markup;
    Some(Candidate {
        source: Source::Markup,
        kind,
        each: json!(each),
        fields,
        ready: Some(each.to_owned()),
        page_request: None,
        notes,
        saved,
    })
}

// ---------------------------------------------------------------------------------------------
// The saved page of a markup candidate

/// A page with only the first [`KEPT`] items, cut to what the fields read: each field's own
/// element and the elements around it, nothing else of the page. The address, title and text of
/// the page, the header, the scripts, the forms and every attribute the fields don't read stay
/// out.
fn markup_page(page: &Page, c: &Candidate) -> Option<String> {
    let doc = Document::from(page.html.as_str());
    let each = c.each.as_str()?;
    let nodes: Vec<NodeRef> = doc
        .try_select(each)?
        .nodes()
        .iter()
        .take(KEPT)
        .copied()
        .collect();
    let first = nodes.first()?;
    let mut read_attrs: HashSet<String> = ["class".to_owned(), "id".to_owned()].into();
    for item in &nodes {
        let (mut whole, mut keep): (HashSet<NodeId>, HashSet<NodeId>) = Default::default();
        for (_, rule) in &c.fields {
            let (css, attr) = match rule {
                Value::String(s) => (s.as_str(), None),
                Value::Object(o) => (
                    o.get("css")?.as_str()?,
                    o.get("attr").and_then(Value::as_str),
                ),
                _ => continue,
            };
            let found: Vec<NodeRef> = match css {
                "." => vec![*item],
                _ => Selection::from(*item).try_select(css)?.nodes().to_vec(),
            };
            let Some(n) = found.iter().find(|n| match attr {
                Some(a) => n.attr(a).is_some_and(|v| !v.is_empty()),
                None => !dom::text(n).is_empty(),
            }) else {
                continue;
            };
            match attr {
                Some(a) => {
                    read_attrs.insert(a.to_owned());
                }
                None => {
                    whole.insert(n.id);
                }
            }
            keep.insert(n.id);
            keep.extend(
                n.ancestors_it(None)
                    .take_while(|a| a.id != item.id)
                    .map(|a| a.id),
            );
            keep.insert(item.id);
        }
        prune(item, &keep, &whole);
    }
    // Every element left has only what the fields read.
    // And the role attribute the items are named by, if the selector says so.
    read_attrs.extend(
        ROLES
            .iter()
            .filter(|a| each.contains(**a))
            .map(|a| (*a).to_owned()),
    );
    let names: Vec<&str> = read_attrs.iter().map(String::as_str).collect();
    for item in &nodes {
        item.retain_attrs(&names);
        for d in item.descendants().into_iter().filter(NodeRef::is_element) {
            d.retain_attrs(&names);
        }
    }
    let mut parts = String::new();
    for item in &nodes {
        for d in
            std::iter::once(*item).chain(item.descendants().into_iter().filter(NodeRef::is_element))
        {
            for a in ["href", "src"] {
                if let Some(v) = d.attr(a) {
                    d.set_attr(a, &safe_url(&v));
                }
            }
        }
        parts.push_str(&item.html());
    }
    // The elements the selector needs above the items: their tags, ids and classes.
    let (mut open, mut close) = (String::new(), String::new());
    let mut up: Vec<NodeRef> = first
        .ancestors_it(Some(4))
        .filter(|a| a.is_element() && tag_of(a) != "html" && tag_of(a) != "body")
        .collect();
    up.reverse();
    for a in &up {
        let mut tag = format!("<{}", tag_of(a));
        for name in ["id", "class"] {
            if let Some(v) = a.attr(name) {
                tag.push_str(&format!(" {name}=\"{}\"", v.replace('"', "&quot;")));
            }
        }
        open.push_str(&tag);
        open.push('>');
        close.insert_str(0, &format!("</{}>", tag_of(a)));
    }
    Some(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>{open}{parts}{close}</body></html>\n"
    ))
}

/// Removes from `node` every child that is neither kept nor read whole, and below those that are.
fn prune(node: &NodeRef, keep: &HashSet<NodeId>, whole: &HashSet<NodeId>) {
    for child in node.children() {
        if whole.contains(&child.id) {
            clear(&child);
        } else if keep.contains(&child.id) {
            prune(&child, keep, whole);
        } else {
            child.remove_from_parent();
        }
    }
}

/// An element read for its text: what a person sees in it, with no script, style or form.
fn clear(node: &NodeRef) {
    for d in node.descendants() {
        if (d.is_element() && d.is("script, style, noscript, template, svg, iframe, form, input, button, select, textarea, link, meta")) || d.is_comment() {
            d.remove_from_parent();
        }
    }
}

/// An address as a saved page keeps it: no query, no fragment, no token in the path, no data.
fn safe_url(v: &str) -> String {
    let v = v.trim();
    if v.to_lowercase().starts_with("data:") || v.to_lowercase().starts_with("javascript:") {
        return String::new();
    }
    let cut = v.split(['?', '#']).next().unwrap_or_default();
    crate::tools::probe_mask(cut)
}

// ---------------------------------------------------------------------------------------------
// JSON in the page's scripts

/// A list of objects a page's JSON holds: where it is, and the keys its first object has.
struct List {
    pointer: String,
    count: usize,
    /// Each key of the first object, as a pointer from it, and its type.
    keys: Vec<(String, String)>,
}

/// The lists of three or more objects in a shape, as the probe writes it (`/items array(58)`).
fn lists(shape: &[String]) -> Vec<List> {
    let line = |l: &String| -> Option<(String, String, usize)> {
        let (p, ty) = l.rsplit_once(' ')?;
        let (name, n) = match ty.split_once('(') {
            Some((name, rest)) => (name, rest.trim_end_matches(')').parse().unwrap_or(0)),
            None => (ty, 0),
        };
        Some((p.to_owned(), name.to_owned(), n))
    };
    let lines: Vec<(String, String, usize)> = shape.iter().filter_map(line).collect();
    let mut out = Vec::new();
    for (p, ty, n) in &lines {
        let first = format!("{p}/0");
        if ty != "array"
            || *n < MIN_ITEMS
            || !lines.iter().any(|(q, t, _)| *q == first && t == "object")
        {
            continue;
        }
        let keys = lines
            .iter()
            .filter_map(|(q, t, _)| Some((q.strip_prefix(&first)?.to_owned(), t.clone())))
            .filter(|(rel, _)| rel.starts_with('/'))
            .collect();
        out.push(List {
            pointer: p.clone(),
            count: *n,
            keys,
        });
    }
    out
}

/// The key of a pointer, as written.
fn last(pointer: &str) -> String {
    pointer
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .replace("~1", "/")
        .replace("~0", "~")
        .to_lowercase()
}

/// The fields of `list`, each the nearest key to the top that names it, as a pointer from an
/// object of the list.
fn json_fields(list: &List) -> Vec<(String, Value)> {
    let find = |names: &[&str], types: &[&str]| -> Option<String> {
        list.keys
            .iter()
            .filter(|(rel, ty)| {
                types.contains(&ty.as_str()) && names.contains(&last(rel).replace('_', "").as_str())
            })
            .min_by_key(|(rel, _)| rel.matches('/').count())
            .map(|(rel, _)| rel.clone())
    };
    let mut fields = Vec::new();
    if let Some(p) = find(
        &[
            "title",
            "name",
            "productname",
            "itemname",
            "headline",
            "displayname",
            "label",
        ],
        &["string"],
    ) {
        fields.push(("title".to_owned(), json!(p)));
    }
    if let Some(p) = find(
        &[
            "url",
            "link",
            "href",
            "permalink",
            "producturl",
            "canonicalurl",
            "weburl",
            "deeplink",
            "uri",
        ],
        &["string"],
    ) {
        fields.push(("url".to_owned(), json!(p)));
    }
    if let Some(p) = find(
        &["id", "code", "sku", "itemid", "productid", "slug"],
        &["string", "number"],
    ) {
        fields.push(("id".to_owned(), json!(p)));
    }
    if let Some(p) = find(
        &[
            "price",
            "saleprice",
            "currentprice",
            "finalprice",
            "minprice",
            "sellingprice",
            "amount",
        ],
        &["number", "string"],
    ) {
        fields.push(("price".to_owned(), json!(p)));
    }
    fields
}

/// A pointer segment, unescaped.
fn segments(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// A candidate from the data a page's script or global holds, when its list reads back from the
/// page's own HTML.
fn script(page: &Page, source: &str, name: &str, shape: &[String]) -> Option<Candidate> {
    // A global's name goes into the pattern: names a script can't have are left out.
    if source != "script"
        && (name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$'))
    {
        return None;
    }
    let pattern = match source {
        // The script's own text is what is searched: JSON that is all of it.
        "script" => "^\\s*".to_owned(),
        _ => format!("{}\\s*=\\s*(?:JSON\\.parse\\()?", name.replace('$', "\\$")),
    };
    let re = regex_automata::meta::Regex::new(&pattern).ok()?;
    let doc = Document::from(page.html.as_str());
    let mut best: Option<Candidate> = None;
    for list in lists(shape) {
        let fields = json_fields(&list);
        if !fields.iter().any(|(k, _)| k == "title") {
            continue;
        }
        if segments(&list.pointer)
            .iter()
            .any(|s| s.parse::<usize>().is_ok())
        {
            continue;
        }
        let Ok(data) = embedded::data(&doc, &re, &list.pointer) else {
            continue;
        };
        let Some(items) = crate::sites::lookup(&data, &list.pointer).and_then(Value::as_array)
        else {
            continue;
        };
        if items.len() < MIN_ITEMS
            || best
                .as_ref()
                .is_some_and(|b| b.fields.len() >= fields.len() && items.len() < list.count)
        {
            continue;
        }
        let kind = match fields.iter().any(|(k, _)| k == "price") {
            true => Kind::Shop,
            false => Kind::Search,
        };
        let mut notes = Vec::new();
        if kind == Kind::Shop {
            notes.push("check `price`: a site may write it in small units (`divide`)".to_owned());
        }
        if !fields.iter().any(|(k, _)| k == "url") {
            notes.push("no key of the list holds the address of a result: build `url` with a `template` from the `id`, such as \"https://site.example/p/{/id}\"".to_owned());
        }
        let saved = saved_script(source, name, &list.pointer, items, &fields);
        best = Some(Candidate {
            source: Source::Script,
            kind,
            each: json!({ "script": pattern, "pointer": list.pointer }),
            fields,
            ready: None,
            page_request: None,
            notes,
            saved: saved.map_or(Saved::No("its list can't be rebuilt"), Saved::Script),
        });
    }
    best
}

/// A script holding only the list, each object cut to the fields read.
fn saved_script(
    source: &str,
    name: &str,
    pointer: &str,
    items: &[Value],
    fields: &[(String, Value)],
) -> Option<String> {
    let kept: Vec<Value> = items
        .iter()
        .take(KEPT)
        .map(|item| {
            let mut out = Value::Object(Map::new());
            for (_, p) in fields {
                let v = p.as_str().and_then(|p| crate::sites::lookup(item, p));
                if let Some(v) = v.and_then(leaf) {
                    insert(&mut out, p.as_str()?, v);
                }
            }
            Some(out)
        })
        .collect::<Option<_>>()?;
    let mut root = Value::Object(Map::new());
    insert(&mut root, pointer, Value::Array(kept));
    let json = script_safe(&serde_json::to_string(&root).ok()?);
    Some(match source {
        // No `id`: the page's own is not ours to write into a file, and the pattern doesn't read it.
        "script" => format!("<script type=\"application/json\">{json}</script>"),
        _ => format!("<script>window.{name} = {json};</script>"),
    })
}

/// `value` at `pointer` in `root`, made of objects.
fn insert(root: &mut Value, pointer: &str, value: Value) -> Option<()> {
    let segs = segments(pointer);
    let (last, parents) = segs.split_last()?;
    let mut at = root;
    for s in parents {
        at = at
            .as_object_mut()?
            .entry(s.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    at.as_object_mut()?.insert(last.clone(), value);
    Some(())
}

/// The JSON in the page's scripts, as shapes: each script that is JSON from its first character.
fn html_shapes(doc: &Document) -> Vec<(String, Vec<String>)> {
    doc.select("script:not([src])")
        .nodes()
        .iter()
        .filter_map(|n| {
            let text = n.text();
            let text = text.trim();
            if !text.starts_with(['{', '[']) || text.len() > 2 << 20 {
                return None;
            }
            let v: Value = serde_json::from_str(text).ok()?;
            let name = n
                .attr("id")
                .map_or_else(|| "script".to_owned(), |i| i.to_string());
            Some((name, shape(&v)))
        })
        .take(20)
        .collect()
}

/// The lines of a value's shape, level by level, as the probe writes them (`/items array(58)`):
/// the first element of each array, 40 keys of each object, 10 levels, 300 lines.
fn shape(root: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut level = vec![(String::new(), root)];
    for _ in 0..10 {
        let mut next = Vec::new();
        for (p, v) in level {
            if out.len() >= 300 {
                return out;
            }
            let at = if p.is_empty() {
                "/".to_owned()
            } else {
                p.clone()
            };
            match v {
                Value::Object(o) => {
                    out.push(format!("{at} object({})", o.len()));
                    for (k, v) in o.iter().take(40) {
                        next.push((
                            format!("{p}/{}", k.replace('~', "~0").replace('/', "~1")),
                            v,
                        ));
                    }
                }
                Value::Array(a) => {
                    out.push(format!("{at} array({})", a.len()));
                    if let Some(first) = a.first() {
                        next.push((format!("{p}/0"), first));
                    }
                }
                Value::String(s) => out.push(format!("{at} string({})", s.chars().count())),
                Value::Number(_) => out.push(format!("{at} number")),
                Value::Bool(_) => out.push(format!("{at} boolean")),
                Value::Null => out.push(format!("{at} null")),
            }
        }
        level = next;
    }
    out
}

/// A candidate from the shape of the answer to the page's own request.
fn request(path: &str, shape: &[String]) -> Option<Candidate> {
    if path.contains(['…', '?']) {
        return None;
    }
    let best = lists(shape)
        .into_iter()
        .filter(|l| {
            let f = json_fields(l);
            f.iter().any(|(k, _)| k == "title")
        })
        .max_by_key(|l| l.count)?;
    let fields = json_fields(&best);
    let kind = match fields.iter().any(|(k, _)| k == "price") {
        true => Kind::Shop,
        false => Kind::Search,
    };
    let mut notes = vec![
        "the page's own request was seen, not its values: check the fields against a real answer"
            .to_owned(),
    ];
    if kind == Kind::Shop {
        notes.push("check `price`: a site may write it in small units (`divide`)".to_owned());
    }
    Some(Candidate {
        source: Source::Request,
        kind,
        each: json!(".ssoxy-page-request-only"),
        page_request: Some(json!({
            "path": path,
            "each": best.pointer,
            "fields": Value::Object(fields.iter().cloned().collect()),
        })),
        fields: fields
            .iter()
            .map(|(k, _)| (k.clone(), json!(format!("a.{k}"))))
            .collect(),
        ready: None,
        notes,
        saved: Saved::No("the data is the page's own request: no page holds it"),
    })
}

// ---------------------------------------------------------------------------------------------
// The draft

/// What the browser reported of a blob of the page.
pub struct Shape<'a> {
    /// `script`, `global` or `request`.
    pub source: &'a str,
    pub name: &'a str,
    pub lines: &'a [String],
}

/// A request the page made, by path.
pub struct Called<'a> {
    pub path: &'a str,
    pub api: bool,
    pub bytes: Option<u64>,
}

/// A finished draft.
pub struct Draft {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub source: Source,
    pub url: String,
    /// The entry file, written as the catalog reads it.
    pub text: String,
    /// The saved page, with why there is none.
    pub saved: Result<String, &'static str>,
    /// What the saved page gave: the results and how many have every field of the case.
    pub results: Option<(usize, usize)>,
    pub min: usize,
    /// What the draft could not do, for the person to finish.
    pub could_not: Vec<String>,
}

/// The path of the request most likely to be the page's list of results: of the API requests, the
/// largest answer, on the site's own origin.
pub fn guess_request<'a>(calls: &[Called<'a>]) -> Option<&'a str> {
    calls
        .iter()
        .filter(|c| {
            c.api
                && c.path.starts_with('/')
                && !c.path.split('?').next().unwrap_or_default().contains('…')
        })
        .max_by_key(|c| c.bytes.unwrap_or(0))
        .map(|c| c.path.split('?').next().unwrap_or(c.path))
}

/// The inputs of a draft: the page, and what the browser reported of it.
pub struct Inputs<'a> {
    pub page: &'a Page,
    pub query: &'a str,
    pub url: &'a str,
    pub id: &'a str,
    pub name: &'a str,
    pub blobs: &'a [Shape<'a>],
    /// The path of the request whose answer `blobs` holds as `request`, if one was asked for.
    pub requested: Option<&'a str>,
    pub dropped: &'a [String],
    /// The parameters of the address that `url` keeps, as `name=value`.
    pub kept: &'a [String],
}

/// The draft of an entry for the page, from the best way found to read its results. `None` when
/// no way was found.
pub fn draft(i: &Inputs) -> Option<Draft> {
    let mut found: Vec<Candidate> = Vec::new();
    let mut could_not: Vec<String> = Vec::new();
    found.extend(schema(i.page));
    let doc = Document::from(i.page.html.as_str());
    for g in groups(&doc) {
        for each in each_selectors(&doc, &g).into_iter().take(2) {
            if let Some(c) = from_group(&doc, &g, &each) {
                found.push(c);
                break;
            }
        }
    }
    // The page's JSON scripts, read here too: an older extension, or one that sees only some.
    let own = html_shapes(&doc);
    for b in i.blobs.iter().filter(|b| b.source != "request") {
        found.extend(script(i.page, b.source, b.name, b.lines));
    }
    for (name, lines) in &own {
        found.extend(script(i.page, "script", name, lines));
    }
    if let (Some(path), Some(b)) = (i.requested, i.blobs.iter().find(|b| b.source == "request")) {
        found.extend(request(path, b.lines));
    }
    // Each is tried as the entry that will be written, on the page that was read.
    let mut best: Option<(Candidate, Option<(usize, usize)>)> = None;
    for mut c in found {
        let fields = fields_of(&c);
        let judged = judge(i, &c, &fields, 1);
        let score = judged.map_or(0, |(_, complete)| complete);
        let better = match &best {
            None => true,
            Some((_, old)) => score > old.map_or(0, |(_, c)| c),
        };
        if c.source == Source::Request {
            // Its results can't be read from the page: the others are better when they read any.
            if best
                .as_ref()
                .is_some_and(|(_, o)| o.is_some_and(|(_, c)| c >= MIN_ITEMS))
            {
                continue;
            }
            c.notes
                .push("its list is the page's own request: not read here".into());
            best = Some((c, None));
            continue;
        }
        if better && score >= 1 {
            best = Some((c, judged));
        }
    }
    let (mut c, read) = best?;
    // The saved page: what the draft reads, rebuilt from the page, then read with the entry.
    let saved = match &c.saved {
        Saved::No(why) => Err(*why),
        Saved::Schema(html) | Saved::Script(html) => Ok(html.clone()),
        Saved::Markup => markup_page(i.page, &c).ok_or("its items can't be cut from the page"),
    };
    let fields = fields_of(&c);
    let min = match read {
        Some((_, complete)) => (complete / 2).clamp(1, 5),
        None => 3,
    };
    let mut results = None;
    if let Ok(html) = &saved {
        let page = Page::from_html(i.page.url.as_str(), html.clone());
        let probe = entry_text(i, &c, &fields, min);
        results = judged(&probe, &page, i.query);
    }
    let mut could_not = std::mem::take(&mut could_not);
    could_not.append(&mut c.notes);
    if let Some((_, complete)) = read
        && complete < MIN_ITEMS
    {
        could_not.push(format!(
            "the draft reads {complete} complete result{} from this page, and a list has {MIN_ITEMS} or more: \
             check it by hand, and try a search with more results",
            if complete == 1 { "" } else { "s" }
        ));
    }
    if !i.dropped.is_empty() {
        could_not.push(format!(
            "left out of `url`, for a name or a value that may be yours or is long: {}. If the \
             search needs one, put it back",
            i.dropped.join(", ")
        ));
    }
    if !i.kept.is_empty() {
        could_not.push(format!(
            "`url` keeps these parameters: {}. Read them: remove any that is yours",
            i.kept.join(", ")
        ));
    }
    let extra = i
        .url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .skip(3)
        .filter(|s| !s.is_empty() && !s.starts_with('{'))
        .count();
    if extra > 1 {
        could_not.push(
            "`url` keeps the path of the address as it was: read it, and remove anything that is yours"
                .to_owned(),
        );
    }
    could_not
        .push("paging: the draft reads the first page only; add `paging` for the rest".to_owned());
    if let Err(why) = &saved {
        could_not.push(format!(
            "a saved page for `web catalog check --saved`: {why}"
        ));
    }
    if saved.is_ok() && results.is_none_or(|(_, c)| c == 0) {
        could_not.push(
            "the saved page doesn't give the draft's results back: it is not kept".to_owned(),
        );
    }
    let text = entry_text(i, &c, &fields, min);
    let saved = match results {
        Some((_, c)) if c > 0 => saved,
        _ => saved.and(Err("it doesn't give the draft's results back")),
    };
    Some(Draft {
        id: i.id.to_owned(),
        name: i.name.to_owned(),
        kind: c.kind,
        source: c.source,
        url: i.url.to_owned(),
        text,
        saved,
        results,
        min,
        could_not,
    })
}

/// The fields of the case: those of title, address and price the candidate reads.
fn fields_of(c: &Candidate) -> Vec<String> {
    ["title", "url", "price"]
        .iter()
        .filter(|f| {
            c.fields.iter().any(|(k, _)| k == *f) || c.source == Source::Schema && **f != "price"
        })
        .map(|f| (*f).to_owned())
        .collect()
}

/// A candidate's results on the page that was read: how many, and how many are whole.
fn judge(i: &Inputs, c: &Candidate, fields: &[String], min: usize) -> Option<(usize, usize)> {
    let e = entry(c, i.id, i.name, i.url, min, fields, i.query);
    let text = serde_json::to_string(&json!({ "entries": [e] })).ok()?;
    judged(&text, i.page, i.query)
}

/// The entry file, with its comments.
fn entry_text(i: &Inputs, c: &Candidate, fields: &[String], min: usize) -> String {
    let e = entry(c, i.id, i.name, i.url, min, fields, i.query);
    let Value::Object(map) = e else {
        return String::new();
    };
    let mut out = String::from(
        "// A first draft from `ssoxy web catalog new`: https://ssoxy.felipecrs.com/web/new/\n\
         // Read it, edit it, then run `ssoxy web catalog check` for the real site.\n",
    );
    let why = match c.source {
        Source::Schema => "The page describes its results with schema.org: the entry reads those.",
        Source::Markup => {
            "Each result is an element the page repeats; the fields are read inside it."
        }
        Source::Script => "The results are JSON in one of the page's scripts.",
        Source::Request => {
            "The results come from the request the page makes: its HTML has none to read."
        }
    };
    out += &format!("//\n// {why}\n");
    out += "{\n  \"$schema\": \"https://ssoxy.felipecrs.com/schema/v0/catalog-entry.json\",\n  \"entries\": [\n    {\n";
    let order = [
        "id",
        "name",
        "kind",
        "test",
        "url",
        "ready",
        "each",
        "fields",
        "page_request",
    ];
    let present: Vec<&str> = order
        .iter()
        .copied()
        .filter(|k| map.contains_key(*k))
        .collect();
    for (n, key) in present.iter().enumerate() {
        let comma = if n + 1 == present.len() { "" } else { "," };
        let note = match *key {
            "test" => Some(
                "A sample query and what a good answer has: `ssoxy web catalog check` runs it.",
            ),
            "url" => Some("The results page. `{query}` is what is searched for."),
            "ready" => Some("Wait for the results to be drawn."),
            "each" if c.source == Source::Request => {
                Some("Nothing in the HTML to read: only `page_request` answers.")
            }
            _ => None,
        };
        if let Some(note) = note {
            out += &format!("      // {note}\n");
        }
        let value = &map[*key];
        let body = match value {
            Value::Object(o) if matches!(*key, "fields" | "page_request") => {
                let lines: Vec<String> = o
                    .iter()
                    .map(|(k, v)| format!("        {}: {}", json!(k), v))
                    .collect();
                format!("{{\n{}\n      }}", lines.join(",\n"))
            }
            v => v.to_string(),
        };
        out += &format!("      {}: {body}{comma}\n", json!(key));
    }
    out += "    }\n  ]\n}\n";
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop_page(prices: bool) -> Page {
        let item = |n: usize| {
            let price = if prices {
                format!("<span class=\"price\">R$ {n},90</span>")
            } else {
                String::new()
            };
            format!(
                "<li class=\"card\" data-token=\"SECRET{n}\"><a class=\"card-link\" href=\"/p/item-{n}?sid=SECRET\"><h3 class=\"card-title\">Mouse model {n}</h3></a>{price}<p class=\"blurb\">Hello Felipe, a long description of mouse number {n} that we picked for you today</p></li>"
            )
        };
        let items: String = (1..=12).map(item).collect();
        Page::from_html(
            "https://shop.example/search?q=mouse&sid=SECRETSECRETSECRETSECRETSECRET1",
            format!(
                "<html><head><script>window.token = 'SECRET'</script></head><body><header><ul><li><a href=\"/a\">Home</a></li><li><a href=\"/b\">Deals</a></li><li><a href=\"/c\">Help</a></li></ul></header><main><ul class=\"results\">{}</ul></main><footer>© me</footer></body></html>",
                items
            ),
        )
    }

    fn inputs<'a>(page: &'a Page, blobs: &'a [Shape<'a>]) -> Inputs<'a> {
        Inputs {
            page,
            query: "mouse",
            url: "https://shop.example/search?q={query}",
            id: "shop",
            name: "Shop",
            blobs,
            requested: None,
            dropped: &[],
            kept: &[],
        }
    }

    #[test]
    fn an_address_becomes_a_template() {
        let u = |s: &str| Url::parse(s).unwrap();
        let t = template(&u("https://shop.example/search?q=Mouse+pad&page=2&sid=abcdefghijklmnopqrstuvwxyz1234&me=a%40b.example&uid=10293847&user=felipe&sort=price#top"), "mouse pad").unwrap();
        assert_eq!(
            t.url,
            "https://shop.example/search?q={query}&page=2&sort=price"
        );
        assert_eq!(t.dropped, ["sid", "me", "uid", "user"]);
        assert_eq!(t.kept, ["page=2", "sort=price"]);
        let t = template(&u("https://shop.example/s/mouse-pad/p"), "Mouse Pad").unwrap();
        assert_eq!(t.url, "https://shop.example/s/{query:slug}/p");
        assert!(template(&u("https://shop.example/search?q=keyboard"), "mouse").is_err());
        assert!(template(&u("ftp://shop.example/?q=mouse"), "mouse").is_err());
        let token = "https://shop.example/u/3f2504e04f8941d39a0c0305e82c3301/search?q=mouse";
        assert!(template(&u(token), "mouse").is_err());
    }

    #[test]
    fn names_come_from_the_host() {
        let n = |h: &str| names(h).id;
        assert_eq!(n("www.shopee.com.br"), "shopee");
        assert_eq!(n("shop.example"), "shop");
        assert_eq!(n("duckduckgo.com"), "duckduckgo");
        assert_eq!(names("www.shopee.com.br").name, "Shopee");
        assert_eq!(n("localhost"), "site");
    }

    #[test]
    fn repeated_markup_is_found_and_read_back() {
        let page = shop_page(true);
        let d = draft(&inputs(&page, &[])).expect("a draft");
        assert_eq!(d.source, Source::Markup);
        assert_eq!(d.kind, Kind::Shop);
        assert!(
            d.text.contains("\"each\": \"li.card\"")
                || d.text.contains("\"each\": \".results > li.card\""),
            "{}",
            d.text
        );
        assert!(d.text.contains("\"price\""), "{}", d.text);
        // The saved page gives the draft's results back.
        let (results, complete) = d.results.unwrap();
        assert_eq!((results, complete), (KEPT, KEPT), "{}", d.text);
        assert!(d.saved.is_ok());
        // The draft and its saved page hold nothing of what the page held besides the results.
        let saved = d.saved.unwrap();
        assert!(
            !d.text.contains("SECRET") && !saved.contains("SECRET"),
            "{saved}"
        );
        assert!(
            !saved.contains("Felipe") && !saved.contains("Home") && !saved.contains("token"),
            "{saved}"
        );
        // It is a draft an entry file can be: it parses.
        assert!(Sites::parse(&d.text).is_ok(), "{}", d.text);
    }

    #[test]
    fn a_page_without_prices_is_a_search() {
        let page = shop_page(false);
        let d = draft(&inputs(&page, &[])).expect("a draft");
        assert_eq!(d.kind, Kind::Search);
        assert!(d.text.contains("\"snippet\""), "{}", d.text);
    }

    #[test]
    fn schema_org_items_are_read_without_selectors() {
        let items: Vec<String> = (1..=5)
            .map(|n| format!(r#"{{"@type":"Product","name":"Kettle {n}","url":"/k/{n}","offers":{{"@type":"Offer","price":"{n}9.90","priceCurrency":"USD"}},"review":[{{"author":"Somebody"}}],"x-session":"SECRET"}}"#))
            .collect();
        let page = Page::from_html(
            "https://store.example/s?q=kettle",
            format!(
                "<html><body><script type=\"application/ld+json\">[{}]</script></body></html>",
                items.join(",")
            ),
        );
        let mut i = inputs(&page, &[]);
        i.query = "kettle";
        i.url = "https://store.example/s?q={query}";
        let d = draft(&i).expect("a draft");
        assert_eq!(d.source, Source::Schema);
        assert!(d.text.contains("\"schema\":\"Product\""), "{}", d.text);
        let saved = d.saved.unwrap();
        assert!(
            !saved.contains("SECRET") && !saved.contains("Somebody"),
            "{saved}"
        );
        assert_eq!(d.results.map(|(_, c)| c), Some(5));
    }

    #[test]
    fn a_script_list_is_found_from_its_shape_and_read_back() {
        let items: Vec<String> = (1..=6)
            .map(|n| format!(r#"{{"name":"Thing {n}","link":"/t/{n}","userToken":"SECRET{n}","price":{n}.5}}"#))
            .collect();
        let html = format!(
            "<html><body><script id=\"__NEXT_DATA__\" type=\"application/json\">{{\"props\":{{\"pageProps\":{{\"items\":[{}],\"csrf\":\"SECRET\"}}}}}}</script></body></html>",
            items.join(",")
        );
        let page = Page::from_html("https://app.example/search?q=thing", html);
        let shape: Vec<String> = [
            "/ object(1)",
            "/props object(1)",
            "/props/pageProps object(2)",
            "/props/pageProps/items array(6)",
            "/props/pageProps/csrf string(6)",
            "/props/pageProps/items/0 object(4)",
            "/props/pageProps/items/0/name string(7)",
            "/props/pageProps/items/0/link string(4)",
            "/props/pageProps/items/0/price number",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let blobs = [Shape {
            source: "script",
            name: "__NEXT_DATA__",
            lines: &shape,
        }];
        let mut i = inputs(&page, &blobs);
        i.query = "thing";
        i.url = "https://app.example/search?q={query}";
        let d = draft(&i).expect("a draft");
        assert_eq!(d.source, Source::Script, "{}", d.text);
        assert!(d.text.contains("/props/pageProps/items"), "{}", d.text);
        let saved = d.saved.unwrap();
        assert!(
            !saved.contains("SECRET") && !saved.contains("csrf"),
            "{saved}"
        );
        assert_eq!(d.results.map(|(_, c)| c), Some(KEPT.min(6)));
    }

    #[test]
    fn a_page_request_is_drafted_from_its_shape_without_a_saved_page() {
        let page = Page::from_html(
            "https://app.example/search?q=thing",
            "<html><body><p>Loading…</p></body></html>",
        );
        let shape: Vec<String> = [
            "/ object(1)",
            "/items array(58)",
            "/items/0 object(2)",
            "/items/0/name string(30)",
            "/items/0/url string(40)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let blobs = [Shape {
            source: "request",
            name: "/api/v4/search",
            lines: &shape,
        }];
        let mut i = inputs(&page, &blobs);
        i.query = "thing";
        i.url = "https://app.example/search?q={query}";
        i.requested = Some("/api/v4/search");
        let d = draft(&i).expect("a draft");
        assert_eq!(d.source, Source::Request);
        assert!(
            d.text.contains("\"page_request\"") && d.text.contains("/api/v4/search"),
            "{}",
            d.text
        );
        assert!(d.saved.is_err());
        assert!(d.results.is_none());
        assert!(Sites::parse(&d.text).is_ok(), "{}", d.text);
    }

    #[test]
    fn the_most_likely_request_is_the_largest_api_one() {
        let calls = [
            Called {
                path: "/a.json",
                api: false,
                bytes: Some(90_000),
            },
            Called {
                path: "/api/small?x=…",
                api: true,
                bytes: Some(100),
            },
            Called {
                path: "/api/list?q=…",
                api: true,
                bytes: Some(9_000),
            },
            Called {
                path: "/api/m…sked",
                api: true,
                bytes: Some(99_999),
            },
        ];
        assert_eq!(guess_request(&calls), Some("/api/list"));
        assert_eq!(guess_request(&[]), None);
    }

    /// What none of the saved pages may hold, whichever source they were drafted from.
    const PLANTED: [&str; 7] = [
        "SECRETTOKEN",
        "ref=sr_1",
        "#frag",
        "SELLERSECRET",
        "DESCSECRET",
        "REVIEWSECRET",
        "sid=",
    ];

    fn no_planted(saved: &str) {
        for p in PLANTED {
            assert!(!saved.contains(p), "{p} in {saved}");
        }
    }

    #[test]
    fn a_schema_item_keeps_its_leaves_and_no_query_or_subtree() {
        let items: Vec<String> = (1..=4)
            .map(|n| format!(r#"{{"@type":"Product","@id":"/p/{n}?sid=SECRETTOKEN#frag","name":"Kettle {n}","url":"/p/{n}?ref=sr_1&sid=SECRETTOKEN#frag","description":"DESCSECRET","image":{{"url":"/i.png?sid=SECRETTOKEN"}},"review":[{{"author":"REVIEWSECRET"}}],"offers":{{"@type":"Offer","price":"{n}9.90","priceCurrency":"USD","url":"https://x.example/o/{n}?sid=SECRETTOKEN#frag","seller":{{"name":"Shop Name","email":"SELLERSECRET"}}}}}}"#))
            .collect();
        let page = Page::from_html(
            "https://store.example/s?q=kettle",
            format!(
                "<html><body><script type=\"application/ld+json\">[{}]</script></body></html>",
                items.join(",")
            ),
        );
        let mut i = inputs(&page, &[]);
        i.query = "kettle";
        i.url = "https://store.example/s?q={query}";
        let d = draft(&i).expect("a draft");
        assert_eq!(d.source, Source::Schema);
        let saved = d.saved.unwrap();
        no_planted(&saved);
        // What the fields read is there: the name, the price, the address without its query.
        assert!(
            saved.contains("Kettle 1") && saved.contains("9.90"),
            "{saved}"
        );
        // The seller's name is a field the kind reads; what else the object had is not kept.
        assert!(saved.contains("Shop Name"), "{saved}");
        assert!(saved.contains("\"/p/1\""), "{saved}");
        assert_eq!(d.results.map(|(_, c)| c), Some(4));
    }

    #[test]
    fn a_script_list_keeps_the_fields_and_an_address_without_its_query() {
        let items: Vec<String> = (1..=5)
            .map(|n| format!(r#"{{"name":"Thing {n}","link":"https://app.example/t/{n}?ref=sr_1&sid=SECRETTOKEN#frag","seller":{{"name":"SELLERSECRET"}},"description":"DESCSECRET","price":{n}.5}}"#))
            .collect();
        let html = format!(
            "<html><body><script id=\"SECRETTOKEN\" type=\"application/json\">{{\"items\":[{}]}}</script></body></html>",
            items.join(",")
        );
        let page = Page::from_html("https://app.example/search?q=thing", html);
        let mut i = inputs(&page, &[]);
        i.query = "thing";
        i.url = "https://app.example/search?q={query}";
        let d = draft(&i).expect("a draft");
        assert_eq!(d.source, Source::Script, "{}", d.text);
        let saved = d.saved.unwrap();
        no_planted(&saved);
        assert!(
            saved.contains("Thing 1") && saved.contains("https://app.example/t/1"),
            "{saved}"
        );
        assert_eq!(d.results.map(|(_, c)| c), Some(5));
    }

    #[test]
    fn markup_keeps_no_query_in_an_address_or_text_it_doesnt_read() {
        let page = shop_page(true);
        let d = draft(&inputs(&page, &[])).expect("a draft");
        no_planted(&d.saved.unwrap());
    }

    #[test]
    fn device_names_are_no_ids() {
        for id in ["con", "NUL", "aux", "prn", "com1", "lpt9"] {
            assert!(reserved(id), "{id}");
        }
        for id in ["shop", "com", "com0", "com10", "console", "lpt"] {
            assert!(!reserved(id), "{id}");
        }
    }

    #[test]
    fn a_draft_that_reads_one_result_says_so() {
        let item =
            |n: usize| format!("<li class=\"card\"><a href=\"/p/{n}\"><h3>Mouse {n}</h3></a></li>");
        let page = Page::from_html(
            "https://shop.example/s?q=mouse",
            format!(
                "<html><body><ul>{}{}</ul></body></html>",
                item(1),
                "<li class=\"card\">no link</li><li class=\"card\">no link</li>"
            ),
        );
        // Fewer than three results with a link: no list.
        assert!(draft(&inputs(&page, &[])).is_none());
        let schema_one = Page::from_html(
            "https://shop.example/s?q=mouse",
            r#"<html><body><script type="application/ld+json">[{"@type":"Product","name":"A","url":"/a"},{"@type":"Product","name":"B","url":"/b"},{"@type":"Product","name":"C"}]</script></body></html>"#,
        );
        let d = draft(&inputs(&schema_one, &[])).expect("a draft");
        assert!(
            d.could_not.iter().any(|l| l.contains("complete result")),
            "{:?}",
            d.could_not
        );
    }

    #[test]
    fn a_page_with_no_results_gives_no_draft() {
        let page = Page::from_html(
            "https://x.example/?q=a",
            "<html><body><p>Nothing here</p></body></html>",
        );
        assert!(draft(&inputs(&page, &[])).is_none());
    }
}
