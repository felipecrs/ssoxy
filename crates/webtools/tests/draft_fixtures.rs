//! `ssoxy web catalog new` against the pages saved from the built-in sites (`tests/fixtures`): the
//! evidence for ADR 0055. It drafts an entry from each page with the site's own sample query, as
//! a page of a site that isn't in the catalog would be, and counts the drafts that read their own
//! saved page back. A draft is not the built-in entry: it is where a person starts.
use ssoxy_webtools::draft::{Inputs, draft, names};
use ssoxy_webtools::page::Page;
use ssoxy_webtools::sites::Sites;

/// The saved results pages that are HTML a browser returned (the others are made by hand or
/// carry no list), by site id.
const PAGES: &[(&str, &str)] = &[
    ("google", "google-search.html"),
    ("bing", "bing.html"),
    ("duckduckgo", "duckduckgo.html"),
    ("mercadolivre", "mercadolivre.html"),
    ("amazon", "amazon.html"),
    ("aliexpress", "aliexpress.html"),
    ("kabum", "kabum.html"),
    ("magalu", "magalu.html"),
    ("casasbahia", "casasbahia.html"),
    ("shopee", "shopee.html"),
    ("google_shopping", "google-shopping.html"),
    ("booking", "booking.html"),
];

#[test]
fn most_saved_pages_give_a_draft_that_reads_its_own_saved_page() {
    let sites = Sites::built_in().unwrap();
    let (mut worked, mut report) = (Vec::new(), Vec::new());
    for (id, file) in PAGES {
        let site = sites.iter().find(|s| s.id == *id).unwrap();
        let case = site.test.as_ref().unwrap();
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let url = case.url(site, ssoxy_webtools::check::today()).unwrap();
        let page = Page::from_html(url.as_str(), html);
        let n = names(url.host_str().unwrap());
        let inputs = Inputs {
            page: &page,
            query: &case.query,
            url: "https://site.example/search?q={query}",
            id: &n.id,
            name: &n.name,
            blobs: &[],
            requested: None,
            dropped: &[],
            kept: &[],
        };
        match draft(&inputs) {
            Some(d) if d.saved.is_ok() && d.results.is_some_and(|(_, c)| c >= d.min) => {
                // What the saved page keeps of a page: no script, form or field, no query or
                // fragment in an address, and no attribute but those the draft reads.
                let saved = d.saved.as_ref().unwrap();
                if d.source == ssoxy_webtools::draft::Source::Markup {
                    for banned in [
                        "<script", "<form", "<input", "<style", "<iframe", "<svg", "<!--",
                        "style=", "onclick=",
                    ] {
                        assert!(!saved.contains(banned), "{id}: {banned}");
                    }
                    for part in saved
                        .split("href=\"")
                        .skip(1)
                        .chain(saved.split("src=\"").skip(1))
                    {
                        let value = part.split('"').next().unwrap();
                        assert!(!value.contains(['?', '#']), "{id}: {value}");
                    }
                }
                report.push(format!(
                    "{id}: {:?}, {:?}, {:?} results",
                    d.source, d.kind, d.results
                ));
                worked.push(*id);
            }
            _ => report.push(format!("{id}: no draft")),
        }
    }
    eprintln!("{}", report.join("\n"));
    // ADR 0055: 9 of these 12 pages when it was written; a page that stops giving one is a change
    // in how drafts are found, to look at.
    assert!(
        worked.len() >= 8,
        "{} of {}: {report:#?}",
        worked.len(),
        PAGES.len()
    );
    for id in ["bing", "duckduckgo", "kabum", "magalu"] {
        assert!(worked.contains(&id), "{id}: {report:#?}");
    }
}
