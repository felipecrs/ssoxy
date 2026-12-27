//! Runs a confirmed action's steps on one item, in a browser tab, with the guards of
//! [`crate::actions::guard`] after every page load and before every click.
use crate::actions::Job;
use crate::actions::guard::{self, Halt, Parsed, Snapshot};
use crate::actions::list::{self, Item, Row};
use crate::actions::recipe::{Action, Expect, List, Step, Stop, Target, fill_url};
use anyhow::Result;
use serde::Serialize;
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// How long a `wait` or an `expect` waits for the page.
pub const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(500);

/// The element a click acts on: the only one in the document read that matches `target`, on a
/// page at one of `origins`. The tab finds it again, live, as it acts.
pub struct Locate<'a> {
    pub target: &'a Target,
    pub origins: &'a [Url],
    /// The recipe's `zero` total, read in the same evaluation that aims the click.
    pub zero: Option<&'a Target>,
    /// For an `in_item` target: the list's `each` selector and the item's row there. The tab
    /// finds the row again by its place, and clicks nothing when the rows changed in between.
    pub row: Option<(&'a str, Row)>,
}

/// What a click would activate, read as it aims.
pub struct Aimed {
    /// The text of what the click activates.
    pub text: String,
    /// What each element [`Locate::zero`] matches in the same document says, at that moment.
    pub totals: Vec<String>,
}

/// Says whether a click on what was aimed at may go ahead: `Some` stops it.
pub type Veto<'a> = &'a (dyn Fn(&Aimed) -> Option<Halt> + Sync);

/// A browser tab the steps drive: ssoxy's DevTools tab in use, a scripted fake in tests.
/// It does only what a recipe may do: load a page, read the DOM, click an element.
pub trait Tab: Send {
    /// Waits until `host` has had `gap` since its last page load or click.
    fn pace(&mut self, host: &str, gap: Duration) -> impl Future<Output = ()> + Send;
    /// Loads `url` in the tab's main frame, reads the main frame from then on, and returns it.
    /// A redirect off the action's hosts is stopped before it goes out: the page comes back
    /// at the address it was stopped at, with nothing read.
    fn goto(&mut self, url: &Url) -> impl Future<Output = Result<Snapshot>> + Send;
    /// Reads from then on the iframe that `css` matches in the document read now.
    fn enter_frame(&mut self, css: &str) -> impl Future<Output = Result<()>> + Send;
    /// The document being read, and the top page when that is a frame.
    fn read(&mut self) -> impl Future<Output = Result<Snapshot>> + Send;
    /// The address of the page the tab shows now, without reading the page.
    fn url(&mut self) -> impl Future<Output = Result<Url>> + Send;
    /// Whether the last click already handed its page to the user, who has it from then on:
    /// the extension's hand-off does, and the tab reads that page no more.
    fn handed(&self) -> bool {
        false
    }
    /// Clicks the element `at` locates with real input events at its centre, after scrolling it
    /// into view, unless `veto` refuses the text of what the click activates, or something else
    /// covers it there. Fails when the element isn't the only one, or the page left the
    /// origins; with [`Unconfirmed`] when the click was sent and may have been made. `leaves`:
    /// the click hands the user off to another site, so the page may leave the action's hosts
    /// once.
    fn click(
        &mut self,
        at: &Locate<'_>,
        veto: Veto<'_>,
        leaves: bool,
    ) -> impl Future<Output = Result<Option<Halt>>> + Send;
}

/// How an item ended.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    /// It worked, or there was nothing to do.
    Done { detail: String },
    /// The user has to do something on the page first: nothing more was clicked. `page` is its
    /// address, apart from the item's own `url`.
    NeedsUser {
        why: String,
        page: String,
        /// What the guard matched on the page, for the audit log only.
        #[serde(skip)]
        cause: Option<String>,
    },
    /// Nothing was clicked: the recipe couldn't go on.
    Failed { why: String },
    /// Something was clicked, or may have been, and the item didn't end done or needs_user: the
    /// click may have taken effect. Read the page before doing it again (ADR 0075). `page` is
    /// where it was clicked.
    Unknown { why: String, page: String },
}

impl Outcome {
    /// `failed` says nothing was clicked: after a click on `clicked`, or what may have been one,
    /// it is `unknown`.
    pub(crate) fn after_click(self, clicked: Option<&str>) -> Outcome {
        match (self, clicked) {
            (Outcome::Failed { why }, Some(page)) => Outcome::Unknown {
                why: format!(
                    "a click may have taken effect, so read the page before trying it again: {why}"
                ),
                page: page.to_owned(),
            },
            (o, _) => o,
        }
    }
}

/// The error of a [`Tab::click`] whose click may have been made: it was sent, so what went wrong
/// may have come of it. Attached as context, so [`run`] ends the item [`Outcome::Unknown`].
#[derive(Debug)]
pub struct Unconfirmed;

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("at the click")
    }
}

/// The most an outcome's text says, quoted page text included.
pub(crate) const SAID: usize = 600;

/// Runs the job's steps on `item`. `acting` is told each page load and click before it happens,
/// and an error from it stops the item there. `clicked` is the page of the first click that went
/// out, or may have: the caller has it even when this is dropped mid-click.
pub async fn run<T: Tab>(
    job: &Job<'_>,
    item: &Item,
    tab: &mut T,
    acting: &(dyn Fn(&str) -> Result<()> + Sync),
    clicked: &mut Option<String>,
) -> Outcome {
    let said = |s: String| guard::quote(&s, SAID);
    // Every outcome leaves here, to the agent, the terminal and the audit log: whatever a page
    // put in it, as one plain line.
    let out = match steps(job, item, tab, acting, clicked).await {
        Ok(o) => o,
        Err(e) => Outcome::Failed {
            why: format!("{e:#}"),
        },
    };
    match out.after_click(clicked.as_deref()) {
        Outcome::Done { detail } => Outcome::Done {
            detail: said(detail),
        },
        Outcome::NeedsUser { why, page, cause } => Outcome::NeedsUser {
            why: said(why),
            page: said(page),
            cause: cause.map(said),
        },
        Outcome::Failed { why } => Outcome::Failed { why: said(why) },
        Outcome::Unknown { why, page } => Outcome::Unknown {
            why: said(why),
            page: said(page),
        },
    }
}

async fn steps<T: Tab>(
    job: &Job<'_>,
    item: &Item,
    tab: &mut T,
    acting: &(dyn Fn(&str) -> Result<()> + Sync),
    clicked: &mut Option<String>,
) -> Result<Outcome> {
    let (site, action) = (job.name, job.recipe);
    let halted = |h: Halt, page: &Snapshot| Outcome::NeedsUser {
        cause: matches!(h, Halt::Challenge | Halt::SignIn)
            .then(|| guard::cause(action, page, &h))
            .flatten(),
        why: h.message(site, &page.url),
        page: guard::short(&page.url),
    };
    let failed = |why: String| Ok(Outcome::Failed { why });
    // One pace for the whole site, shared with ssoxy's page loads there.
    let host = action.origins[0].host_str().unwrap_or_default();
    for (n, step) in action.steps.iter().enumerate() {
        match step {
            Step::Goto(t) => {
                let url = fill_url(t, &item.fields, job.params)?;
                if !action.allows(&url) {
                    return failed(format!(
                        "{} is outside this action's sites",
                        guard::short(&url)
                    ));
                }
                tab.pace(host, action.pace()).await;
                acting(&format!("goto {}", guard::short(&url)))?;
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
                // A frame shows its initial about:blank until its own page commits: a store's
                // checkout, entered as soon as its dialog shows, did (2026-12-04).
                let end = Instant::now() + WAIT;
                let page = loop {
                    let page = tab.read().await?;
                    if page.url.scheme() != "about" || Instant::now() >= end {
                        break page;
                    }
                    tokio::time::sleep(POLL).await;
                };
                if page.url.scheme() == "about" {
                    return failed(format!("the frame `{css}` never loaded its page"));
                }
                if let Some(h) = guard::check(action, &page) {
                    return Ok(halted(h, &page));
                }
            }
            Step::Wait(w) => match until(action, item, tab, Want::Shown(&w.0)).await? {
                Wait::Held => {}
                Wait::Halted(h, page) => return Ok(halted(h, &page)),
                Wait::Timeout(page) => {
                    let at = guard::short(&page.url);
                    let what: Vec<String> = w.0.iter().map(show).collect();
                    let what = what.join(" or ");
                    return failed(format!("{what} never showed on {at}{}", seen(&page)));
                }
            },
            Step::StopIf(s) => {
                let page = tab.read().await?;
                if shows(action, item, &Parsed::new(&page), &s.target) {
                    return Ok(match s.outcome {
                        // A page that hasn't drawn its `signed_in` mark yet can't say "done".
                        Stop::Done => match guard::settled(action, &page) {
                            Some(h) => halted(h, &page),
                            None => Outcome::Done {
                                detail: s.why.clone(),
                            },
                        },
                        Stop::NeedsUser => halted(Halt::Wall(s.why.clone()), &page),
                    });
                }
            }
            Step::Click(t) => {
                // Pace first, so the page is read right before acting on it.
                tab.pace(host, action.pace()).await;
                let page = tab.read().await?;
                if let Some(h) = guard::settled(action, &page) {
                    return Ok(halted(h, &page));
                }
                let row = match (t.in_item, &action.list) {
                    (true, Some(List::Page(l))) => {
                        let doc = dom_query::Document::from(page.html.as_str());
                        let id = item.fields.get("id").map_or("", String::as_str);
                        match list::row(l, &doc, &page.url, id) {
                            Some((r, _)) => Some((l.each.as_str(), r)),
                            None => {
                                return failed(format!(
                                    "\"{}\" is no longer on {}, so nothing was clicked",
                                    item.title,
                                    guard::short(&page.url)
                                ));
                            }
                        }
                    }
                    _ => None,
                };
                let at = Locate {
                    target: t,
                    origins: &action.origins,
                    zero: action.zero.as_ref(),
                    row,
                };
                let built_in = job.built_in;
                let veto = move |a: &Aimed| {
                    if !guard::purchase(&a.text) {
                        return None;
                    }
                    let text: String = a.text.chars().take(60).collect();
                    let zero = !a.totals.is_empty() && a.totals.iter().all(|t| guard::is_zero(t));
                    Some(Halt::Payment(match built_in {
                        true if zero => return None,
                        true => format!("a \"{text}\" button and no total of zero"),
                        false => {
                            format!("a \"{text}\" button, which an action you added never clicks")
                        }
                    }))
                };
                let leaves = matches!(action.steps.get(n + 1), Some(Step::Expect(Expect::Away)));
                acting(&format!("click {}", show(t)))?;
                // Noted before the call: a cancel drops it mid-click, when it may have been made.
                let first = clicked.is_none();
                clicked.get_or_insert_with(|| guard::short(&page.url));
                let halt = tab.click(&at, &veto, leaves).await;
                let none = match &halt {
                    Ok(h) => h.is_some(),
                    Err(e) => !e.is::<Unconfirmed>(),
                };
                if first && none {
                    *clicked = None;
                }
                if let Some(h) = halt? {
                    return Ok(halted(h, &page));
                }
            }
            Step::Expect(e) => {
                let want = match e {
                    Expect::Shown(t) => Want::Shown(std::slice::from_ref(t)),
                    Expect::Gone(t) => Want::Gone(t),
                    Expect::Away => Want::Away,
                };
                // The extension's hand-off is done as the click lands: the page is the user's.
                if matches!(e, Expect::Away) && tab.handed() {
                    return Ok(Outcome::Done {
                        detail: "handed off: the next site is open in a tab of your browser; \
                                 finish there, in that tab"
                            .into(),
                    });
                }
                match until(action, item, tab, want).await? {
                    // The hand-off: the user carries on in that tab, which ssoxy leaves open.
                    Wait::Held if matches!(e, Expect::Away) => {
                        let at = guard::short(&tab.url().await?);
                        return Ok(Outcome::Done {
                            detail: format!(
                                "handed off: {at} is open in a tab of your browser; finish there, \
                                 in that tab"
                            ),
                        });
                    }
                    Wait::Held => {}
                    Wait::Halted(h, page) => return Ok(halted(h, &page)),
                    Wait::Timeout(page) => {
                        let what = match e {
                            Expect::Shown(t) => format!("{} to show", show(t)),
                            Expect::Gone(t) => format!("{} to go away", show(t)),
                            Expect::Away => "the page to move on to the next site".into(),
                        };
                        // Off the action's sites the page is never read: say so, not what it had.
                        let had = match action.allows(&page.url) {
                            true => seen(&page),
                            false => " (off this action's sites, so not read)".into(),
                        };
                        return failed(format!(
                            "waited {}s for {what} on {}{had}; check the page in your browser",
                            WAIT.as_secs(),
                            guard::short(&page.url),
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
    /// Any of them.
    Shown(&'a [Target]),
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
/// first: a page that needs the user never counts as done. Once the wait runs out, a missing
/// `signed_in` mark counts too ([`guard::settled`]). Leaving the origins is what `Away`
/// waits for, so it holds once the tab rests on an http(s) page: the same URL two reads in a
/// row, past the hand-off's redirects. Off the origins it reads only the address, never the
/// page: the store's page is the user's.
async fn until<T: Tab>(action: &Action, item: &Item, tab: &mut T, want: Want<'_>) -> Result<Wait> {
    let end = Instant::now() + WAIT;
    let mut last: Option<Url> = None;
    loop {
        let page = match want {
            Want::Away => match tab.url().await? {
                u if action.allows(&u) => tab.read().await?,
                u => Snapshot::new(u, ""),
            },
            _ => tab.read().await?,
        };
        // A frame that went to about:blank after a click, as a checkout may once it's done, is
        // gone, as one taken out of the page is: read the page.
        let page = match page.top {
            Some(top) if matches!(want, Want::Gone(_)) && page.url.as_str() == "about:blank" => {
                *top
            }
            _ => page,
        };
        let verdict = {
            let p = Parsed::new(&page);
            match (guard::check_in(action, &p), &want) {
                (Some(Halt::Offsite), Want::Away) => {
                    let real = matches!(page.url.scheme(), "http" | "https")
                        && page.url.host_str().is_some();
                    (real && last.as_ref() == Some(&page.url)).then_some(None)
                }
                (Some(h), _) => Some(Some(h)),
                (None, Want::Shown(ts)) => (ts.iter())
                    .any(|t| shows(action, item, &p, t))
                    .then_some(None),
                (None, Want::Gone(t)) => (!shows(action, item, &p, t)).then_some(None),
                (None, Want::Away) => None,
            }
        };
        match verdict {
            Some(None) => return Ok(Wait::Held),
            Some(Some(h)) => return Ok(Wait::Halted(h, page)),
            None => {}
        }
        if Instant::now() >= end {
            return Ok(match guard::settled(action, &page) {
                Some(h) if !matches!(want, Want::Away) => Wait::Halted(h, page),
                _ => Wait::Timeout(page),
            });
        }
        last = Some(page.url);
        tokio::time::sleep(POLL).await;
    }
}

/// Whether the document read shows `t`: anywhere, or for an `in_item` target inside the item's
/// own row, which a page that no longer lists the item doesn't have.
fn shows(action: &Action, item: &Item, p: &Parsed, t: &Target) -> bool {
    let Some(List::Page(l)) = action.list.as_ref().filter(|_| t.in_item) else {
        return p.shows(t);
    };
    let id = item.fields.get("id").map_or("", String::as_str);
    list::row(l, &p.doc, &p.page.url, id).is_some_and(|(_, r)| guard::matches(&r, t) > 0)
}

/// What a page had instead of what a step waited for, for its error: its open dialogs and the
/// frames in it, each by host and path only (a query can hold tokens). Inside a frame, the top
/// page's too.
fn seen(page: &Snapshot) -> String {
    let (mut dialogs, mut frames) = (0, Vec::<String>::new());
    for p in std::iter::once(page).chain(page.top.as_deref()) {
        let doc = dom_query::Document::from(p.html.as_str());
        dialogs += doc
            .select("dialog[open], [role=dialog], [role=alertdialog]")
            .length();
        for n in doc.select("iframe[src]").nodes() {
            let Some(u) = n.attr("src").and_then(|s| p.url.join(&s).ok()) else {
                continue;
            };
            let at = guard::quote(&u[url::Position::BeforeHost..url::Position::AfterPath], 80);
            if u.has_host() && !frames.contains(&at) {
                frames.push(at);
            }
        }
    }
    let n = frames.len();
    frames.truncate(3);
    let frames = match n {
        0 => "no frames".to_owned(),
        1 => format!("a frame at {}", frames[0]),
        2 | 3 => format!("frames at {}", frames.join(", ")),
        _ => format!("frames at {} and {} more", frames.join(", "), n - 3),
    };
    let s = if dialogs == 1 { "" } else { "s" };
    format!(" (the page had {dialogs} dialog{s} and {frames})")
}

fn show(t: &Target) -> String {
    match &t.text {
        Some(text) => format!("`{}` with \"{text}\"", t.css),
        None => format!("`{}`", t.css),
    }
}
