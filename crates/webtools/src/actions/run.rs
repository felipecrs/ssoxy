//! Runs a confirmed action's steps on one item, in a browser tab, with the guards of
//! [`crate::actions::guard`] after every page load and before every click or fill.
use crate::actions::guard::{self, Halt, Parsed, Snapshot};
use crate::actions::list::Item;
use crate::actions::recipe::{Action, Expect, Step, Stop, Target, fill_url};
use anyhow::Result;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// How long a `wait` or an `expect` waits for the page.
pub const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(500);

/// The element a click or fill acts on: the only one in the document read that matches
/// `target`, on a page at one of `origins`. The tab finds it again, live, as it acts.
pub struct Locate<'a> {
    pub target: &'a Target,
    pub origins: &'a [Url],
}

/// Says whether a button reading this text may be clicked: `Some` stops the click.
pub type Veto<'a> = &'a (dyn Fn(&str) -> Option<Halt> + Sync);

/// A browser tab the steps drive: ssoxy-webtools' DevTools tab in use, a scripted fake in tests.
/// It does only what a recipe may do: load a page, read the DOM, click an element, type a value.
pub trait Tab: Send {
    /// Waits until `host` has had `gap` since its last page load, click or fill.
    fn pace(&mut self, host: &str, gap: Duration) -> impl Future<Output = ()> + Send;
    /// Loads `url` in the tab's main frame, reads the main frame from then on, and returns it.
    fn goto(&mut self, url: &Url) -> impl Future<Output = Result<Snapshot>> + Send;
    /// Reads from then on the iframe that `css` matches in the document read now.
    fn enter_frame(&mut self, css: &str) -> impl Future<Output = Result<()>> + Send;
    /// The document being read, and the top page when that is a frame.
    fn read(&mut self) -> impl Future<Output = Result<Snapshot>> + Send;
    /// Clicks the element `at` locates with real input events at its centre, after scrolling it
    /// into view, unless `veto` refuses its text or something else covers it there. Fails when
    /// the element isn't the only one, or the page left the origins.
    fn click(
        &mut self,
        at: &Locate<'_>,
        veto: Veto<'_>,
    ) -> impl Future<Output = Result<Option<Halt>>> + Send;
    /// Focuses the element `at` locates, clears it, and types `value` as text input, so the
    /// page sees what a person typing would; [`Halt::Secret`] instead, without typing, when the
    /// focused field is a password, code, PIN or card field.
    fn fill(
        &mut self,
        at: &Locate<'_>,
        value: &str,
    ) -> impl Future<Output = Result<Option<Halt>>> + Send;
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

/// Runs `action`'s steps on `item`, with the params the user confirmed. `site` names the site
/// in messages. `acting` is told each click or fill before it happens, and an error from it
/// stops the item there.
pub async fn run<T: Tab>(
    site: &str,
    action: &Action,
    item: &Item,
    params: &BTreeMap<String, String>,
    tab: &mut T,
    acting: &(dyn Fn(&str) -> Result<()> + Sync),
) -> Outcome {
    match steps(site, action, item, params, tab, acting).await {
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
    acting: &(dyn Fn(&str) -> Result<()> + Sync),
) -> Result<Outcome> {
    let halted = |h: Halt, page: &Snapshot| Outcome::NeedsYou {
        why: h.message(site, &page.url),
        url: guard::short(&page.url),
    };
    let failed = |why: String| Ok(Outcome::Failed { why });
    // One pace for the whole site, shared with ssoxy's page loads there.
    let host = action.origins[0].host_str().unwrap_or_default();
    for step in &action.steps {
        match step {
            Step::Goto(t) => {
                let url = fill_url(t, &item.fields, params)?;
                if !action.allows(&url) {
                    return failed(format!(
                        "{} is outside this action's sites",
                        guard::short(&url)
                    ));
                }
                tab.pace(host, action.pace()).await;
                let page = tab.goto(&url).await?;
                if let Some(h) = guard::check(action, &page) {
                    return Ok(halted(h, &page));
                }
            }
            Step::Frame(css) => {
                let page = tab.read().await?;
                let found = {
                    let p = Parsed::new(&page);
                    match guard::check_in(action, &p) {
                        Some(h) => Err(h),
                        None => {
                            let frames = p.doc.select(css);
                            let src = frames.attr("src").and_then(|s| page.url.join(&s).ok());
                            Ok((frames.length(), src))
                        }
                    }
                };
                let (n, src) = match found {
                    Err(h) => return Ok(halted(h, &page)),
                    Ok(f) => f,
                };
                if n != 1 {
                    let at = guard::short(&page.url);
                    return failed(format!("{n} frames match `{css}` on {at}"));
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
            Step::Wait(t) => match until(action, tab, Want::Shown(t)).await? {
                Wait::Held => {}
                Wait::Halted(h, page) => return Ok(halted(h, &page)),
                Wait::Timeout(page) => {
                    let at = guard::short(&page.url);
                    return failed(format!("{} never showed on {at}", show(t)));
                }
            },
            Step::StopIf(s) => {
                let page = tab.read().await?;
                if Parsed::new(&page).shows(&s.target) {
                    return Ok(match s.outcome {
                        Stop::Done => Outcome::Done {
                            detail: s.why.clone(),
                        },
                        Stop::NeedsYou => halted(Halt::Wall(s.why.clone()), &page),
                    });
                }
            }
            Step::Click(t) | Step::Fill(crate::actions::recipe::Fill { target: t, .. }) => {
                // Pace first, so the page is read right before acting on it.
                tab.pace(host, action.pace()).await;
                let page = tab.read().await?;
                let (halt, zero) = {
                    let p = Parsed::new(&page);
                    (guard::check_in(action, &p), guard::zero_total(action, &p))
                };
                if let Some(h) = halt {
                    return Ok(halted(h, &page));
                }
                let at = Locate {
                    target: t,
                    origins: &action.origins,
                };
                let refused = if let Step::Fill(f) = step {
                    let name = f.value.trim_matches(['{', '}']);
                    let Some(value) = params.get(name) else {
                        return failed(format!("no value for param `{name}`"));
                    };
                    acting(&format!("fill {} with {name}", show(t)))?;
                    tab.fill(&at, value).await?
                } else {
                    let veto = move |text: &str| {
                        (guard::purchase(text) && !zero).then(|| {
                            let text: String = text.chars().take(60).collect();
                            Halt::Payment(format!("a \"{text}\" button and no total of zero"))
                        })
                    };
                    acting(&format!("click {}", show(t)))?;
                    tab.click(&at, &veto).await?
                };
                if let Some(h) = refused {
                    return Ok(halted(h, &page));
                }
            }
            Step::Expect(e) => {
                let want = match e {
                    Expect::Shown(t) => Want::Shown(t),
                    Expect::Gone(t) => Want::Gone(t),
                    Expect::Away => Want::Away,
                };
                match until(action, tab, want).await? {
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
                            guard::short(&page.url)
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

enum Want<'a> {
    Shown(&'a Target),
    Gone(&'a Target),
    /// Off the action's origins, on a real web page.
    Away,
}

enum Wait {
    Held,
    Halted(Halt, Snapshot),
    Timeout(Snapshot),
}

/// Reads the page until `want` holds, a guard halts, or [`WAIT`] runs out. The guards come
/// first: a page that needs the user never counts as done. Leaving the origins is what `Away`
/// waits for, so it holds once the tab rests on an http(s) page: the same URL two reads in a
/// row, past the hand-off's redirects.
async fn until<T: Tab>(action: &Action, tab: &mut T, want: Want<'_>) -> Result<Wait> {
    let end = Instant::now() + WAIT;
    let mut last: Option<Url> = None;
    loop {
        let page = tab.read().await?;
        let verdict = {
            let p = Parsed::new(&page);
            match (guard::check_in(action, &p), &want) {
                (Some(Halt::Offsite), Want::Away) => {
                    let real = matches!(page.url.scheme(), "http" | "https")
                        && page.url.host_str().is_some();
                    (real && last.as_ref() == Some(&page.url)).then_some(None)
                }
                (Some(h), _) => Some(Some(h)),
                (None, Want::Shown(t)) => p.shows(t).then_some(None),
                (None, Want::Gone(t)) => (!p.shows(t)).then_some(None),
                (None, Want::Away) => None,
            }
        };
        match verdict {
            Some(None) => return Ok(Wait::Held),
            Some(Some(h)) => return Ok(Wait::Halted(h, page)),
            None => {}
        }
        if Instant::now() >= end {
            return Ok(Wait::Timeout(page));
        }
        last = Some(page.url);
        tokio::time::sleep(POLL).await;
    }
}

fn show(t: &Target) -> String {
    match &t.text {
        Some(text) => format!("`{}` with \"{text}\"", t.css),
        None => format!("`{}`", t.css),
    }
}
