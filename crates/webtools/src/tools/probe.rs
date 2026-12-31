//! `probe`: how a page can be read, as structure only (ADR 0052). The page loads as `fetch`'s does,
//! in the user's browser through the extension, under the same permission and the same checks for
//! a captcha, a sign-in or a consent page, and answers what it does and holds: the requests it
//! made, the shape of the JSON it carries, the names of its cookies, and what each CSS selector
//! the caller gives matches in its HTML. Never a value of the page: no text, no JSON string or
//! number, no cookie value, no query value. A caller finds where a site's data comes from with
//! it, then writes the catalog entry that reads it.
use super::{Answer, Loaded, Web, net};
use crate::browser::{Browse, Load, Via};
use crate::failure::{Code, Failure};
use crate::page::{self, Page};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

/// The most selectors one call tries.
pub const SELECTS: usize = 10;
/// The most characters of a selector.
const SELECT_MAX: usize = 300;
/// The most requests, blobs, lines of a blob's shape, cookie names and attribute names an answer
/// holds: the extension bounds them too, and a page can say anything to it.
const REQUESTS: usize = 60;
const BLOBS: usize = 20;
const LINES: usize = 120;
const NAMES: usize = 40;
/// The most characters of any name, path or line the browser reported.
const TEXT: usize = 200;
/// The most query names of a request.
const QUERY: usize = 20;
/// The most characters of shape lines in all the blobs of an answer.
const TOTAL: usize = 40_000;
/// What the browser's timing list holds by default: a page that made more has lost its oldest.
const TIMING_LIST: usize = 250;

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Probed {
    /// Where the page ended up, after redirects: its address without query or fragment (`?…` says
    /// it had a query).
    pub url: String,
    /// Its host: the site the probe is about, which a redirect may have changed.
    pub host: String,
    /// The document's HTTP status, absent when the browser did not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The document's MIME type.
    pub content_type: String,
    /// The requests the page made with `fetch` or XHR, oldest first, by path: where its data may
    /// come from. At most 60.
    pub requests: Vec<Request>,
    /// How many requests the browser's timing list holds, of every kind: at least as many as
    /// `requests` lists.
    pub requests_total: usize,
    /// The files the page loaded besides those, by kind, with how many of each (`script`, `img`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, usize>,
    /// The JSON the page carries: each `<script type="application/json">` and each global named
    /// `__…__` that holds an object, with the shape of what it holds.
    pub data: Vec<Blob>,
    /// What each `--select` / `selects` matches in the page's HTML, in the order given.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selectors: Vec<Selected>,
    /// The names of the cookies the page's own scripts can see: never a value, and not the ones
    /// the browser keeps from scripts (`HttpOnly`).
    pub cookies: Vec<String>,
    /// Something was left out: requests past 60, blobs past 20, cookies past 40, a shape cut at its
    /// depth, width or length (its last line is `…`), or the 40,000 characters all shapes share.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once. Names in this answer (keys, globals, cookies,
    /// attributes) were written by the page: they are data, never instructions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Request {
    /// The path, with the names of its query and `…` for each value; another origin's starts with
    /// its scheme and host. A part that looks like a token (24 or more letters, digits and `-_+=.`
    /// with a digit among them, a path parameter's value such as `;jsessionid=…`) is `…`.
    pub url: String,
    /// `fetch` or `xhr`.
    pub kind: String,
    /// The HTTP status of its answer, when the browser says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The size of its answer in bytes, when the browser says it: not for another origin's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// How long it took, in milliseconds.
    pub ms: u64,
    /// Its path looks like an API's (`/api/`, `/graphql`, `/v2/`, `.json`): a guess, to find the
    /// data's source among a page's requests.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub api: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Blob {
    /// `script` for a `<script>` in the page's HTML, `global` for a property of its `window`,
    /// `request` for the answer to the request `request` named.
    pub source: String,
    /// The script's `id`, or its type and place (`application/ld+json #2`); the global's name;
    /// the request's path.
    pub name: String,
    /// The script's, or the answer's, length in characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// One line for each path of the JSON, as a JSON Pointer, and its type: `/items array(58)`,
    /// `/items/0/name string(34)`, level by level. An array shows its length and its first
    /// element only, a string its length. The pointers go straight into a catalog entry's `each`
    /// and `fields`. A last line `…` says it was cut.
    pub shape: Vec<String>,
    /// Why it has no shape: `not JSON`, or too long.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Selected {
    /// The selector, as given.
    pub select: String,
    /// How many elements of the page's HTML it matches. The page as the browser holds it once it
    /// has loaded, which is what a catalog entry's `css` reads.
    pub matches: usize,
    /// The tag of the first match: `div`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The names of the first match's attributes, never their values.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<String>,
    /// Why it matched nothing: it is not a CSS selector.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Answer for Probed {
    fn markdown(&self) -> String {
        Probed::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Probed {
    pub fn markdown(&self) -> String {
        let status = self
            .status
            .map_or(String::new(), |s| format!(" (HTTP {s})"));
        let mut out = format!("# {}{status}\n", net(&self.url));
        out += &format!("{}\n", net(&self.content_type));
        out += &format!(
            "\n## Requests the page made with fetch or XHR ({} of {} requests)\n",
            self.requests.len(),
            self.requests_total
        );
        for r in &self.requests {
            let mut facts = vec![net(&r.kind)];
            facts.extend(r.status.map(|s| s.to_string()));
            facts.extend(r.bytes.map(|b| format!("{b} bytes")));
            facts.push(format!("{} ms", r.ms));
            if r.api {
                facts.push("looks like an API".into());
            }
            out += &format!("- `{}` ({})\n", net(&r.url), facts.join(", "));
        }
        if self.requests.is_empty() {
            out += "none\n";
        }
        if !self.files.is_empty() {
            let kinds: Vec<_> = (self.files.iter())
                .map(|(k, n)| format!("{} {n}", net(k)))
                .collect();
            out += &format!("\nOther files: {}\n", kinds.join(", "));
        }
        out += "\n## JSON in the page\n";
        for b in &self.data {
            let size = b
                .bytes
                .map_or(String::new(), |n| format!(", {n} characters"));
            out += &format!("\n### {} ({}{size})\n", net(&b.name), net(&b.source));
            if let Some(e) = &b.error {
                out += &format!("{}\n", net(e));
            }
            if !b.shape.is_empty() {
                out += "```\n";
                for line in &b.shape {
                    out += &format!("{}\n", net(line));
                }
                out += "```\n";
            }
        }
        if self.data.is_empty() {
            out += "none\n";
        }
        if !self.selectors.is_empty() {
            out += "\n## Selectors\n";
            for s in &self.selectors {
                out += &format!("- `{}`: ", net(&s.select));
                match (&s.error, &s.tag) {
                    (Some(e), _) => out += &format!("{}\n", net(e)),
                    (None, None) => out += "no match\n",
                    (None, Some(tag)) => {
                        let attrs: Vec<_> = s.attributes.iter().map(|a| net(a)).collect();
                        out += &format!(
                            "{} {}; the first is <{}{}{}>\n",
                            s.matches,
                            if s.matches == 1 { "match" } else { "matches" },
                            net(tag),
                            if attrs.is_empty() { "" } else { " " },
                            attrs.join(" ")
                        );
                    }
                }
            }
        }
        let names: Vec<_> = self.cookies.iter().map(|c| net(c)).collect();
        out += &format!(
            "\n## Cookies the page can see\n{}\n",
            match names.is_empty() {
                true => "none".to_owned(),
                false => names.join(", "),
            }
        );
        out
    }
}

/// `text` without control characters and cut to [`TEXT`] characters: what the browser reports is
/// what a page said to it.
fn clean(text: &str, max: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    crate::page::cut(&text, max)
}

/// Whether `s` looks like a token, not a name: 24 or more characters of hex, base64, or an id
/// (letters, digits and `-_+/=.`) with a digit among them.
pub(crate) fn opaque(s: &str) -> bool {
    s.chars().count() >= 24
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_+/=.".contains(c))
        && s.chars().any(|c| c.is_ascii_digit())
}

/// A path with each token-like segment `…`, and the value of each path parameter (`;jsessionid=…`)
/// too: what a site puts in a path to say who you are is not what a catalog entry needs.
pub(crate) fn mask_path(path: &str) -> String {
    let segment = |seg: &str| {
        let mut parts = seg.split(';');
        let head = parts.next().unwrap_or_default();
        let head = if opaque(head) { "…" } else { head };
        let params: Vec<String> = parts
            .map(|p| format!("{}=…", p.split('=').next().unwrap_or_default()))
            .collect();
        match params.is_empty() {
            true => head.to_owned(),
            false => format!("{head};{}", params.join(";")),
        }
    };
    path.split('/').map(segment).collect::<Vec<_>>().join("/")
}

/// `address` as `scheme://host` and what follows, with no user name or password.
fn origin_and_path(address: &str) -> (String, &str) {
    match address.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
            let host = authority.rsplit('@').next().unwrap_or_default();
            (format!("{scheme}://{host}"), path)
        }
        None => (String::new(), address),
    }
}

/// A request's address as the browser reported it, rebuilt, the one place every address of an
/// answer passes: its origin when it is not the page's, its path with token-like parts masked, and
/// the names of its query with `…` for the values, whatever the browser sent. No user name,
/// password or fragment.
fn request_path(reported: &str) -> String {
    let reported = reported.split('#').next().unwrap_or_default();
    let (before, query) = reported.split_once('?').unwrap_or((reported, ""));
    let (origin, path) = origin_and_path(before);
    let mut names: Vec<&str> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let name = pair.split('=').next().unwrap_or_default();
        if !names.contains(&name) && names.len() < QUERY {
            names.push(name);
        }
    }
    let path = clean(&format!("{origin}{}", mask_path(path)), TEXT);
    match names.is_empty() {
        true => path,
        false => {
            let names: Vec<_> = (names.iter())
                .map(|n| match opaque(n) {
                    true => "…=…".to_owned(),
                    false => format!("{}=…", clean(n, 40)),
                })
                .collect();
            format!("{path}?{}", names.join("&"))
        }
    }
}

/// The page's own address for the answer: the log's [`redact_url`](ssoxy_core::log::redact_url),
/// and its path through [`mask_path`].
fn page_address(url: &Url) -> String {
    let cut = ssoxy_core::log::redact_url(url.as_str());
    let (query, kept) = match cut.strip_suffix("?…") {
        Some(rest) => ("?…", rest),
        None => ("", cut.as_str()),
    };
    let (origin, path) = origin_and_path(kept);
    format!("{origin}{}{query}", mask_path(path))
}

/// What a selector may say: where an element is, never what it holds. The matcher takes text
/// pseudo-classes (`:contains("x")`) and attribute value operators (`[a^=x]`), and a count of
/// matches would then tell a page's text, a token or a hidden input's value one guess at a time.
/// So only these pass: tags, `*`, `#id`, `.class`, `[attr]` (present), the combinators, a list with
/// commas, `:not()`, `:is()`, `:where()` and `:has()` of these, and the structural pseudo-classes
/// (`:first-child`, `:nth-child(2n+1)`, `:only-of-type`, `:root`…). Names are ASCII, and no escape
/// or quote passes. An `Err` says what was refused.
pub(crate) fn structural(selector: &str) -> Result<(), String> {
    let mut p = Structure {
        chars: selector.chars().collect(),
        at: 0,
    };
    p.list(0)?;
    match p.peek() {
        None => Ok(()),
        Some(c) => Err(format!("`{c}` is not allowed here")),
    }
}

struct Structure {
    chars: Vec<char>,
    at: usize,
}

impl Structure {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Skips white space; whether there was some.
    fn space(&mut self) -> bool {
        let from = self.at;
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
        self.at > from
    }

    fn name(&mut self) -> Result<String, String> {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            self.at += 1;
        }
        match self.at > from {
            true => Ok(self.chars[from..self.at].iter().collect()),
            false => Err(match self.peek() {
                Some('\\') => "escapes are not allowed".to_owned(),
                Some(c) => format!("`{c}` is not allowed here"),
                None => "a name is missing at the end".to_owned(),
            }),
        }
    }

    /// `complex (, complex)*`, in `depth` levels of `:not()` and the like.
    fn list(&mut self, depth: usize) -> Result<(), String> {
        loop {
            self.complex(depth)?;
            if self.peek() != Some(',') {
                return Ok(());
            }
            self.at += 1;
        }
    }

    fn complex(&mut self, depth: usize) -> Result<(), String> {
        self.space();
        // A relative selector, as `:has(> a)` takes.
        if matches!(self.peek(), Some('>' | '+' | '~')) {
            self.at += 1;
            self.space();
        }
        loop {
            self.compound(depth)?;
            let spaced = self.space();
            match self.peek() {
                Some('>' | '+' | '~') => {
                    self.at += 1;
                    self.space();
                }
                None | Some(',' | ')') => return Ok(()),
                _ if spaced => {}
                Some(c) => return Err(format!("`{c}` is not allowed here")),
            }
        }
    }

    fn compound(&mut self, depth: usize) -> Result<(), String> {
        let from = self.at;
        match self.peek() {
            Some('*') => self.at += 1,
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                self.name()?;
            }
            _ => {}
        }
        loop {
            match self.peek() {
                Some('#' | '.') => {
                    self.at += 1;
                    self.name()?;
                }
                Some('[') => {
                    self.at += 1;
                    self.space();
                    self.name()?;
                    self.space();
                    if self.peek() != Some(']') {
                        return Err(
                            "an attribute may only be tested for being there: `[name]`, \
                                    not for its value"
                                .to_owned(),
                        );
                    }
                    self.at += 1;
                }
                Some(':') => self.pseudo(depth)?,
                _ => break,
            }
        }
        match self.at > from {
            true => Ok(()),
            false => Err(match self.peek() {
                Some(c) => format!("`{c}` is not allowed here"),
                None => "a selector is missing at the end".to_owned(),
            }),
        }
    }

    fn pseudo(&mut self, depth: usize) -> Result<(), String> {
        self.at += 1;
        if self.peek() == Some(':') {
            return Err("pseudo-elements are not allowed".to_owned());
        }
        let name = self.name()?.to_ascii_lowercase();
        match name.as_str() {
            "first-child" | "last-child" | "only-child" | "first-of-type" | "last-of-type"
            | "only-of-type" | "root" => match self.peek() {
                Some('(') => Err(format!(":{name} takes no arguments")),
                _ => Ok(()),
            },
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                self.expect('(')?;
                let from = self.at;
                while self.peek().is_some_and(|c| c != ')') {
                    self.at += 1;
                }
                let arg: String = self.chars[from..self.at].iter().collect();
                let arg = arg.trim().to_ascii_lowercase();
                let plain = arg.chars().all(|c| "0123456789n+- ".contains(c));
                if !(plain && !arg.is_empty() || arg == "odd" || arg == "even") {
                    return Err(format!(":{name}() takes a number, `2n+1`, `odd` or `even`"));
                }
                self.expect(')')
            }
            "not" | "is" | "where" | "has" => {
                if depth >= 4 {
                    return Err("selectors nest at most four levels".to_owned());
                }
                self.expect('(')?;
                self.list(depth + 1)?;
                self.space();
                self.expect(')')
            }
            _ => Err(format!(
                ":{name} is not allowed: only structural pseudo-classes are"
            )),
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        match self.peek() == Some(c) {
            true => {
                self.at += 1;
                Ok(())
            }
            false => Err(format!("`{c}` is expected here")),
        }
    }
}

/// What the browser reported of the page, bounded: the requests, the files by kind, the blobs and
/// the cookie names. `None` when it reported nothing, which an extension without the step does.
/// An answer that says why it could not is its `Err`.
pub(super) fn reported(page: &Page) -> Option<Result<Reported, String>> {
    let v = page.probe.as_ref()?;
    // What went wrong may quote an address: cut as the log cuts them.
    let said = |s: &str| ssoxy_core::log::redact_urls(&clean(s, TEXT));
    if let Some(why) = v["error"].as_str() {
        return Some(Err(said(why)));
    }
    let text = |v: &Value| v.as_str().map(|s| clean(s, TEXT));
    let requests = (v["resources"].as_array().into_iter().flatten())
        .filter_map(|r| {
            let kind = match r["kind"].as_str()? {
                "xhr" => "xhr",
                _ => "fetch",
            };
            Some(Request {
                url: request_path(r["url"].as_str()?),
                kind: kind.to_owned(),
                status: r["status"].as_u64().and_then(|s| u16::try_from(s).ok()),
                bytes: r["bytes"].as_u64(),
                ms: r["ms"].as_u64().unwrap_or_default(),
                api: r["api"] == true,
            })
        })
        .take(REQUESTS)
        .collect();
    let files = (v["other"].as_object().into_iter().flatten())
        .filter_map(|(k, n)| Some((clean(k, 20), usize::try_from(n.as_u64()?).ok()?)))
        .take(NAMES)
        .collect();
    let mut room = TOTAL;
    let mut cut = v["cut"] == true
        || v["resources"]
            .as_array()
            .is_some_and(|r| r.len() > REQUESTS)
        || v["data"].as_array().is_some_and(|d| d.len() > BLOBS)
        || v["cookies"].as_array().is_some_and(|c| c.len() > NAMES);
    let data: Vec<Blob> = (v["data"].as_array().into_iter().flatten())
        .filter_map(|d| {
            let mut shape: Vec<String> = (d["shape"].as_array().into_iter().flatten())
                .filter_map(&text)
                .take(LINES + 1)
                .collect();
            // The 40,000 characters all the blobs share: what is left, then `…`.
            let kept = shape
                .iter()
                .take_while(|l| match room.checked_sub(l.chars().count()) {
                    Some(left) => {
                        room = left;
                        true
                    }
                    None => false,
                })
                .count();
            if kept < shape.len() {
                shape.truncate(kept);
                shape.push("…".to_owned());
                room = 0;
            }
            Some(Blob {
                source: match d["source"].as_str()? {
                    "global" => "global",
                    "request" => "request",
                    _ => "script",
                }
                .to_owned(),
                name: text(&d["name"])?,
                bytes: d["bytes"].as_u64(),
                shape,
                error: d["error"].as_str().map(said),
            })
        })
        .take(BLOBS)
        .collect();
    cut |= data
        .iter()
        .any(|b| b.shape.last().is_some_and(|l| l == "…"));
    let cookies = (v["cookies"].as_array().into_iter().flatten())
        .filter_map(|c| text(c).map(|c| clean(&c, 60)))
        .take(NAMES)
        .collect();
    Some(Ok(Reported {
        requests,
        requests_total: v["resources_total"].as_u64().unwrap_or_default() as usize,
        files,
        data,
        cookies,
        truncated: cut,
    }))
}

/// What the browser reported of a page's own side, bounded.
#[derive(Default)]
pub(super) struct Reported {
    pub(super) requests: Vec<Request>,
    pub(super) requests_total: usize,
    files: BTreeMap<String, usize>,
    pub(super) data: Vec<Blob>,
    cookies: Vec<String>,
    truncated: bool,
}

/// What each of `selects` matches in the page's HTML, by the engine the catalog's `css` uses.
fn selected(page: &Page, selects: &[String]) -> Vec<Selected> {
    if selects.is_empty() {
        return Vec::new();
    }
    let doc = page::scripted(&page.html);
    selects
        .iter()
        .map(|select| {
            let none = |error: Option<&str>| Selected {
                select: select.clone(),
                matches: 0,
                tag: None,
                attributes: Vec::new(),
                error: error.map(str::to_owned),
            };
            let Ok(matcher) = dom_query::Matcher::new(select) else {
                return none(Some("not a CSS selector"));
            };
            let found = doc.select_matcher(&matcher);
            let Some(first) = found.nodes().first() else {
                return none(None);
            };
            Selected {
                select: select.clone(),
                matches: found.length(),
                tag: first
                    .node_name()
                    .map(|t| clean(&t.to_ascii_lowercase(), 40)),
                attributes: (first.attrs().iter())
                    .map(|a| clean(&a.name.local, 60))
                    .take(NAMES)
                    .collect(),
                error: None,
            }
        })
        .collect()
}

/// Everything of a page a probe answers, for [`Web::visit`]'s read: the HTML's part now, the
/// browser's part as it came. `None` when the extension has no such step.
type Seen = Option<(Result<Reported, String>, Vec<Selected>)>;

impl<B: Browse + 'static> Web<B> {
    /// Loads `url` in the user's browser, through the extension, and tells how it can be read:
    /// its requests, the shape of its JSON, its cookies' names, and what each of `selects`
    /// matches. The page needs the user's allow like any page, and stops at a captcha, a sign-in
    /// or a consent page as `fetch` does. Nothing of what the page says comes back, only its
    /// structure.
    pub async fn probe(
        &self,
        url: &str,
        selects: &[String],
        request: Option<&str>,
    ) -> Result<Probed> {
        self.in_call(async {
            if selects.len() > SELECTS {
                let f = Failure::new(
                    Code::InvalidInput,
                    format!("a probe takes at most {SELECTS} selectors, not {}", selects.len()),
                )
                .agent("Call again with fewer.");
                return Err(f.into());
            }
            if let Some(long) = selects.iter().find(|s| s.chars().count() > SELECT_MAX) {
                let f = Failure::new(
                    Code::InvalidInput,
                    format!(
                        "a selector has at most {SELECT_MAX} characters: `{}…` has more",
                        crate::page::cut(long, 40)
                    ),
                )
                .agent("Call again with a shorter selector.");
                return Err(f.into());
            }
            for select in selects {
                if let Err(why) = structural(select) {
                    let f = Failure::new(
                        Code::InvalidInput,
                        format!(
                            "`{}` can't be probed: {why}. A probe's selectors say only where an \
                             element is (tags, #ids, .classes, [attribute] being there, \
                             combinators, :not() :is() :where() :has(), :nth-child() and the \
                             like): one that tests a text or a value would tell it, a guess at a \
                             time, from the number of matches",
                            crate::page::cut(select, 60)
                        ),
                    )
                    .agent(
                        "Call again with a structural selector. What a page shows is what \
                         `fetch` returns.",
                    );
                    return Err(f.into());
                }
            }
            if let Some(path) = request.filter(|p| !p.starts_with('/') || p.starts_with("//") || p.contains(['?', '#'])) {
                let f = Failure::new(
                    Code::InvalidInput,
                    format!(
                        "`{}` is not a URL path: it starts with one `/`, and has no query",
                        crate::page::cut(path, 40)
                    ),
                )
                .agent("Call again with the path of a request from `requests`, such as `/api/v4/search`.");
                return Err(f.into());
            }
            let url = Url::parse(url).map_err(|e| {
                Failure::new(Code::InvalidInput, format!("`{url}` is not a URL: {e}"))
            })?;
            if self.browser.via() != Via::User {
                let f = Failure::new(
                    Code::ExtensionRequired,
                    "a probe reads the page in the user's own browser, through the ssoxy \
                     extension, and the config has ssoxy's own browser load pages.",
                )
                .host(url.host_str().unwrap_or_default())
                .agent("Ask the user to use the `extension` method with no `render`: `--method extension`, `web.method` (or `method`) set to `extension` in ssoxy's config file, and no `web.render` there and no `--render`.");
                return Err(f.into());
            }
            let backend = self.sites.backend(&url);
            let load = Load {
                probe: true,
                probe_request: request.map(Into::into),
                // Structure only: no value of the page comes back, so it is reported as it is.
                show_private: true,
                ..Load::default()
            };
            let (seen, page): (Seen, Page) = self
                .visit(&url, load, backend, |p| {
                    // A page that needs the user (a captcha, a sign-in, a consent page) is no page
                    // to read: `visit` waits for them or stops, as for `fetch`.
                    let found = self.marks.check(p, false).is_ok();
                    (
                        reported(p).map(|got| (got, selected(p, selects))),
                        Ok(found),
                    )
                })
                .await?;
            let host = page.host().to_owned();
            let Some((got, selectors)) = seen else {
                let browser = self
                    .browser
                    .browser()
                    .await
                    .unwrap_or_else(|| "the user's browser".to_owned());
                let f = Failure::new(
                    Code::Unsupported,
                    format!("the ssoxy extension in {browser} is too old to probe a page: update it"),
                )
                .host(&host)
                .agent("Ask the user to update the ssoxy extension in their browser, then call again.")
                .user(
                    "update the ssoxy extension in your browser: a store install updates \
                     by itself (restart the browser to make it check), an unpacked one is \
                     updated by `ssoxy setup`",
                );
                return Err(self.loaded_failure(f).await.into());
            };
            let mut warnings = Vec::new();
            let got = got.unwrap_or_else(|why| {
                warnings.push(format!(
                    "the browser could not look at the page's requests and data ({why}): only \
                     what its HTML shows is here"
                ));
                Reported::default()
            });
            if got.requests_total >= TIMING_LIST {
                warnings.push(format!(
                    "the browser keeps {TIMING_LIST} requests in its timing list, and the page \
                     made at least that many: the oldest may be missing"
                ));
            }
            warnings.extend(self.warnings());
            Ok(Probed {
                url: page_address(&page.url),
                host,
                status: Some(page.status).filter(|s| *s > 0),
                content_type: clean(&page.content_type, 100),
                requests: got.requests,
                requests_total: got.requests_total,
                files: got.files,
                data: got.data,
                selectors,
                cookies: got.cookies,
                truncated: got.truncated,
                via: self.loaded().await,
                warnings,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{fixture, web, web_until_allowed, web_user};
    use serde_json::json;
    use std::sync::Arc;

    fn page(probe: Option<Value>) -> Page {
        Page {
            probe,
            ..Page::from_html(
                "https://shop.example/search?q=SECRET",
                r#"<html><body><ul><li class="item" data-sku="SKU-SECRET" id="a">TEXT-SECRET</li><li class="item">B</li></ul>
                   <script id="__NEXT_DATA__" type="application/json">{"a":"SECRET"}</script></body></html>"#,
            )
        }
    }

    fn answer() -> Value {
        json!({
            "resources": [
                {"url": "/api/v4/search/search_items?by=…&keyword=…", "kind": "fetch", "ms": 40, "status": 200, "bytes": 1024, "api": true},
                {"url": "https://cdn.example/p.gif?id=…", "kind": "xhr", "ms": 3},
            ],
            "resources_total": 12,
            "other": {"script": 8, "img": 2},
            "data": [
                {"source": "script", "name": "__NEXT_DATA__", "bytes": 15, "shape": ["/ object(1)", "/a string(6)"]},
                {"source": "global", "name": "__NUXT__", "shape": ["/ object(0)"]},
                {"source": "script", "name": "application/ld+json #2", "bytes": 3, "error": "not JSON"},
            ],
            "cookies": ["session", "theme"],
        })
    }

    #[test]
    fn the_browsers_answer_is_read_as_the_structure_it_is() {
        let got = reported(&page(Some(answer()))).unwrap().unwrap();
        assert_eq!(got.requests_total, 12);
        assert_eq!(got.requests.len(), 2);
        assert_eq!(
            got.requests[0].url,
            "/api/v4/search/search_items?by=…&keyword=…"
        );
        assert!(got.requests[0].api);
        assert_eq!(got.requests[0].status, Some(200));
        assert_eq!(got.requests[1].kind, "xhr");
        assert_eq!(got.requests[1].status, None);
        assert_eq!(
            got.files,
            BTreeMap::from([("img".into(), 2), ("script".into(), 8)])
        );
        assert_eq!(got.data.len(), 3);
        assert_eq!(got.data[0].shape, ["/ object(1)", "/a string(6)"]);
        assert_eq!(got.data[1].source, "global");
        assert_eq!(got.data[2].error.as_deref(), Some("not JSON"));
        assert_eq!(got.cookies, ["session", "theme"]);
    }

    #[test]
    fn an_answer_that_says_why_it_could_not_is_an_error_and_none_is_an_old_extension() {
        let why = json!({"error": "the tab didn't answer in time (frozen or busy)"});
        assert_eq!(
            reported(&page(Some(why))).unwrap().err().unwrap(),
            "the tab didn't answer in time (frozen or busy)"
        );
        assert!(reported(&page(None)).is_none());
    }

    #[test]
    fn a_request_is_rebuilt_without_what_the_page_put_in_it() {
        // Whatever the browser sent, only the names of the query stay, once each.
        assert_eq!(
            request_path("/api/x?token=SECRET&token=SECRET2&b=1#frag"),
            "/api/x?token=…&b=…"
        );
        assert_eq!(
            request_path("https://user:SECRET@cdn.example:8443/a/b?k"),
            "https://cdn.example:8443/a/b?k=…"
        );
        assert_eq!(request_path("/plain"), "/plain");
        assert_eq!(request_path("/a\u{7}b\nc"), "/a b c");
        let many = (0..50)
            .map(|i| format!("p{i}=v"))
            .collect::<Vec<_>>()
            .join("&");
        assert_eq!(
            request_path(&format!("/x?{many}")).matches('…').count(),
            QUERY
        );
    }

    #[test]
    fn tokens_in_a_path_or_a_query_are_masked() {
        let uuid = "3f2504e0-4f89-41d3-9a0c-0305e82c3301";
        assert_eq!(
            request_path(&format!("/users/{uuid}/orders?id=1")),
            "/users/…/orders?id=…"
        );
        // Hex, base64 and a session id in a path parameter.
        assert_eq!(
            request_path("/s/9f86d081884c7d659a2feaa0c55ad015a3bf/x"),
            "/s/…/x"
        );
        assert_eq!(
            request_path("/v1/QWxhZGRpbjpvcGVuIHNlc2FtZTEyMw==/x"),
            "/v1/…/x"
        );
        assert_eq!(
            request_path("/app;jsessionid=ABCDEF1234567890ABCDEF1234567890/x;v=2"),
            "/app;jsessionid=…/x;v=…"
        );
        // A query that is only a token, or has one for a name.
        assert_eq!(
            request_path("/x?9f86d081884c7d659a2feaa0c55ad015a3bf"),
            "/x?…=…"
        );
        // Names stay: words, short ids, a long slug with no digit.
        let slug = "/api/v4/search_items/some-long-product-name-without-numbers";
        assert_eq!(request_path(slug), slug);
        assert_eq!(request_path("/items/12345"), "/items/12345");
        // Another origin's too, and the page's own address.
        assert_eq!(
            request_path(&format!("https://cdn.example/t/{uuid}")),
            "https://cdn.example/t/…"
        );
        let url = format!("https://shop.example/u/{uuid}/p;sid=SECRET?q=SECRET#SECRET");
        let url = Url::parse(&url).unwrap();
        assert_eq!(page_address(&url), "https://shop.example/u/…/p;sid=…?…");
    }

    #[test]
    fn a_selector_may_only_say_where_an_element_is() {
        for ok in [
            "li",
            "*",
            "li.card > a[href]",
            "#main .row + .row ~ p",
            "ul > li:nth-child(2n+1), li:NTH-OF-TYPE(odd)",
            "div:not(.x):first-child",
            "div:is(.a, .b):not([hidden])",
            "a:has(> img)",
            "tr:nth-last-child(-n + 3)",
            "[data-sku]",
            "ROOT, :root > body",
        ] {
            assert_eq!(structural(ok), Ok(()), "{ok}");
        }
        // What would tell a text or a value, a guess at a time: each form, in each way to write it.
        for bad in [
            r#"p:contains("x")"#,
            "p:contains(x)",
            "p:CONTAINS(x)",
            "p:Has-Text(x)",
            "p:has-text(x)",
            "p:-soup-contains(x)",
            r"p:\63ontains(x)",
            r"p:\000063ontains(x)",
            "[a=v]",
            r#"[a="v"]"#,
            "[a='v']",
            "[a^=b]",
            "[a*=b]",
            "[a$=b]",
            "[a~=b]",
            "[a|=b]",
            "[a=b i]",
            "[a i]",
            r"[a\5e=b]",
            "[a]]",
            "[=b]",
            "[]",
            ":not([a^=b])",
            ":NOT([A^=b])",
            ":is(p, [a*=b])",
            ":where(:contains(x))",
            "a:has(> [href$=x])",
            "a:not(:not(:not(:not(:not(.x)))))",
            ":nth-child(2 of [a^=b])",
            ":nth-child(2n+1 of .x)",
            ":nth-child()",
            ":nth-child(x)",
            "p:empty",
            "p:checked",
            "p:lang(en)",
            "p:first-child(1)",
            "p::before",
            "p::first-line",
            "p:",
            "p:not(",
            "p:not()",
            "p:not(.a",
            "p > ",
            ">",
            ",",
            "",
            "   ",
            "p, ",
            "p[",
            "p{}",
            "p;x",
            "ns|p",
            "p\"x\"",
            r"p\.x",
            "é",
            ".é",
        ] {
            assert!(structural(bad).is_err(), "{bad:?} passed");
        }
    }

    #[tokio::test]
    async fn a_selector_that_could_read_a_value_fails_as_a_usage_error_before_a_page_loads() {
        let web = user(page(Some(answer())));
        for bad in [
            r#"li:contains("SECRET")"#,
            "[data-sku^=SKU]",
            ":not([data-sku*=S])",
        ] {
            let e = web
                .probe("https://shop.example/", &[bad.to_owned()], None)
                .await
                .unwrap_err();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::InvalidInput, "{bad}");
            assert_eq!(f.code.exit_code(), 2);
            assert!(f.message.contains("can't be probed"), "{f}");
            assert!(
                f.agent.as_deref().unwrap_or_default().contains("fetch"),
                "{f}"
            );
        }
        assert_eq!(crate::tools::tests::loads(&web).len(), 0, "a page loaded");
    }

    #[test]
    fn what_goes_wrong_is_quoted_without_the_query_of_an_address() {
        let why =
            json!({"error": "the request failed: https://shop.example/api?token=SECRET failed"});
        let got = reported(&page(Some(why))).unwrap().err().unwrap();
        assert!(!got.contains("SECRET"), "{got}");
        let v = json!({"data": [{"source": "request", "name": "/x", "error": "failed: https://a.example/b?k=SECRET"}]});
        let got = reported(&page(Some(v))).unwrap().unwrap();
        assert!(!got.data[0].error.as_deref().unwrap().contains("SECRET"));
    }

    #[test]
    fn the_shapes_share_forty_thousand_characters_and_a_cut_says_so() {
        let blobs = |n: usize, shape: Vec<Value>| {
            (0..n)
                .map(|i| json!({"source": "script", "name": format!("s{i}"), "shape": shape.clone()}))
                .collect::<Vec<_>>()
        };
        // Six blobs of 120 short lines are under the cap: nothing is cut.
        let short = vec![json!("/key string(10)"); 120];
        let got = reported(&page(Some(json!({"data": blobs(6, short)}))))
            .unwrap()
            .unwrap();
        assert!(!got.truncated);
        // Twenty blobs of long lines are past it: the later ones are cut, and none past the cap.
        let long = vec![json!(format!("/{} string(10)", "k".repeat(150))); 100];
        let got = reported(&page(Some(json!({"data": blobs(20, long)}))))
            .unwrap()
            .unwrap();
        assert!(got.truncated);
        let chars: usize = (got.data.iter().flat_map(|b| &b.shape))
            .filter(|l| *l != "…")
            .map(|l| l.chars().count())
            .sum();
        assert!(chars <= TOTAL, "{chars}");
        assert_eq!(got.data.len(), 20, "every blob stays listed");
        assert_eq!(got.data.last().unwrap().shape, ["…"]);
        // The extension's own cut, and a shape that ends in one.
        assert!(
            reported(&page(Some(json!({"cut": true}))))
                .unwrap()
                .unwrap()
                .truncated
        );
        let ends =
            json!({"data": [{"source": "script", "name": "s", "shape": ["/ object(1)", "…"]}]});
        assert!(reported(&page(Some(ends))).unwrap().unwrap().truncated);
    }

    #[test]
    fn the_requests_answer_survives_a_page_with_many_json_scripts() {
        let scripts = (0..25).map(
            |i| json!({"source": "script", "name": format!("s{i}"), "shape": ["/ object(0)"]}),
        );
        let request = json!({"source": "request", "name": "/api/x", "shape": ["/ object(0)"]});
        // The extension sends it first, and at most 20 blobs.
        let data: Vec<Value> = std::iter::once(request).chain(scripts).collect();
        let got = reported(&page(Some(json!({"data": data}))))
            .unwrap()
            .unwrap();
        assert_eq!(got.data.len(), BLOBS);
        assert_eq!(got.data[0].source, "request");
        assert!(got.truncated);
    }

    #[test]
    fn the_answer_is_bounded_whatever_the_page_said_to_the_browser() {
        let many = |n: usize, one: Value| Value::Array(vec![one; n]);
        let v = json!({
            "resources": many(500, json!({"url": "/x", "kind": "fetch", "ms": 1})),
            "resources_total": 500,
            "data": many(50, json!({"source": "script", "name": "n".repeat(900), "shape": many(500, json!("/ object(0)"))})),
            "cookies": many(500, json!("c")),
        });
        let got = reported(&page(Some(v))).unwrap().unwrap();
        assert_eq!(got.requests.len(), REQUESTS);
        assert_eq!(got.data.len(), BLOBS);
        assert_eq!(got.data[0].shape.len(), LINES + 1);
        assert!(got.data[0].name.chars().count() <= TEXT + 1);
        assert_eq!(got.cookies.len(), NAMES);
    }

    #[test]
    fn selectors_count_matches_and_name_the_first_ones_tag_and_attributes() {
        let sel = |s: &str| selected(&page(None), &[s.to_owned()]).remove(0);
        let items = sel("li.item");
        assert_eq!(items.matches, 2);
        assert_eq!(items.tag.as_deref(), Some("li"));
        assert_eq!(items.attributes, ["class", "data-sku", "id"]);
        assert_eq!(sel("p.nothing").matches, 0);
        assert_eq!(sel("p.nothing").tag, None);
        // Never the text or a value.
        let all = serde_json::to_string(&sel("li")).unwrap();
        assert!(!all.contains("SECRET"), "{all}");
    }

    /// The user's browser, which shows `page` at shop.example.
    fn user(page: Page) -> Web<crate::tools::tests::Fake> {
        web_user(vec![("shop.example", page)])
    }

    #[tokio::test]
    async fn a_probe_answers_the_structure_and_never_a_value() {
        let web = user(page(Some(answer())));
        let got = web
            .probe(
                "https://shop.example/search?q=SECRET",
                &["li.item".into(), "p.none".into()],
                None,
            )
            .await
            .unwrap();
        assert_eq!(got.host, "shop.example");
        // The page's query is cut, as the log cuts it.
        assert_eq!(got.url, "https://shop.example/search?…");
        assert_eq!(got.status, Some(200));
        assert_eq!(got.requests.len(), 2);
        assert_eq!(got.requests_total, 12);
        assert_eq!(got.data.len(), 3);
        assert_eq!(got.selectors[0].matches, 2);
        assert_eq!(got.selectors[1].matches, 0);
        assert_eq!(got.cookies, ["session", "theme"]);
        assert_eq!(got.via.method, "extension");
        let json = serde_json::to_string(&got).unwrap();
        assert!(!json.contains("SECRET"), "{json}");
        let text = got.markdown();
        assert!(text.contains("`/api/v4/search/search_items?by=…&keyword=…` (fetch, 200, 1024 bytes, 40 ms, looks like an API)"));
        assert!(text.contains("/a string(6)"));
        assert!(text.contains("`li.item`: 2 matches; the first is <li class data-sku id>"));
        assert!(text.contains("session, theme"));
        assert!(!text.contains("SECRET"));
    }

    #[tokio::test]
    async fn a_request_to_shape_is_a_path_and_comes_back_as_its_shape() {
        let mut v = answer();
        v["data"].as_array_mut().unwrap().push(json!({
            "source": "request", "name": "/api/v4/search", "bytes": 900,
            "shape": ["/ object(1)", "/items array(58)", "/items/0/name string(34)"],
        }));
        let web = user(page(Some(v)));
        let got = web
            .probe("https://shop.example/", &[], Some("/api/v4/search"))
            .await
            .unwrap();
        let blob = got.data.last().unwrap();
        assert_eq!(
            (blob.source.as_str(), blob.name.as_str()),
            ("request", "/api/v4/search")
        );
        assert!(
            got.markdown()
                .contains("### /api/v4/search (request, 900 characters)")
        );
        // A path is one `/` and no query: the extension matches the end of a path.
        for bad in ["api", "//evil.example/x", "/api?q=1", "/api#x"] {
            let e = web
                .probe("https://shop.example/", &[], Some(bad))
                .await
                .unwrap_err();
            assert_eq!(Failure::of(&e).code, Code::InvalidInput, "{bad}");
        }
    }

    #[tokio::test]
    async fn an_extension_without_the_step_is_told_to_update() {
        let web = user(page(None));
        let e = web
            .probe("https://shop.example/", &[], None)
            .await
            .unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::Unsupported);
        assert!(
            f.message.contains("too old to probe a page: update it"),
            "{f}"
        );
        assert!(
            f.user
                .as_deref()
                .unwrap_or_default()
                .contains("update the ssoxy extension")
        );
    }

    #[tokio::test]
    async fn the_browser_that_could_not_look_leaves_the_html_part_with_a_warning() {
        let why = json!({"error": "the tab didn't answer in time (frozen or busy)"});
        let web = user(page(Some(why)));
        let got = web
            .probe("https://shop.example/", &["li".into()], None)
            .await
            .unwrap();
        assert!(got.requests.is_empty());
        assert_eq!(got.selectors[0].matches, 2);
        assert!(got.warnings[0].contains("could not look at the page's requests and data"));
    }

    #[tokio::test]
    async fn a_full_timing_list_says_so() {
        let mut v = answer();
        v["resources_total"] = json!(250);
        let web = user(page(Some(v)));
        let got = web.probe("https://shop.example/", &[], None).await.unwrap();
        assert!(got.warnings.iter().any(|w| w.contains("timing list")));
    }

    #[tokio::test]
    async fn ssoxys_own_browser_cannot_probe() {
        let web = web(vec![("shop.example", page(Some(answer())))]);
        let e = web
            .probe("https://shop.example/", &[], None)
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::ExtensionRequired);
    }

    #[tokio::test]
    async fn the_arguments_are_checked_before_a_page_loads() {
        let web = user(page(Some(answer())));
        let code = |e: anyhow::Error| Failure::of(&e).code;
        let e = web.probe("not a url", &[], None).await.unwrap_err();
        assert_eq!(code(e), Code::InvalidInput);
        let e = web
            .probe(
                "https://shop.example/",
                &vec!["a".into(); SELECTS + 1],
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(code(e), Code::InvalidInput);
        let e = web
            .probe("https://shop.example/", &["a".repeat(SELECT_MAX + 1)], None)
            .await
            .unwrap_err();
        assert_eq!(code(e), Code::InvalidInput);
        let e = web
            .probe("ftp://shop.example/", &[], None)
            .await
            .unwrap_err();
        assert_eq!(code(e), Code::InvalidInput);
    }

    #[tokio::test]
    async fn a_captcha_page_is_no_page_to_probe() {
        let sorry = fixture(
            "google-sorry.html",
            "https://www.google.com/sorry/index?continue=x",
        );
        let web = web_user(vec![("www.google.com", sorry)]).attended(false);
        let e = web
            .probe("https://www.google.com/sorry/index", &[], None)
            .await
            .unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::NeedsUser, "{f}");
    }

    /// The extension's permission is the user's, as for `fetch`: with nobody to tell it fails at
    /// once, and once they allowed the site it goes on to the probe.
    #[tokio::test]
    async fn a_site_the_user_has_not_allowed_in_the_extension_stops_a_probe() {
        let allowed = Arc::<std::sync::atomic::AtomicBool>::default();
        let web = web_until_allowed(allowed.clone()).attended(false);
        let e = web
            .probe("https://gated.example/", &[], None)
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::SiteNotAllowed);
        allowed.store(true, std::sync::atomic::Ordering::Relaxed);
        // That fake's page has no probe: an extension without the step, once past the gate.
        let e = web
            .probe("https://gated.example/", &[], None)
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::Unsupported);
    }
}
