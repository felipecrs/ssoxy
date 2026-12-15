//! `ssoxy web catalog new`: a first draft of a catalog entry for a results page (ADR 0055).
use super::probe::{Reported, reported};
use super::{Loaded, Web};
use crate::browser::{Browse, Load, Via};
use crate::draft::{self, Called, Inputs, Shape, Source};
use crate::failure::{Code, Failure};
use crate::page::Page;
use crate::sites::Kind;
use anyhow::Result;
use serde::Serialize;
use url::Url;

/// The longest sample query: the case's own limit.
const QUERY_MAX: usize = 64;

/// A first draft of a catalog entry, and what it could not do.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Drafted {
    /// The entry's id: from the host, or the one asked for. It names the file.
    pub id: String,
    pub name: String,
    /// The site the draft is about: the page's host, after redirects.
    pub host: String,
    /// What the entry is for: `shop` when the results have a price, else `search`.
    pub kind: String,
    /// Where the draft reads the results from: `schema` (schema.org items), `markup` (elements
    /// the page repeats), `script` (JSON in one of its scripts) or `request` (the request the
    /// page makes).
    pub source: Source,
    /// The entry's `url`, with the sample query as `{query}`.
    pub url: String,
    /// The entry file, as it would be saved: JSON with comments.
    pub draft: String,
    /// How many results the draft reads from its saved page, and how many have every field of its
    /// case. Absent when there is no saved page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub results: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete: Option<usize>,
    /// The `min` of the draft's case.
    pub min: usize,
    /// How big the saved page is, in bytes: absent when there is none. It holds the first ten
    /// results, cut to what the draft reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_page_bytes: Option<usize>,
    /// What the draft could not do, for a person to finish.
    pub could_not: Vec<String>,
    /// The files that were saved, when they were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
    /// How the page was loaded.
    pub via: Loaded,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The saved page itself, for a person to review with `--dry-run`: it is left out of the
    /// answer once it is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_page: Option<String>,
}

/// The files `ssoxy web catalog new` saved.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Written {
    /// The entry file, in the user's catalog.
    pub entry: String,
    /// The saved page, in the catalog's `fixtures` folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_page: Option<String>,
}

impl super::Answer for Drafted {
    fn markdown(&self) -> String {
        let mut out = format!(
            "{}\n{}",
            crate::printable(&self.draft),
            match &self.written {
                Some(w) => format!("Saved {}", w.entry),
                None => String::new(),
            }
        );
        if !self.could_not.is_empty() {
            out += "\nTo finish:\n";
            for line in &self.could_not {
                out += &format!("- {}\n", crate::printable(line));
            }
        }
        out
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// What a draft is made for: the sample query, the names, and the address's template.
struct Plan<'a> {
    query: &'a str,
    id: &'a str,
    name: &'a str,
    template: draft::Template,
}

/// A page's shapes, owned: `(source, name, lines)`.
type Blobs = Vec<(String, String, Vec<String>)>;

impl<B: Browse + 'static> Web<B> {
    /// Loads `url`, the address of a results page for `query`, in the user's browser, and drafts
    /// the catalog entry that would read its results: where they are, the fields of each, a case
    /// to check it by and a saved page to run that case against. Nothing is written: the caller
    /// shows the draft and saves it once the user says so. The page needs the user's allow like
    /// any page, and stops at a captcha, a sign-in or a consent page as `fetch` does.
    pub async fn draft(&self, url: &str, query: &str, id: Option<&str>) -> Result<Drafted> {
        self.in_call(async {
            let invalid = |why: String| -> anyhow::Error {
                Failure::new(Code::InvalidInput, why).into()
            };
            let query = query.trim();
            if query.is_empty()
                || query.chars().count() > QUERY_MAX
                || query.chars().any(char::is_control)
            {
                return Err(invalid(format!(
                    "`--query` is the text you searched for on the site: 1 to {QUERY_MAX} characters"
                )));
            }
            let parsed =
                Url::parse(url).map_err(|e| invalid(format!("`{url}` is not a URL: {e}")))?;
            let template = draft::template(&parsed, query).map_err(invalid)?;
            let host = parsed.host_str().unwrap_or_default().to_owned();
            let named = draft::names(&host);
            let id = id.map_or(named.id, str::to_owned);
            ssoxy_core::settings::check_id(&id).map_err(|e| invalid(format!("{e:#}")))?;
            if draft::reserved(&id) {
                return Err(invalid(format!(
                    "`{id}` is a name Windows keeps for a device: pick another id with `--id`"
                )));
            }
            if self.sites.iter().any(|s| s.id == id) {
                return Err(invalid(format!(
                    "the catalog has an entry `{id}` already: pick another id with `--id`"
                )));
            }
            if self.browser.via() != Via::User {
                let f = Failure::new(
                    Code::ExtensionRequired,
                    "a draft reads the page in the user's own browser, through the ssoxy \
                     extension, and the config has ssoxy's own browser load pages.",
                )
                .host(&host)
                .agent("Ask the user to use the `extension` method with no `render`: `--method extension`, `web.method` (or `method`) set to `extension` in ssoxy's config file, and no `web.render` there and no `--render`.");
                return Err(f.into());
            }
            let backend = self.sites.backend(&host);
            let mut warnings = Vec::new();
            let (seen, page) = self.look(&parsed, None, backend).await?;
            // The site sent the browser elsewhere: the entry is for where the page is, if that
            // address still holds the query.
            let mut template = template;
            let mut notes = Vec::new();
            if page.host() != host {
                template = draft::template(&page.url, query).map_err(|why| {
                    invalid(format!(
                        "the site sent the browser from {host} to {}, and that address is not a results \
                         page for the query: {why}",
                        page.host()
                    ))
                })?;
                notes.push(format!(
                    "the address you gave went to {}: the entry is for that site, with its address",
                    page.host()
                ));
            }
            let plan = Plan { query, id: &id, name: &named.name, template };
            let Some(first) = seen else {
                warnings.push(
                    "the ssoxy extension in your browser is too old to see the page's requests \
                     and the data in its scripts (update it): the draft reads the page's HTML only"
                        .to_owned(),
                );
                return match self.try_finish(&page, &plan, &Vec::new(), None, &warnings, &notes).await {
                    Some(got) => got,
                    None => Err(none(page.host())),
                };
            };
            let first = first.unwrap_or_else(|why| {
                warnings.push(format!("the browser could not look at the page's requests and data ({why}): the draft reads its HTML only"));
                Reported::default()
            });
            let shapes = |r: &Reported| -> Blobs {
                (r.data.iter())
                    .map(|b| (b.source.clone(), b.name.clone(), b.shape.clone()))
                    .collect()
            };
            let mut blobs = shapes(&first);
            if let Some(got) = self.try_finish(&page, &plan, &blobs, None, &warnings, &notes).await {
                return got;
            }
            // Nothing in the page: the request it makes for its results, if it made one, gives the
            // shape of the list. It is the page's own request, called again once.
            let calls: Vec<Called> = first
                .requests
                .iter()
                .map(|r| Called { path: &r.url, api: r.api, bytes: r.bytes })
                .collect();
            let Some(path) = draft::guess_request(&calls).map(str::to_owned) else {
                return Err(none(&host));
            };
            let (seen, again) = self.look(&parsed, Some(&path), backend).await?;
            if let Some(Ok(second)) = seen {
                blobs.extend(shapes(&second).into_iter().filter(|(s, _, _)| s == "request"));
            }
            match self.try_finish(&again, &plan, &blobs, Some(&path), &warnings, &notes).await {
                Some(got) => got,
                None => Err(none(&host)),
            }
        })
        .await
    }

    /// The page, in the user's browser, with what it reports of itself, and the shape of the
    /// answer to `request` (a path of one of its own requests) when asked.
    async fn look(
        &self,
        url: &Url,
        request: Option<&str>,
        backend: crate::sites::Backend,
    ) -> Result<(Option<Result<Reported, String>>, Page)> {
        let load = Load {
            probe: true,
            probe_request: request.map(str::to_owned),
            ..Load::default()
        };
        self.visit(url, load, backend, |p| {
            // A page that needs the user (a captcha, a sign-in, a consent page) is no page to
            // draft from: `visit` waits for them or stops, as for `fetch`.
            let found = self.marks.check(p, false).is_ok();
            (reported(p), Ok(found))
        })
        .await
    }

    async fn try_finish(
        &self,
        page: &Page,
        plan: &Plan<'_>,
        blobs: &[(String, String, Vec<String>)],
        requested: Option<&str>,
        warnings: &[String],
        notes: &[String],
    ) -> Option<Result<Drafted>> {
        let shapes: Vec<Shape> = blobs
            .iter()
            .map(|(s, n, l)| Shape {
                source: s,
                name: n,
                lines: l,
            })
            .collect();
        let inputs = Inputs {
            page,
            query: plan.query,
            url: &plan.template.url,
            id: plan.id,
            name: plan.name,
            blobs: &shapes,
            requested,
            dropped: &plan.template.dropped,
            kept: &plan.template.kept,
        };
        let mut d = draft::draft(&inputs)?;
        d.could_not.splice(0..0, notes.iter().cloned());
        Some(self.drafted(page, d, warnings.to_vec()).await)
    }

    async fn drafted(
        &self,
        page: &Page,
        d: draft::Draft,
        mut warnings: Vec<String>,
    ) -> Result<Drafted> {
        warnings.extend(self.warnings());
        let (saved_page, why) = match d.saved {
            Ok(html) => (Some(html), None),
            Err(why) => (None, Some(why)),
        };
        let mut could_not = d.could_not;
        if let Some(why) = why {
            could_not.retain(|l| !l.starts_with("a saved page for"));
            could_not.push(format!("a saved page to check it by offline: {why}"));
        }
        if saved_page.is_some() {
            warnings.push(
                "the saved page keeps the first ten results as the page showed them, cut to what the \
                 draft reads: a result can show your name or place. Read it before you share it"
                    .to_owned(),
            );
        }
        Ok(Drafted {
            id: d.id,
            name: d.name,
            host: page.host().to_owned(),
            kind: match d.kind {
                Kind::Shop => "shop",
                _ => "search",
            }
            .to_owned(),
            source: d.source,
            url: d.url,
            draft: d.text,
            results: d.results.map(|(r, _)| r),
            complete: d.results.map(|(_, c)| c),
            min: d.min,
            saved_page_bytes: saved_page.as_ref().map(String::len),
            could_not,
            written: None,
            via: self.loaded().await,
            warnings,
            saved_page,
        })
    }
}

/// Why there is no draft: the page showed no list of results to read.
fn none(host: &str) -> anyhow::Error {
    Failure::new(
        Code::NotFound,
        "no list of results in that page: it has no schema.org items, no element it repeats with a link and a title, \
         no list in its scripts, and no request of its own for one",
    )
    .host(host)
    .agent(
        "Look at the page with `ssoxy web probe` (its requests, the shape of its JSON, what your selectors match), \
         then write the entry by hand: https://ssoxy.felipecrs.com/web/sites/",
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::super::tests::web_user;
    use crate::page::Page;
    use serde_json::json;

    fn results(n: usize) -> String {
        (1..=n)
            .map(|i| format!("<li class=\"card\"><a href=\"/p/{i}?sid=SECRETSECRETSECRETSECRET{i}\"><h3>Mouse number {i}</h3></a><span class=\"price\">$ {i}9.90</span></li>"))
            .collect()
    }

    fn user(page: Page) -> super::Web<super::super::tests::Fake> {
        web_user(vec![("shop.example", page)])
    }

    #[tokio::test]
    async fn a_results_page_is_drafted_and_nothing_is_written() {
        let page = Page::from_html(
            "https://shop.example/search?q=mouse&sid=SECRETSECRETSECRETSECRET99",
            format!(
                "<html><body><ul class=\"results\">{}</ul></body></html>",
                results(12)
            ),
        );
        let web = user(Page {
            probe: Some(
                json!({"resources": [], "resources_total": 0, "other": {}, "data": [], "cookies": []}),
            ),
            ..page
        });
        let got = web
            .draft(
                "https://shop.example/search?q=mouse&sid=SECRETSECRETSECRETSECRET99",
                "mouse",
                None,
            )
            .await
            .unwrap();
        assert_eq!((got.id.as_str(), got.kind.as_str()), ("shop", "shop"));
        assert_eq!(got.url, "https://shop.example/search?q={query}");
        assert_eq!(got.complete, Some(10));
        assert!(got.saved_page.is_some() && got.written.is_none());
        assert!(!got.draft.contains("SECRET"), "{}", got.draft);
        assert!(
            got.could_not.iter().any(|l| l.contains("sid")),
            "{:?}",
            got.could_not
        );
    }

    #[tokio::test]
    async fn the_answer_is_what_json_prints() {
        let page = Page::from_html(
            "https://shop.example/search?q=mouse",
            format!(
                "<html><body><ul class=\"results\">{}</ul></body></html>",
                results(12)
            ),
        );
        let web = user(Page {
            probe: Some(
                json!({"resources": [], "resources_total": 0, "other": {}, "data": [], "cookies": []}),
            ),
            ..page
        });
        let got = web
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap();
        super::super::tests::golden_answer("web_catalog_new", &got);
    }

    #[tokio::test]
    async fn a_redirect_to_another_host_makes_the_entry_for_that_host() {
        let page = Page::from_html(
            "https://www.shop-two.example/find?q=mouse",
            format!(
                "<html><body><ul class=\"results\">{}</ul></body></html>",
                results(12)
            ),
        );
        let web = user(Page {
            probe: Some(
                json!({"resources": [], "resources_total": 0, "other": {}, "data": [], "cookies": []}),
            ),
            ..page
        });
        let got = web
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap();
        assert_eq!(got.host, "www.shop-two.example");
        assert_eq!(got.url, "https://www.shop-two.example/find?q={query}");
        assert!(
            got.could_not[0].contains("went to www.shop-two.example"),
            "{:?}",
            got.could_not
        );
        // Sent somewhere that doesn't hold the query: no draft, and it says where.
        let away = Page::from_html("https://other.example/home", "<html><body>hi</body></html>");
        let e = user(away)
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap_err();
        assert_eq!(
            crate::failure::Failure::of(&e).code,
            crate::failure::Code::InvalidInput
        );
        assert!(format!("{e:#}").contains("other.example"), "{e:#}");
    }

    #[tokio::test]
    async fn the_review_of_the_saved_page_is_a_warning_and_a_device_name_is_no_id() {
        let page = Page::from_html(
            "https://shop.example/search?q=mouse",
            format!(
                "<html><body><ul class=\"results\">{}</ul></body></html>",
                results(12)
            ),
        );
        let web = user(Page {
            probe: Some(
                json!({"resources": [], "resources_total": 0, "other": {}, "data": [], "cookies": []}),
            ),
            ..page
        });
        let got = web
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap();
        assert!(
            got.warnings
                .iter()
                .any(|w| w.contains("Read it before you share it")),
            "{:?}",
            got.warnings
        );
        let e = web
            .draft("https://shop.example/search?q=mouse", "mouse", Some("nul"))
            .await
            .unwrap_err();
        assert_eq!(
            crate::failure::Failure::of(&e).code,
            crate::failure::Code::InvalidInput
        );
    }

    #[tokio::test]
    async fn a_page_with_no_results_is_not_found() {
        let web = user(Page::from_html(
            "https://shop.example/search?q=mouse",
            "<html><body><p>Nothing</p></body></html>",
        ));
        let e = web
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap_err();
        assert_eq!(
            crate::failure::Failure::of(&e).code,
            crate::failure::Code::NotFound
        );
    }

    #[tokio::test]
    async fn bad_arguments_stop_before_a_page_loads() {
        let web = user(Page::from_html("https://shop.example/", "<html></html>"));
        for (url, query, id) in [
            ("https://shop.example/search?q=mouse", "", None),
            ("https://shop.example/search?q=keyboard", "mouse", None),
            ("not a url", "mouse", None),
            (
                "https://shop.example/search?q=mouse",
                "mouse",
                Some("Bad Id"),
            ),
            (
                "https://shop.example/search?q=mouse",
                "mouse",
                Some("google"),
            ),
        ] {
            let e = web.draft(url, query, id).await.unwrap_err();
            assert_eq!(
                crate::failure::Failure::of(&e).code,
                crate::failure::Code::InvalidInput,
                "{url} {query} {id:?}"
            );
        }
        assert_eq!(super::super::tests::loads(&web).len(), 0);
    }

    #[tokio::test]
    async fn ssoxys_own_browser_cannot_draft() {
        let web = super::super::tests::web(vec![(
            "shop.example",
            Page::from_html("https://shop.example/", ""),
        )]);
        let e = web
            .draft("https://shop.example/search?q=mouse", "mouse", None)
            .await
            .unwrap_err();
        assert_eq!(
            crate::failure::Failure::of(&e).code,
            crate::failure::Code::ExtensionRequired
        );
    }
}
