//! Runs a confirmed action's steps on one item, in a browser tab, with the guards of
//! [`crate::actions::guard`] after every page load and before every click or fill.
use crate::actions::guard::{self, Halt, Snapshot, matches};
use crate::actions::list::Item;
use crate::actions::recipe::{Action, Expect, Step, Stop, Target, fill_url};
use anyhow::Result;
use dom_query::Document;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// How long a `wait` or an `expect` waits for the page.
pub const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(500);

/// A browser tab the steps drive: ssoxy-webtools' DevTools tab in use, a scripted fake in tests.
/// It does only what a recipe may do: load a page, read the DOM, click an element, type a value.
pub trait Tab: Send {
    /// Loads `url` in the tab's main frame, and reads the main frame from then on.
    fn goto(&mut self, url: &Url) -> impl Future<Output = Result<()>> + Send;
    /// Reads from then on the iframe that `css` matches in the document read now.
    fn enter_frame(&mut self, css: &str) -> impl Future<Output = Result<()>> + Send;
    /// The document being read: its URL and DOM.
    fn read(&mut self) -> impl Future<Output = Result<Snapshot>> + Send;
    /// Clicks the `index`th element (from 0, in document order) that `css` matches, with real
    /// input events at its centre, after scrolling it into view.
    fn click(&mut self, css: &str, index: usize) -> impl Future<Output = Result<()>> + Send;
    /// Focuses the `index`th element that `css` matches, clears it, and types `value` as text
    /// input, so the page sees what a person typing would.
    fn fill(
        &mut self,
        css: &str,
        index: usize,
        value: &str,
    ) -> impl Future<Output = Result<()>> + Send;
}

/// How an item ended.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    /// It worked, or there was nothing to do.
    Done { detail: String },
    /// The user has to do something on the page first: nothing more was clicked.
    NeedsYou { why: String, url: String },
    /// The page didn't do what the recipe expects. Nothing more was clicked.
    Failed { why: String },
}

/// Paces clicks and fills per site across all runs of one process.
#[derive(Default)]
pub struct Pace {
    last: Mutex<HashMap<String, Instant>>,
}

impl Pace {
    async fn wait(&self, site: &str, gap: Duration) {
        let until = {
            let mut last = self.last.lock().expect("pace lock");
            let now = Instant::now();
            let next = last.get(site).map_or(now, |t| (*t + gap).max(now));
            last.insert(site.to_owned(), next);
            next
        };
        tokio::time::sleep_until(until).await;
    }
}

/// Runs `action`'s steps on `item`, with the params the user confirmed. `site` names the site
/// in messages.
pub async fn run<T: Tab>(
    site: &str,
    action: &Action,
    item: &Item,
    params: &BTreeMap<String, String>,
    tab: &mut T,
    pace: &Pace,
) -> Outcome {
    match steps(site, action, item, params, tab, pace).await {
        Ok(o) => o,
        Err(e) => Outcome::Failed {
            why: format!("{e:#}"),
        },
    }
}

async fn steps<T: Tab>(
    site: &str,
    action: &Action,
    item: &Item,
    params: &BTreeMap<String, String>,
    tab: &mut T,
    pace: &Pace,
) -> Result<Outcome> {
    let halted = |h: Halt, page: &Snapshot| Outcome::NeedsYou {
        why: h.message(site, &page.url),
        url: guard::short(&page.url),
    };
    let failed = |why: String| Ok(Outcome::Failed { why });
    for step in &action.steps {
        match step {
            Step::Goto(t) => {
                let url = fill_url(t, &item.fields, params)?;
                if !action.allows(&url) {
                    return failed(format!("{url} is outside this action's sites"));
                }
                tab.goto(&url).await?;
                let page = tab.read().await?;
                if let Some(h) = guard::check(action, &page) {
                    return Ok(halted(h, &page));
                }
            }
            Step::Frame(css) => {
                let page = tab.read().await?;
                let target = Target {
                    css: css.clone(),
                    text: None,
                };
                if guard::only(&page, &target).is_err() {
                    return failed(format!("no single frame matches `{css}` on {}", page.url));
                }
                let src = Document::from(page.html.as_str())
                    .select(css)
                    .attr("src")
                    .and_then(|s| page.url.join(&s).ok());
                if let Some(u) = src.as_ref().filter(|u| guard::payment_host(u)) {
                    let seen = format!("a payment form ({})", u.host_str().unwrap_or_default());
                    return Ok(halted(Halt::Payment(seen), &page));
                }
                if !src.as_ref().is_some_and(|u| action.allows(u)) {
                    return failed(format!("the frame `{css}` is outside this action's sites"));
                }
                tab.enter_frame(css).await?;
                let page = tab.read().await?;
                if let Some(h) = guard::check(action, &page) {
                    return Ok(halted(h, &page));
                }
            }
            Step::Wait(t) => match until(action, tab, |p| shown(p, t)).await? {
                Wait::Held => {}
                Wait::Halted(h, page) => return Ok(halted(h, &page)),
                Wait::Timeout(page) => {
                    return failed(format!("{} never showed on {}", show(t), page.url));
                }
            },
            Step::StopIf(s) => {
                let page = tab.read().await?;
                if shown(&page, &s.target) {
                    return Ok(match s.outcome {
                        Stop::Done => Outcome::Done {
                            detail: s.why.clone(),
                        },
                        Stop::NeedsYou => halted(Halt::Wall(s.why.clone()), &page),
                    });
                }
            }
            Step::Click(t) | Step::Fill(crate::actions::recipe::Fill { target: t, .. }) => {
                let page = tab.read().await?;
                if let Some(h) = guard::check(action, &page) {
                    return Ok(halted(h, &page));
                }
                let index = match guard::only(&page, t) {
                    Ok(i) => i,
                    Err(n) => {
                        return failed(format!(
                            "{n} elements match {} on {}, where one should: the page changed, so                              nothing was done",
                            show(t),
                            page.url
                        ));
                    }
                };
                // `index` counts the elements `css` alone matches, as the tab will.
                if let Step::Fill(f) = step {
                    if guard::secret_field(&page, &t.css, index) {
                        return Ok(halted(Halt::Secret, &page));
                    }
                    let name = f.value.trim_matches(['{', '}']);
                    let Some(value) = params.get(name) else {
                        return failed(format!("no value for param `{name}`"));
                    };
                    pace.wait(site, action.pace()).await;
                    tab.fill(&t.css, index, value).await?;
                } else {
                    pace.wait(site, action.pace()).await;
                    tab.click(&t.css, index).await?;
                }
            }
            Step::Expect(e) => {
                let holds = |p: &Snapshot| match e {
                    Expect::Shown(t) => shown(p, t),
                    Expect::Gone(t) => !shown(p, t),
                    Expect::Away => !action.allows(&p.url) && !guard::payment_host(&p.url),
                };
                match until(action, tab, holds).await? {
                    Wait::Held => {}
                    Wait::Halted(h, page) => return Ok(halted(h, &page)),
                    Wait::Timeout(page) => {
                        let what = match e {
                            Expect::Shown(t) => format!("{} to show", show(t)),
                            Expect::Gone(t) => format!("{} to go away", show(t)),
                            Expect::Away => "the page to move on to the next site".into(),
                        };
                        return failed(format!(
                            "waited {}s for {what} on {}; check the page in your browser",
                            WAIT.as_secs(),
                            page.url
                        ));
                    }
                }
            }
        }
    }
    Ok(Outcome::Done {
        detail: "done".into(),
    })
}

enum Wait {
    Held,
    Halted(Halt, Snapshot),
    Timeout(Snapshot),
}

/// Reads the page until `holds`, a guard halts, or [`WAIT`] runs out.
async fn until<T: Tab>(
    action: &Action,
    tab: &mut T,
    holds: impl Fn(&Snapshot) -> bool,
) -> Result<Wait> {
    let end = Instant::now() + WAIT;
    loop {
        let page = tab.read().await?;
        if holds(&page) {
            return Ok(Wait::Held);
        }
        if let Some(h) = guard::check(action, &page) {
            return Ok(Wait::Halted(h, page));
        }
        if Instant::now() >= end {
            return Ok(Wait::Timeout(page));
        }
        tokio::time::sleep(POLL).await;
    }
}

fn shown(page: &Snapshot, t: &Target) -> bool {
    matches(&Document::from(page.html.as_str()).select("html"), t) > 0
}

fn show(t: &Target) -> String {
    match &t.text {
        Some(text) => format!("`{}` with \"{text}\"", t.css),
        None => format!("`{}`", t.css),
    }
}
