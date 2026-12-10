//! `probe`: how a page can be read, as structure only (ADR 0051). The page loads as `fetch`'s does,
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
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Request {
    /// The path, with the names of its query and `…` for each value; another origin's starts with
    /// its scheme and host.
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
    /// `/items/0/name string(34)`. An array shows its length and its first element only, a
    /// string its length. The pointers go straight into a catalog entry's `each` and `fields`.
    /// A last line `…` says it was cut.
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

/// A request's address as the browser reported it, rebuilt: its origin when it is not the page's,
/// its path, and the names of its query with `…` for the values, whatever the browser sent. No
/// user name, password or fragment.
fn request_path(reported: &str) -> String {
    let reported = reported.split('#').next().unwrap_or_default();
    let (before, query) = reported.split_once('?').unwrap_or((reported, ""));
    // `https://user:password@host/path`: the origin without them.
    let before = match before.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
            let host = authority.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}{path}")
        }
        None => before.to_owned(),
    };
    let mut names: Vec<&str> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let name = pair.split('=').next().unwrap_or_default();
        if !names.contains(&name) && names.len() < QUERY {
            names.push(name);
        }
    }
    let path = clean(&before, TEXT);
    match names.is_empty() {
        true => path,
        false => {
            let names: Vec<_> = names
                .iter()
                .map(|n| format!("{}=…", clean(n, 40)))
                .collect();
            format!("{path}?{}", names.join("&"))
        }
    }
}

/// What the browser reported of the page, bounded: the requests, the files by kind, the blobs and
/// the cookie names. `None` when it reported nothing, which an extension without the step does.
/// An answer that says why it could not is its `Err`.
fn reported(page: &Page) -> Option<Result<Reported, String>> {
    let v = page.probe.as_ref()?;
    if let Some(why) = v["error"].as_str() {
        return Some(Err(clean(why, TEXT)));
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
    let data = (v["data"].as_array().into_iter().flatten())
        .filter_map(|d| {
            let shape: Vec<String> = (d["shape"].as_array().into_iter().flatten())
                .filter_map(&text)
                .take(LINES + 1)
                .collect();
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
                error: text(&d["error"]),
            })
        })
        .take(BLOBS)
        .collect();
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
    }))
}

/// What the browser reported of a page's own side, bounded.
#[derive(Default)]
struct Reported {
    requests: Vec<Request>,
    requests_total: usize,
    files: BTreeMap<String, usize>,
    data: Vec<Blob>,
    cookies: Vec<String>,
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
                .agent("Ask the user to pass `--method extension`, or to set `web.method` (or `method`) to `extension` in ssoxy's config file.");
                return Err(f.into());
            }
            let backend = self.sites.backend(url.host_str().unwrap_or_default());
            let load = Load {
                probe: true,
                probe_request: request.map(str::to_owned),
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
                url: ssoxy_core::log::redact_url(page.url.as_str()),
                host,
                status: Some(page.status).filter(|s| *s > 0),
                content_type: clean(&page.content_type, 100),
                requests: got.requests,
                requests_total: got.requests_total,
                files: got.files,
                data: got.data,
                selectors,
                cookies: got.cookies,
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
        assert_eq!(sel("li[").error.as_deref(), Some("not a CSS selector"));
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
                &["li.item".into(), "li[".into()],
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
        assert_eq!(
            got.selectors[1].error.as_deref(),
            Some("not a CSS selector")
        );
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
