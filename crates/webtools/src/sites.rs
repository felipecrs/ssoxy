//! Sites as data: where a query goes and how to read the answer, in JSONC, so anyone can add a
//! site without writing Rust. A catalog of one file per site: the built-in ones
//! (`crates/webtools/sites/`, compiled in), then the user's, in the `sites` folder next to ssoxy's
//! config file, whose definitions add to them and replace a built-in one with the same `id`.
//! docs/webtools.md documents the format. A site can also have actions (ADR 0019), next to its
//! search or alone.
use crate::browser::Load;
use crate::dom;
use crate::page::Page;
use crate::schema;
use anyhow::{Context, Result, anyhow, bail};
use dom_query::{Document, Matcher, NodeRef, Selection};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use url::Url;

/// The sites ssoxy-webtools ships with, by file name, in the order searches try them.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("google", include_str!("../sites/google.jsonc")),
    ("bing", include_str!("../sites/bing.jsonc")),
    ("duckduckgo", include_str!("../sites/duckduckgo.jsonc")),
    ("mercadolivre", include_str!("../sites/mercadolivre.jsonc")),
    ("amazon", include_str!("../sites/amazon.jsonc")),
    ("aliexpress", include_str!("../sites/aliexpress.jsonc")),
    (
        "google-shopping",
        include_str!("../sites/google-shopping.jsonc"),
    ),
    ("comparemania", include_str!("../sites/comparemania.jsonc")),
    ("epic", include_str!("../sites/epic.jsonc")),
    ("gog", include_str!("../sites/gog.jsonc")),
    ("indiegala", include_str!("../sites/indiegala.jsonc")),
    ("luna", include_str!("../sites/luna.jsonc")),
    ("meliuz", include_str!("../sites/meliuz.jsonc")),
];

/// The largest site file `add` takes: a definition is a few kilobytes.
const MAX_FILE: usize = 256 * 1024;

/// Which tool a site serves.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A web search engine, for `search`.
    Search,
    /// A store, for `search_products`.
    Shop,
    /// A cashback comparison site, for `cashback`.
    Cashback,
    /// Any other site's own search, for `search_site`.
    Site,
}

/// Which browser loads a site's pages (ADR 0017).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// ssoxy's own profile while the site answers it, else the user's browser.
    #[default]
    Auto,
    /// Always ssoxy's own profile.
    Dedicated,
    /// Always the user's own browser: the site turns automated browsers away.
    User,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Site {
    /// What the tools' `engine`, `stores` and `site` arguments call it.
    pub id: String,
    /// The name people know it by.
    pub name: String,
    /// Which tool searches it; none for a site that only has actions.
    #[serde(default)]
    pub kind: Option<Kind>,
    /// The results page. `{query}` is the query URL-encoded; `{query:slug}` its words in
    /// lowercase ASCII, joined by dashes.
    #[serde(default)]
    pub url: Option<String>,
    /// The query parameter that turns the page, for results past the first page.
    #[serde(default)]
    pub paging: Option<Paging>,
    /// A CSS selector that matches once the results are in.
    #[serde(default)]
    pub wait: Option<String>,
    /// Screens to scroll down before reading, for pages that load more as they scroll.
    #[serde(default)]
    pub scroll: u8,
    /// Each result: a CSS selector, `{"schema": "Product"}` for schema.org items, or
    /// `{"state": "window.path.to.array"}` for the page's own app state.
    #[serde(default)]
    pub items: Option<Items>,
    /// How to read each field of a result. Fields left out take the kind's defaults for
    /// schema.org items.
    #[serde(default)]
    pub fields: BTreeMap<String, Rules>,
    /// Fields of the whole page, such as the store a cashback page is about.
    #[serde(default)]
    pub page: BTreeMap<String, Rules>,
    #[serde(default)]
    pub browser: Backend,
    /// Searched when the agent names no site of this kind.
    #[serde(default = "yes")]
    pub default: bool,
    /// What an agent can do on the site for the user, each confirmed by them (ADR 0019).
    #[serde(default)]
    pub actions: ssoxy_actions::recipe::Actions,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paging {
    pub param: String,
    /// Its value on the first page.
    #[serde(default)]
    pub first: u32,
    /// How much it grows from one page to the next.
    #[serde(default = "ten")]
    pub step: u32,
}

fn ten() -> u32 {
    10
}

#[derive(Debug)]
pub enum Items {
    Css(String),
    Schema(String),
    State(String),
}

impl<'de> Deserialize<'de> for Items {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Object {
            schema: Option<String>,
            state: Option<String>,
        }
        Ok(match Value::deserialize(d)? {
            Value::String(css) => Items::Css(css),
            v => match serde_json::from_value::<Object>(v).map_err(serde::de::Error::custom)? {
                Object {
                    schema: Some(t),
                    state: None,
                } => Items::Schema(t),
                Object {
                    schema: None,
                    state: Some(p),
                } => Items::State(p),
                _ => return Err(serde::de::Error::custom("give one of `schema` or `state`")),
            },
        })
    }
}

/// One rule or several; the first that finds a value wins.
#[derive(Debug, Default)]
pub struct Rules(Vec<Rule>);

impl<'de> Deserialize<'de> for Rules {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        fn one(v: Value) -> Result<Rule, serde_json::Error> {
            match v {
                Value::String(s) => Ok(Rule {
                    select: Some(s),
                    ..Rule::default()
                }),
                v => serde_json::from_value(v),
            }
        }
        let rules = match Value::deserialize(d)? {
            Value::Array(all) => all.into_iter().map(one).collect(),
            v => one(v).map(|r| vec![r]),
        };
        rules.map(Rules).map_err(serde::de::Error::custom)
    }
}

/// How to read one value. A plain string is `select` on elements, `path` on JSON items.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// A CSS selector under the result; `.` or none is the result itself. Every match is tried,
    /// in order, until one gives a value.
    select: Option<String>,
    /// First move up to the nearest ancestor that matches this selector, then `select`.
    closest: Option<String>,
    /// Read this attribute instead of the text.
    attr: Option<String>,
    /// Join the text of separate elements with spaces, so "dez.</div><div>Chega" stays apart.
    #[serde(default)]
    words: bool,
    /// Only elements with no child elements.
    #[serde(default)]
    leaves: bool,
    /// A regular expression the value must match. When it has a group, the first group's text is
    /// the value; else the whole value is.
    #[serde(default, deserialize_with = "regex")]
    matches: Option<Regex>,
    /// Build the value: `{@name}` is an attribute, `{query}` the query URL-encoded, and any other
    /// `{...}` the text of a CSS selector (a path on JSON items). Nothing when one is missing.
    template: Option<String>,
    /// A path into a JSON item: `offers.price`, `images[0]`. A step into an array takes its
    /// first element.
    path: Option<String>,
    /// URLs: the link goes through a redirect that carries its target in a query parameter
    /// (plain or base64url): use the target.
    #[serde(default)]
    unwrap: bool,
    /// URLs: the link is the site's own redirect: ask it where it leads, over plain HTTP.
    #[serde(default)]
    resolve: bool,
    /// URLs: drop the query, which only tracks the click.
    #[serde(default)]
    strip_query: bool,
}

fn regex<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Regex>, D::Error> {
    let s = String::deserialize(d)?;
    Regex::new(&s).map(Some).map_err(serde::de::Error::custom)
}

/// A result as read: field name to value.
pub type Item = BTreeMap<String, String>;

/// Every site, built-in and the user's, in order: the user's replace built-ins in place.
#[derive(Debug, Default)]
pub struct Sites(Vec<Site>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    sites: Vec<Site>,
}

impl Sites {
    /// The built-in sites.
    pub fn built_in() -> Result<Sites> {
        let mut sites = Sites::default();
        for (name, text) in BUILT_IN {
            sites.add(Sites::parse(text).with_context(|| format!("the built-in site `{name}`"))?);
        }
        Ok(sites)
    }

    /// The built-in sites, plus each `*.jsonc` file in the user's catalog `dir`, by file name.
    pub fn load(dir: &Path) -> Result<Sites> {
        let mut sites = Sites::built_in()?;
        let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
            Ok(entries) => entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "jsonc"))
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
        };
        files.sort();
        for path in files {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            sites.add(Sites::parse(&text).with_context(|| path.display().to_string())?);
        }
        Ok(sites)
    }

    /// Checks the site file `text`, from `source` (a path or URL, whose file name names it), and
    /// saves it in the catalog `dir`. A file of that name is replaced only with `force`. Where it
    /// went, and its definitions.
    pub fn install(text: &str, source: &str, dir: &Path, force: bool) -> Result<(PathBuf, Sites)> {
        if text.len() > MAX_FILE {
            bail!(
                "{source} is over {} KiB: not a site definition",
                MAX_FILE / 1024
            );
        }
        let sites = Sites::parse(text).with_context(|| source.to_owned())?;
        let Some(first) = sites.0.first() else {
            bail!("{source} defines no site");
        };
        let stem = source
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .trim_end_matches(".jsonc")
            .trim_end_matches(".json");
        let name = file_name(stem).unwrap_or_else(|| file_name(&first.id).unwrap_or("site".into()));
        let path = dir.join(format!("{name}.jsonc"));
        if path.exists() && !force {
            bail!("{} exists: pass --force to replace it", path.display());
        }
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok((path, sites))
    }

    /// One line per definition: its id, kind and the host it loads.
    pub fn summary(&self) -> String {
        let built_in = Sites::built_in().unwrap_or_default();
        self.0
            .iter()
            .map(|s| {
                // A site with only actions loads its first action's first origin.
                let host = s.url("x", 1).ok().or_else(|| {
                    let a = s.actions.values().next()?;
                    a.origins.first().cloned()
                });
                let host = host.as_ref().and_then(|u| u.host_str()).unwrap_or("?");
                let replaces = match built_in.0.iter().any(|b| b.id == s.id) {
                    true => ", in place of the built-in one",
                    false => "",
                };
                format!(
                    "- `{}` ({}), loads {host}{replaces}",
                    s.id,
                    s.kind.map_or("actions", Kind::noun)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn parse(text: &str) -> Result<Sites> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let opts = jsonc_parser::ParseOptions {
            allow_comments: true,
            allow_trailing_commas: true,
            allow_loose_object_property_names: false,
            allow_missing_commas: false,
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            allow_bare_decimal_point_numbers: false,
            allow_non_finite_numbers: false,
            allow_extended_string_escapes: false,
        };
        let file: Option<File> =
            jsonc_parser::parse_to_serde_value(text, &opts).map_err(|e| anyhow!("{e}"))?;
        let sites = file.map(|f| f.sites).unwrap_or_default();
        for s in &sites {
            s.check().with_context(|| format!("site `{}`", s.id))?;
        }
        Ok(Sites(sites))
    }

    fn add(&mut self, theirs: Sites) {
        for s in theirs.0 {
            match self.0.iter_mut().find(|o| o.id == s.id) {
                Some(o) => *o = s,
                None => self.0.push(s),
            }
        }
    }

    pub fn of(&self, kind: Kind) -> impl Iterator<Item = &Site> {
        self.0.iter().filter(move |s| s.kind == Some(kind))
    }

    /// The sites that have actions.
    pub fn with_actions(&self) -> impl Iterator<Item = &Site> {
        self.0.iter().filter(|s| !s.actions.is_empty())
    }

    /// The site of `kind` called `id`, or an error that lists the ones there are.
    pub fn get(&self, kind: Kind, id: &str) -> Result<&Site> {
        self.of(kind).find(|s| s.id == id).ok_or_else(|| {
            let ids: Vec<_> = self.of(kind).map(|s| s.id.as_str()).collect();
            anyhow!("no {} `{id}`: use {}", kind.noun(), ids.join(", "))
        })
    }
}

/// `stem` as a catalog file name: lowercase letters, digits, `-` and `_`.
fn file_name(stem: &str) -> Option<String> {
    let name: String = stem
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' | '_' => c,
            _ => '-',
        })
        .collect();
    let name = name.trim_matches('-');
    (!name.is_empty()).then(|| name.to_owned())
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Kind::Search => "search engine",
            Kind::Shop => "store",
            Kind::Cashback => "cashback site",
            Kind::Site => "site",
        }
    }
}

impl Site {
    /// Catches what would otherwise only fail on a live page: a bad URL template, selector,
    /// or state path.
    fn check(&self) -> Result<()> {
        for (name, a) in &self.actions {
            a.validate().with_context(|| format!("action `{name}`"))?;
        }
        match (self.kind, &self.url, &self.items) {
            (Some(_), Some(_), Some(_)) => {}
            (None, None, None) if !self.actions.is_empty() => return Ok(()),
            (None, None, None) => bail!("give `kind`, `url` and `items`, or `actions`"),
            _ => bail!("`kind`, `url` and `items` go together"),
        }
        let url = self.url("x", 1)?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("`url` must be http or https");
        }
        let css = |s: &str| {
            Matcher::new(s)
                .map(|_| ())
                .map_err(|e| anyhow!("{s:?}: {e:?}"))
        };
        if let Some(w) = &self.wait {
            css(w).context("wait")?;
        }
        match &self.items {
            Some(Items::Css(s)) => css(s).context("items")?,
            Some(Items::State(p)) => check_state(p).context("items")?,
            _ => {}
        }
        let element = matches!(self.items, Some(Items::Css(_)));
        for (name, rules) in self.fields.iter().chain(&self.page) {
            for r in &rules.0 {
                for s in [&r.select, &r.closest].into_iter().flatten() {
                    if element && s != "." {
                        css(s).with_context(|| format!("field `{name}`"))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The results page `page` (from 1) for `query`.
    pub fn url(&self, query: &str, page: u32) -> Result<Url> {
        let filled = self
            .url
            .as_deref()
            .context("this site has no search")?
            .replace("{query:slug}", &slug(query))
            .replace("{query}", &encode(query));
        let mut url = Url::parse(&filled).with_context(|| format!("`url` {filled:?}"))?;
        if let Some(p) = &self.paging
            && page > 1
        {
            let at = p.first + (page - 1) * p.step;
            url.query_pairs_mut().append_pair(&p.param, &at.to_string());
        }
        Ok(url)
    }

    pub fn load(&self) -> Load {
        Load {
            ready: self.wait.clone(),
            scroll: self.scroll,
            state: match &self.items {
                Some(Items::State(p)) => Some(p.clone()),
                _ => None,
            },
            ..Load::default()
        }
    }

    /// Whether this site's result links are its own redirects, to resolve over HTTP.
    pub fn resolves(&self) -> bool {
        self.fields
            .get("url")
            .is_some_and(|r| r.0.iter().any(|r| r.resolve))
    }

    /// The results on `page`, and the page's own fields.
    pub fn read(&self, page: &Page, query: &str) -> (Vec<Item>, Item) {
        let doc = Document::from(page.html.as_str());
        let ctx = Ctx { query };
        let root = doc.root();
        let about = self
            .page
            .iter()
            .filter_map(|(k, r)| Some((k.clone(), r.on_node(&root, &ctx)?)))
            .collect();
        let mut items: Vec<Item> = match &self.items {
            None => Vec::new(),
            Some(Items::Css(sel)) => doc
                .select(sel)
                .nodes()
                .iter()
                .map(|n| {
                    self.fields
                        .iter()
                        .filter_map(|(k, r)| Some((k.clone(), r.on_node(n, &ctx)?)))
                        .collect()
                })
                .collect(),
            Some(Items::Schema(ty)) => schema::objects(&doc, ty)
                .iter()
                .map(|v| self.json_item(v, &ctx))
                .collect(),
            Some(Items::State(path)) => match state(page, &doc, path) {
                Some(Value::Array(all)) => all.iter().map(|v| self.json_item(v, &ctx)).collect(),
                _ => Vec::new(),
            },
        };
        let url_rules = self.fields.get("url");
        for item in &mut items {
            if let Some(u) = item.get_mut("url") {
                *u = link(u, &page.url, url_rules);
            }
        }
        (items, about)
    }

    fn json_item(&self, v: &Value, ctx: &Ctx) -> Item {
        let defaults: &[(&str, &[&str])] = match self.kind {
            Some(Kind::Shop) => PRODUCT,
            Some(Kind::Search | Kind::Site) => ARTICLE,
            Some(Kind::Cashback) | None => &[],
        };
        let mut item = schema_item(v, defaults);
        for (k, r) in &self.fields {
            if let Some(got) = r.on_json(v, ctx) {
                item.insert(k.clone(), got);
            }
        }
        item
    }
}

/// What any page says about itself in schema.org, with no definition: its products, and the
/// entries of its lists (as a search results page may list its results).
pub fn described(page: &Page) -> (Vec<Item>, Vec<Item>) {
    let doc = Document::from(page.html.as_str());
    let read = |v: &Value, fields| {
        let mut item = schema_item(v, fields);
        if let Some(u) = item.get_mut("url") {
            *u = link(u, &page.url, None);
        }
        item
    };
    // A product page's product often gives no URL: it is the page's.
    let product = |v: &Value| {
        let mut item = read(v, PRODUCT);
        item.entry("url".into())
            .or_insert_with(|| page.url.to_string());
        item
    };
    let products = schema::objects(&doc, "Product");
    let listed = schema::listed(&doc);
    (
        products.iter().map(product).collect(),
        listed.iter().map(|v| read(v, ARTICLE)).collect(),
    )
}

/// The fields of schema.org item `v` at their usual places.
fn schema_item(v: &Value, fields: &[(&str, &[&str])]) -> Item {
    fields
        .iter()
        .filter_map(|(k, paths)| {
            let v = paths.iter().find_map(|p| text(lookup(v, p)?))?;
            Some((k.to_string(), v))
        })
        .collect()
}

/// Where a schema.org Product keeps each field of a product.
const PRODUCT: &[(&str, &[&str])] = &[
    ("title", &["name"]),
    ("url", &["url", "offers.url", "@id"]),
    (
        "price",
        &[
            "offers.price",
            "offers.lowPrice",
            "offers.priceSpecification.price",
        ],
    ),
    ("currency", &["offers.priceCurrency"]),
    ("rating", &["aggregateRating.ratingValue"]),
    (
        "reviews",
        &["aggregateRating.reviewCount", "aggregateRating.ratingCount"],
    ),
    ("seller", &["offers.seller.name"]),
];

/// Where any other schema.org item keeps a search result's fields.
const ARTICLE: &[(&str, &[&str])] = &[
    ("title", &["name", "headline"]),
    ("url", &["url", "@id"]),
    ("snippet", &["description"]),
];

struct Ctx<'a> {
    query: &'a str,
}

impl Rules {
    fn on_node(&self, node: &NodeRef, ctx: &Ctx) -> Option<String> {
        self.0.iter().find_map(|r| r.on_node(node, ctx))
    }

    fn on_json(&self, v: &Value, ctx: &Ctx) -> Option<String> {
        self.0.iter().find_map(|r| r.on_json(v, ctx))
    }
}

impl Rule {
    fn on_node(&self, node: &NodeRef, ctx: &Ctx) -> Option<String> {
        let base = match &self.closest {
            Some(c) => dom::closest(node, c)?,
            None => *node,
        };
        let found: Vec<NodeRef> = match self.select.as_deref() {
            None | Some(".") => vec![base],
            Some(sel) => Selection::from(base).select(sel).nodes().to_vec(),
        };
        found
            .iter()
            .filter(|n| !self.leaves || n.element_children().is_empty())
            .find_map(|n| {
                let raw = match (&self.template, &self.attr) {
                    (Some(t), _) => fill(t, ctx, |k| match k.strip_prefix('@') {
                        Some(a) => n.attr(a).map(|v| v.to_string()),
                        None => dom::first_text(n, k),
                    })?,
                    (None, Some(a)) => n.attr(a)?.to_string(),
                    (None, None) if self.words => dom::words(n),
                    (None, None) => dom::text(n),
                };
                self.finish(&raw)
            })
    }

    fn on_json(&self, v: &Value, ctx: &Ctx) -> Option<String> {
        let raw = match (&self.template, self.path.as_ref().or(self.select.as_ref())) {
            (Some(t), _) => fill(t, ctx, |k| text(lookup(v, k)?))?,
            (None, Some(p)) => text(lookup(v, p)?)?,
            (None, None) => text(v)?,
        };
        self.finish(&raw)
    }

    fn finish(&self, raw: &str) -> Option<String> {
        let s = dom::squash(raw);
        let s = match &self.matches {
            Some(re) => match re.captures(&s)?.get(1) {
                Some(group) => group.as_str().trim().to_owned(),
                None => s,
            },
            None => s,
        };
        (!s.is_empty()).then_some(s)
    }
}

/// `template` with each `{key}` filled, or nothing when a key has no value.
fn fill(template: &str, ctx: &Ctx, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}')?;
        out.push_str(&rest[..open]);
        let key = &rest[open + 1..close];
        let v = if key == "query" {
            encode(ctx.query)
        } else {
            get(key).filter(|v| !v.is_empty())?
        };
        out.push_str(&v);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The value at `path` in `v`: dotted keys and `[n]` indices. A key on an array looks in its
/// first element that has it, as schema.org's `offers` may be one offer or a list.
pub fn lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut at = v;
    for step in path.split('.').filter(|s| !s.is_empty()) {
        let (key, indices) = match step.find('[') {
            Some(i) => (&step[..i], &step[i..]),
            None => (step, ""),
        };
        if !key.is_empty() {
            at = match at {
                Value::Array(all) => all.iter().find_map(|e| e.get(key))?,
                v => v.get(key)?,
            };
        }
        for idx in indices.split('[').filter(|s| !s.is_empty()) {
            at = at.get(idx.trim_end_matches(']').parse::<usize>().ok()?)?;
        }
    }
    Some(at)
}

/// A JSON value as text: strings and numbers as they are, the first of a list.
fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(true) => Some("true".into()),
        Value::Array(all) => all.iter().find_map(text),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

/// The value at a state path such as `window.__NEXT_DATA__.props.items`: what the browser read,
/// or, from saved HTML, the JSON script element named after the first step (as Next.js writes
/// `<script id="__NEXT_DATA__">`).
fn state(page: &Page, doc: &Document, path: &str) -> Option<Value> {
    if let Some(v) = &page.state {
        return Some(v.clone());
    }
    let path = path.strip_prefix("window.").unwrap_or(path);
    let (id, rest) = path.split_once('.').unwrap_or((path, ""));
    let script = doc.select(&format!("script#{id}[type='application/json']"));
    let v: Value = serde_json::from_str(&script.text()).ok()?;
    lookup(&v, rest).cloned()
}

/// A state path is a global's name and property steps, never code.
fn check_state(path: &str) -> Result<()> {
    let ok = Regex::new(r#"^[A-Za-z_$][\w$]*(\.[A-Za-z_$][\w$]*|\[\d+\])*$"#)
        .expect("a valid pattern")
        .is_match(path);
    if !ok {
        bail!("{path:?} is not a path such as window.__NEXT_DATA__.props.items");
    }
    Ok(())
}

/// A result link made absolute and final: the redirect it goes through taken off when its rule
/// says to, and the fragment (which only marks the click) dropped.
fn link(href: &str, base: &Url, rules: Option<&Rules>) -> String {
    let Ok(mut u) = base.join(href) else {
        return href.to_owned();
    };
    let any = |f: fn(&Rule) -> bool| rules.is_some_and(|r| r.0.iter().any(f));
    if any(|r| r.unwrap)
        && same_site(&u, base)
        && let Some(target) = target(&u)
    {
        u = target;
    }
    if any(|r| r.strip_query) {
        u.set_query(None);
    }
    u.set_fragment(None);
    u.into()
}

/// Whether `a` and `b` are on one site: `html.duckduckgo.com` and `duckduckgo.com` are. Only a
/// site's own links are its redirects.
fn same_site(a: &Url, b: &Url) -> bool {
    let (a, b) = (
        a.host_str().unwrap_or_default(),
        b.host_str().unwrap_or_default(),
    );
    let under = |x: &str, y: &str| x == y || x.ends_with(&format!(".{y}"));
    under(a, b) || under(b, a) || under(a.trim_start_matches("www."), b.trim_start_matches("www."))
}

/// The URL a click-tracking link carries in a query parameter, plain or in base64url (Bing
/// writes it after a two-letter tag).
fn target(u: &Url) -> Option<Url> {
    use base64::Engine as _;
    let web = |s: &str| {
        Url::parse(s)
            .ok()
            .filter(|t| matches!(t.scheme(), "http" | "https"))
    };
    let b64 = |s: &str| {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(s.trim_end_matches('='))
            .ok()?;
        web(&String::from_utf8(bytes).ok()?)
    };
    u.query_pairs()
        .find_map(|(_, v)| web(&v).or_else(|| b64(&v)).or_else(|| b64(v.get(2..)?)))
}

/// The query as a form value: spaces as `+`.
fn encode(query: &str) -> String {
    url::form_urlencoded::byte_serialize(query.as_bytes()).collect()
}

/// The query's words in lowercase ASCII, joined by dashes: "Cafeteira Elétrica" is
/// `cafeteira-eletrica`.
pub fn slug(query: &str) -> String {
    let folded: String = query
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c if c.is_ascii_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(json: &str) -> Site {
        let mut s = Sites::parse(&format!("{{\"sites\": [{json}]}}")).unwrap();
        s.0.remove(0)
    }

    #[test]
    fn the_built_in_sites_load() {
        let s = Sites::built_in().unwrap();
        let ids: Vec<_> = s.0.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "google",
                "bing",
                "duckduckgo",
                "mercadolivre",
                "amazon",
                "aliexpress",
                "google_shopping",
                "comparemania",
                "epic",
                "gog",
                "indiegala",
                "luna",
                "meliuz"
            ]
        );
    }

    #[test]
    fn users_add_and_replace_sites() {
        let mut s = Sites::built_in().unwrap();
        s.add(
            Sites::parse(
                r#"{
                  // Theirs.
                  "sites": [
                    {"id": "bing", "name": "Mine", "kind": "search", "url": "https://b.example/?q={query}", "items": "li"},
                    {"id": "docs", "name": "Docs", "kind": "site", "url": "https://d.example/s/{query:slug}", "items": "li",},
                  ],
                }"#,
            )
            .unwrap(),
        );
        assert_eq!(s.get(Kind::Search, "bing").unwrap().name, "Mine");
        assert_eq!(s.of(Kind::Search).nth(1).unwrap().id, "bing");
        assert!(s.get(Kind::Site, "docs").is_ok());
        let err = s.get(Kind::Shop, "nope").unwrap_err().to_string();
        assert!(
            err.contains("no store `nope`: use mercadolivre, amazon"),
            "{err}"
        );
    }

    #[test]
    fn sites_are_added_to_the_catalog_from_a_file() {
        let dir = std::env::temp_dir().join(format!("ssoxy-webtools-sites-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let text = r#"{"sites": [{"id": "docs", "name": "Docs", "kind": "site",
                      "url": "https://d.example/s?q={query}", "items": "li"}]}"#;
        let url = "https://raw.example/catalog/My%20Docs.jsonc?raw=1";
        let (path, sites) = Sites::install(text, url, &dir, false).unwrap();
        assert_eq!(path, dir.join("my-20docs.jsonc"));
        assert_eq!(sites.summary(), "- `docs` (site), loads d.example");
        assert!(Sites::install(text, url, &dir, false).is_err());
        assert!(Sites::install(text, url, &dir, true).is_ok());
        // Nothing is saved that would not load.
        assert!(Sites::install("{\"sites\": [{}]}", "bad.jsonc", &dir, false).is_err());
        assert!(!dir.join("bad.jsonc").exists());
        let (bing, _) = Sites::install(BUILT_IN[1].1, "C:\\x\\bing.jsonc", &dir, false).unwrap();
        let loaded = Sites::load(&dir).unwrap();
        assert!(loaded.get(Kind::Site, "docs").is_ok());
        assert!(bing.ends_with("bing.jsonc"));
        // A file with only actions is a site file too.
        let gog = BUILT_IN.iter().find(|(n, _)| *n == "gog").unwrap().1;
        let (_, sites) = Sites::install(gog, "gog.jsonc", &dir, false).unwrap();
        assert_eq!(
            sites.summary(),
            "- `gog` (actions), loads www.gog.com, in place of the built-in one"
        );
        assert!(
            Sites::load(&dir)
                .unwrap()
                .with_actions()
                .any(|s| s.id == "gog")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mistakes_are_caught_on_load() {
        let bad = |json: &str| {
            let e = Sites::parse(&format!("{{\"sites\": [{json}]}}")).unwrap_err();
            format!("{e:#}")
        };
        let base =
            r#""id": "x", "name": "X", "kind": "shop", "url": "https://x.example/?q={query}""#;
        assert!(bad(&format!(r#"{{{base}, "items": "li[", "fields": {{}}}}"#)).contains("items"));
        assert!(
            bad(&format!(
                r#"{{{base}, "items": "li", "fields": {{"title": {{"selct": "h2"}}}}}}"#
            ))
            .contains("unknown field `selct`")
        );
        assert!(
            bad(&format!(
                r#"{{{base}, "items": {{"state": "fetch('x')"}}}}"#
            ))
            .contains("not a path")
        );
        assert!(
            bad(r#"{"id": "x", "name": "X", "kind": "shop", "url": "ftp://x", "items": "a"}"#)
                .contains("http")
        );
    }

    #[test]
    fn rules_read_elements() {
        let s = site(
            r##"{"id": "t", "name": "T", "kind": "site", "url": "https://t.example/?q={query}",
                "items": ".r",
                "fields": {
                  "title": "h2",
                  "url": {"select": "a", "attr": "href", "unwrap": true},
                  "snippet": [{"select": "p.none"}, {"select": "span", "leaves": true, "matches": "^Note: (.+)"}],
                  "id": {"template": "#{@data-id}-{query}"},
                  "section": {"closest": "section", "select": "h1"}
                },
                "page": {"heading": {"select": "h1", "matches": " for (.+)$"}}}"##,
        );
        let html = r#"<section><h1>Results for cats</h1>
            <div class="r" data-id="7"><h2>One</h2><a href="/l?u=https%3A%2F%2Fone.example%2F">x</a>
              <span><b>Note: no</b></span><span>Note: kept</span></div>
            <div class="r"><h2>Two</h2><a href="/two#frag">x</a></div></section>"#;
        let page = Page::from_html("https://t.example/?q=cats", html);
        let (items, about) = s.read(&page, "big cats");
        assert_eq!(about["heading"], "cats");
        assert_eq!(items[0]["url"], "https://one.example/");
        assert_eq!(items[0]["snippet"], "kept");
        assert_eq!(items[0]["id"], "#7-big+cats");
        assert_eq!(items[0]["section"], "Results for cats");
        assert_eq!(items[1]["url"], "https://t.example/two");
        // A template with a missing piece gives nothing.
        assert!(!items[1].contains_key("id"));
    }

    #[test]
    fn rules_read_app_state() {
        let s = site(
            r#"{"id": "t", "name": "T", "kind": "shop", "url": "https://t.example/?q={query}",
                "items": {"state": "window.__NEXT_DATA__.props.items"},
                "fields": {"title": "name", "url": {"template": "/p/{sku}"}, "price": "offer.price"}}"#,
        );
        let html = r#"<script id="__NEXT_DATA__" type="application/json">
            {"props": {"items": [{"name": "Kettle", "sku": "k1", "offer": [{"price": 99.9}]}]}}</script>"#;
        let page = Page::from_html("https://t.example/?q=kettle", html);
        let (items, _) = s.read(&page, "kettle");
        assert_eq!(items[0]["title"], "Kettle");
        assert_eq!(items[0]["url"], "https://t.example/p/k1");
        assert_eq!(items[0]["price"], "99.9");
    }

    #[test]
    fn urls_fill_the_query_and_page() {
        let s = site(
            r#"{"id": "t", "name": "T", "kind": "search", "url": "https://t.example/s/{query:slug}?q={query}",
                "paging": {"param": "first", "first": 1}, "items": "li"}"#,
        );
        assert_eq!(
            s.url("Café & Pão", 1).unwrap().as_str(),
            "https://t.example/s/cafe-pao?q=Caf%C3%A9+%26+P%C3%A3o"
        );
        assert_eq!(
            s.url("a", 3).unwrap().as_str(),
            "https://t.example/s/a?q=a&first=21"
        );
    }

    #[test]
    fn unwraps_tracking_links() {
        let u = |s: &str| target(&Url::parse(s).unwrap()).map(String::from);
        assert_eq!(
            u("https://www.bing.com/ck/a?!&&p=x&u=a1aHR0cHM6Ly9kb2NzLnJzL21hcmtkb3duLw&ntb=1")
                .as_deref(),
            Some("https://docs.rs/markdown/")
        );
        assert_eq!(
            u("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2F&rut=abc").as_deref(),
            Some("https://docs.rs/")
        );
        assert_eq!(u("https://example.com/?q=cats"), None);
    }
}
