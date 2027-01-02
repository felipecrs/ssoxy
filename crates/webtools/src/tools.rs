//! The tools, shared by the MCP server and the command line: each loads pages through a
//! [`Browse`], reads them with a site's definition, and says why when a site refused.
use crate::browser::{Browse, Escaped, Gone, Load, Pace, Peek, Scope, Via, belongs, sent_to};
use crate::failure::{Code, Failure};
use crate::items::{self, Hit, Offer, Product};
use crate::markdown::{self, Extract};
use crate::pace;
use crate::page::{Marks, Page, Private, Refusal, Tier};
use crate::sites::{self, Backend, Item, Kind, Site, Sites};
use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use serde::Serialize;
use ssoxy_core::allow::how_long;
use ssoxy_core::cookie::{CookieSource, NoCookies};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use url::Url;

/// The overlay, as the cards that allow a site use it. A test puts a screen of its own in place.
#[cfg(not(test))]
use ssoxy_core::overlay as screen;
#[cfg(test)]
use tests::screen;

pub mod actions;
mod check;
mod draft;
mod flights;
mod history;
mod probe;
mod promos;
mod rewards;
mod screenshot;

/// What the answer says once the user has passed a bot check on `host` (ADR 0109).
fn check_passed(host: &str) {
    note(format!(
        "The user was asked to pass a bot check on {host}: load it less for a while."
    ));
}

/// Why a wait for the user ended without them.
pub(crate) fn late() -> Option<String> {
    Some(format!(
        "The user didn't answer it within {}. Don't retry right away.",
        how_long(ANSWER_WITHIN)
    ))
}

mod stays;
pub use check::saved;
pub use draft::{Drafted, Written};
pub use flights::{Flown, journey};
pub use probe::{Probed, SELECTS};
pub(crate) use probe::{mask_path as probe_mask, opaque as probe_opaque};
pub use promos::Promos;
pub use screenshot::{SIZE, Screenshot};
pub use stays::{SiteAnswer, Stayed, trip};

/// The most characters of a page's URL after its host, as a result shows it: a page can
/// `pushState` megabytes.
pub(crate) const URL_MAX: usize = 2_000;
/// The most characters of a page's or a result's title.
pub(crate) const TITLE_MAX: usize = 300;
/// The most characters of any string in a tool's result but a page's `content`, which
/// `max_length` bounds, and a screenshot's `svg`, which has a limit of its own: the net under the
/// caps each field gets where it is read.
pub(crate) const NET: usize = 4_000;
/// `result` as JSON with every string but a top-level `content` or `svg` cut to [`NET`]
/// characters: the net under the caps each field gets where it is read, so a page that reaches
/// a result by a way those miss still can't send megabytes. How many items a result lists is
/// capped where they are typed ([`items::ITEMS_MAX`]), not here. The JSON is what the tool
/// answers: it is never read back into `T`, which may not take its own output with a field cut.
pub fn netted<T: Serialize>(result: &T) -> Result<serde_json::Value> {
    fn net(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::String(s) if s.chars().nth(NET).is_some() => {
                *s = crate::page::cut(s, NET);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(net),
            serde_json::Value::Object(o) => o.values_mut().for_each(net),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(result)?;
    match &mut v {
        serde_json::Value::Object(o) => (o.iter_mut())
            .filter(|(k, _)| !matches!(k.as_str(), "content" | "svg"))
            .for_each(|(_, v)| net(v)),
        v => net(v),
    }
    Ok(v)
}

/// `text` with each line cut to [`NET`] characters: the same net for the Markdown the commands
/// print.
pub fn netted_lines(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(|l| crate::page::cut(l, NET)).collect();
    lines.join("\n")
}

/// `field` cut to [`NET`] characters: the net [`netted`] spreads over a result's JSON, for each
/// field the Markdown the commands print shows.
fn net(field: &str) -> String {
    crate::page::cut(field, NET)
}

/// An [`Code::InvalidInput`] failure unless `query` says something.
fn given(query: &str) -> Result<()> {
    if query.trim().is_empty() {
        let f = Failure::new(Code::InvalidInput, "`query` is empty")
            .agent("Call again with what to search for in `query`.");
        return Err(f.into());
    }
    Ok(())
}

/// An [`Code::InvalidInput`] failure unless `n`, the argument `name`, is at least 1.
fn at_least_one(name: &str, n: usize) -> Result<()> {
    if n == 0 {
        let f = Failure::new(
            Code::InvalidInput,
            format!("`{name}` is 0: it is at least 1"),
        )
        .agent(format!(
            "Call again with `{name}` of 1 or more, or leave it out."
        ));
        return Err(f.into());
    }
    Ok(())
}

/// How long a fetched page stays cached, so the next part of a long page needs no new load; and
/// how long `search_site` keeps a site page's counts after their last use.
const CACHE: Duration = Duration::from_secs(600);
/// Pages kept in the cache at most.
const CACHED: usize = 16;
/// How long ssoxy waits for the user to answer a page in their browser.
pub(crate) const ANSWER_WITHIN: Duration = ssoxy_core::allow::ANSWER_WITHIN;
/// How long a bot check gets to pass by itself, in the tab, before the user is bothered with it:
/// a script that sets a cookie and reloads takes a few seconds. ssoxy only looks at the tab.
const PASS_BY_ITSELF: Duration = Duration::from_secs(8);

/// How long a wait for Allow goes before the MCP host asks too: somebody at the screen has clicked
/// by then, and meets no question left to close there (ADR 0103).
const QUESTION_AFTER: Duration = Duration::from_secs(20);
/// How often it looks at that page meanwhile.
const POLL: Duration = ssoxy_core::allow::POLL;

/// How many other sites a page may send the user's browser through, each loading as a page of its
/// own: a link shortener, a tracker, then the page.
const MAX_HOPS: usize = 5;
/// How often it tells the MCP host it's still waiting, when the host asked to hear.
pub(crate) const TICK: Duration = Duration::from_secs(10);
/// The most products `fetch` lists from a page, which may describe hundreds; it says how many.
const PRODUCTS: usize = 10;
/// The most results or products `search` and `search_site` list per `page`: an engine's first
/// on each of its pages, and a site's results ten at a time, turning its pages as they run out.
const RESULTS: usize = 10;
/// The most of a site's results pages `search_site` reads in one call without knowing what
/// they hold, to reach a later `page`; the pages it read in the last [`CACHE`] count none.
const WALK: usize = 5;
/// The most characters of a results page `search_site` returns when it lists no results.
const SITE_CONTENT: usize = 5_000;

/// Site results pages whose counts are kept at most: a few numbers each.
const COUNTED: usize = 500;

/// How a page was read: converted in an extract mode, or with the `site` definition of that id.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Reader {
    /// With the mode, and whether the page's private blocks are in it.
    Page(Extract, bool),
    Site(String),
}

/// A page's URL and how it was read.
type PageKey = (String, Reader);

/// What tools learned of pages lately, each kept for [`CACHE`] after it was stored, or with
/// `slide`, after its last use: at most `cap`, the one stored or used longest ago dropped first.
struct Kept<T> {
    cap: usize,
    slide: bool,
    map: HashMap<PageKey, (Instant, T)>,
}

impl<T: Clone> Kept<T> {
    fn new(cap: usize, slide: bool) -> Self {
        Kept {
            cap,
            slide,
            map: HashMap::new(),
        }
    }

    fn get(&mut self, key: &PageKey) -> Option<T> {
        let (at, v) = self.map.get_mut(key)?;
        if at.elapsed() >= CACHE {
            return None;
        }
        if self.slide {
            *at = Instant::now();
        }
        Some(v.clone())
    }

    fn put(&mut self, key: PageKey, v: T) {
        self.map.retain(|_, (at, _)| at.elapsed() < CACHE);
        if self.map.len() >= self.cap
            && let Some(oldest) = (self.map.iter())
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
        {
            self.map.remove(&oldest);
        }
        self.map.insert(key, (Instant::now(), v));
    }
}

/// One load of a page, which every call that needs it meanwhile shares, its error too. When the
/// call loading it is cancelled, one of those waiting loads it instead.
type Sharing = Arc<OnceCell<Result<Arc<Rendered>, Failure>>>;

/// One question about allowing a host in the extension, and its answer once given: `Err` says why not.
type Asking = Arc<OnceCell<bool>>;

/// One card that offers to add a host to `allow` (ADR 0095), and what came of it: `Some(once)`
/// the user clicked **Allow** (`once`: `allow` couldn't be written), `None` they closed the card
/// or left it for five minutes.
type Offering = Arc<OnceCell<Option<bool>>>;

/// What a call that waits for the user to allow a host in the extension does next.
enum Wait {
    /// Load the page again: the user has had [`POLL`] more to allow it.
    Again,
    /// The user said they did it: load once more, and if the extension still refuses, stop.
    Said,
    /// Stop with the failure, adding this to it (nothing, when nobody was asked).
    Stop(String),
}

/// How long a load waited for the user to allow its host in the extension, on the error of a
/// page that then redirected: `visit_on` leaves that out of its chain's time.
#[derive(Debug)]
struct Waited(Duration);

impl std::fmt::Display for Waited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "after waiting {} s for the user", self.0.as_secs())
    }
}

/// One call's wait for the user to allow a host in the extension (ADR 0049).
struct Waiting {
    deadline: tokio::time::Instant,
    /// The question every load of the host shares, ended by the user's answer (`true`: they did
    /// it; `false`: no), never by a clock: each load keeps its own `deadline`. Only polled while
    /// the call waits, so it ends with the call. Pends for good when no host asks.
    question: Pin<Box<dyn Future<Output = bool> + Send>>,
    cell: Option<Asking>,
    /// Whether the question was answered (no) before this wait began, in this run.
    cached: bool,
    /// When the MCP host was last told that the wait goes on.
    reported: Option<tokio::time::Instant>,
    /// The overlay card that says the host waits to be allowed, when this call is the one that
    /// told the user. It goes away with the wait, unless the host got allowed.
    card: Option<AllowCard>,
    /// This call told the user of the wait: its next look brings their browser forward.
    front: bool,
    _pending: Pending,
    /// The log's line that this process waits for the user (ADR 0059), for as long as the wait
    /// lasts, with or without a card. None when the answer was known: nothing waits then.
    _logged: Option<ssoxy_core::log::Wait>,
}

/// A card for a host that waits for the user (ADR 0057): it goes when the wait ends. For the
/// extension's permission (ADR 0049) it says what to click there, the only thing that grants it,
/// and its button only brings the browser up. For `allow` its button is the grant (ADR 0095).
struct AllowCard {
    id: String,
    host: String,
    allowed: bool,
    /// Ends the task that answers the card's button.
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl AllowCard {
    /// Shows the card, or `None` when there is no overlay to show it on. `open` brings the browser up,
    /// for as long as the card is there, whenever the user clicks "Open browser".
    fn show(host: &str, browser: &str, open: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        use ssoxy_core::overlay::{Card, Phase, card_id};
        let id = card_id("allow", host);
        screen::forget(&id);
        if !screen::show(&Card::new(&id, host, browser, Phase::AllowInExtension)) {
            return None;
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(answer_clicks(
            id.clone(),
            Arc::new(screen::event),
            open,
            stop.clone(),
        ));
        Some(Self {
            id,
            host: host.to_owned(),
            allowed: false,
            stop,
        })
    }

    /// The card whose **Allow** adds `host` to `allow` (ADR 0095), or `None` when no card can
    /// be shown.
    fn for_list(host: &str) -> Option<Self> {
        use ssoxy_core::overlay::{Card, Phase, card_id};
        let id = card_id("list", host);
        screen::forget(&id);
        // `available` holds `--notify never` and `CI`, which `show` alone doesn't.
        let card = Card::new(&id, host, "", Phase::NotInAllow);
        (screen::available() && screen::show(&card)).then(|| Self {
            id,
            host: host.to_owned(),
            allowed: false,
            stop: Default::default(),
        })
    }

    /// The user allowed the host: the card says so for a moment and leaves.
    fn allowed(&mut self) {
        let title = format!("Allowed {}", self.host);
        self.say(title, "ssoxy goes on with the page by itself.");
    }

    /// Ends the card with a notice, which leaves by itself.
    fn say(&mut self, title: String, text: &str) {
        use ssoxy_core::overlay::{Card, Phase};
        self.allowed = true;
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let text = text.into();
        let phase = Phase::Notice { title, text };
        screen::show(&Card::new(&self.id, &self.host, "", phase));
    }
}

impl Drop for AllowCard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if !self.allowed {
            screen::close(&self.id);
        }
    }
}

/// How a card's events are taken: what the user did with the card of this id, if anything.
type TakeEvent = Arc<dyn Fn(&str) -> Option<ssoxy_core::overlay::Event> + Send + Sync>;

/// What the user does with the allow card: "Open browser" brings the browser up (here, never from the
/// overlay), and the × leaves the wait as it was. Looks every 100 ms, until `stop`.
async fn answer_clicks(
    id: String,
    take: TakeEvent,
    open: Arc<dyn Fn() + Send + Sync>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use ssoxy_core::overlay::{ButtonKind, Event};
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some(Event::Clicked(ButtonKind::OpenBrowser)) = take(&id) {
            let open = open.clone();
            // The launch can take a moment; the wait keeps polling meanwhile.
            let _ = tokio::task::spawn_blocking(move || open()).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A call's hold on a load in `loading`. Let go, done or cancelled, the last call holding a load
/// still there takes it out: a load cancelled with no call waiting on it would stay for good.
struct Holding<'a> {
    loading: &'a Mutex<HashMap<PageKey, Sharing>>,
    key: &'a PageKey,
    sharing: Option<Sharing>,
}

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        let mut loading = lock(self.loading);
        // Counted and let go under the lock every call takes its hold under: the map's and ours.
        let ours = self.sharing.take().expect("held until dropped");
        if Arc::strong_count(&ours) == 2
            && loading.get(self.key).is_some_and(|s| Arc::ptr_eq(s, &ours))
        {
            loading.remove(self.key);
        }
    }
}

/// A page read for `fetch` or `search_site`.
struct Rendered {
    /// Where the page ended up, after redirects.
    url: Url,
    /// Its MIME type, when the browser said.
    content_type: String,
    doc: markdown::Doc,
    /// The schema.org products the page describes, and how many there are.
    products: (Vec<Product>, usize),
    /// A product page's record of its price on each day.
    history: Option<items::PriceHistory>,
    /// The entries of its schema.org lists, and how many there are.
    listed: (Vec<Hit>, usize),
}

impl Rendered {
    /// It lists nothing and shows no text: a site's results end before it, or it didn't load
    /// in full.
    fn is_empty(&self) -> bool {
        self.listed.0.is_empty() && self.products.0.is_empty() && self.doc.markdown.is_empty()
    }

    /// [`Rendered::is_empty`], and no letter or digit in what text it shows: a lone bullet or
    /// ellipsis of a page that hasn't built itself is no content. Kept by no cache, so the next
    /// read looks again.
    fn is_blank(&self) -> bool {
        // A response body of `[]` or `{}` is an answer too.
        let text = crate::page::is_text(&self.content_type);
        self.listed.0.is_empty()
            && self.products.0.is_empty()
            && !(self.doc.markdown.chars())
                .any(|c| c.is_alphanumeric() || text && !c.is_whitespace())
    }
}

/// What a site's results page held, kept for [`CACHE`] apart from the page itself.
#[derive(Clone)]
struct Counts {
    /// Where the page ended up, as answers print it.
    url: String,
    /// The results and products kept, the tool pages they fill, and those past the kept.
    results: usize,
    products: usize,
    tools: usize,
    dropped: usize,
    /// It listed nothing and showed no text: the site's results end before it.
    empty: bool,
}

impl Counts {
    fn of(r: &Rendered) -> Counts {
        let size = r.listed.0.len().max(r.products.0.len());
        Counts {
            url: crate::page::address(&r.url, URL_MAX),
            results: r.listed.0.len(),
            products: r.products.0.len(),
            tools: size.div_ceil(RESULTS).max(1),
            dropped: r.listed.1 - r.listed.0.len() + r.products.1 - r.products.0.len(),
            empty: r.is_empty(),
        }
    }
}

/// Asks the user something while a tool runs: through the MCP host (elicitation).
pub trait Ask: Send + Sync {
    /// Shows the user `text` about a page that needs them, in a tab ssoxy brought to the front;
    /// whether they agreed to answer it.
    fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
    /// Asks the user whether `host`'s pages may load with their session (`allow`), as `text`
    /// explains; `once` offers "Allow once". Only the user answers this: never an argument the
    /// agent passed. `None` when no answer came (the question was closed or ran out of time, or
    /// the MCP host failed), which is no "no".
    fn allow<'a>(
        &'a self,
        text: &'a str,
        once: bool,
    ) -> Pin<Box<dyn Future<Output = Option<Allow>> + Send + 'a>> {
        let _ = (text, once);
        Box::pin(async { Some(Allow::No) })
    }
    /// Whether the host has declined a question by itself, as a headless session does: nobody is
    /// there to wait for.
    fn nobody(&self) -> bool {
        false
    }
}

/// The user's answer to [`Ask::allow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allow {
    /// For this tool call.
    Once,
    /// Written into `allow` in the config file.
    Always,
    No,
}

/// Saves a host into `allow` in the config file: [`Web::saving_allow`].
pub type SaveAllow = Arc<dyn Fn(&str) -> Result<()> + Send + Sync>;

/// The config file's `limits`, once it has a host in `allow`: [`Web::reading_allow`].
pub type ReadAllow = Arc<dyn Fn(&str) -> Option<ssoxy_core::limits::Limits> + Send + Sync>;

/// Tells the MCP host that a wait goes on, and what for. The host's count goes up with each
/// call, across every wait of the request.
pub type Progress = Arc<dyn Fn(&str) + Send + Sync>;

tokio::task_local! {
    /// How the running tool call asks the user, when its MCP host can.
    pub static ASK: Arc<dyn Ask>;
    /// How it reports a wait, when its MCP host sent a progress token.
    pub static PROGRESS: Progress;
    /// What the running tool call's answer should tell the agent once: see [`note`].
    static NOTICES: std::cell::RefCell<Vec<String>>;
    /// What loaded the pages of the running tool call, for its answer's `via`: each tier, and
    /// whether ssoxy loaded it itself: with no session (ADR 0094, 0106), or by its quiet client.
    static TIERS: std::cell::RefCell<std::collections::BTreeSet<(Tier, bool)>>;
    /// Whether a page of the running load of [`Web::page`] loaded with no session, under the
    /// extension (ADR 0066): such a page is not kept.
    static ANONYMOUS: std::cell::Cell<bool>;
}

/// What one tool call of `ssoxy mcp` knows of its own time (ADR 0091): an MCP host gives a
/// call up after a minute or two, and the call answers first.
pub struct Call {
    /// When the call stops waiting for the user and answers. None when the host runs it as a
    /// task, and so waits as long as the user takes.
    answer_by: Option<tokio::time::Instant>,
    /// When a page still loading is given up, unless the call is a task by then.
    loads_by: Option<tokio::time::Instant>,
    /// Whether the call is a task by now: its host then waits for it as long as it takes.
    is_task: Box<dyn Fn() -> bool + Send + Sync>,
    /// What the user is waited on for now, the latest last.
    waiting: Mutex<Vec<Code>>,
}

impl Call {
    /// A call that answers within `limit` from now, whatever the user has done.
    pub fn answering_within(limit: Option<Duration>) -> Arc<Self> {
        use ssoxy_core::allow::{CALL_WITHIN, READ_WITHIN};
        let answer_by = limit.map(|d| tokio::time::Instant::now() + d);
        Arc::new(Self {
            answer_by,
            // A page that is loading gets longer than a wait for the user does.
            loads_by: answer_by.map(|at| at + (READ_WITHIN - CALL_WITHIN)),
            is_task: Box::new(|| false),
            waiting: Mutex::default(),
        })
    }

    /// A call that its first wait for the user turns into a task, as `is_task` then says: it
    /// waits for them as long as that takes. Until then its host gives it up as any other, so its
    /// page loads end in time.
    pub fn until_a_task(is_task: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            answer_by: None,
            loads_by: Some(tokio::time::Instant::now() + ssoxy_core::allow::READ_WITHIN),
            is_task: Box::new(is_task),
            waiting: Mutex::default(),
        })
    }

    /// The code of the wait for the user that runs now: a call cancelled then says what for.
    pub fn waiting_for(&self) -> Option<Code> {
        lock(&self.waiting).last().copied()
    }
}

tokio::task_local! {
    pub static CALL: Arc<Call>;
}

/// When the running call stops waiting for the user, if it has a limit: see [`Call`].
pub(crate) fn answer_by() -> Option<tokio::time::Instant> {
    CALL.try_with(|c| c.answer_by).ok().flatten()
}

/// When what the running call loads has to be in, unless it is a task by now: see [`in_time`].
pub(crate) fn loads_by() -> Option<tokio::time::Instant> {
    let call = CALL.try_with(Arc::clone).ok()?;
    call.loads_by.filter(|_| !(call.is_task)())
}

/// The running call waits for the user, until this drops.
pub(crate) struct Pending(Option<Arc<Call>>, Code);

impl Pending {
    pub(crate) fn new(code: Code) -> Self {
        let call = CALL.try_with(Arc::clone).ok();
        if let Some(call) = &call {
            lock(&call.waiting).push(code);
        }
        Self(call, code)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(call) = &self.0 {
            let mut waiting = lock(&call.waiting);
            if let Some(i) = waiting.iter().rposition(|c| *c == self.1) {
                waiting.remove(i);
            }
        }
    }
}

/// How many reads of a held tab a site may send back to its check before the check is the
/// answer: each read is a navigation on that site.
const READS: u32 = 3;

/// Whether a refused page was a sign-in wall (or a 401 or 403) in ssoxy's browser at a host
/// that may see the user's session, and whether their cookies went in before the last load.
#[derive(Clone, PartialEq, Eq)]
enum Walled {
    No,
    Seeded(bool),
    /// Their browser has no session for the host, in the words of the source that read it: the
    /// extension's name a parent domain to allow, which "sign in" alone loses.
    NoCookies(String),
    /// Reading or copying their cookies failed, for this reason: [`said`], so the lists a source
    /// puts under its cause (paths, addresses) stay out of the answer and the notification.
    CouldNot(String),
}

/// The domains of the cookies copied into ssoxy's browser and still there.
type Copied = Arc<Mutex<HashSet<String>>>;

/// Deletes the session copied into ssoxy's browser for `host`, so that no later picture counts it.
async fn forget_copy<B: Browse>(
    browser: &B,
    copied: &Mutex<HashSet<String>>,
    host: &str,
) -> Result<()> {
    browser.forget(host).await?;
    lock(copied).retain(|domain| !sent_to(domain, host));
    Ok(())
}

/// Deletes the session copied into ssoxy's browser for a host let in once, when the tool call that
/// let it in is cancelled before it does so itself.
struct ForgetOnDrop<B: Browse>(Option<(Arc<B>, Copied, String)>);

impl<B: Browse> Drop for ForgetOnDrop<B> {
    fn drop(&mut self) {
        if let Some((browser, copied, host)) = self.0.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                if let Err(e) = forget_copy(&*browser, &copied, &host).await {
                    ssoxy_core::eprintln!(
                        "ssoxy: could not delete the session copied for {host}: {e:#}"
                    );
                }
            });
        }
    }
}

/// The user just let a host load with their session: for this tool call alone (`once`), or for
/// the run, with the host in `allow`.
#[derive(Debug)]
struct Granted {
    host: String,
    once: bool,
}

impl std::fmt::Display for Granted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the user let {} load with their session", self.host)
    }
}

impl std::error::Error for Granted {}

/// Adds `text` to the running tool call's answer, as a note for the agent: a fallback it should
/// know about. A call that loads two pages of a site would say it twice: once is enough. Outside a
/// tool call, nowhere.
pub(crate) fn note(text: String) {
    let _ = NOTICES.try_with(|n| {
        let mut n = n.borrow_mut();
        if !n.contains(&text) {
            n.push(text);
        }
    });
}

/// Runs `call` as a tool call does, and gives what it [`note`]d with its result.
#[cfg(test)]
pub(crate) async fn noted<T>(call: impl Future<Output = T>) -> (T, Vec<String>) {
    let scoped = async {
        let got = call.await;
        (got, NOTICES.with(|n| std::mem::take(&mut *n.borrow_mut())))
    };
    NOTICES.scope(Default::default(), scoped).await
}

/// Runs `wait`, telling the MCP host every [`TICK`] from `first` on, when it asked to hear,
/// that the request still waits for `what`.
pub(crate) async fn reporting<T>(what: &str, first: Duration, wait: impl Future<Output = T>) -> T {
    reporting_unless(what, first, || false, wait).await
}

/// [`reporting`], with no word while `quiet()` holds.
async fn reporting_unless<T>(
    what: &str,
    first: Duration,
    quiet: impl Fn() -> bool,
    wait: impl Future<Output = T>,
) -> T {
    let Ok(progress) = PROGRESS.try_with(Arc::clone) else {
        return wait.await;
    };
    let ticks = async {
        tokio::time::sleep(first).await;
        loop {
            if !quiet() {
                progress(what);
            }
            tokio::time::sleep(TICK).await;
        }
    };
    tokio::select! {
        got = wait => got,
        () = ticks => unreachable!(),
    }
}

pub struct Web<B> {
    browser: Arc<B>,
    sites: Sites,
    /// The catalog's marks of pages that need the user.
    marks: Arc<Marks>,
    /// The catalog's blocks that hold who the user is or where they live.
    private: Arc<Private>,
    /// Hosts whose pages may load with the user's session: the config's `allow`, those the user
    /// added while this runs included, and, in the user's own browser, the catalog's too. In
    /// ssoxy's own browser a catalog entry's `session` hosts are not here: copying the user's
    /// cookies needs the host in `allow`, whatever an entry claims (ADR 0040).
    session: Mutex<Scope>,
    /// Writes a host the user always allows into the config file.
    save_allow: Option<SaveAllow>,
    /// Sees a host added to `allow` by other means while its card waits.
    read_allow: Option<ReadAllow>,
    /// Hosts the user said no to, this run: not asked again. The pictures' browser holds the
    /// same set.
    not_allowed: Arc<Mutex<HashSet<String>>>,
    /// The card that offers to add a host to `allow`, by host: its loads share it.
    offered: Mutex<HashMap<String, Offering>>,
    /// The question about allowing a host in the extension, by host, from the first load that
    /// asks it: a load meanwhile waits for its answer instead of asking again. An answer of yes
    /// leaves the map, so a later refusal asks anew; a no stays for the run.
    extension_asks: Mutex<HashMap<String, Asking>>,
    /// Hosts whose wait for the user ended with no answer, this run: not waited on again.
    extension_silent: Mutex<HashSet<String>>,
    /// When the user was last told that a host waits to be allowed in the extension.
    extension_told: Mutex<HashMap<String, tokio::time::Instant>>,
    /// Tabs left open for the user by a call that stopped waiting before they answered, by host
    /// (ADR 0091): the next call takes the tab up again.
    left_open: Mutex<HashMap<String, u64>>,
    /// What every ssoxy process shares about a host ([`pace`]): [`Web::paced_in`].
    pace_dir: Option<std::path::PathBuf>,
    /// `--ask never`: no wait for the user in a terminal or a notification (ADR 0049).
    ask_never: bool,
    /// The binary that reads a PDF's text ([`Web::with_pdf_reader`]). `None` reads no PDF.
    pdf_reader: Option<std::path::PathBuf>,
    /// Where the user's own cookies come from, to copy into ssoxy's browser.
    cookies: Option<Arc<dyn CookieSource>>,
    /// Whether somebody is there to answer a page in the user's browser that needs them: at a
    /// terminal, or at a desktop that shows dialogs. Without one, and when no MCP host can ask,
    /// a call that meets such a page stops at once as `needs_user`.
    attended: bool,
    /// Whether a site the user hasn't allowed is never read with no session
    /// ([`Web::only_as_configured`]).
    as_configured: bool,
    /// Whether ssoxy's own browser loads this machine's pages without `allow`
    /// ([`Web::loading_this_machine`]).
    this_machine: bool,
    /// Sites the user was told about this run.
    told: Mutex<HashSet<String>>,
    /// Pages read lately.
    pages: Mutex<Kept<Arc<Rendered>>>,
    /// The pages being loaded, each with what its load will end in, for calls that need it too.
    loading: Mutex<HashMap<PageKey, Sharing>>,
    /// What each site results page read lately held, keyed as `pages`, so `search_site` can number
    /// a later page's results without the pages before it.
    counted: Mutex<Kept<Counts>>,
    /// Each site's search URL template, from its OpenSearch description, by host.
    searches: Mutex<HashMap<String, String>>,
    /// The config's `method`, as the answers say how pages were loaded.
    method: &'static str,
    /// How long a bot check gets to pass by itself in the user's browser: see
    /// [`PASS_BY_ITSELF`].
    grace: Duration,
    /// What a point of each program is worth in the prices' currency, from the config's
    /// `points-value`: how a points offer counts in a cashback-aware price.
    points_value: BTreeMap<String, f64>,
    /// [`Web::with_limits`].
    limits: ssoxy_core::limits::Limits,
    /// Under the user's browser, the tools over ssoxy's own, for the one tool that can't use theirs:
    /// `screenshot` (ADR 0069).
    pictures: Option<Arc<Web<B>>>,
    /// Set on those tools: they stand in for the user's browser, where `fetch` reads pages.
    for_user: bool,
    /// The domains of the cookies this run copied into ssoxy's browser.
    copied: Copied,
}

/// How a tool's pages were loaded, on every answer: so an agent can say which browser read them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Loaded {
    /// What loaded the pages of this call, as they were loaded: `quiet` for an HTTP request with
    /// Chrome's fingerprint that held the content (under `extension`, a page loaded with no session:
    /// of a site the user hasn't allowed there, or while their browser can't be asked; `web.quiet`
    /// turns it off), `browser` for a browser that rendered the page. Both when a page came back
    /// from the quiet tier without its content and a browser loaded it again. Nothing when every
    /// page came from the cache of an earlier call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<Tier>,
    /// The config's `method`, where the session comes from: `extension` loads pages in the user's
    /// running browser, unless `render` is set, and `cookies` and `capture` in ssoxy's own browser,
    /// started without a window on a temporary profile, as `render` does for `extension`.
    pub method: String,
    /// Whose browser loaded the pages: the `user`'s own, or one `ssoxy` started.
    pub started_by: StartedBy,
    /// The browser that loaded them, by its id (`chrome`, `edge`, `brave`), as `--browser` takes
    /// it, when ssoxy knows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
}

/// Who started the browser that loads a call's pages: see [`Loaded::started_by`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StartedBy {
    /// The user: their own running browser, which the extension drives.
    User,
    /// ssoxy: a browser of its own, headless, on a throwaway profile.
    #[default]
    Ssoxy,
}

impl From<Via> for StartedBy {
    fn from(via: Via) -> StartedBy {
        match via {
            Via::User => StartedBy::User,
            Via::Own => StartedBy::Ssoxy,
        }
    }
}

/// A site left out of a call, and why, as any failure is told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Skipped {
    /// The site's id.
    pub site: String,
    pub error: Failure,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.site, self.error)
    }
}

/// What every answer says about itself: its Markdown for a person, the warnings that go with it,
/// and whether it failed as a whole. The command line and the MCP server print the same JSON.
pub trait Answer: Serialize {
    fn markdown(&self) -> String;
    /// Something to know about this run, said once.
    fn warnings(&self) -> &[String];
    /// Nothing was answered, not even with nothing found: `isError`, and exit code 1.
    fn failed(&self) -> bool {
        false
    }
    /// Answered, but not all of what was asked: a store or site that failed, or was left out.
    /// The command exits 1, and its envelope has `ok: false` with the `data`.
    fn partial(&self) -> bool {
        false
    }
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Searched {
    /// The engine that answered.
    pub engine: String,
    /// The results page, to open in a browser.
    pub url: String,
    pub results: Vec<Hit>,
    /// How many results the page lists: at least as many as `results` shows.
    pub results_total: usize,
    /// Default engines left out, and why: for want of the user's browser, or for a while after a
    /// bot check on one reached the user. An engine that failed is no entry here: the call fails,
    /// and says so (it never goes on to another).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// ssoxy can't turn this engine's results pages (its definition has no `paging`), so a
    /// `page` past the first lists nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub one_page: bool,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Fetched {
    /// Where the page ended up, after redirects.
    pub url: String,
    pub title: String,
    /// This part of the page as Markdown. JSON and plain text come as their body instead, and an
    /// address that acts on each request may be requested twice.
    pub content: String,
    /// The character where this part starts.
    pub start_index: usize,
    /// Pass this as `start_index` for the next part; absent at the end of the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start_index: Option<usize>,
    /// The whole page's length in characters.
    pub total_length: usize,
    /// The first products the page describes, in schema.org or, on a store's product page, as
    /// its site definition reads them: price, rating, seller. In the first part only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<Product>,
    /// How many products the page describes: at least as many as `products` lists. Absent with
    /// no `products`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub products_total: Option<usize>,
    /// The product's price on each of the days the page keeps, summed up, on a product page of
    /// a site whose definition reads it. In the first part only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_history: Option<items::PriceHistory>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct SiteSearched {
    /// The site searched.
    pub site: String,
    /// The site's results page these come from, which `fetch` reads in full.
    pub url: String,
    /// The number of the first result listed, counting from 1 across the site's results pages.
    pub results_first: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<Hit>,
    /// How many results the site lists up to the end of the results page `url`, of those
    /// ssoxy keeps (see `dropped`).
    pub results_total: usize,
    /// The number of the first product listed, as `results_first` is of the results.
    pub products_first: usize,
    /// Products, when the site is a store that describes them in schema.org.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<Product>,
    /// How many products the site lists, up to the end of the results page `url`.
    pub products_total: usize,
    /// Whether the site may list more than these totals, on its next results page: ssoxy can
    /// turn its pages, and this one listed some.
    pub more: bool,
    /// ssoxy can't turn this site's results pages (its definition has no `paging`, its search
    /// template no `{startPage}`): the totals are its first page's, not the site's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub one_page: bool,
    /// The asked `page` lies past the end of what the site shows; false when it shows nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub past_end: bool,
    /// Results and products the site's pages listed past the 100 of each page ssoxy keeps:
    /// no `page` lists them.
    #[serde(skip_serializing_if = "is_zero")]
    pub dropped: usize,
    /// The results page as Markdown, when the site lists its results in no structured form.
    /// Up to 5,000 characters: `next_start_index` says when there is more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// The whole page's length in characters, with `content`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_length: Option<usize>,
    /// `content` stops before the page's end: `fetch` the `url` with this as `start_index` to
    /// read on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start_index: Option<usize>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Shopped {
    /// Every store's products. Sorted by price, those whose title holds every word of the query
    /// come first, then the rest, then `related` ones, each group cheapest first.
    pub products: Vec<Product>,
    /// What each store answered.
    pub stores: Vec<StoreAnswer>,
    /// Default stores left out, and why; with `cashback`, also the cashback site when a lookup
    /// there failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct StoreAnswer {
    pub store: String,
    /// The results page searched.
    pub url: String,
    /// How many of its products match the query: none when it found nothing and shows
    /// `related` products instead.
    pub products_total: usize,
    /// The store's results page listed more than `per_source`: these are its first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The store's results pages read: ssoxy reads only its first, so the store may list more
    /// than `products_total` even under `per_source`.
    pub pages_read: u32,
    /// Why the store gave no answer, and what to do about it; its message is "the same as"
    /// another store when that one's is the same. A store that found nothing has none: that is
    /// its answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Cashback {
    /// The store as the comparison site names it.
    pub store: String,
    /// The comparison site's page, which links to each program.
    pub url: String,
    /// Best first within each kind.
    pub offers: Vec<Offer>,
    /// With `history`: why the offers have no `last_30d`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Each source's own order, taking turns between sources.
    #[default]
    Relevance,
    /// Cheapest first, those without a price last. A product search then lists titles that lack
    /// a word of the query after the others, and `related` products after those.
    Price,
}

impl Shopped {
    /// No store answered, not even with nothing found: the answer is still each store's, as an
    /// error.
    pub fn failed(&self) -> bool {
        self.products.is_empty() && self.stores.iter().all(|s| s.error.is_some())
    }

    /// A store failed or was left out: the products are of the others.
    pub fn partial(&self) -> bool {
        !self.skipped.is_empty() || self.stores.iter().any(|s| s.error.is_some())
    }

    /// The products at `detail`.
    pub fn at(mut self, detail: items::Detail) -> Self {
        if detail == items::Detail::Brief {
            self.products.iter_mut().for_each(Product::brief);
        }
        self
    }
}

/// Closes a tab held for the user when dropped: when the wait ends, and when the tool call is
/// cancelled mid-wait.
struct Release<'a, B: Browse>(&'a B, u64);

impl<B: Browse> Drop for Release<'_, B> {
    fn drop(&mut self) {
        self.0.release(self.1);
    }
}

impl<B: Browse> Web<B> {
    /// The tools over `browser`, reading `sites`. `allow` is the hosts whose pages may load with
    /// the user's session; in the user's own browser, the catalog's hosts may too.
    pub fn new(browser: Arc<B>, sites: Sites, allow: &[String]) -> Self {
        let browser_via = browser.via();
        let session = match browser_via {
            // Copies the user's cookies into ssoxy's browser: the user's list alone says whose.
            Via::Own => Scope::new(allow.iter().cloned()),
            // Loads in the user's browser, behind the extension's own permission for the site
            // (ADR 0040, "Accepted"): the catalog's hosts only say where a tab may roam.
            Via::User => Scope::new(sites.hosts().chain(allow.iter().cloned())),
        };
        let mut marks = sites.marks().clone();
        marks.user_only = Scope::new(sites.user_only_hosts());
        Web {
            browser,
            marks: Arc::new(marks),
            private: Arc::new(sites.private()),
            sites,
            session: Mutex::new(session),
            save_allow: None,
            read_allow: None,
            not_allowed: Default::default(),
            offered: Mutex::default(),
            extension_asks: Mutex::default(),
            extension_silent: Mutex::default(),
            extension_told: Mutex::default(),
            left_open: Mutex::default(),
            pace_dir: None,
            ask_never: false,
            cookies: None,
            attended: false,
            as_configured: false,
            pdf_reader: None,
            this_machine: false,
            told: Mutex::default(),
            // A page past its ten minutes loads again, even one read a moment ago: it may
            // have changed. Counts of the pages before the asked one keep its numbers steady.
            pages: Mutex::new(Kept::new(CACHED, false)),
            loading: Mutex::default(),
            counted: Mutex::new(Kept::new(COUNTED, true)),
            searches: Mutex::default(),
            method: match browser_via {
                Via::User => "extension",
                Via::Own => "cookies",
            },
            grace: PASS_BY_ITSELF,
            points_value: BTreeMap::new(),
            limits: Default::default(),
            pictures: None,
            for_user: false,
            copied: Default::default(),
        }
    }

    /// Takes the pictures of `screenshot` with `own`, the tools over ssoxy's own browser, when this
    /// loads pages in the user's browser, which gives no picture without the `debugger` permission
    /// that the extension never asks for.
    pub fn with_pictures(mut self, mut own: Web<B>) -> Self {
        // A no to `request_access` here is a no on a picture's card too.
        own.not_allowed = self.not_allowed.clone();
        own.for_user = true;
        self.pictures = Some(Arc::new(own));
        self
    }

    /// The folder in which every ssoxy process of this user shares what it knows of a host (ADR
    /// 0109): a site's `pace`, and the bot checks that reached the user. Without one, neither
    /// holds past this process.
    pub fn paced_in(mut self, dir: std::path::PathBuf) -> Self {
        self.pace_dir = Some(dir);
        self
    }

    /// The `ssoxy` binary a PDF's text is read by, as `ssoxy pdf-text` (ADR 0098).
    pub fn with_pdf_reader(mut self, exe: std::path::PathBuf) -> Self {
        self.pdf_reader = Some(exe);
        self
    }

    /// Holds page loads and actions to the config's `limits` (ADR 0092).
    pub fn with_limits(mut self, limits: ssoxy_core::limits::Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Says what a point of each program is worth, by the program's name as the cashback site
    /// writes it: the config's `points-value`.
    pub fn with_points_value(mut self, points_value: BTreeMap<String, f64>) -> Self {
        self.points_value = points_value;
        self
    }

    /// Gives a bot check in the user's browser `grace` to pass by itself before the user is
    /// asked about it.
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Names the config's `method` in the answers: `capture` loads in ssoxy's own browser, as
    /// `cookies` does.
    pub fn with_method(mut self, method: &'static str) -> Self {
        self.method = method;
        self
    }

    /// `f` with how the page was loaded, unless it has that already: what came of a page that
    /// loaded fails too, as a server error or a blank page does.
    async fn loaded_failure(&self, f: Failure) -> Failure {
        match f.via {
            Some(_) => f,
            None => Failure {
                via: Some(Box::new(self.loaded().await)),
                ..f
            },
        }
    }

    /// How this run loads pages, for each answer.
    async fn loaded(&self) -> Loaded {
        let pages = TIERS.try_with(|t| t.borrow().clone()).unwrap_or_default();
        let mut tiers: Vec<Tier> = pages.iter().map(|(tier, _)| *tier).collect();
        tiers.dedup();
        Loaded {
            tiers,
            method: self.method.to_owned(),
            // Under the extension, ssoxy only when it loaded every page a browser did: with one in
            // the user's, their session may be in the answer.
            started_by: match pages.iter().any(|(_, own)| *own)
                && !pages.contains(&(Tier::Browser, false))
            {
                true => StartedBy::Ssoxy,
                false => self.browser.via().into(),
            },
            browser: self.browser.browser().await,
        }
    }

    /// Copies the user's cookies from `source`, the config's method, into ssoxy's own browser,
    /// for the hosts that may see their session.
    pub fn with_cookies(mut self, source: Arc<dyn CookieSource>) -> Self {
        self.cookies = Some(source);
        self
    }

    /// Lets the user answer "Always" when asked whether a host may load with their session: `save`
    /// writes it into the config file. Without it, they can allow it only once.
    pub fn saving_allow(mut self, save: SaveAllow) -> Self {
        self.save_allow = Some(save);
        self
    }

    /// Lets the wait for a click on the **Allow** card end once `read` finds the host in `allow`.
    pub fn reading_allow(mut self, read: ReadAllow) -> Self {
        self.read_allow = Some(read);
        self
    }

    /// Says whether somebody is there to answer a captcha, sign-in or consent page that the
    /// user's own browser showed: ssoxy brings its tab to the front, tells them which site and
    /// what to do, and waits (ADR 0038). Without one, and when no MCP host asks them first, the
    /// call stops at once as `needs_user`, naming the site. It never looks for another way.
    pub fn attended(mut self, attended: bool) -> Self {
        self.attended = attended;
        self
    }

    /// For tests, whose pages are on this machine: ssoxy's own browser loads them without `allow`,
    /// which would give them the session too.
    #[doc(hidden)]
    pub fn loading_this_machine(mut self) -> Self {
        self.this_machine = true;
        self
    }

    /// Loads pages the configured way only: a site the user hasn't allowed is never read with no
    /// session (ADR 0094), as `catalog check`, which tests that way, needs.
    pub fn only_as_configured(mut self) -> Self {
        self.as_configured = true;
        self
    }

    /// `--ask never`: a site the extension isn't allowed on fails at once, even at a terminal or
    /// where notifications show, unless the MCP host asks. A terminal is not a person who agreed
    /// to be asked (ADR 0049).
    pub fn ask_never(mut self, never: bool) -> Self {
        self.ask_never = never;
        self
    }

    /// What this answer tells the agent once: the notes made in this tool call. Taken.
    pub(crate) fn warnings(&self) -> Vec<String> {
        NOTICES
            .try_with(|n| std::mem::take(&mut *n.borrow_mut()))
            .unwrap_or_default()
    }

    /// Runs `call` as a tool call of its own: the notes made while it runs go to its answer
    /// only. When it fails, they go with its error, as the `warnings` of its answer: a fallback
    /// profile explains a sign-in wall better than the advice to sign in.
    ///
    /// `call` is boxed before the future exists: an `async fn` kept it in each tool's future
    /// several times over, and Windows test threads (2 MiB) overflowed.
    fn in_call<T>(&self, call: impl Future<Output = Result<T>>) -> impl Future<Output = Result<T>> {
        // TODO: measure again whether the box is needed once an async fn no longer keeps its
        // argument twice (https://github.com/rust-lang/rust/issues/62958).
        let call = Box::pin(call);
        let call = async {
            call.await.map_err(|e| match self.warnings() {
                notes if notes.is_empty() => e,
                warnings => Failure::with_warnings(&e, warnings),
            })
        };
        TIERS.scope(Default::default(), NOTICES.scope(Default::default(), call))
    }

    /// The sites this server reads.
    pub fn sites(&self) -> &Sites {
        &self.sites
    }

    /// Whether pages load in ssoxy's own browser, as with `render`.
    pub(crate) fn own_browser(&self) -> bool {
        self.browser.via() == Via::Own
    }

    /// Searches with `engine`, or with the first default engine that can load now. An engine that
    /// fails fails the call: ssoxy never goes on to another on its own (ADR 0038).
    pub async fn search(&self, query: &str, engine: Option<&str>, page: u32) -> Result<Searched> {
        self.in_call(async {
            match boxed(|| self.search_once(query, engine, page, true)).await {
                // A check rested the engine while its load waited for a turn: pick again. Once,
                // and that try gives way to nothing, so no site definition can make this spin.
                Err(e) if e.is::<pace::Rested>() => {
                    boxed(|| self.search_once(query, engine, page, false)).await
                }
                got => got,
            }
        })
        .await
    }

    /// One engine's try at [`Web::search`].
    async fn search_once(
        &self,
        query: &str,
        engine: Option<&str>,
        page: u32,
        may_give_way: bool,
    ) -> Result<Searched> {
        given(query)?;
        let named = engine.map(|e| vec![e.to_owned()]);
        let (engines, skipped) = self.chosen(Kind::Search, named.as_deref()).await?;
        let Some(e) = engines.first() else {
            let none = "no search engine is defined";
            return Err(self
                .none_chosen(&skipped, none, "no engine can be searched now")
                .into());
        };
        if page > 1 && e.paging.is_none() {
            return Ok(Searched {
                engine: e.id.clone(),
                url: e.url(query, 1)?.into(),
                results: Vec::new(),
                results_total: 0,
                skipped,
                one_page: true,
                via: self.loaded().await,
                warnings: self.warnings(),
            });
        }
        let url = e.url(query, page)?;
        let others: Vec<String> = (self.sites.of(Kind::Search))
            .filter(|s| s.id != e.id)
            .map(|s| format!("`{}`", s.id))
            .collect();
        let others = others.join(", ");
        // With an engine to go to, a check met while this one's load waits for its turn sends
        // the search there (ADR 0109). Never from one holding a tab left for the user, which
        // calling again takes up.
        let give_way = may_give_way
            && named.is_none()
            && (e.host()).is_some_and(|h| !lock(&self.left_open).contains_key(&h))
            && engines.iter().skip(1).any(|s| self.rests(s).is_none());
        let load = Load {
            give_way,
            ..e.load()
        };
        match self.read_as(e, &url, query, load).await {
            Ok((items, ..)) => {
                let host = url.host_str().unwrap_or_default();
                if let Some(left) = self.resting(host).filter(|_| !others.is_empty()) {
                    note(format!(
                        "{host} showed the user a bot check lately: prefer another engine \
                         (`engine`: {others}) for the next {} minutes.",
                        left.as_secs().div_ceil(60)
                    ));
                }
                let (hits, total) = items::hits(items);
                Ok(Searched {
                    engine: e.id.clone(),
                    url: url.into(),
                    results: hits[..hits.len().min(RESULTS)].to_vec(),
                    results_total: total,
                    skipped,
                    one_page: false,
                    via: self.loaded().await,
                    warnings: self.warnings(),
                })
            }
            Err(err) if err.is::<pace::Rested>() => Err(err),
            Err(err) => {
                let mut f = Failure::of(&err);
                // The agent's to choose, once the user has had their say: ssoxy tries none.
                if !others.is_empty() {
                    let agent = f.agent.take().map(|a| a + " ").unwrap_or_default();
                    f.agent = Some(format!("{agent}Other engines (`engine`): {others}."));
                }
                Err(f.into())
            }
        }
    }

    /// The host of `s` and how much longer it rests, when a search that names no engine leaves it
    /// alone: not one with a tab left for the user, which calling again takes up.
    fn rests(&self, s: &Site) -> Option<(String, Duration)> {
        let host = s.host()?;
        let held = lock(&self.left_open).contains_key(&host);
        let left = self.resting(&host).filter(|_| !held)?;
        Some((host, left))
    }

    /// The sites of `kind` called `named`, or, with none named, its default sites less those
    /// that need the user's browser when it cannot be used; and those left out, with why.
    async fn chosen(
        &self,
        kind: Kind,
        named: Option<&[String]>,
    ) -> Result<(Vec<&Site>, Vec<Skipped>)> {
        if let Some(ids) = named.filter(|ids| !ids.is_empty()) {
            let sites: Result<Vec<_>> = ids.iter().map(|id| self.sites.get(kind, id)).collect();
            let sites = sites.map_err(|e| Failure::new(Code::InvalidInput, format!("{e:#}")))?;
            return Ok((sites, Vec::new()));
        }
        let (mut sites, mut skipped) = (Vec::new(), Vec::new());
        let why_not = self.no_user_browser().await;
        for s in self.sites.of(kind).filter(|s| s.default) {
            match why_not.as_ref().filter(|_| s.browser == Backend::User) {
                Some(why) => skipped.push(Skipped {
                    site: s.id.clone(),
                    error: Failure::new(
                        self.no_user_browser_code(),
                        format!("{} loads only in the user's browser. {why}", s.id),
                    )
                    .agent("Ask the user (see `user`), or name another site.")
                    .user(why.clone()),
                }),
                None => sites.push(s),
            }
        }
        // A search that names no engine leaves one alone for a while after its bot check reached
        // the user, while another can be searched (ADR 0109).
        if kind == Kind::Search && sites.iter().any(|s| self.rests(s).is_none()) {
            sites.retain(|s| {
                let Some((host, left)) = self.rests(s) else {
                    return true;
                };
                let why = format!(
                    "{host} showed the user a bot check lately, so searches that name no \
                     engine leave it out for {} more minutes.",
                    left.as_secs().div_ceil(60)
                );
                let error = Failure {
                    retry_after_s: u32::try_from(left.as_secs()).ok(),
                    ..Failure::new(Code::RateLimited, why)
                        .host(host)
                        .agent(format!(
                            "Use these results. `engine: \"{}\"` searches it anyway, which may \
                             bring the check back.",
                            s.id
                        ))
                };
                skipped.push(Skipped {
                    site: s.id.clone(),
                    error,
                });
                false
            });
        }
        Ok((sites, skipped))
    }

    /// How much longer `host` rests after a bot check on it reached the user ([`pace::resting`]).
    fn resting(&self, host: &str) -> Option<Duration> {
        pace::resting(self.pace_dir.as_deref()?, host)
    }

    /// The failure of a call that has no site to read: why each was left out, with the code they
    /// share, or `none` when no site is defined. `now` heads the list.
    fn none_chosen(&self, skipped: &[Skipped], none: &str, now: &str) -> Failure {
        let Some(first) = skipped.first() else {
            return Failure::new(Code::Other, none);
        };
        let code = match skipped.iter().all(|s| s.error.code == first.error.code) {
            true => first.error.code,
            false => Code::Other,
        };
        let lines: Vec<String> = (skipped.iter())
            .map(|s| format!("{}: {}", s.site, s.error.message))
            .collect();
        let mut f = Failure::new(code, format!("{now}:\n{}", lines.join("\n")));
        f.agent = first.error.agent.clone();
        f.user = first.error.user.clone();
        f
    }

    /// Why pages can't load in the user's browser now, if they can't.
    async fn no_user_browser(&self) -> Option<String> {
        match self.browser.via() {
            Via::Own => Some("ssoxy's config has its own browser load pages.".into()),
            Via::User => self.browser.unreachable().await,
        }
    }

    /// The code of a failure for want of the user's browser: [`Web::no_user_browser`]'s.
    fn no_user_browser_code(&self) -> Code {
        match self.browser.via() {
            Via::Own => Code::ExtensionRequired,
            Via::User => Code::ExtensionNotConnected,
        }
    }

    /// Writes `host` into `allow` and lets this run use it, for `request_access` (ADR 0093).
    pub(crate) async fn allow_for_good(&self, host: &str) -> Result<()> {
        let save = (self.save_allow.clone()).context("ssoxy can't write its config file here")?;
        let owned = host.to_owned();
        // The config file and its lock: off the async threads.
        tokio::task::spawn_blocking(move || save(&owned)).await??;
        self.grant(host);
        Ok(())
    }

    /// Whether the user said no to `host` in this run: nothing asks them about it again.
    pub(crate) fn declined(&self, host: &str) -> bool {
        lock(&self.not_allowed).contains(host)
    }

    /// The user said no to `hosts`, for the rest of this run.
    pub(crate) fn decline(&self, hosts: &[String]) {
        lock(&self.not_allowed).extend(hosts.iter().cloned());
    }

    /// Adds `host` to the hosts that load with the user's session, for the rest of this run.
    fn grant(&self, host: &str) {
        let mut session = lock(&self.session);
        let patterns = session.patterns().iter().cloned();
        *session = Scope::new(patterns.chain([host.to_owned()]));
    }

    /// Loads `url` for `site` and reads its results, its page fields, where it ended up, and
    /// whether the results come from the page's own request ([`Site::style_for`]); a page that
    /// turned the browser away is an error that says so.
    async fn read(
        &self,
        site: &Site,
        url: &Url,
        query: &str,
    ) -> Result<(Vec<Item>, Item, Url, bool)> {
        self.read_as(site, url, query, site.load()).await
    }

    /// [`Web::read`], loading as `load` says.
    async fn read_as(
        &self,
        site: &Site,
        url: &Url,
        query: &str,
        load: Load,
    ) -> Result<(Vec<Item>, Item, Url, bool)> {
        let (got, page) = self
            .visit(url, load, site.browser, |p| {
                match site.read_page(p, query) {
                    Ok(got) => {
                        let found = !got.items.is_empty();
                        (got, Ok(found))
                    }
                    Err(why) => (Default::default(), Err(crate::page::unread(p, why))),
                }
            })
            .await?;
        // A site that failed to serve the page shows no results: that failure is the answer.
        if got.items.is_empty()
            && let Some(f) = server_error(&page, url)
        {
            return Err(self.loaded_failure(f).await.into());
        }
        // The page's own request is the full list; its HTML often holds a few results only.
        if let Some(req) = &site.page_request
            && !got.requested
        {
            let instead = "so ssoxy read the page's HTML, which may hold only some of the results";
            note((got.problem).unwrap_or_else(|| self.no_request(&req.path, url, &page, instead)));
        }
        Ok((got.items, got.about, page.url, got.requested))
    }

    /// Why a browser returned none of the page's own request to `path`, as a note that says what
    /// stands `instead`: it was not asked or did not answer (an older extension, or ssoxy's own
    /// browser or quiet client, which don't read it).
    fn no_request(&self, path: &str, given: &Url, page: &Page, instead: &str) -> String {
        let own = page.anonymous || page.tier == Tier::Quiet || self.browser.via() == Via::Own;
        let why = if own {
            "ssoxy's own browser doesn't read it"
        } else if [given.host_str(), Some(page.host())]
            .iter()
            .flatten()
            .any(|h| self.limits.path_scoped(h))
        {
            // The requested host's limit drops the step, and a redirect may end on another host.
            "`limits` keeps this host to its `paths`"
        } else {
            "the ssoxy extension in the browser is too old for that step: update it"
        };
        format!("the browser did not return the page's own request to `{path}` ({why}), {instead}")
    }

    /// The variants a store's product page got from its own script request (ADR 0110), in place
    /// of `own`, the products the page describes; or `own`, with a note saying why. `asked` is
    /// the path the load of `given` was asked to record.
    fn variants(
        &self,
        site: &Site,
        (given, asked): (&Url, Option<&str>),
        page: &Page,
        own: (Vec<Product>, usize),
    ) -> (Vec<Product>, usize) {
        let Some(req) = site.capture() else {
            return own;
        };
        let instead = "so `products` lists only what the page itself describes";
        // The address asked for was no product page, and led to one: its answer wasn't recorded.
        if asked != Some(req.path.as_str()) {
            note(format!(
                "the address redirected here, {instead}: fetch {} to list its variants",
                page.url
            ));
            return own;
        }
        let why = match site.variants(req, page, instead) {
            Ok(Some(found)) => match items::products(found, &site.id, site.style_of(false)) {
                found if found.0.iter().any(|p| p.price.is_some()) => return found,
                // No product of the page's own to keep: variants without a price beat nothing.
                found if own.0.is_empty() && !found.0.is_empty() => {
                    note(format!(
                        "`{}` answered with no price for any variant, so `products` lists them \
                         without one",
                        req.path
                    ));
                    return found;
                }
                _ => format!("`{}` answered with no priced variant, {instead}", req.path),
            },
            Ok(None) => self.no_request(&req.path, given, page, instead),
            Err(why) => why,
        };
        note(why);
        own
    }

    /// Loads `url` in the browser the config picked and reads it with `read`, which also says
    /// whether the page has what was asked for. Nothing else is tried: a page that browser can't
    /// load fails, saying why (ADR 0025). In ssoxy's own browser, a sign-in wall at a host that
    /// may see the user's session gets their cookies copied in, for one more load. A page in the user's browser that needs them waits for them: see [`Web::answered`].
    async fn visit<T>(
        &self,
        given: &Url,
        load: Load,
        backend: Backend,
        read: impl Fn(&Page) -> (T, Result<bool, Refusal>),
    ) -> Result<(T, Page)> {
        self.visit_on(given, load, backend, read, None).await
    }

    /// [`Web::visit`], with the user's session on the hosts `own` allows, in place of the
    /// catalog's, as [`Web::visit_as`] has it: what an action reads its list with. It follows a
    /// redirect to another site, and says how the page loaded when it fails, as any page does.
    pub(crate) async fn visit_on<T>(
        &self,
        given: &Url,
        load: Load,
        mut backend: Backend,
        read: impl Fn(&Page) -> (T, Result<bool, Refusal>),
        own: Option<Scope>,
    ) -> Result<(T, Page)> {
        let mut load = load;
        let mut granted = None;
        // A host let in once keeps no session in ssoxy's browser past this call, even one
        // cancelled midway.
        let mut once = ForgetOnDrop(None);
        let mut at = given.clone();
        let mut trail = vec![given.clone()];
        // Each hop is a page of its own with its own wait for a bot check: this keeps six of
        // them from taking six times as long. Checked when a hop escapes, so a chain may end
        // up to a page's wait past it.
        let mut deadline = tokio::time::Instant::now() + ANSWER_WITHIN;
        let got = loop {
            let host = granted.as_ref().map(|g: &Granted| g.host.as_str());
            let got = boxed(|| self.visit_as(&at, load.clone(), backend, &read, own.clone(), host));
            // Only the first load gives way: a redirect hop or a reload is this call's own.
            load.give_way = false;
            let got = in_time(at.as_str(), Duration::ZERO, got).await;
            // The user's browser went on to another site: its target loads as a page of its own,
            // which needs the user's permission of its own (ADR 0030).
            let went = (got.as_ref().err())
                .and_then(|e| Some((e.downcast_ref::<Escaped>()?.to.clone(), e)))
                .map(|(to, e)| {
                    (
                        to,
                        e.downcast_ref::<Waited>().map_or(Duration::ZERO, |w| w.0),
                    )
                });
            if let Some((to, waited)) = went {
                // `given` and the hops so far: past `MAX_HOPS` of them, it is a loop when the
                // browser is sent to a page it has already been to.
                if trail.len() > MAX_HOPS {
                    let why = if trail.contains(&to) {
                        Hops::Loop
                    } else {
                        Hops::Many
                    };
                    break Err(hops_stopped(given, &to, why).into());
                }
                // The time the user took to allow a site is theirs, not the chain's.
                deadline += waited;
                if tokio::time::Instant::now() >= deadline {
                    break Err(hops_stopped(given, &to, Hops::Slow).into());
                }
                trail.push(to.clone());
                // Its own site's browser, not the first page's.
                backend = self.sites.backend(&to);
                at = to;
                // Where a redirect went is no address a site's definition built: looked at
                // before its tab, as a caller's is (ADR 0096).
                load.vetted = false;
                continue;
            }
            match got {
                Err(e) if granted.is_none() && e.is::<Granted>() => {
                    granted = e.downcast::<Granted>().ok();
                    if let Some(g) = granted.as_ref().filter(|g| g.once)
                        && self.browser.via() == Via::Own
                    {
                        once.0 = Some((self.browser.clone(), self.copied.clone(), g.host.clone()));
                    }
                }
                got => break got,
            }
        };
        // The call fails rather than leave the session there.
        if let Some((_, _, host)) = &once.0 {
            let forgot = forget_copy(&*self.browser, &self.copied, host).await;
            forgot.with_context(|| {
                format!("ssoxy could not delete the session it copied for {host}")
            })?;
            once.0 = None;
        }
        // A failure of a load says how the page was loaded, as a result does.
        match got {
            // For `search`, which picks another engine: no failure of this call.
            Err(e) if e.is::<pace::Rested>() => Err(e),
            Err(e) => Err(self.loaded_failure(Failure::of(&e)).await.into()),
            got => got,
        }
    }

    /// [`Web::visit`], with the user's session on the hosts `own` allows, in place of the
    /// catalog's: an action reads its list on its own origins with it (ADR 0019). Without
    /// `own`, `once` also loads with the user's session for this call. A [`Granted`] error when
    /// the user just let the host load with their session.
    pub(crate) async fn visit_as<T>(
        &self,
        given: &Url,
        load: Load,
        backend: Backend,
        read: &impl Fn(&Page) -> (T, Result<bool, Refusal>),
        own: Option<Scope>,
        once: Option<&str>,
    ) -> Result<(T, Page)> {
        // Every page any tool loads comes through here: a site definition's, a search
        // template's, a link an agent passes.
        if !matches!(given.scheme(), "http" | "https") {
            let f = Failure::new(
                Code::InvalidInput,
                format!("ssoxy web loads only http and https pages, not {given}"),
            )
            .agent("Pass an http or https URL.");
            return Err(f.into());
        }
        // A catalog site's own redirect (Google's `/goto`) could take the user's cookies to any
        // host: straight to its target when the site's rules read it, else without the session.
        let mut url = given.clone();
        for _ in 0..4 {
            match self.sites.redirect(&url) {
                Some(Some(target)) => url = target,
                _ => break,
            }
        }
        // Still a redirect after that: never followed with the session.
        let redirect = self.sites.redirect(&url).is_some();
        let unwrapped = url.host_str() != given.host_str();
        let url = &url;
        let host = url.host_str().unwrap_or_default();
        // The target is its own site: it loads as a direct link to it would.
        let backend = match unwrapped {
            true => self.sites.backend(url),
            false => backend,
        };
        // A host outside `allow` never gets the user's session copied into ssoxy's browser, whose
        // tab for it has a browser context of its own, without their cookies, a catalog host
        // included. Under the extension it loads in the user's browser like any page, if they
        // allowed it there (ADR 0030), in a tab that stays on its own site. Nor does a catalog
        // host's page outside its `session_paths` get a copy. An action's own origins (`own`) get
        // the session on any path: they are scoped by the action, not by its site's search pages.
        let acting = own.is_some();
        let session_path = acting || self.sites.session_path(url);
        let scope = own.unwrap_or_else(|| {
            let session = lock(&self.session).clone();
            match once {
                Some(host) => Scope::new(session.patterns().iter().cloned().chain([host.into()])),
                None => session,
            }
        });
        let permitted = scope.allows(host);
        let isolated = redirect || !permitted || !session_path;
        let via = self.browser.via();
        // A page load is a `GET`. In the user's browser it goes as the browser is signed in; in
        // ssoxy's, an isolated page takes no session to hold to `limits`.
        let carries = via == Via::User || !isolated;
        if carries {
            self.limits.check("GET", url)?;
        }
        let mut load = load;
        // What a page fetches for ssoxy, its own request again, a linked file or a redrawn
        // response, can't be held to `paths`: it isn't asked to. A site's `page_request` then reads
        // the page's HTML instead.
        if carries && self.limits.path_scoped(host) {
            if load.probe_request.is_some() {
                let why = "a probe's `request` could read outside its `paths`".to_owned();
                return Err(self.limits.refusal(host, why).into());
            }
            load.page_request = None;
            load.capture = None;
            load.linked = None;
            load.body = false;
        }
        let scope = match (via, isolated) {
            (Via::User, true) => Scope::site(url),
            _ => scope,
        };
        let mut load = Load {
            hold: true,
            marks: self.marks.clone(),
            private: match load.show_private {
                true => Arc::default(),
                false => self.private.clone(),
            },
            isolated,
            public_outside_scope: via == Via::Own && !self.this_machine,
            anonymous: !self.as_configured
                && may_load_without_session(via, acting, backend)
                // A site whose entry says its results need the user signed in has none without.
                && !self.sites.owner(url).is_some_and(|s| s.sign_in),
            lookup: may_look_up(acting, backend),
            scope,
            pace: (self.pace_dir.clone().zip(self.sites.pace(url)))
                .map(|(dir, gap)| Box::new(Pace { dir, gap })),
            ..load
        };
        let by = by(via, isolated);
        let unreachable = |code: Code, message: String, user: String| {
            Failure::new(code, message)
                .host(host)
                .agent("Ask the user (see `user`), or use another source.")
                .user(user)
        };
        // Whatever `allow` and the site's `session_paths` say: the mark is where the page loads, not
        // whether it gets the session (ADR 0085).
        if via == Via::Own && backend == Backend::User {
            // The site, not the host: Google Shopping shares www.google.com with a search that loads.
            let site = (self.sites.owner(url)).filter(|s| s.browser == Backend::User);
            let who = site.map_or_else(|| host.to_owned(), |s| s.name.clone());
            let on = if who == host {
                String::new()
            } else {
                format!(" (on {host})")
            };
            let f = unreachable(
                Code::ExtensionRequired,
                format!(
                    "{who} turns automated browsers away{on}: ssoxy loads it only in the user's own \
                     browser, through the ssoxy extension, and its config has ssoxy's own \
                     browser load pages."
                ),
                format!(
                    "to let ssoxy load {host}, install the ssoxy extension (`ssoxy setup`) \
                     and use the `extension` method with no `render`: pass `--method extension`, or set `web.method` (or `method`) to `extension` in ssoxy's config file, and leave out `--render` and `web.render`."
                ),
            );
            trace(host, by, &f);
            return Err(f.into());
        }
        // Set when the browser can't be asked and the page is read with no session (ADR 0106): how
        // the call fails if that read gives no answer, and how its warning goes on.
        let mut no_extension = None;
        if via == Via::User
            && let Some(why) = self.browser.unreachable().await
        {
            let f = unreachable(
                Code::ExtensionNotConnected,
                format!("ssoxy can't reach the user's browser to load {host}."),
                format!("ssoxy can't reach your browser: {why}"),
            );
            // Only where the browser may just not be running: what `ssoxy setup` or a choice of
            // browser has to fix first, the failure says.
            if !(load.anonymous && self.browser.closed().await) {
                trace(host, by, &f);
                return Err(f.into());
            }
            load.no_extension = true;
            // All of `why`: besides a closed browser, it may name something to fix.
            let told = format!(
                "as ssoxy can't reach their browser. If it should show what the user sees signed \
                 in, call again once that is fixed. Why: {why}"
            );
            no_extension = Some((f, told));
        }
        // ssoxy's browser takes the user's session only where a page asks for it.
        let seeds = via == Via::Own && !isolated;
        let mut seeded = false;
        // The user said they allowed the host in the extension.
        let mut asked = false;
        // Why the page couldn't be read with no session, for a site the user hasn't allowed.
        let mut unread = None;
        let mut waiting: Option<Waiting> = None;
        loop {
            // Looked at, where it had to be, before this load's tab: not before each one after it.
            let next = load.clone();
            load.vetted = true;
            // Nor does a later load give way: it is this call's own retry.
            load.give_way = false;
            // What ssoxy's browser holds before this load: another call's copy may land during it.
            let held = lock(&self.copied).clone();
            let mut page = match boxed(|| self.browser.open(url, next)).await {
                Ok(page) => {
                    // The user allowed it meanwhile: the loads waiting beside this one go on too.
                    if let Some(w) = waiting.take() {
                        self.allowed_at(host, w);
                    }
                    page
                }
                // A check came while this load waited for its turn: for `search` to go elsewhere.
                Err(e) if e.is::<pace::Rested>() => return Err(e),
                // The user's browser went on to another site: for `visit` to load.
                // For `visit_on` to load, which also needs how long the user took to allow this.
                Err(e) if e.is::<Escaped>() => {
                    let started = waiting.as_ref().map(|w| w.deadline - ANSWER_WITHIN);
                    let waited = started.map(|at| at.elapsed());
                    return Err(match waited {
                        Some(w) => e.context(Waited(w)),
                        None => e,
                    });
                }
                Err(e) => {
                    let mut f = Failure::of(&e);
                    unread = unread.or_else(|| {
                        e.downcast_ref::<crate::browser::Unread>()
                            .map(|u| u.1.clone())
                    });
                    if let Some((want, _)) = &no_extension {
                        // The read with no session was all there was: fail as without it.
                        f = want.clone();
                    } else if load.anonymous && crate::browser::unanswered(&e) {
                        // The browser closed during the read, or the extension hangs: as one
                        // that isn't there (ADR 0106). `anonymous` is only set under `extension`.
                        load.no_extension = true;
                        let told = "as the ssoxy extension in their browser gave no answer. If it \
                                    should show what the user sees signed in, ask them to check \
                                    their browser, then call again.";
                        no_extension = Some((f.host(host), told.to_owned()));
                        continue;
                    }
                    // The browser has tried this page with no session, if it could: not on every
                    // look of the wait below.
                    load.anonymous = false;
                    // The extension isn't allowed on the site yet: tell the user, and wait for them
                    // to allow it, looking again every POLL, then go on with this call (ADR 0049).
                    // Not for a redirect to a site the browser doesn't name: nothing to allow.
                    if via == Via::User && f.code == Code::SiteNotAllowed && !asked && !f.hop {
                        match self.wait_to_allow(url, host, &f, &mut waiting).await {
                            Wait::Again => {
                                load.front = waiting
                                    .as_mut()
                                    .is_some_and(|w| std::mem::take(&mut w.front));
                                continue;
                            }
                            Wait::Said => {
                                asked = true;
                                continue;
                            }
                            Wait::Stop(said) if said.is_empty() => {}
                            Wait::Stop(said) => {
                                f.message = format!("{}. {said}", f.message.trim_end_matches('.'))
                            }
                        }
                    } else if asked && f.code == Code::SiteNotAllowed && !f.hop {
                        f.message = format!(
                            "{}. The user said they had allowed it, but the extension still refuses it.",
                            f.message.trim_end_matches('.')
                        );
                    }
                    let refused = via == Via::User && f.code == Code::SiteNotAllowed && !f.hop;
                    if refused {
                        ssoxy_core::log::unread(host, unread.as_deref());
                    }
                    if (refused || no_extension.is_some())
                        && let Some(why) = &unread
                    {
                        f.message = format!(
                            "{}. Without their session it could not be read: {why}.",
                            f.message.trim_end_matches('.')
                        );
                    }
                    trace(host, by, &f);
                    f.host = Some(host.to_owned());
                    return Err(f.into());
                }
            };
            // Before anything reads it: what comes of this page never held what's private.
            load.private.blank(&mut page);
            // A refusal, or a page that never showed what its site waits for.
            let judge = |p: &Page, found: &Result<bool, Refusal>| {
                let has = found == &Ok(true);
                (self.marks.check(p, has))
                    .and_then(|()| found.clone().map(drop))
                    .and_then(|()| crate::page::finished(p, has, load.ready.as_deref()))
            };
            let (mut got, mut found) = read(&page);
            let mut verdict = judge(&page, &found);
            let by = match page.tier {
                Tier::Quiet => "ssoxy's quiet client",
                Tier::Browser if page.anonymous => "a private context of ssoxy's own browser",
                Tier::Browser => by,
            };
            // A page read with no session is ssoxy's load, not the user's browser's, and so is one
            // the quiet client fetched, as a PDF is.
            let own = page.anonymous || page.tier == Tier::Quiet;
            let _ = TIERS.try_with(|t| t.borrow_mut().insert((page.tier, own)));
            // The quiet tier's response says it needs its scripts (a `<noscript>` that asks for
            // them, an empty app root), and holds no check, sign-in or other refusal. Anything
            // else it said is the answer (ADR 0058).
            // Only in ssoxy's own browser. The user's gets a quiet page only where the first look
            // saw a file, or from a read that renders by itself: a tab here would download it.
            if via == Via::Own && crate::page::needs_scripts(&page, &found, &verdict) {
                let what = "needs its scripts: loading it in ssoxy's own browser";
                trace_line(host, by, what);
                load.render = true;
                continue;
            }
            // Nothing to read, and no sign of scripts to wait for: it may be a check no mark
            // names. It is the answer, with a word of warning, and not loaded again.
            if page.tier == Tier::Quiet
                && found != Ok(true)
                && verdict.is_ok()
                && crate::page::shows_nothing(&page)
            {
                note(format!(
                    "{host}: the quiet fetch came back with no text and nothing that says it \
                     needs scripts, so it was not loaded in a browser. It may be a check; open \
                     the page yourself, or give its site `render: true` if it needs scripts."
                ));
            }
            let mut waited = None;
            match (page.held.take(), &verdict) {
                (Some(tab), Err(e)) if e.page().is_some() => {
                    let tab = self.take_up(host, tab, &load.marks).await;
                    let has = |p: &Page| read(p).1 == Ok(true);
                    match boxed(|| self.answered(tab, url, e, &load, has)).await {
                        Ok(answered) => {
                            page = answered;
                            load.private.blank(&mut page);
                            (got, found) = read(&page);
                            verdict = judge(&page, &found);
                        }
                        Err(why) => waited = why,
                    }
                }
                (tab, _) => {
                    if let Some(tab) = tab {
                        self.browser.release(tab);
                    }
                    self.let_go(host, &load.marks).await;
                }
            }
            if found != Ok(true) || verdict.is_err() {
                dump(&page, via, found == Ok(true), &verdict);
            }
            // Read with no session, a page that isn't there is every tool's answer: a reader of
            // results would make none of it, and say nothing (#470).
            if page.anonymous && matches!(page.status, 404 | 410) {
                let f = match &no_extension {
                    // A private page answers a stranger so: with no browser to ask, the call
                    // fails as without it.
                    Some((want, _)) => {
                        let mut f = want.clone();
                        // For a caller that goes on past a missing page, as `offers_at` does.
                        f.status = Some(page.status);
                        f.message = format!(
                            "{}. Without their session the site answered HTTP {}.",
                            f.message.trim_end_matches('.'),
                            page.status
                        );
                        f
                    }
                    // A redirect of that read may have moved on: the extension refused this host.
                    None => Failure {
                        status: Some(page.status),
                        ..Failure::new(
                            Code::HttpStatus,
                            format!(
                                "{} does not exist (HTTP {}) to a visitor without the user's \
                                 session",
                                crate::page::short(given.as_str()),
                                page.status
                            ),
                        )
                        .host(host)
                        .agent(format!(
                            "Check the URL, or `search` for the page. Some sites answer so to \
                             anyone signed out: if you expect the page to exist, ask the user to \
                             allow {host} (`request_access`, or the extension's icon), then call \
                             again."
                        ))
                    },
                };
                trace(host, by, &f);
                return Err(f.into());
            }
            let e = match verdict {
                Ok(()) => {
                    // A redirect in the tab may have ended outside them: give none of it.
                    if carries {
                        self.limits.check("GET", &page.url)?;
                    }
                    trace_loaded(host, by);
                    // `fetch` reads this in the user's browser, signed in where they are; the
                    // picture has their session only as a copy made at a sign-in page, a 401 or a
                    // 403 (#467).
                    let went = page.host();
                    // A host outside the scope loads in a private context, whatever was copied.
                    let has = !isolated
                        && load.scope.allows(went)
                        && held.iter().any(|d| sent_to(d, went));
                    if self.for_user && !has {
                        let why = if !session_path {
                            "its site's definition gives the session only to other pages of it"
                                .to_owned()
                        } else if redirect {
                            "it's a link that forwards to another site".to_owned()
                        } else if went != host {
                            format!(
                                "ssoxy copies it only for the host asked for, {host}, and the page \
                                 went on to {went}"
                            )
                        } else {
                            "ssoxy copies it only when a page of a host in `allow` asks the user \
                             to sign in or answers 401 or 403"
                                .to_owned()
                        };
                        note(format!(
                            "{went}: the picture was taken without the user's session ({why}). If \
                             `fetch` reads this page signed in, prices, tax or account details can \
                             differ there."
                        ));
                    }
                    if page.anonymous {
                        // Read with no session (ADR 0066, 0094, 0106): the load is not kept, and
                        // the agent is told, with the way to the user's version of the page.
                        let _ = ANONYMOUS.try_with(|a| a.set(true));
                        let told = match &no_extension {
                            Some((_, told)) => told,
                            None => {
                                "as it isn't allowed in the ssoxy extension. If it should show \
                                 what the user sees signed in, ask them to allow it there (the \
                                 extension's icon, \"Allow\"), then call again."
                            }
                        };
                        note(format!("{host} loaded without the user's session, {told}"));
                    }
                    return Ok((got, page));
                }
                // No answer without their session: the call asks for it (ADR 0094).
                Err(e) if page.anonymous => {
                    trace(host, by, &Failure::from(&e));
                    unread = Some(e.what().to_owned());
                    load.anonymous = false;
                    continue;
                }
                Err(e) => e,
            };
            trace(host, by, &Failure::from(&e));
            // A sign-in wall in ssoxy's browser: the user's session, read from their browser
            // on each call that meets one, for one more load. A bare 401 or 403 counts too,
            // unless reading the session takes the user's screen (`capture`): a store's bot
            // block is no reason to take it.
            let wall = match e {
                Refusal::SignIn { .. } => true,
                Refusal::Denied { .. } => !self.seeding_takes_screen(),
                _ => false,
            };
            let mut walled = match seeds && wall {
                true => Walled::Seeded(seeded),
                false => Walled::No,
            };
            if seeds && wall && !seeded {
                match self.seed(url).await {
                    Ok(true) => {
                        seeded = true;
                        continue;
                    }
                    Ok(false) => {}
                    Err(why) if why.is::<NoCookies>() => walled = Walled::NoCookies(said(&why)),
                    Err(why) => walled = Walled::CouldNot(said(&why)),
                }
            }
            // The user hears what the answer says: `refused` knows why the session didn't come.
            let error = self
                .refused(e.clone(), host, isolated, permitted, walled, waited, acting)
                .await;
            self.tell_user(url, &e, &error);
            return Err(error);
        }
    }

    /// What to do now that the extension refused `host`, which the user hasn't allowed in it. The
    /// user is told (a notification and a line on stderr, and the MCP host's question when it
    /// can ask), and this call waits for them: it returns [`Wait::Again`] every [`POLL`], for the
    /// caller to load the page again, which the extension answers at once while it refuses and
    /// serves once the user has allowed the host. Each call's wait ends [`ANSWER_WITHIN`] after it
    /// began, with the user's no, and at once when nobody can be asked: no MCP host that asks, and
    /// neither [`Web::attended`] nor `--ask never` allows the wait. Nothing is loaded again by
    /// ssoxy then. The permission is the user's alone: nothing here clicks it.
    async fn wait_to_allow(
        &self,
        url: &Url,
        host: &str,
        refused: &Failure,
        waiting: &mut Option<Waiting>,
    ) -> Wait {
        let ask = ASK.try_with(Arc::clone).ok();
        if waiting.is_none() {
            if lock(&self.extension_silent).contains(host) {
                return Wait::Stop(format!(
                    "The user didn't answer the question about allowing {host} in the extension earlier in this run."
                ));
            }
            if ask.is_none() && (!self.attended || self.ask_never) {
                return Wait::Stop(String::new());
            }
            *waiting = Some(self.start_waiting(url, host, refused, ask));
        }
        let w = waiting.as_mut().expect("set above");
        let now = tokio::time::Instant::now();
        let wait_left = w.deadline.saturating_duration_since(now);
        // The call may have to answer before the user's time is over (ADR 0091).
        let left = answer_by().map_or(wait_left, |at| {
            wait_left.min(at.saturating_duration_since(now))
        });
        if w.reported.is_none_or(|at| at.elapsed() >= TICK) {
            w.reported = Some(tokio::time::Instant::now());
            let _ = PROGRESS.try_with(|p| {
                p(&format!(
                    "Waiting for the user to allow {host} in the ssoxy extension"
                ));
            });
        }
        let answer = if left.is_zero() {
            // A limit is here: look at the question once more, then end the wait. Past the user's
            // five minutes the run remembers it, so the next call doesn't wait another five.
            use futures_util::FutureExt as _;
            match (&mut w.question).now_or_never() {
                Some(answer) => answer,
                None if wait_left.is_zero() => {
                    lock(&self.extension_silent).insert(host.to_owned());
                    return Wait::Stop(format!(
                        "The user didn't allow {host} in the extension within {}.",
                        how_long(ANSWER_WITHIN)
                    ));
                }
                // The next call waits for them again, and tells them again.
                None => {
                    lock(&self.extension_told).remove(host);
                    return Wait::Stop(format!(
                        "The user hasn't allowed {host} in the extension yet. ssoxy stopped \
                         waiting so that this answer reaches you: call again once they have."
                    ));
                }
            }
        } else {
            // The look first when both are due, so the last one is at the limit, never skipped.
            tokio::select! {
                biased;
                () = tokio::time::sleep(POLL.min(left)) => return Wait::Again,
                answer = &mut w.question => answer,
            }
        };
        match answer {
            true => {
                // Only the question this load used: a newer one may be open by now.
                if let Some(cell) = &w.cell {
                    let mut asks = lock(&self.extension_asks);
                    if asks.get(host).is_some_and(|c| Arc::ptr_eq(c, cell)) {
                        asks.remove(host);
                    }
                }
                Wait::Said
            }
            false if w.cached => Wait::Stop(format!(
                "The user chose not to allow {host} in the extension earlier in this run."
            )),
            false => Wait::Stop(format!(
                "The user chose not to allow {host} in the extension, or didn't answer."
            )),
        }
    }

    /// Whether the user is to be told that `host` waits to be allowed: not again within a minute,
    /// so a call cancelled and made again doesn't tell them twice.
    fn tell_due(&self, host: &str) -> bool {
        let now = tokio::time::Instant::now();
        let mut told = lock(&self.extension_told);
        match told.get(host) {
            Some(at) if now.duration_since(*at) < Duration::from_secs(60) => false,
            _ => {
                told.insert(host.to_owned(), now);
                true
            }
        }
    }

    /// Starts the wait for `host`: tells the user, and opens the question every load of the host
    /// shares when the MCP host can ask.
    fn start_waiting(
        &self,
        url: &Url,
        host: &str,
        refused: &Failure,
        ask: Option<Arc<dyn Ask>>,
    ) -> Waiting {
        let deadline = tokio::time::Instant::now() + ANSWER_WITHIN;
        let cell = ask.as_ref().map(|_| {
            lock(&self.extension_asks)
                .entry(host.to_owned())
                .or_default()
                .clone()
        });
        let cached = cell.as_ref().is_some_and(|c| c.initialized());
        let how = refused.user.as_deref().unwrap_or_default();
        let time = answer_by().map_or(ANSWER_WITHIN, |at| {
            (at.saturating_duration_since(tokio::time::Instant::now())).min(ANSWER_WITHIN)
        });
        // For the question's text: what is left when it is asked. A call with no limit of its own, a
        // task's, says the whole wait, "5 minutes" and not "280 seconds".
        let within = how_long(match answer_by() {
            Some(_) => time.saturating_sub(QUESTION_AFTER),
            None => time,
        });
        let mut card = None;
        let front = !cached && self.tell_due(host);
        if front {
            let then = goes_on("ssoxy goes on by itself once you have", time);
            let text = format!(
                "{host} needs the ssoxy extension to be allowed in your browser, and it isn't. To \
                 allow it: {how} {then} Only you can allow a site: ssoxy never does."
            );
            // Only the extension refuses a host until it is allowed, so the browser is the one it
            // runs in: the card names it and its button opens it, else the system's default.
            let source = ssoxy_extension::ExtensionSource;
            let browser = source.sign_in().browser;
            // A card that stays while ssoxy waits, and the line on stderr; without an overlay, the
            // notice as before.
            // The card's button brings their browser up with the page that waits: the card only says
            // it was clicked, and this opens it.
            let page = url.clone();
            let open: Arc<dyn Fn() + Send + Sync> = Arc::new(move || source.open_login(&page));
            card = AllowCard::show(host, &browser, open);
            if card.is_some() {
                eprintln!("ssoxy: {text}");
            } else {
                ssoxy_core::notify::tell("needs you", &text);
            }
        }
        let question: Pin<Box<dyn Future<Output = bool> + Send>> = match (ask, cell.clone()) {
            (Some(ask), Some(cell)) => {
                let host = host.to_owned();
                let how = how.to_owned();
                let within = within.clone();
                Box::pin(async move {
                    cell.get_or_try_init(|| async move {
                        tokio::time::sleep(QUESTION_AFTER).await;
                        let text = format!(
                            "{host} needs the ssoxy extension to be allowed in your browser, \
                                 and it isn't. To allow it: {how} ssoxy notices once you have and \
                                 goes on with the same request (it waits up to {within}). \
                                 Accept here if you did and ssoxy hasn't noticed; decline to leave \
                                 it. Only you can allow a site: ssoxy never does."
                        );
                        // A host's own decline ends this wait and is kept for no other.
                        let said = ask.ask(&text).await;
                        (said || !ask.nobody()).then_some(said).ok_or(())
                    })
                    .await
                    .is_ok_and(|said| *said)
                })
            }
            // Only a notification tells them: the wait is the polling.
            _ => Box::pin(std::future::pending()),
        };
        Waiting {
            deadline,
            question,
            cell,
            cached,
            reported: None,
            card,
            front,
            _pending: Pending::new(Code::SiteNotAllowed),
            _logged: (!cached)
                .then(|| ssoxy_core::log::wait(ssoxy_core::log::WaitFor::Allow, host)),
        }
    }

    /// The load that waited for `host` has it: the question beside it, which other loads of the
    /// host may share, is settled as answered, and the next refusal asks anew.
    fn allowed_at(&self, host: &str, mut w: Waiting) {
        if let Some(card) = &mut w.card {
            card.allowed();
        }
        let Waiting { question, cell, .. } = w;
        drop(question);
        let Some(cell) = cell else { return };
        let _ = cell.set(true);
        let mut asks = lock(&self.extension_asks);
        if asks.get(host).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            asks.remove(host);
        }
    }

    /// The error for the refusal `e` at `host`: what happened, and what the agent and the user
    /// can do about it. `waited`: why the user didn't answer it in their browser, when asked.
    /// `acting`: an action's own read, which stays on the action's origins.
    #[allow(clippy::too_many_arguments)]
    async fn refused(
        &self,
        e: Refusal,
        host: &str,
        isolated: bool,
        permitted: bool,
        walled: Walled,
        waited: Option<String>,
        acting: bool,
    ) -> anyhow::Error {
        let mut f = Failure::from(&e);
        if let Some(why) = waited {
            f.message = format!("{} {why}", f.message);
        }
        f.host = Some(host.to_owned());
        if e.page().is_some() && lock(&self.left_open).contains_key(host) {
            f.user = Some(format!(
                "{} shows {} in the tab ssoxy left open in your browser: answer it there.",
                e.site(),
                e.what()
            ));
            f.agent = Some("Ask the user (see `user`), then call again.".into());
            f.retry_after_s = None;
        }
        // ssoxy's own browser has no tab of the user's to answer a bot check in. A picture's can't
        // be dropped for theirs: only `fetch` reads this page where they can answer one.
        if matches!(e, Refusal::Challenge { .. }) && self.for_user {
            f.message += " It was shown to ssoxy's own browser, which takes the pictures and has \
                 no tab for the user to answer it in: there is no picture.";
            f.agent = Some(format!(
                "Read the page with `fetch` instead, which loads it in the user's browser, where \
                 they can answer a check. Don't call `screenshot` on {} again for now.",
                e.site()
            ));
            f.user = None;
            // The site flagged ssoxy's browser, not theirs: nothing to wait for before `fetch`.
            f.retry_after_s = None;
            // Nor is `allow` the fix, as the rest would say for a host outside it.
            return f.into();
        }
        // Nor a consent page, and ssoxy's browser gets no session for either.
        let unanswerable = matches!(e, Refusal::Challenge { .. } | Refusal::Consent { .. });
        if unanswerable && self.browser.via() == Via::Own {
            // Under `extension` it is there because of `render`.
            let fix = match self.method {
                "extension" => "drop `render` (`--render`, `web.render`)",
                _ => "switch to the extension method",
            };
            f.user = Some(format!(
                "{} on {} met ssoxy's own browser, which has no tab for you to answer it in: {fix}, \
                 so the page loads in your browser, or use another source.",
                e.what(),
                e.site()
            ));
        }
        if walled == Walled::Seeded(true) {
            f.message += " The same happened also with the user's session from their browser.";
        }
        if let Walled::CouldNot(why) = &walled {
            // Not a sign-in to ask for: they may well be signed in.
            f.message +=
                &format!(" ssoxy could not copy the user's session from their browser: {why}");
            f.user = Some(format!(
                "ssoxy could not copy your {host} session from your browser: {why}"
            ));
            return f.into();
        }
        if walled != Walled::No && matches!(e, Refusal::SignIn { .. }) {
            // Their browser's session is what ssoxy copies: the next call reads it again.
            let sign_in = self.cookies.as_ref().map(|c| c.sign_in());
            let browser = (sign_in.as_ref().map(|s| s.browser.clone()))
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "your browser".into());
            let after = (sign_in.and_then(|s| s.after)).map_or(String::new(), |a| format!(" {a}"));
            // What the source said of finding nothing: the extension names the parent domain a
            // session cookie may be kept on, which the user allows in its popup.
            let found = match &walled {
                Walled::NoCookies(words) => format!(" What ssoxy found there: {words}"),
                _ => String::new(),
            };
            // The card cuts a long text, so what they have to do comes first (ADR 0008). Under
            // `extension`, that may be allowing the parent domain a session cookie is kept on.
            let parent = match (&walled, self.method) {
                (Walled::NoCookies(_), "extension") => ssoxy_core::allow::parent_domain(host),
                _ => None,
            };
            let parent = parent.map_or(String::new(), |d| {
                format!(" Signed in? Allow *.{d} in the ssoxy popup.")
            });
            f.user = Some(format!(
                "sign in to {host} in {browser}, then ask again.{parent} ssoxy copies your \
                 session from {browser} on the next try.{after}{found}"
            ));
            return f.into();
        }
        // Under the extension the page loaded in the user's browser with whatever session it has
        // there: nothing for ssoxy to switch to, and `allow` changes nothing.
        if walled != Walled::No || !isolated || !switches(&e) || self.browser.via() == Via::User {
            return f.into();
        }
        // Nor does it for a bot check or a consent page in ssoxy's browser: no session is copied
        // for one. Only a page no session reaches says more about it, under `cookies` or
        // `capture`.
        if unanswerable && (!permitted || self.method == "extension") {
            return f.into();
        }
        if permitted {
            f.message += &format!(
                " This {host} page loads without the user's session on purpose: it is a \
                 redirect or a page outside the site's own search, which could forward the \
                 session anywhere."
            );
            // Their session wouldn't reach it: nothing for them to do.
            if f.user.take().is_some() {
                f.agent = Some("Use another source.".into());
            }
            return f.into();
        }
        f.message += &match Scope::new(self.sites.hosts()).allows(host) {
            true => format!(
                " {host} is in ssoxy's catalog but not in `allow`, so it loads in a private \
                 browser context, without the user's session."
            ),
            false => format!(
                " {host} is not in `allow`, so it loads in a private browser context, \
                 without the user's session."
            ),
        };
        // Only where the user's session could change the answer: a sign-in page or a 401. A bare
        // 403 from an API host stays one with their session.
        let session_helps = matches!(
            e,
            Refusal::SignIn { .. } | Refusal::Denied { status: 401, .. }
        );
        // An action stays on its own origins: it never offers the user a wider session.
        if session_helps && !acting {
            match self.ask_allow(host, Some(&e)).await {
                Some(Ok(text)) => {
                    f.message += &text;
                    f.user = None;
                    f.agent = Some("Use another source.".into());
                    return f.into();
                }
                Some(Err(granted)) => return granted,
                // Not asked, or unanswered: the hint below names `allow add`, and a card can
                // do it for them.
                None => {
                    if let Some(granted) = self.offer_on_card(host, &mut f.message).await {
                        return granted;
                    }
                }
            }
        }
        f.user = session_helps.then(|| {
            format!(
                "should ssoxy load {host} with your browser session? If so, add it to \
                 `allow` in ssoxy's config file (`{}`), which also lets \
                 `ssoxy run`, `mcp`, `request` and `cookies` read your cookies for it.",
                ssoxy_core::allow::add_command(host)
            )
        });
        // The page needs the user's session and the user's list doesn't have the host: that is
        // what to fix first, and then to sign in if they aren't (the next call says so).
        if matches!(e, Refusal::SignIn { .. }) {
            f.code = Code::SiteNotAllowed;
        }
        if session_helps {
            f.agent = Some(
                "Ask the user (see `user`); don't change ssoxy's config yourself. Or use another \
                 source."
                    .into(),
            );
        }
        f.into()
    }

    /// Asks the user, through the MCP host, whether `host` may load with their session, when a
    /// sign-in page (`refused`) says it might help and they weren't asked yet. `None`
    /// when not asked; else the hint for their answer, or [`Granted`] to load it again.
    async fn ask_allow(&self, host: &str, refused: Option<&Refusal>) -> Option<Result<String>> {
        if !matches!(refused, Some(Refusal::SignIn { .. })) {
            return None;
        }
        let ask = ASK.try_with(Arc::clone).ok()?;
        if lock(&self.not_allowed).contains(host) {
            return Some(Ok(format!(
                " The user chose not to let {host} load with their session."
            )));
        }
        let always = match self.save_allow.is_some() {
            true => format!(
                "Always writes it into `allow` in ssoxy's config file, which also lets \
                 `ssoxy run`, `mcp`, `request` and `cookies` read your cookies for {host}. "
            ),
            false => String::new(),
        };
        let text = format!(
            "{host} showed {} to ssoxy, which loads it without your session because it is \
             not in `allow`. Let {host} load with your signed-in session, in your \
             browser or with your cookies copied into ssoxy's browser? {always}Say no unless you \
             trust {host} with your session.",
            refused.map_or("a sign-in page", Refusal::what)
        );
        let granted = |once| {
            anyhow::Error::from(Granted {
                host: host.to_owned(),
                once,
            })
        };
        let _pending = Pending::new(Code::SiteNotAllowed);
        let said = match answer_by() {
            // No answer in the call's time is no "no": the next call asks again.
            Some(at) => tokio::time::timeout_at(at, ask.allow(&text, true))
                .await
                .ok()??,
            None => ask.allow(&text, true).await?,
        };
        Some(match said {
            Allow::No => {
                lock(&self.not_allowed).insert(host.to_owned());
                Ok(format!(
                    " The user chose not to let {host} load with their session."
                ))
            }
            Allow::Once => Err(granted(true)),
            Allow::Always => {
                let Some(save) = self.save_allow.clone() else {
                    return Some(Err(granted(true)));
                };
                // The config file and its lock: off the async threads.
                let owned = host.to_owned();
                let saved = tokio::task::spawn_blocking(move || save(&owned)).await;
                // Not saved: let in for this call alone, as Once.
                match saved.unwrap_or_else(|e| Err(e.into())) {
                    Ok(()) => {
                        self.grant(host);
                        Err(granted(false))
                    }
                    Err(e) => {
                        note(format!("ssoxy could not add {host} to `allow`: {e:#}"));
                        Err(granted(true))
                    }
                }
            }
        })
    }

    /// Offers to add `host` to `allow` from a card on screen (ADR 0095), where somebody can be
    /// asked: the [`Granted`] that loads the page again once they click **Allow**. Every load of
    /// the host shares the one card. Its × ends the offer for this run, as five minutes with no
    /// click do; a call that has to answer first (ADR 0091) says so in `message`, and the next
    /// one shows the card again.
    async fn offer_on_card(&self, host: &str, message: &mut String) -> Option<anyhow::Error> {
        // Who can be asked, as for the extension's permission (ADR 0049). A host that declined by
        // itself has nobody to click a card, so the call answers at once.
        let somebody = ASK
            .try_with(|ask| !ask.nobody())
            .unwrap_or(self.attended && !self.ask_never);
        if !somebody
            || self.save_allow.is_none()
            || self.declined(host)
            || !ssoxy_core::allow::askable(host)
        {
            return None;
        }
        let cell = lock(&self.offered)
            .entry(host.to_owned())
            .or_default()
            .clone();
        let now = tokio::time::Instant::now();
        let full = now + ANSWER_WITHIN;
        let deadline = answer_by().map_or(full, |at| full.min(at));
        // No card that would be gone before anybody reads it, as after a question to the MCP
        // host that took all of the call's time.
        if deadline < now + POLL {
            return None;
        }
        let _pending = Pending::new(Code::SiteNotAllowed);
        let waiting = format!("Waiting for the user to click Allow for {host} on ssoxy's card");
        let click = cell.get_or_try_init(|| self.card_click(host));
        let clicked = reporting(&waiting, Duration::ZERO, click);
        match tokio::time::timeout_at(deadline, clicked).await {
            Ok(Ok(&Some(once))) => {
                // Not saved: that click was for these loads alone, and the next asks again.
                if once {
                    lock(&self.offered).remove(host);
                }
                Some(anyhow::Error::from(Granted {
                    host: host.to_owned(),
                    once,
                }))
            }
            // Closed, or no card to show.
            Ok(_) => None,
            // Nobody clicked, and the card went with the wait.
            Err(_) if deadline < full => {
                message.push_str(
                    " ssoxy stopped waiting for a click on its Allow card so that this answer \
                     reaches you: call again, and the card shows again.",
                );
                None
            }
            Err(_) => {
                let _ = cell.set(None);
                None
            }
        }
    }

    /// Keeps the card for `host` up until the user clicks **Allow**, which writes `allow` as
    /// `ssoxy allow add` does (`Some(false)`; `Some(true)` when it couldn't be written), adds
    /// the host themself (`Some(false)`), or closes it (`None`). An error when no card can be shown, or the overlay goes away.
    async fn card_click(&self, host: &str) -> Result<Option<bool>, ()> {
        use ssoxy_core::overlay::{ButtonKind, Event};
        let mut card = AllowCard::for_list(host).ok_or(())?;
        let add = ssoxy_core::allow::add_command(host);
        ssoxy_core::eprintln!(
            "ssoxy: {host} needs your session: click Allow on ssoxy's card, or run `{add}`."
        );
        // The card is what tells them: no notice beside it.
        lock(&self.told).insert(host.to_owned());
        let _logged = ssoxy_core::log::wait(ssoxy_core::log::WaitFor::Allow, host);
        let mut looked = tokio::time::Instant::now();
        loop {
            // `ssoxy allow add` run elsewhere while the card waits.
            if looked.elapsed() >= POLL {
                looked = tokio::time::Instant::now();
                if let Some(file) = self.read_allow.as_ref().and_then(|read| read(host)) {
                    // `limits` is the run's copy: a host the file now narrows another way gets
                    // no session until both are read again.
                    if file.of_host(host) != self.limits.of_host(host) {
                        return Ok(None);
                    }
                    self.grant(host);
                    card.allowed();
                    return Ok(Some(false));
                }
            }
            match screen::event(&card.id) {
                Some(Event::Clicked(ButtonKind::Allow)) => break,
                Some(Event::Dismissed) => return Ok(None),
                _ => {}
            }
            if !screen::alive() {
                // An older overlay hangs up on a card it doesn't know: the notice tells them.
                lock(&self.told).remove(host);
                return Err(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        match self.allow_for_good(host).await {
            Ok(()) => {
                card.allowed();
                Ok(Some(false))
            }
            Err(e) => {
                note(format!("ssoxy could not add {host} to `allow`: {e:#}"));
                card.say(
                    format!("Could not save {host}"),
                    "ssoxy uses your session for this call only.",
                );
                Ok(Some(true))
            }
        }
    }

    /// The page in the held tab `tab` once the user has answered it (`e`: a captcha, a sign-in,
    /// a consent page) in their own browser. ssoxy brings the tab to the front and asks them,
    /// through the MCP host when it can ask, else by a notification when somebody is there; then it looks at
    /// the same tab every [`POLL`], without reloading it. Once the page no longer needs them, it
    /// reads `url` there, going back to it in that tab if their answer led elsewhere. All within
    /// [`ANSWER_WITHIN`], the question included. The tab closes in the end, but stays when the
    /// call's own limit ([`Call`]) ends the wait first. Why not, when the page doesn't come: `None`
    /// when the user wasn't asked. `found` is the load's own reader: whether a page has what was
    /// asked for.
    async fn answered(
        &self,
        tab: u64,
        url: &Url,
        e: &Refusal,
        load: &Load,
        found: impl Fn(&Page) -> bool,
    ) -> Result<Page, Option<String>> {
        let close = Release(&*self.browser, tab);
        let _pending = Pending::new(Code::NeedsUser);
        let lost = |err: anyhow::Error| Some(format!("ssoxy lost the tab: {err:#}"));
        let mut reads = 0;
        // A bot check that reaches the user is logged, and its host rests (ADR 0109). With nobody
        // to ask, `wait_for_user` shows it to no one.
        let host = url.host_str().unwrap_or_default();
        let check = matches!(e, Refusal::Challenge { .. })
            && (self.attended || ASK.try_with(|_| ()).is_ok());
        // Until the wait ends, other loads of the host wait for it too (ADR 0111). Taken before
        // the check's own grace, so that none starts one of its own meanwhile.
        let asking = (self.pace_dir.as_deref().filter(|_| check))
            .and_then(|dir| pace::Asking::start(dir, host));
        // Some checks need nobody (a proof of work, a script that sets a cookie and reloads): the
        // page is past one within seconds, as in any browser. Only looking, never acting on it.
        if matches!(e, Refusal::Challenge { .. }) {
            let deadline = tokio::time::Instant::now() + self.grace;
            match self
                .watch(tab, url, load, &found, &mut reads, deadline)
                .await
            {
                Ok(page) => return Ok(page),
                Err(Some(err)) => return Err(lost(err)),
                Err(None) => {}
            }
        }
        if check {
            self.check_reached(host);
        }
        let full = tokio::time::Instant::now() + ANSWER_WITHIN;
        let deadline = answer_by().map_or(full, |at| full.min(at));
        let watch = async {
            self.watch(tab, url, load, &found, &mut reads, deadline)
                .await
                .map_err(|e| match e {
                    Some(err) => lost(err),
                    None => late(),
                })
        };
        let what = format!("{} shows {}", e.site(), e.what());
        let waiting = format!(
            "Waiting for the user to answer {} on {}",
            e.what(),
            e.site()
        );
        let got = self
            .wait_for_user(tab, &what, &waiting, deadline, watch)
            .await;
        match asking {
            Some(asking) if got.is_err() => asking.unanswered(),
            _ => {}
        }
        if check && got.is_ok() {
            check_passed(host);
        }
        // The call ran out before the user's time did: the tab stays for them, and the next call
        // takes it up (ADR 0091). Only for a wait that ran out, not for a lost tab, nor with
        // nobody to ask.
        if deadline < full && got.as_ref().err() == Some(&late()) {
            let host = url.host_str().unwrap_or_default().to_owned();
            // One tab stays per host, unless it is gone or answered: of two, the one held first
            // (ids only grow), which the user has had the longest. `close` lets go of this one
            // when it is the other.
            self.let_go(&host, &load.marks).await;
            let mut left = lock(&self.left_open);
            if left.get(&host).is_none_or(|&other| tab < other) {
                std::mem::forget(close);
                if let Some(later) = left.insert(host, tab) {
                    self.browser.release(later);
                }
            }
            return Err(Some(
                "ssoxy stopped waiting so that this answer reaches you, and left the tab open: \
                 call again once they have answered it."
                    .into(),
            ));
        }
        got
    }

    /// Logs a bot check on `host` that reaches the user, and rests the host (ADR 0109).
    fn check_reached(&self, host: &str) {
        ssoxy_core::log::check(host);
        if let Some(dir) = &self.pace_dir {
            pace::checked(dir, host);
        }
    }

    /// The tab to wait in for a check at `host`, given `tab`, the one this load holds: the one
    /// an earlier call left for the user (ADR 0091), while it is open, as they may be answering
    /// it. The other one goes, and both do if the call is cancelled during the look.
    async fn take_up(&self, host: &str, tab: u64, marks: &Arc<Marks>) -> u64 {
        let Some(old) = lock(&self.left_open).remove(host) else {
            return tab;
        };
        let (new, old) = (Release(&*self.browser, tab), Release(&*self.browser, old));
        let (kept, other) = match self.is_open(old.1, marks).await {
            true => (old, new),
            false => (new, old),
        };
        drop(other);
        let tab = kept.1;
        std::mem::forget(kept);
        tab
    }

    /// Lets go of the tab left for the user at `host` once a look shows that it no longer needs
    /// them, or finds it gone. Another load of the host says nothing about it: theirs may be a
    /// sign-in half typed.
    async fn let_go(&self, host: &str, marks: &Arc<Marks>) {
        let Some(tab) = lock(&self.left_open).get(host).copied() else {
            return;
        };
        let done = match self.browser.peek(tab, Peek::Check(marks.clone())).await {
            Ok(look) => !marks.needs_user(&look),
            Err(e) => e.is::<Gone>(),
        };
        let mut left = lock(&self.left_open);
        if done && left.get(host) == Some(&tab) {
            left.remove(host);
            self.browser.release(tab);
        }
    }

    /// Whether a held tab still answers a look.
    async fn is_open(&self, tab: u64, marks: &Arc<Marks>) -> bool {
        let look = self.browser.peek(tab, Peek::Check(marks.clone())).await;
        !matches!(look, Err(e) if e.is::<Gone>())
    }

    /// Asks the user to answer `what` in the held tab `tab` of their own browser, then waits for
    /// `watch` to say they did, until `deadline`. ssoxy brings the tab to the front and asks them,
    /// through the MCP host when it can ask, else by a notification and a line on stderr, when
    /// somebody is there ([`Web::attended`]); and tells the host `waiting` every [`TICK`] when it
    /// asked to hear. Why not, when they didn't: `None` when nobody could be asked.
    pub(crate) async fn wait_for_user<T>(
        &self,
        tab: u64,
        what: &str,
        waiting: &str,
        deadline: tokio::time::Instant,
        watch: impl Future<Output = Result<T, Option<String>>>,
    ) -> Result<T, Option<String>> {
        let ask = ASK.try_with(Arc::clone).ok();
        // Nobody to ask: the call stops here, as `needs_user`, and the tab closes (ADR 0038).
        if ask.is_none() && !self.attended {
            return Err(None);
        }
        match self.browser.front(tab).await {
            Err(err) if err.is::<Gone>() => {
                return Err(Some(format!("ssoxy lost the tab: {err:#}")));
            }
            Err(err) => {
                return Err(Some(format!(
                    "ssoxy could not bring it to the front in the user's browser: {err:#}"
                )));
            }
            Ok(()) => {}
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let then = goes_on("It goes on by itself once the page is past it", left);
        let text = format!(
            "{what} in a tab of your browser, which ssoxy brought to the front. Answer it \
             there: ssoxy never answers one for you. {then}"
        );
        ssoxy_core::notify::tell("needs you", &text);
        let _pending = Pending::new(Code::NeedsUser);
        let answered = async {
            if let Some(ask) = ask {
                match tokio::time::timeout_at(deadline, ask.ask(&text)).await {
                    Ok(true) => {}
                    Ok(false) => return Err(Some("The user chose not to answer it.".into())),
                    Err(_) => return Err(late()),
                }
            }
            watch.await
        };
        reporting(waiting, Duration::ZERO, answered).await
    }

    /// The page at `url` in the held tab once it no longer needs the user, looking every
    /// [`POLL`] until `deadline`: `None` then, or why ssoxy lost the tab.
    async fn watch(
        &self,
        tab: u64,
        url: &Url,
        load: &Load,
        found: &impl Fn(&Page) -> bool,
        reads: &mut u32,
        deadline: tokio::time::Instant,
    ) -> Result<Page, Option<anyhow::Error>> {
        // The look the last whole-page read was for: another read only once it changes, a page
        // that fills in included.
        let mut read_for: Option<(String, String, String, String)> = None;
        // A look every POLL, the last one at the deadline.
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(POLL.min(left)).await;
            let marks = &load.marks;
            let past = match self.browser.peek(tab, Peek::Check(marks.clone())).await {
                Ok(look) if !marks.needs_user(&look) => true,
                // Only a captcha's widget: the whole page tells, by the same rule as the first
                // load (`Marks::check` with the load's reader). Never a page outside the scope.
                Ok(look) if marks.by_captcha_html(&look) => {
                    let key = (look.url.to_string(), look.title, look.html, look.state);
                    let inside = load.scope.allows(look.url.host_str().unwrap_or_default());
                    if inside && read_for.as_ref() != Some(&key) {
                        match self.browser.peek(tab, Peek::Snapshot).await {
                            Ok(page) => {
                                read_for = Some(key);
                                match marks.check(&page, found(&page)) {
                                    Ok(()) => true,
                                    Err(e) => e.page().is_none(),
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    }
                }
                Ok(_) => false,
                Err(err) if err.is::<Gone>() => return Err(Some(err)),
                // A navigation in flight, as the user answers: look again.
                Err(_) => false,
            };
            if past {
                let read = Peek::Read(url.clone(), Box::new(load.clone()));
                let page = self.browser.peek(tab, read).await.map_err(Some)?;
                *reads += 1;
                // The read loads the asked page, which some sites send back to their check
                // (#391): when a look sees that, it is the user's to answer again.
                if *reads < READS
                    && marks
                        .check(&page, found(&page))
                        .is_err_and(|e| e.page().is_some())
                    && (self.browser.peek(tab, Peek::Check(marks.clone())).await)
                        .ok()
                        .is_none_or(|look| marks.needs_user(&look))
                {
                    continue;
                }
                return Ok(page);
            }
        }
        Err(None)
    }

    /// Tells the user, once per site and run, that `url` needs them: a captcha, a sign-in or a
    /// consent page (`e`) that ssoxy never answers for them. A line on stderr and a desktop
    /// notification with what `error`, the answer, has them do (`refused` knows the cause: the
    /// extension may be what keeps the session out): not at all when there is nothing for them
    /// to do, or when their yes already has the page load again. Only the `user` text, which
    /// names the site: the card an overlay draws cuts a long text, and what they have to do must
    /// not be what it cuts.
    fn tell_user(&self, url: &Url, e: &Refusal, error: &anyhow::Error) {
        if e.page().is_none() || error.is::<Granted>() {
            return;
        }
        let Some(user) = Failure::of(error).user else {
            return;
        };
        let text = crate::failure::sentence(&user);
        if lock(&self.told).insert(url.host_str().unwrap_or_default().into()) {
            #[cfg(test)]
            TOLD.with(|t| t.borrow_mut().push(text.clone()));
            ssoxy_core::notify::tell("needs you", &text);
        }
    }

    /// Whether reading the user's cookies takes their screen, as `capture` does.
    fn seeding_takes_screen(&self) -> bool {
        (self.cookies.as_ref()).is_some_and(|c| c.sign_in().takes_screen)
    }

    /// Copies the user's cookies for `url` into ssoxy's browser, as the config's method reads
    /// them from their browser. Whether it copied any. An error when they could not be read (a
    /// locked keyring, a declined capture) and a [`NoCookies`] when they are not signed in there,
    /// with the source's words: what it says of where to look is the user's to read.
    async fn seed(&self, url: &Url) -> Result<bool> {
        let Some(source) = self.cookies.clone() else {
            return Ok(false);
        };
        let host = url.host_str().unwrap_or_default().to_owned();
        let target = url.clone();
        // A capture waits for the user's answer and then takes a few seconds.
        let (what, first) = match self.seeding_takes_screen() {
            true => (
                format!("Waiting for the user to let ssoxy copy their {host} session on screen"),
                Duration::ZERO,
            ),
            false => (
                format!("Copying the user's {host} session from their browser"),
                Duration::from_secs(1),
            ),
        };
        let read = tokio::task::spawn_blocking(move || source.load(&target));
        let found = match reporting(&what, first, read).await {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => return Err(e),
            Err(e) => bail!("reading the session stopped unexpectedly: {e}"),
        };
        if found.cookies.is_empty() {
            return Ok(false);
        }
        let domains: Vec<String> = (found.cookies.iter())
            .filter(|c| c.partition_key.is_none() && belongs(c, &host))
            .map(|c| c.domain.clone())
            .collect();
        self.browser.seed(&host, found.cookies).await?;
        lock(&self.copied).extend(domains);
        Ok(true)
    }

    /// The page at `url` as Markdown, `max_length` characters from `start_index`. Its URL and
    /// title come cut to [`URL_MAX`] and [`TITLE_MAX`] characters. The blocks the catalog marks
    /// `private` are not in it.
    pub async fn fetch(
        &self,
        url: &str,
        extract: Extract,
        start_index: usize,
        max_length: usize,
    ) -> Result<Fetched> {
        let fetch = self.fetch_showing(url, extract, start_index, max_length, false);
        fetch.await
    }

    /// [`Web::fetch`], with the blocks the catalog marks `private` too when `show_private`.
    pub async fn fetch_showing(
        &self,
        url: &str,
        extract: Extract,
        start_index: usize,
        max_length: usize,
        show_private: bool,
    ) -> Result<Fetched> {
        self.in_call(async {
            at_least_one("max_length", max_length)?;
            let url = Url::parse(url).map_err(|e| {
                Failure::new(Code::InvalidInput, format!("`{url}` is not a URL: {e}"))
            })?;
            let r = self.rendered(&url, extract, show_private).await?;
            // No text at all is no answer: the agent can't tell it from a page that is blank.
            if r.is_blank() {
                let f = Failure::empty(r.url.as_str(), &r.doc.title, &r.content_type);
                let f = f.host(r.url.host_str().unwrap_or_default());
                return Err(self.loaded_failure(f).await.into());
            }
            // A page that led elsewhere: a canonical address, a product behind an ad's click
            // counter, or a removed listing's store search. What follows is that other page. A
            // catalog redirect's target is meant.
            if self.sites.redirect(&url).is_none() && moved(&url, &r.url) {
                note(format!(
                    "{} led to {}: what follows is that page.",
                    crate::page::short(url.as_str()),
                    crate::page::short(r.url.as_str())
                ));
            }
            if r.doc.hollow {
                // Only the first part lists `products`.
                let held = match start_index == 0 && !r.products.0.is_empty() {
                    true => " `products` lists what the page's data holds.",
                    false => "",
                };
                note(format!(
                    "{}: the page's main part shows no text (its scripts hadn't drawn it), so \
                     `content` may be only what surrounds it.{held}",
                    r.url.host_str().unwrap_or_default()
                ));
            }
            let total = r.doc.markdown.chars().count();
            let (content, next) = markdown::window(&r.doc.markdown, start_index, max_length);
            let (products, products_total) = match start_index {
                0 => {
                    let variants = r.products.0.iter().any(|p| p.variant.is_some());
                    // To pick a variant takes them all.
                    let most = if variants { items::ITEMS_MAX } else { PRODUCTS };
                    let (mut shown, total) = first(&r.products, most);
                    shorten_repeated_titles(&mut shown);
                    (shown, (!r.products.0.is_empty()).then_some(total))
                }
                _ => (Vec::new(), None),
            };
            let price_history = r.history.clone().filter(|_| start_index == 0);
            // A page sets both, as long as it likes.
            Ok(Fetched {
                url: crate::page::address(&r.url, URL_MAX),
                title: crate::page::line(&r.doc.title, TITLE_MAX),
                content: content.to_owned(),
                start_index,
                next_start_index: next,
                total_length: total,
                products,
                products_total,
                price_history,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }

    /// The page at `key` from the cache, or else from `load`, kept for the next read unless
    /// it came back empty. A call that needs a page another is loading gets that load's
    /// result, an error or an empty page too, and tells the host it waits. `load` comes boxed:
    /// a page's load is several KB, and held here by value it made `fetch`'s future 65 KB, past
    /// a debug test thread's stack.
    async fn page(
        &self,
        key: PageKey,
        load: Pin<Box<impl Future<Output = Result<Rendered>>>>,
    ) -> Result<Arc<Rendered>> {
        if let Some(r) = lock(&self.pages).get(&key) {
            return Ok(r);
        }
        let holding = Holding {
            loading: &self.loading,
            key: &key,
            sharing: Some(Arc::clone(
                lock(&self.loading).entry(key.clone()).or_default(),
            )),
        };
        let sharing = holding.sharing.as_ref().expect("held until dropped");
        let loads = std::sync::atomic::AtomicBool::new(false);
        let got = sharing.get_or_init(|| async {
            loads.store(true, std::sync::atomic::Ordering::Relaxed);
            // Loaded by a call that looked in the cache before this one did.
            if let Some(r) = lock(&self.pages).get(&key) {
                return Ok(r);
            }
            // The load says if a page of it came with no session (ADR 0066).
            let (loaded, anonymous) = ANONYMOUS
                .scope(std::cell::Cell::new(false), async {
                    let loaded = load.await;
                    (loaded, ANONYMOUS.with(std::cell::Cell::get))
                })
                .await;
            let got = match loaded {
                Ok(r) => Ok(Arc::new(r)),
                Err(e) => Err(self.loaded_failure(Failure::of(&e)).await),
            };
            // Not a blank page: it fails as `empty_page`, which says to look again soon. Nor one
            // that loaded with no session: the user may allow its site next, and their own load
            // of it shows then.
            if let Ok(r) = &got
                && !r.is_blank()
                && !anonymous
            {
                lock(&self.pages).put(key.clone(), r.clone());
            }
            // From here, a call reads the cache, or loads anew what failed or came back empty.
            lock(&self.loading).remove(&key);
            got
        });
        // Its own load reports its own waits.
        let what = format!("Waiting for another call to load {}", key.0);
        let loader = || loads.load(std::sync::atomic::Ordering::Relaxed);
        let got = reporting_unless(&what, TICK, loader, got);
        // The call that loads it may have more time than this one, or none set.
        // shortcut: one that joined late gets the loader's `timed_out` with time of its own left;
        // it loads anew when called again.
        let got = async { got.await.clone().map_err(Into::into) };
        in_time(&key.0, SHARED_GRACE, got).await
    }

    async fn rendered(
        &self,
        url: &Url,
        extract: Extract,
        show_private: bool,
    ) -> Result<Arc<Rendered>> {
        let key = (url.to_string(), Reader::Page(extract, show_private));
        let load = Box::pin(self.render(url, extract, show_private));
        self.page(key, load).await
    }

    async fn render(&self, url: &Url, extract: Extract, show_private: bool) -> Result<Rendered> {
        // A page of a defined site loads in the browser its definition names.
        let backend = self.sites.backend(url);
        let capture = (self.sites.product_page(url))
            .and_then(|s| s.capture())
            .map(|r| r.path.as_str());
        let load = Load {
            ready: self.sites.ready(url),
            capture: capture.map(Into::into),
            show_private,
            body: true,
            ..Load::default()
        };
        let (doc, page) = self
            .visit(url, load, backend, |p| {
                if p.content_type.ends_with("pdf") {
                    return (None, Ok(true));
                }
                let drop = (self.sites.product_page(&p.url))
                    .and_then(|s| s.product.as_ref())
                    .map_or(&[][..], |d| &d.drop);
                let doc = match &p.body {
                    // No web page to convert: the answer is the body.
                    Some(body) => markdown::Doc {
                        title: String::new(),
                        markdown: body.clone(),
                        hollow: false,
                    },
                    // A store's page without the tracking on its links.
                    None => {
                        let clean = self.sites.owner(&p.url).map(|s| s.cleaner());
                        markdown::convert_cleaned(&p.html, &p.url, extract, drop, &|u| {
                            clean.as_ref().and_then(|clean| clean(u))
                        })
                    }
                };
                let found = doc.markdown.chars().count() > 1500;
                (Some(doc), Ok(found))
            })
            .await?;
        let short = crate::page::short(url.as_str());
        let host = page.host().to_owned();
        if matches!(page.status, 404 | 410) {
            let f = Failure {
                status: Some(page.status),
                ..Failure::new(
                    Code::HttpStatus,
                    format!("{short} does not exist (HTTP {})", page.status),
                )
                .host(host.clone())
                .agent("Check the URL, or `search` for the page.")
            };
            return Err(f.into());
        }
        if let Some(f) = server_error(&page, url) {
            return Err(f.into());
        }
        let doc = match doc {
            Some(doc) => doc,
            None => self.pdf_doc(url, &page).await?,
        };
        let (mut described, listed) = sites::described(&page);
        let site = self.sites.product_page(&page.url);
        let own = site.and_then(|s| s.product(&page).map(|item| (s, item)));
        // The delivery estimate, which schema.org seldom says, from the store's definition: only
        // where the page describes one product, so that it is that one's.
        if let (Some((_, item)), [one]) = (&own, described.as_mut_slice())
            && let Some(shipping) = item.get("shipping")
        {
            one.entry("shipping".into()).or_insert(shipping.clone());
        }
        // A store's product page that says nothing in schema.org is read with its definition. One
        // that reads the page's own object (`product.data`) is answered over schema.org's too
        // when it has a price or says the price is gone, or schema.org has none (docs/adr/0113).
        let none_described = described.is_empty();
        let priced = |p: &[Product]| p.iter().any(|p| p.price.is_some());
        let schema = items::products(described, page.host(), Default::default());
        let products = own
            .filter(|(s, _)| none_described || s.reads_own_data())
            .map(|(s, item)| items::products(vec![item], &s.id, s.product_style()))
            .filter(|(own, _)| {
                let says = priced(own) || own.iter().any(Product::expired) || !priced(&schema.0);
                !own.is_empty() && (none_described || says)
            })
            .unwrap_or(schema);
        let history = (self.sites.owner(&page.url)).and_then(|s| s.price_history(&page));
        // Every variant, in place of the one the page describes.
        let products = match site {
            Some(s) => self.variants(s, (url, capture), &page, products),
            None => products,
        };
        // Results a tab in the background never drew: the site's definition reads them from the
        // page's data, as `products` does.
        let products = match self.sites.owner(&page.url) {
            Some(s) if doc.hollow && products.0.is_empty() => {
                let found = s.read(&page, "").map(|(items, _)| items);
                items::products(found.unwrap_or_default(), &s.id, s.style_of(false))
            }
            _ => products,
        };
        Ok(Rendered {
            products,
            history,
            listed: items::hits(listed),
            url: page.url,
            content_type: page.content_type,
            doc,
        })
    }

    /// The text of a PDF ssoxy fetched, as a page's Markdown (ADR 0098).
    async fn pdf_doc(&self, url: &Url, page: &Page) -> Result<markdown::Doc> {
        let (Some(exe), Some(pdf)) = (&self.pdf_reader, &page.pdf) else {
            return Err(crate::browser::a_pdf(url).host(page.host()).into());
        };
        let name = crate::page::short(url.as_str());
        let text = crate::pdf::text(exe, pdf.0.clone(), crate::pdf::WITHIN, &name).await?;
        Ok(markdown::Doc {
            title: String::new(),
            markdown: text,
            hollow: false,
        })
    }

    /// The results on `site`'s page at `url`, read with its definition and kept as
    /// [`Web::rendered`] keeps pages, so the next ten of them need no new load.
    async fn listing(&self, site: &Site, url: &Url, query: &str) -> Result<Arc<Rendered>> {
        let key = (url.to_string(), Reader::Site(site.id.clone()));
        self.page(
            key,
            Box::pin(async {
                let (items, _, at, _) = self.read(site, url, query).await?;
                Ok(Rendered {
                    url: at,
                    content_type: String::new(),
                    doc: markdown::Doc {
                        title: String::new(),
                        markdown: String::new(),
                        hollow: false,
                    },
                    products: (Vec::new(), 0),
                    history: None,
                    listed: items::hits(items),
                })
            }),
        )
        .await
    }

    /// Searches one site with its own search: a `site` definition called `site`, or else the
    /// site at that domain or URL through its OpenSearch description. Each `page` lists ten
    /// results: the site's results page that holds them, which stays cached, sliced. A site
    /// that turns no pages has no more past its first.
    pub async fn search_site(&self, site: &str, query: &str, page: u32) -> Result<SiteSearched> {
        self.in_call(async {
            given(query)?;
            // By its id, or by the domain or URL an agent has from a result: a site with a
            // definition is searched with it, with no page loaded first to look for OpenSearch.
            let defined = self
                .sites
                .of(Kind::Site)
                .find(|s| s.id == site)
                .or_else(|| {
                    let home = home(site).ok()?;
                    let host = home.host_str().unwrap_or_default();
                    // A results host another tool searches stays that tool's: a `site` entry
                    // there searches something else, and is named by its id.
                    let mut sites = self.sites.of(Kind::Site);
                    sites.find(|s| serves(s, host) && !self.searched_by_another(s))
                });
            let (name, template) = match defined {
                Some(s) => (s.id.clone(), String::new()),
                None => {
                    // Before `home`, which refuses a bare id.
                    if let Some(f) = self.searched_elsewhere(site, query) {
                        return Err(f.into());
                    }
                    let home = home(site)?;
                    let template = self.opensearch(&home).await?;
                    (home.host_str().unwrap_or_default().to_owned(), template)
                }
            };
            // The site's results page `n`, from 1, if ssoxy can turn to it.
            let url_of = |n: u32| match defined {
                Some(s) if n > 1 && s.paging.is_none() => Ok(None),
                Some(s) => s.url(query, n).map(Some),
                None => opensearch_url(&template, query, n),
            };
            let load = async |url: &Url| match defined {
                Some(s) => self.listing(s, url, query).await,
                None => self.rendered(url, Extract::Auto, false).await,
            };
            // How the page cache keys this site's pages: read with its definition, or as any page.
            let reader = match defined {
                Some(s) => Reader::Site(s.id.clone()),
                None => Reader::Page(Extract::Auto, false),
            };
            let one_page = url_of(2)?.is_none();
            let want = page.max(1) as usize - 1;
            // Tool pages, results and products on the site's pages before `n`, the results past
            // the ones kept of each, and the pages whose counts weren't known.
            let (mut tool, mut results, mut products, mut dropped, mut fresh) = (0, 0, 0, 0, 0);
            let mut last = None;
            for n in 1.. {
                let Some(url) = url_of(n)? else { break };
                // Counts a read of the page could change are trusted only for pages passed
                // over: one that may hold `want` is read, counted and answered from that read.
                let key = (url.to_string(), reader.clone());
                let (mut read, known) = (None, lock(&self.counted).get(&key));
                let counts = match known {
                    Some(c) if want >= tool + c.tools => c,
                    _ => {
                        fresh += usize::from(known.is_none());
                        if fresh > WALK {
                            bail!(
                                "page {page} lies past the {WALK} of {name}'s results pages \
                                 ssoxy reads anew in one call; ask for page {page} again to \
                                 read on"
                            );
                        }
                        let r = load(&url)
                            .await
                            .with_context(|| format!("reading {name}'s results page {n}"))?;
                        let c = Counts::of(&r);
                        // An empty page may list results on the next read: it ends no walk later.
                        if !c.empty {
                            lock(&self.counted).put(key, c.clone());
                        }
                        read = Some(r);
                        c
                    }
                };
                if counts.empty {
                    last = Some(counts);
                    break;
                }
                dropped += counts.dropped;
                if let Some(r) = read
                    && want < tool + counts.tools
                {
                    let skip = (want - tool) * RESULTS;
                    let structured = !(r.listed.0.is_empty() && r.products.0.is_empty());
                    let text = (!structured && !r.doc.markdown.is_empty())
                        .then(|| markdown::window(&r.doc.markdown, 0, SITE_CONTENT));
                    return Ok(SiteSearched {
                        site: name,
                        url: crate::page::address(&r.url, URL_MAX),
                        results_first: results + skip + 1,
                        results: (r.listed.0.iter().skip(skip).take(RESULTS).cloned()).collect(),
                        results_total: results + r.listed.0.len(),
                        products_first: products + skip + 1,
                        products: (r.products.0.iter().skip(skip).take(RESULTS).cloned()).collect(),
                        products_total: products + r.products.0.len(),
                        more: !one_page,
                        one_page,
                        past_end: false,
                        dropped,
                        content: text.map(|(part, _)| part.to_owned()),
                        total_length: text.map(|_| r.doc.markdown.chars().count()),
                        next_start_index: text.and_then(|(_, next)| next),
                        via: self.loaded().await,
                        warnings: self.warnings(),
                    });
                }
                (tool, results, products) = (
                    tool + counts.tools,
                    results + counts.results,
                    products + counts.products,
                );
                last = Some(counts);
            }
            // Past the site's last page: none to turn to, or one with nothing on it.
            let last = last.context("a site's first results page")?;
            Ok(SiteSearched {
                site: name,
                url: last.url,
                results_first: results + 1,
                results: Vec::new(),
                results_total: results,
                products_first: products + 1,
                products: Vec::new(),
                products_total: products,
                more: false,
                one_page,
                past_end: tool > 0,
                dropped,
                content: None,
                total_length: None,
                next_start_index: None,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }

    /// Whether a store or engine definition searches the same results host as `site`.
    fn searched_by_another(&self, site: &Site) -> bool {
        (self.sites.of(Kind::Search).chain(self.sites.of(Kind::Shop)))
            .any(|other| other.host() == site.host())
    }

    /// A [`Code::WrongTool`] failure for a site that another tool reads with its definition: the
    /// one whose id is `site`, or else an engine or a store whose results host is the host of
    /// `site`, or whose results host's domain is, bare or with `www.`.
    fn searched_elsewhere(&self, site: &str, query: &str) -> Option<Failure> {
        let host = home(site)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        let at = |s: &&Site| host.as_deref().is_some_and(|h| serves(s, h));
        let found = (self.sites.iter().find(|s| s.id == site && s.kind.is_some()))
            .or_else(|| self.sites.of(Kind::Search).find(at))
            .or_else(|| self.sites.of(Kind::Shop).find(at))?;
        let id = &found.id;
        let query = serde_json::to_string(query).unwrap_or_default();
        let (tool, args) = match found.kind? {
            Kind::Search => ("search", format!("`query: {query}` and `engine: \"{id}\"`")),
            Kind::Shop => (
                "search_products",
                format!("`query: {query}` and `sources: [\"{id}\"]`"),
            ),
            Kind::Stay => (
                "search_stays",
                format!("`sources: [\"{id}\"]`, `place`, `checkin` and `checkout`"),
            ),
            Kind::Flight => (
                "search_flights",
                format!("`sources: [\"{id}\"]`, `from`, `to` and `depart`"),
            ),
            Kind::Promo => ("search_promos", format!("`sources: [\"{id}\"]`")),
            Kind::Cashback => ("search_cashback", "`store`, a store's name".to_owned()),
            Kind::Site => return None,
        };
        let name = host.as_deref().unwrap_or(site);
        let mut f = Failure::new(
            Code::WrongTool,
            format!("{name} is searched with `{tool}`, which reads its results as they are"),
        )
        .agent(format!("Call `{tool}` with {args}."));
        f.host = host;
        Some(f)
    }

    /// The search URL template `home`'s site describes in its OpenSearch description, linked
    /// from its home page (`<link rel="search" type="application/opensearchdescription+xml">`).
    async fn opensearch(&self, home: &Url) -> Result<String> {
        let host = home.host_str().unwrap_or_default().to_owned();
        if let Some(t) = lock(&self.searches).get(&host) {
            return Ok(t.clone());
        }
        let load = Load {
            linked: Some(OPENSEARCH.into()),
            ..Load::default()
        };
        let backend = self.sites.backend(home);
        let ((), page) = self.visit(home, load, backend, |_| ((), Ok(true))).await?;
        let link = opensearch_link(&page).ok_or_else(|| {
            Failure::new(
                Code::Unsupported,
                format!(
                    "{host} does not describe its search (no OpenSearch link on {}).",
                    crate::page::short(page.url.as_str())
                ),
            )
            .host(&host)
            .agent(format!("Call `search` with `site:{host}` in the query."))
            .user(format!(
                "to search {host} with its own search box, describe it as a `site` in ssoxy's \
                 sites folder (https://ssoxy.felipecrs.com/web/sites/)."
            ))
        })?;
        // The page fetches it: a browser tab would download the file, and Wikipedia, for one,
        // turns plain HTTP clients away (403).
        let description = page.linked.as_deref().unwrap_or_default();
        let template = opensearch_template(description).with_context(|| {
            format!(
                "{} has no search URL for web pages",
                crate::page::short(link.as_str())
            )
        })?;
        lock(&self.searches).insert(host, template.clone());
        Ok(template)
    }

    /// Searches `stores` (every default store when empty) side by side for `query`.
    pub async fn shop(
        &self,
        query: &str,
        stores: &[String],
        sort: Sort,
        per_store: usize,
    ) -> Result<Shopped> {
        self.in_call(async {
            given(query)?;
            at_least_one("per_source", per_store)?;
            let (chosen, skipped) = self.chosen(Kind::Shop, Some(stores)).await?;
            if chosen.is_empty() {
                // Left out, each, because it needs the user's browser.
                let none = "no store is defined";
                return Err(self
                    .none_chosen(&skipped, none, "no store can be searched now")
                    .into());
            }
            let answers = join_all(chosen.iter().map(|s| async move {
                let url = s.url(query, 1)?;
                let got = self.read(s, &url, query).await;
                anyhow::Ok((
                    *s,
                    url,
                    got.map(|(items, _, _, requested)| {
                        items::products(items, &s.id, s.style_for(requested))
                    }),
                ))
            }))
            .await;
            let mut lists = Vec::new();
            let mut stores = Vec::new();
            for answer in answers {
                let (s, url, got) = answer?;
                let (found, matching, more, error) = match got {
                    // `total` counts past the ITEMS_MAX kept, so a cap at it shows too.
                    Ok((mut found, total)) => {
                        let more = total > per_store;
                        for p in &mut found {
                            p.loose = !sites::holds_every_word(&p.title, query);
                            p.by_seller = s.sold_by == sites::SoldBy::Seller;
                        }
                        let matching = found.iter().filter(|p| !p.related).count();
                        // A store's matches before the other products it shows, and by price, deals
                        // still on before expired ones and titles that hold the query before the
                        // rest, so the cut keeps them. Each group stays in the store's order.
                        let by_price = sort == Sort::Price;
                        found.sort_by_key(|p| {
                            (by_price && p.expired(), p.related, by_price && p.loose)
                        });
                        found.truncate(per_store);
                        (found, matching, more, None)
                    }
                    // The answer's `via` says how every store loaded.
                    Err(e) => (Vec::new(), 0, false, Some(Failure::of(&e).without_via())),
                };
                stores.push(StoreAnswer {
                    store: s.id.clone(),
                    url: url.into(),
                    products_total: matching,
                    more,
                    pages_read: u32::from(error.is_none()),
                    error,
                });
                lists.push(found);
            }
            said_once(&mut stores);
            Ok(Shopped {
                products: merge_products(lists, sort, |p| p.price),
                stores,
                skipped,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }

    /// The stores `site` lists on its index page, each as a hit: its name and its page. Kept as
    /// pages are. Empty when it has no index or the page can't be read: the answer that wanted
    /// the list goes without it.
    async fn stores_of(&self, site: &Site) -> Vec<Hit> {
        let Some(index) = &site.index else {
            return Vec::new();
        };
        let Ok(url) = Url::parse(&index.url) else {
            return Vec::new();
        };
        let key = (url.to_string(), Reader::Site(format!("{}/index", site.id)));
        let load = async {
            let (items, page) = self
                .visit(&url, index.load(), site.browser, |p| {
                    let items = index.read(p);
                    let found = !items.is_empty();
                    (items, Ok(found))
                })
                .await?;
            Ok(Rendered {
                url: page.url,
                content_type: page.content_type,
                doc: markdown::Doc {
                    title: String::new(),
                    markdown: String::new(),
                    hollow: false,
                },
                products: (Vec::new(), 0),
                history: None,
                listed: items::hits(items),
            })
        };
        match self.page(key, Box::pin(load)).await {
            Ok(r) => r.listed.0.clone(),
            Err(_) => Vec::new(),
        }
    }

    /// What each cashback site and points program pays at `store`; with `history`, what each paid
    /// over the last 30 days too.
    pub async fn cashback(&self, store: &str, history: bool) -> Result<Cashback> {
        self.in_call(async {
            let (sites, skipped) = self.chosen(Kind::Cashback, None).await?;
            let Some(source) = sites.first().copied() else {
                let none = "no cashback site is defined";
                return Err(self
                    .none_chosen(&skipped, none, "no cashback site can be read now")
                    .into());
            };
            let (store, url, link, mut offers) = self.offers_at(source, store).await?;
            let mut skipped = Vec::new();
            if history
                && let Err(e) = self
                    .history(source, &url, link.as_deref(), &mut offers)
                    .await
            {
                skipped.push(Skipped {
                    site: source.id.clone(),
                    error: Failure::of(&e).without_via(),
                });
            }
            Ok(Cashback {
                store,
                url: url.into(),
                offers,
                skipped,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }

    /// The store as the cashback site `source` names it, its page there, the link that page has
    /// to the store's rate history, and what each program pays at it, best first within each kind:
    /// [`Web::cashback`] without the answer around it, so a search can price its results with it
    /// inside its own call.
    pub(crate) async fn offers_at(
        &self,
        source: &Site,
        store: &str,
    ) -> Result<(String, Url, Option<String>, Vec<Offer>)> {
        {
            // A store's id in the catalog, as the cashback site names it, or else as the
            // catalog does; any other text is the name.
            let id = store.trim().to_lowercase();
            let shop = self.sites.get(Kind::Shop, &id).ok().map(|s| &s.name);
            let store = (source.stores.get(&id).or(shop)).map_or(store, String::as_str);
            let mut url = source.url(store, 1)?;
            let (items, mut about, at, _) = self.read(source, &url, store).await?;
            let mut offers = items::offers(items);
            if offers.is_empty() {
                // The store may be named otherwise there: as its list of stores writes it, with
                // its punctuation gone ("Trip.com" is `tripcom`), or without a domain at the end
                // ("Booking.com" is "Booking"), tried in that order.
                let list = self.stores_of(source).await;
                let listed = sites::named(&list, store).and_then(|h| Url::parse(&h.url).ok());
                let compact = Some(sites::fold(store)).filter(|n| !n.is_empty());
                let compact = compact.and_then(|n| source.url(&n, 1).ok());
                let bare = sites::without_domain(store).and_then(|n| source.url(&n, 1).ok());
                let mut tried = vec![url.clone()];
                // An address that fails to load, as a server error does, ends nothing: the next
                // may answer. The lookup goes on, and says so at the end.
                let mut failed = None;
                for other in [listed, compact, bare].into_iter().flatten() {
                    if tried.contains(&other) {
                        continue;
                    }
                    tried.push(other.clone());
                    match self.read(source, &other, store).await {
                        Ok((items, found, ..)) => {
                            offers = items::offers(items);
                            if !offers.is_empty() {
                                (url, about) = (other, found);
                                break;
                            }
                        }
                        // A `404` read with no session, the browser closed, keeps its status.
                        Err(e)
                            if matches!(
                                Failure::of(&e),
                                Failure {
                                    code: Code::HttpStatus | Code::Unfinished,
                                    ..
                                } | Failure {
                                    status: Some(404 | 410),
                                    ..
                                }
                            ) =>
                        {
                            failed.get_or_insert(e);
                        }
                        // A check, a sign-in or a browser that can't be reached ends it for the site.
                        Err(e) => return Err(e),
                    }
                }
                if offers.is_empty() {
                    // A page that didn't load leaves it unknown whether the store has cashback.
                    if let Some(e) = failed {
                        return Err(e);
                    }
                    let names = sites::closest(&list, store, 5);
                    let shown = (names.iter())
                        .map(|n| format!("`{n}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let close = match names.is_empty() {
                        true => String::new(),
                        false => format!(" Closest names there: {shown}."),
                    };
                    let pages = (tried.iter())
                        .map(|u| crate::page::short(u.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    // Its list of stores is a few of them, not the site's pages.
                    let more = match &source.index {
                        Some(index) => format!(
                            " {}'s list of stores ({}) shows only some of them, so it may still \
                             have a page for this one: `fetch` an address like the pages tried to \
                             check a spelling.",
                            source.name,
                            crate::page::short(&index.url)
                        ),
                        None => String::new(),
                    };
                    let such = match names.is_empty() {
                        true => String::new(),
                        false => format!(", such as {shown}"),
                    };
                    let f = Failure::new(
                        Code::NotFound,
                        format!(
                            "{} lists no cashback for `{store}` (pages tried: {pages}). The store \
                             may have none, or another name there.{close}",
                            source.name,
                        ),
                    )
                    .host(at.host_str().unwrap_or_default())
                    .agent(format!(
                        "Call again with `store` as {} writes it{such}.{more}",
                        source.name
                    ));
                    return Err(f.into());
                }
            }
            let named = about.remove("store");
            let named = named.map(|s| crate::page::line(&s, TITLE_MAX));
            let link = about.remove("history");
            Ok((named.unwrap_or_else(|| store.to_owned()), url, link, offers))
        }
    }
}

impl Answer for Searched {
    fn markdown(&self) -> String {
        Searched::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Answer for Fetched {
    fn markdown(&self) -> String {
        Fetched::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Answer for SiteSearched {
    fn markdown(&self) -> String {
        SiteSearched::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Answer for Shopped {
    fn markdown(&self) -> String {
        Shopped::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn failed(&self) -> bool {
        Shopped::failed(self)
    }

    fn partial(&self) -> bool {
        Shopped::partial(self)
    }
}

impl Answer for Cashback {
    fn markdown(&self) -> String {
        Cashback::markdown(self)
    }

    fn partial(&self) -> bool {
        !self.skipped.is_empty()
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// The answers as Markdown, the text an agent reads; `structuredContent` carries the same as JSON.
impl Searched {
    pub fn markdown(&self) -> String {
        if self.one_page && self.results.is_empty() {
            let (engine, url) = (net(&self.engine), net(&self.url));
            let out = format!(
                "No more results from {engine} ({url}): ssoxy can't turn its results pages."
            );
            return out;
        }
        let mut out = format!(
            "Results from {} ({}){}:\n",
            net(&self.engine),
            net(&self.url),
            first_of(self.results.len(), self.results_total)
        );
        out += &hits_markdown(&self.results, 1);
        if self.results.is_empty() {
            out += "\nNo results.";
        }
        for s in &self.skipped {
            out += &format!("\n\nSkipped {}", net(&s.to_string()));
        }
        out
    }
}

/// Whether `host` is `site`'s results host, or that host's domain: not every host of the
/// website, as its help pages' or developer docs' have searches of their own.
fn serves(site: &Site, host: &str) -> bool {
    site.host().is_some_and(|h| {
        let domain = psl::domain_str(&h).unwrap_or_default();
        h == host || domain == host || host.strip_prefix("www.") == Some(domain)
    })
}

/// `page`, loaded for `url`, when the site failed to serve it (HTTP 5xx): an `http_status`
/// failure that says when to try again.
fn server_error(page: &Page, url: &Url) -> Option<Failure> {
    let wait = crate::failure::RATE_LIMIT_WAIT_S;
    (500..=599).contains(&page.status).then(|| Failure {
        status: Some(page.status),
        retry_after_s: Some(wait),
        ..Failure::new(
            Code::HttpStatus,
            format!(
                "{} failed on the site's side (HTTP {})",
                crate::page::short(url.as_str()),
                page.status
            ),
        )
        .host(page.host())
        .agent(format!(
            "Try again in {wait} seconds, or use another source."
        ))
    })
}

/// Whether [`trace`] writes to stderr: in `mcp`, where the host keeps stderr as the server's log,
/// and not in the commands, whose stderr is the user's terminal.
pub static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Why the user's browser's trip from `given` through other sites stopped before `last`.
#[derive(Clone, Copy)]
enum Hops {
    /// More than [`MAX_HOPS`] sites.
    Many,
    /// It had already been to `last`.
    Loop,
    /// It had gone on for [`ANSWER_WITHIN`], the most one page may wait.
    Slow,
}

fn hops_stopped(given: &Url, last: &Url, why: Hops) -> Failure {
    let site = given.host_str().unwrap_or_default();
    let (given, last) = (
        crate::page::short(given.as_str()),
        crate::page::short(last.as_str()),
    );
    let minutes = ANSWER_WITHIN.as_secs() / 60;
    let ends = "Read the address it ends on, if you know it, or use another source.";
    let (code, why, agent) = match why {
        Hops::Loop => (
            Code::Unsupported,
            format!("{given} redirects in a loop: the browser keeps coming back to {last}"),
            "Use another source: the redirects never end.",
        ),
        Hops::Many => (
            Code::Unsupported,
            format!(
                "{given} sent the browser through more than {MAX_HOPS} other sites, and ssoxy \
                 stopped before {last}"
            ),
            ends,
        ),
        Hops::Slow => (
            Code::Unfinished,
            format!(
                "{given} sent the browser through other sites for {minutes} minutes, and ssoxy \
                 stopped before {last}"
            ),
            ends,
        ),
    };
    Failure::new(code, why).host(site).agent(agent)
}

/// One line on stderr for each browser a page tried, and how it went: MCP 2026-07-28 deprecates
/// log messages for stderr, which MCP hosts keep in the server's log (ADR 0020). A failure gives
/// its code and message, on one line of at most 300 characters: page text can't add lines.
fn trace(host: &str, by: &str, failed: &Failure) {
    let code = serde_json::to_value(failed.code).unwrap_or_default();
    let what = format!("{}: {}", code.as_str().unwrap_or("other"), failed.message);
    trace_line(host, by, &crate::page::line(&what, 300));
}

fn trace_loaded(host: &str, by: &str) {
    trace_line(host, by, "loaded");
}

/// Whether a page the extension refuses may load with no session in the quiet client (ADR 0066):
/// under the extension, for a page no action reads (`acting`), of a site that doesn't turn
/// automated clients away (`Backend::User`). A catalog site's pages are among them (ADR 0094):
/// only what turns out to need the session asks for it.
fn may_load_without_session(via: Via, acting: bool, backend: Backend) -> bool {
    via == Via::User && !acting && backend != Backend::User
}

/// Whether the quiet client may ask where a page's address goes when the extension won't say (ADR
/// 0066, amended): not for an action's page, nor a site that only the user's browser opens.
fn may_look_up(acting: bool, backend: Backend) -> bool {
    !acting && backend != Backend::User
}

/// How a page loads in `via`, as [`trace`] says it: `isolated`, without the user's session.
fn by(via: Via, isolated: bool) -> &'static str {
    match (via, isolated) {
        (Via::Own, false) => "ssoxy's own browser",
        (Via::Own, true) => "a private context of ssoxy's own browser",
        (Via::User, _) => "the user's browser",
    }
}

fn trace_line(host: &str, by: &str, what: &str) {
    let line = crate::printable(&format!("ssoxy web: {host} in {by}: {what}"));
    #[cfg(test)]
    TRACED.with(|t| t.borrow_mut().push(line.clone()));
    if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
        ssoxy_core::eprintln!("{line}");
    }
}

#[cfg(test)]
thread_local! {
    /// What [`trace`] wrote on this thread.
    static TRACED: std::cell::RefCell<Vec<String>> = Default::default();
}

/// With `SSOXY_WEB_DUMP` set to a folder: each page that ends refused or without what was
/// asked for, as ssoxy judged it, for debugging (https://ssoxy.felipecrs.com/web/errors/). `<time>-<n>-<host>.html` holds
/// its HTML and `.json` the rest. Set but empty is unset: not the working folder.
fn dump(page: &Page, via: Via, found: bool, verdict: &Result<(), Refusal>) {
    if let Some(dir) = std::env::var_os("SSOXY_WEB_DUMP").filter(|d| !d.is_empty()) {
        dump_to(std::path::Path::new(&dir), page, via, found, verdict);
    }
}

fn dump_to(
    dir: &std::path::Path,
    page: &Page,
    via: Via,
    found: bool,
    verdict: &Result<(), Refusal>,
) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let time = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
        .unwrap_or_default()
        .as_millis();
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // A host as a file name: `[::1]` isn't one on Windows.
    let host: String = (page.host().chars())
        .map(|c| match c.is_ascii_alphanumeric() || ".-".contains(c) {
            true => c,
            false => '_',
        })
        .collect();
    let name = format!("{time}-{n}-{host}");
    let about = serde_json::json!({
        "url": page.url.as_str(),
        "title": page.title,
        "status": page.status,
        "via": via,
        "found": found,
        "main_characters": crate::page::main_characters(&page.html),
        "refusal": verdict.as_ref().err().map(ToString::to_string),
    });
    let wrote = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(dir.join(format!("{name}.html")), &page.html))
        .and_then(|()| {
            let json = serde_json::to_vec_pretty(&about).unwrap_or_default();
            std::fs::write(dir.join(format!("{name}.json")), json)
        });
    if let Err(e) = wrote {
        ssoxy_core::eprintln!("ssoxy: can't write the page to {}: {e}", dir.display());
    }
}

/// Whether `got` is another page than `asked`: another host (`www.` aside) or path.
fn moved(asked: &Url, got: &Url) -> bool {
    let host = |u: &Url| {
        u.host_str()
            .unwrap_or_default()
            .trim_start_matches("www.")
            .to_owned()
    };
    let path = |u: &Url| u.path().trim_end_matches('/').to_owned();
    host(asked) != host(got) || path(asked) != path(got)
}

/// Results as a numbered list, each with its summary.
fn hits_markdown(hits: &[Hit], from: usize) -> String {
    let mut out = String::new();
    for (i, h) in hits.iter().enumerate() {
        out += &format!("\n{}. [{}]({})", from + i, net(&h.title), net(&h.url));
        if let Some(s) = &h.snippet {
            out += &format!("\n   {}", net(s));
        }
    }
    out
}

impl Fetched {
    pub fn markdown(&self) -> String {
        // The page's text as it is: `max_length` bounds it.
        let mut out = format!(
            "# {}\n<{}>\n\n{}",
            net(&self.title),
            net(&self.url),
            self.content
        );
        let end = self.start_index + self.content.chars().count();
        if let Some(next) = self.next_start_index {
            out += &format!(
                "\n\n---\nCharacters {}-{end} of {}. For more, call fetch again with \
                 start_index={next}.",
                self.start_index, self.total_length
            );
        }
        if !self.products.is_empty() {
            out += "\n\n---\nProducts on this page";
            out += &first_of(self.products.len(), self.products_total.unwrap_or(0));
            out += ":\n\n";
            out += &products_markdown(&self.products, 1);
        }
        if let Some(h) = &self.price_history {
            out += &history_markdown(h);
        }
        out
    }
}

/// A price history as a short block under a page's products.
fn history_markdown(h: &items::PriceHistory) -> String {
    let (from, to, days) = (net(&h.from), net(&h.to), h.days);
    let (now, low, low_on) = (h.latest, h.lowest, net(&h.lowest_on));
    let mut out = format!(
        "\n\nPrice history, {from} to {to} ({days} days): now {now:.2}, lowest {low:.2} \
         ({low_on}), usual {:.2}, highest {:.2}.",
        h.usual, h.highest
    );
    let lows: Vec<String> = h
        .lows
        .iter()
        .map(|l| format!("{} {:.2}", net(&l.date), l.price))
        .collect();
    if !lows.is_empty() {
        out += &format!("\nLows: {}.", lows.join(", "));
    }
    if let Some(note) = &h.note {
        out += &format!("\n{}", net(note));
    }
    out
}

/// The first `n` of `list`, and its total.
fn first<T: Clone>((list, total): &(Vec<T>, usize), n: usize) -> (Vec<T>, usize) {
    (list[..list.len().min(n)].to_vec(), *total)
}

/// A product's variants repeat its title, often a long one: only the first gives it whole.
fn shorten_repeated_titles(products: &mut [Product]) {
    let Some((first, rest)) = products.split_first_mut() else {
        return;
    };
    let repeats = |p: &&mut Product| p.variant.is_some() && p.title == first.title;
    for p in rest.iter_mut().filter(repeats) {
        p.title = crate::page::cut(&p.title, 30);
    }
}

/// " (the first `shown` of `total`)", when the list is cut short.
fn first_of(shown: usize, total: usize) -> String {
    match total > shown {
        true => format!(" (the first {shown} of {total})"),
        false => String::new(),
    }
}

impl SiteSearched {
    pub fn markdown(&self) -> String {
        let (site, url) = (net(&self.site), net(&self.url));
        let more = if self.more { " or more" } else { "" };
        // "11–20 of 48": where these stand among the site's.
        let of = |first: usize, shown: usize, total: usize| {
            let last = first + shown - 1;
            match self.one_page {
                true => format!("{first}–{last} of {total} on its first page"),
                false => format!("{first}–{last} of {total}{more}"),
            }
        };
        let mut out = if self.results.is_empty() && self.products.is_empty() {
            let total = self.results_total.max(self.products_total);
            let (pages, turn) = if self.one_page {
                ("first page shows", ", and ssoxy can't turn its pages")
            } else {
                ("pages show", "")
            };
            match (self.content.is_some(), total, self.one_page) {
                (true, ..) => format!("Results from {site} ({url}):\n"),
                (false, 0, _) if !self.past_end => format!("No results from {site} ({url})."),
                (false, 0, _) => {
                    format!("No more results from {site} ({url}): its {pages} only text{turn}.")
                }
                (false, _, false) => {
                    format!("No more results from {site} ({url}): it lists {total}.")
                }
                (false, _, true) => format!(
                    "No more results from {site} ({url}): its first page lists {total}{turn}."
                ),
            }
        } else {
            let mut out = match self.results.len() {
                0 => format!("Results from {site} ({url}):\n"),
                n => format!(
                    "Results {} from {site} ({url}):\n",
                    of(self.results_first, n, self.results_total)
                ),
            };
            out += &hits_markdown(&self.results, self.results_first);
            if !self.products.is_empty() {
                let (n, total) = (self.products.len(), self.products_total);
                out += &format!("\nProducts {}:\n", of(self.products_first, n, total));
                out += &products_markdown(&self.products, self.products_first);
            }
            if self.one_page {
                out += "\nssoxy can't turn this site's results pages.";
            }
            out
        };
        // The page's text as it is: at most SITE_CONTENT characters.
        if let Some(c) = &self.content {
            out += &format!("\n{c}");
        }
        if let (Some(next), Some(total)) = (self.next_start_index, self.total_length) {
            out += &format!(
                "\n\n---\nCharacters 0-{next} of {total}. For more, call fetch with `{url}` and \
                 start_index={next}."
            );
        }
        if self.dropped > 0 {
            out += &format!(
                "\n\nThe site's pages listed {} more, past the {} of each ssoxy keeps.",
                self.dropped,
                items::ITEMS_MAX
            );
        }
        out
    }
}

/// A failure the stores share, such as ssoxy's browser not starting, said in full once: each
/// later store with the same error names the first.
fn said_once(stores: &mut [StoreAnswer]) {
    for i in 1..stores.len() {
        let (before, rest) = stores.split_at_mut(i);
        // The site aside: ssoxy's browser that won't start fails every store's site alike.
        let unsited = |e: &Option<Failure>| e.clone().map(|e| Failure { host: None, ..e });
        let mine = unsited(&rest[0].error);
        let same = before
            .iter()
            .find(|t| mine.is_some() && unsited(&t.error) == mine);
        if let (Some(first), Some(e)) = (same, &mut rest[0].error) {
            let (host, hop) = (e.host.take(), e.hop);
            *e = Failure {
                host,
                hop,
                ..Failure::new(e.code, format!("the same as {}", first.store))
            };
        }
    }
}

/// What a session source said of finding no session, or of failing to read one, as an answer
/// quotes it: its first line (the lines under it list what it looked through), with an address
/// cut to where it points.
fn said(e: &anyhow::Error) -> String {
    ssoxy_core::log::redact_urls(&ssoxy_core::notify::first_line(e))
}

#[cfg(test)]
thread_local! {
    /// What [`Web::tell_user`] told on this thread.
    static TOLD: std::cell::RefCell<Vec<String>> = Default::default();
}

/// Whether `n` is zero, for `skip_serializing_if`.
fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Shopped {
    pub fn markdown(&self) -> String {
        let mut out = products_markdown(&self.products, 1);
        out += "\nStores:";
        for s in &self.stores {
            match &s.error {
                Some(e) => out += &format!("\n- {}: {}", net(&s.store), net(&e.to_string())),
                None => {
                    let (store, url) = (net(&s.store), net(&s.url));
                    match (s.products_total, s.more) {
                        (0, _) => out += &format!("\n- {store}: found nothing ({url})"),
                        (n, false) => out += &format!("\n- {store}: {n} products ({url})"),
                        (n, true) => out += &format!("\n- {store}: its first {n} products ({url})"),
                    }
                }
            }
        }
        for s in &self.skipped {
            out += &format!("\n- skipped {}", net(&s.to_string()));
        }
        out
    }
}

/// What a price comes to after a program pays back, as a list line says it after the price:
/// " (95.00 after Méliuz, 5% de Cashback)". Empty without one.
pub(crate) fn after_cashback(reward: &Option<items::Reward>, after: Option<f64>) -> String {
    match (reward, after) {
        (Some(r), Some(after)) => {
            format!(" ({after:.2} after {}, {})", net(&r.program), net(&r.rate))
        }
        _ => String::new(),
    }
}

/// Products as a numbered list, one line each.
fn products_markdown(products: &[Product], from: usize) -> String {
    let mut out = String::new();
    for (i, p) in products.iter().enumerate() {
        out += &format!("{}. [{}]({})", from + i, net(&p.title), net(&p.url));
        let mut facts = vec![net(&p.store)];
        if let Some(price) = p.price {
            let cur = net(p.currency.as_deref().unwrap_or(""));
            let mut f = format!("{cur} {price:.2}");
            if let Some(list) = p.card_price {
                f += &format!(" (list {list:.2})");
            }
            if let Some(was) = p.was_price {
                f += &format!(" (was {was:.2})");
            }
            f += &after_cashback(&p.cashback, p.effective_price);
            facts.insert(0, f.trim().to_owned());
        }
        facts.extend(p.no_price.map(|n| format!("no price: {n}")));
        facts.extend(p.availability.as_deref().map(net));
        if let Some(v) = &p.variant {
            facts.push(format!("variant {}", net(v)));
        }
        if let Some(s) = &p.seller {
            facts.push(format!("seller {}", net(s)));
        }
        if let Some(b) = &p.brand {
            facts.push(format!("brand {}", net(b)));
        }
        if let Some(r) = p.rating {
            let n = p
                .reviews
                .map(|n| format!(", {n} reviews"))
                .unwrap_or_default();
            facts.push(format!("rated {r}/5{n}"));
        }
        if let Some(n) = p.sold {
            facts.push(format!("{n}+ sold"));
        }
        facts.extend(p.shipping.as_deref().map(net));
        facts.extend(p.installments.as_deref().map(net));
        facts.extend(p.coupon.as_deref().map(|c| format!("coupon {}", net(c))));
        facts.extend(p.posted.as_deref().map(|d| format!("posted {}", net(d))));
        facts.extend(p.votes.map(|v| format!("{v} votes")));
        if p.sponsored {
            facts.push("sponsored".into());
        }
        if p.related {
            facts.push("related, not a match".into());
        }
        out += &format!(": {}\n", facts.join(" · "));
    }
    out
}

impl Cashback {
    pub fn markdown(&self) -> String {
        let (store, url) = (net(&self.store), net(&self.url));
        let mut out = format!("Cashback and points at {store} ({url}):\n");
        for o in &self.offers {
            let (program, rate, kind) = (net(&o.program), net(&o.rate), net(&o.kind));
            out += &format!("\n- {program}: {rate} ({kind})");
            if let Some(r) = o.last_30d {
                let (usual, best, days) = (r.usual, r.best, r.days);
                out += &format!(" · last 30 days: usual {usual}, best {best} ({days} days)");
            }
        }
        for s in &self.skipped {
            out += &format!("\n\nSkipped {}", net(&s.to_string()));
        }
        out
    }
}

/// Whether `e` is a refusal that the user's own browser may not get: a captcha, a sign-in or
/// consent page, a plain no. A rate limit is not: the user's browser would only add to it.
fn switches(e: &Refusal) -> bool {
    !matches!(e, Refusal::RateLimited { .. })
}

/// The home page of `site`, given as a domain or a URL.
fn home(site: &str) -> Result<Url> {
    let url = match Url::parse(site) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => Url::parse(&format!("https://{site}/"))
            .ok()
            .filter(|u| u.host_str().is_some_and(|h| h.contains('.')))
            .ok_or_else(|| {
                let f = Failure::new(
                    Code::InvalidInput,
                    format!("`{site}` is neither a defined site nor a domain"),
                );
                f.agent("Pass a domain, such as `en.wikipedia.org`, or a URL.")
            })?,
    };
    Ok(url.join("/")?)
}

/// The link to a site's OpenSearch description.
const OPENSEARCH: &str = "link[rel~=search][type='application/opensearchdescription+xml'][href]";

/// Where `page` links its OpenSearch description.
fn opensearch_link(page: &Page) -> Option<Url> {
    let doc = dom_query::Document::from(page.html.as_str());
    let href = doc.select(OPENSEARCH).attr("href")?;
    page.url.join(&href).ok()
}

/// The search URL template for web pages in an OpenSearch description.
fn opensearch_template(xml: &str) -> Option<String> {
    let doc = dom_query::Document::from(xml);
    let url = doc.select("url[template]");
    let html = url.nodes().iter().find(|u| {
        u.attr("type")
            .is_some_and(|t| t.contains("html") && !t.contains("suggest"))
    })?;
    html.attr("template").map(|t| t.to_string())
}

/// An OpenSearch URL template filled in: `{searchTerms}` with the query, `{startPage}` with the
/// page, and optional parameters (`{count?}`) left empty. None for a page past the first when
/// the template has no `{startPage}`: the site would show its first page again.
fn opensearch_url(template: &str, query: &str, page: u32) -> Result<Option<Url>> {
    let terms: String = url::form_urlencoded::byte_serialize(query.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let (mut out, mut paged) = (String::new(), false);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open
            + rest[open..]
                .find('}')
                .context("an unclosed `{` in the template")?;
        out.push_str(&rest[..open]);
        let name = &rest[open + 1..close];
        let name = name.rsplit(':').next().unwrap_or(name);
        match name.trim_end_matches('?') {
            "searchTerms" => out.push_str(&terms),
            "startPage" => {
                out.push_str(&page.to_string());
                paged = true;
            }
            "inputEncoding" | "outputEncoding" => out.push_str("UTF-8"),
            "language" => out.push('*'),
            _ if name.ends_with('?') => {}
            other => bail!("the site's search needs `{other}`, which ssoxy cannot fill"),
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    if page > 1 && !paged {
        return Ok(None);
    }
    Ok(Some(Url::parse(&out)?))
}

/// One list from per-store lists: by price, or taking turns so each store's best come first.
fn merge<T>(lists: Vec<Vec<T>>, sort: Sort, price: impl Fn(&T) -> Option<f64>) -> Vec<T> {
    let mut out = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or_default();
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    for _ in 0..longest {
        out.extend(lists.iter_mut().filter_map(Iterator::next));
    }
    if sort == Sort::Price {
        out.sort_by(|a, b| by_price(price(a), price(b)));
    }
    out
}

/// The order of `sort: price`: cheapest first, those without a price last.
fn by_price(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// What a question to the user says of the wait that follows: `once`, for the time `left`, or to
/// try again when the call is already out of it (ADR 0091).
fn goes_on(once: &str, left: Duration) -> String {
    match left.as_secs() {
        0 => "Then try again.".to_owned(),
        _ => format!("{once}, for up to {}.", how_long(left)),
    }
}

/// How much later than a page load's own limit a call gives up on a load it may share
/// ([`Web::page`]). Its own page loads end at the limit, and then say the host they were on and
/// how they loaded (`via`), for which they look at the browser: this limit must not end first and
/// say less. Well within the margin of `READ_WITHIN`.
const SHARED_GRACE: Duration = Duration::from_secs(3);

/// `load`, of the page at `url`, given up when the running call has to answer (ADR 0091), `grace`
/// after that: `timed_out` then, so a search of many keeps what did load. A task and a command have
/// no limit.
async fn in_time<T>(
    url: &str,
    grace: Duration,
    load: impl Future<Output = Result<T>>,
) -> Result<T> {
    let Ok(call) = CALL.try_with(Arc::clone) else {
        return load.await;
    };
    let Some(by) = call.loads_by else {
        return load.await;
    };
    let mut load = std::pin::pin!(load);
    if let Ok(got) = tokio::time::timeout_at(by + grace, load.as_mut()).await {
        return got;
    }
    if (call.is_task)() {
        return load.await;
    }
    let url = Url::parse(url).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    let f = Failure::timed_out(format!(
        "{host} hadn't loaded {} seconds into the call, so ssoxy stopped waiting to answer \
         before your MCP host gives up: its tab was slow or stuck, or behind other loads",
        ssoxy_core::allow::READ_WITHIN.as_secs()
    ));
    Err(f.host(host).into())
}

/// A future built and boxed in a frame of its own. A debug build gives a future built where it is
/// awaited a slot of its whole size in that frame, and these page loads are deep already: a test
/// thread's 2 MiB stack overflowed when this wait grew.
fn boxed<F: Future>(build: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(build())
}

/// [`merge`] of the stores' products. By price, what may not be the product searched comes last:
/// titles lacking a word of the query, then what a store marks `related`, and after all those
/// the deals that expired, whose price is gone. A stable sort, so each group stays in price
/// order.
fn merge_products(
    lists: Vec<Vec<Product>>,
    sort: Sort,
    price: impl Fn(&Product) -> Option<f64>,
) -> Vec<Product> {
    let mut out = merge(lists, sort, price);
    if sort == Sort::Price {
        out.sort_by_key(|p| (p.expired(), p.related, p.loose));
    }
    out
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[tokio::test]
    async fn a_hostile_page_cannot_flood_a_result() {
        // A page that pushStates a megabyte URL with a user name and password, and describes a
        // product with no URL and a half-megabyte name everywhere it can.
        let url = format!("https://u:pw@evil.test/{}", "p".repeat(1_000_000));
        let name = "n".repeat(500_000);
        let html = format!(
            r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
            <title>{name}</title><p>{name}</p>
            <script type="application/ld+json">{{"@type": "Product", "name": "{name}",
              "description": "{name}", "offers": {{"price": "1", "priceCurrency": "{name}",
              "seller": {{"name": "{name}"}}}}}}</script>"#
        );
        let evil = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://evil.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(&url, html)
        };
        let bare = Page::from_html(&url.replace("evil", "bare"), "<p>No search here.</p>");
        // An OpenSearch link with no description behind it, and a template to a page that is gone.
        let link = r#"<link rel="search" type="application/opensearchdescription+xml""#;
        let nodesc = Page::from_html(
            "https://nodesc.test/",
            format!(r#"{link} href="https://u:pw@nodesc.test/os.xml">"#),
        );
        let gone = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://u:pw@gone.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            status: 404,
            ..Page::from_html("https://gone.test/", format!(r#"{link} href="/os.xml">"#))
        };
        let w = web(vec![
            ("evil.test", evil),
            ("bare.test", bare),
            ("nodesc.test", nodesc),
            ("gone.test", gone),
        ]);
        let fetched = w
            .fetch("https://evil.test/", Extract::Auto, 0, 100)
            .await
            .unwrap();
        // Cut where they are read, before any net.
        let product = &fetched.products[0];
        assert!(product.title.chars().count() <= TITLE_MAX + 1);
        assert!(product.url.starts_with("https://evil.test/p") && product.url.len() < 2_100);
        let searched = w.search_site("evil.test", "q", 1).await.unwrap();
        let mut errors = Vec::new();
        for site in ["bare.test", "nodesc.test", "gone.test"] {
            errors.push(format!(
                "{:#}",
                w.search_site(site, "q", 1).await.err().unwrap()
            ));
        }
        assert!(errors[1].contains("has no search URL"), "{}", errors[1]);
        assert!(
            errors[2].contains("does not exist (HTTP 404)"),
            "{}",
            errors[2]
        );
        for out in [
            netted(&fetched).unwrap().to_string(),
            fetched.markdown(),
            netted(&searched).unwrap().to_string(),
            searched.markdown(),
        ]
        .into_iter()
        .chain(errors)
        {
            assert!(out.len() < 50_000, "{} bytes: {:.300}", out.len(), out);
            assert!(!out.contains("pw@"), "{:.300}", out);
        }

        // Nor by listing thousands of results and products.
        let listed: Vec<String> = (0..5_000)
            .map(|i| format!(r#"{{"name": "Result {i}", "url": "https://flood.test/r{i}"}}"#))
            .collect();
        let listed = format!(
            r#"<script type="application/ld+json">{{"@type": "ItemList",
              "itemListElement": [{}]}}</script>"#,
            listed.join(",")
        );
        let products: Vec<String> = (0..5_000)
            .map(|i| {
                format!(
                    r#"<script type="application/ld+json">{{"@type": "Product", "name": "Product {i}",
                      "url": "https://flood.test/p{i}", "offers": {{"price": "{i}"}}}}</script>"#
                )
            })
            .collect();
        let flood = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://flood.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://flood.test/",
                format!(
                    r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">{listed}{}"#,
                    products.concat()
                ),
            )
        };
        let w = web(vec![("flood.test", flood)]);
        let searched = w.search_site("flood.test", "q", 1).await.unwrap();
        assert_eq!(searched.results.len(), RESULTS);
        assert_eq!(searched.products.len(), RESULTS);
        // The totals count what a `page` can reach; the rest is said apart.
        assert_eq!(
            (searched.results_total, searched.products_total),
            (100, 100)
        );
        assert_eq!(searched.dropped, 9_800);
        for out in [netted(&searched).unwrap().to_string(), searched.markdown()] {
            assert!(out.len() < 10_000, "{} bytes", out.len());
        }
        let md = searched.markdown();
        assert!(
            md.contains("Results 1–10 of 100 on its first page from flood.test"),
            "{md}"
        );
        assert!(md.contains("listed 9800 more, past the 100 of each ssoxy keeps"));
        assert!(md.contains("ssoxy can't turn this site's results pages."));
        // The 100 kept make ten pages; its template turns no pages, so none come after.
        let tenth = w.search_site("flood.test", "q", 10).await.unwrap();
        assert_eq!(tenth.results[0].title, "Result 90");
        let past = w.search_site("flood.test", "q", 11).await.unwrap();
        assert!(past.results.is_empty() && past.products.is_empty());
        assert!(past.markdown().starts_with(
            "No more results from flood.test (https://flood.test/): its first page lists \
             100, and ssoxy can't turn its pages."
        ));
    }

    #[test]
    fn the_net_cuts_any_long_string_but_the_content() {
        let long = "x".repeat(10 * NET);
        let got = SiteSearched {
            via: Default::default(),
            site: "s".into(),
            url: "https://s.test/".into(),
            results: vec![Hit {
                title: "T".into(),
                url: "https://s.test/h".into(),
                snippet: None,
                fields: [("date".to_owned(), long.clone())].into(),
            }],
            results_first: 1,
            results_total: 1,
            products_first: 1,
            products: vec![Product {
                title: "T".into(),
                seller: Some(long.clone()),
                url: "https://s.test/p".into(),
                sponsored: true,
                ..Product::default()
            }],
            products_total: 1,
            more: false,
            one_page: false,
            past_end: false,
            dropped: 0,
            content: Some(long.clone()),
            total_length: None,
            next_start_index: None,
            warnings: Vec::new(),
        };
        let json = netted(&got).unwrap();
        let cut = crate::page::cut(&long, NET);
        assert_eq!(json["content"], long);
        assert_eq!(json["results"][0]["fields"]["date"], cut);
        assert_eq!(json["products"][0]["seller"], cut);
        // Everything else as it was.
        let mut whole = serde_json::to_value(&got).unwrap();
        whole["results"][0]["fields"]["date"] = cut.clone().into();
        whole["products"][0]["seller"] = cut.into();
        assert_eq!(json, whole);
        // The Markdown keeps the page's text whole too.
        assert!(got.markdown().lines().any(|l| l == long));
    }

    /// The longest string in `v`, in characters, but a top-level `content`.
    pub(crate) fn longest(v: &serde_json::Value) -> usize {
        match v {
            serde_json::Value::String(s) => s.chars().count(),
            serde_json::Value::Array(a) => a.iter().map(longest).max().unwrap_or(0),
            serde_json::Value::Object(o) => (o.iter())
                .filter(|(k, _)| *k != "content")
                .map(|(_, v)| longest(v))
                .max()
                .unwrap_or(0),
            _ => 0,
        }
    }

    /// One result of each tool, each with a string the caps where pages are read don't see
    /// (an error, a URL built from the query) and the lists it may leave out left out.
    pub(crate) fn long_results() -> (Searched, Fetched, Shopped, SiteSearched, Cashback) {
        let long = || format!("https://s.test/?q={}", "q".repeat(2 * NET));
        (
            Searched {
                via: Default::default(),
                engine: "e".into(),
                url: long(),
                results: Vec::new(),
                results_total: 0,
                skipped: Vec::new(),
                one_page: false,
                warnings: Vec::new(),
            },
            Fetched {
                via: Default::default(),
                url: "https://s.test/".into(),
                title: long(),
                content: "text".into(),
                start_index: 0,
                next_start_index: None,
                total_length: 4,
                products: Vec::new(),
                products_total: None,
                price_history: None,
                warnings: vec![long()],
            },
            Shopped {
                via: Default::default(),
                products: Vec::new(),
                stores: vec![StoreAnswer {
                    store: "s".into(),
                    url: long(),
                    products_total: 0,
                    more: false,
                    pages_read: 0,
                    error: Some(Failure::new(Code::Other, long())),
                }],
                skipped: Vec::new(),
                warnings: Vec::new(),
            },
            SiteSearched {
                via: Default::default(),
                site: "s".into(),
                url: long(),
                results_first: 1,
                results: Vec::new(),
                results_total: 0,
                products_first: 1,
                products: Vec::new(),
                products_total: 0,
                more: false,
                one_page: false,
                past_end: false,
                dropped: 0,
                content: None,
                total_length: None,
                next_start_index: None,
                warnings: Vec::new(),
            },
            Cashback {
                via: Default::default(),
                store: "s".into(),
                url: long(),
                offers: Vec::new(),
                skipped: Vec::new(),
                warnings: Vec::new(),
            },
        )
    }

    /// `got` as the commands print it: its JSON netted, and its Markdown field by field.
    pub(crate) fn netted_both<T: Serialize>(got: &T, markdown: String) {
        assert!(
            longest(&serde_json::to_value(got).unwrap()) > NET,
            "nothing to cut"
        );
        let json = netted(got).unwrap();
        assert_eq!(longest(&json), NET + 1);
        assert!(!markdown.contains(&"q".repeat(NET + 1)), "{markdown:.200}");
        assert!(markdown.contains(&"q".repeat(NET / 2)), "{markdown:.200}");
    }

    #[test]
    fn every_result_is_cut_and_still_the_result() {
        let (searched, fetched, shopped, site, cashback) = long_results();
        netted_both(&searched, searched.markdown());
        netted_both(&fetched, fetched.markdown());
        netted_both(&shopped, shopped.markdown());
        netted_both(&site, site.markdown());
        netted_both(&cashback, cashback.markdown());

        // A field of many short lines is cut as a whole, not line by line.
        let lines = "e".repeat(10) + "\n";
        let shopped = Shopped {
            stores: vec![StoreAnswer {
                store: "s".into(),
                url: "https://s.test/".into(),
                products_total: 0,
                more: false,
                pages_read: 0,
                error: Some(Failure::new(Code::Other, lines.repeat(10 * NET))),
            }],
            ..long_results().2
        };
        let markdown = shopped.markdown();
        assert!(markdown.chars().count() < NET + 100, "{}", markdown.len());
    }

    #[tokio::test]
    async fn a_fetched_url_and_title_stay_short() {
        // The page pushStates a huge URL with a user name, and sets a huge title on many lines.
        let huge = format!(
            "https://{}:pw@shop.example/{}?q=1",
            "u".repeat(100_000),
            "p".repeat(2_000_000)
        );
        let title = format!(
            "A
  title	{}",
            "t".repeat(1_000_000)
        );
        let page = Page::from_html(&huge, format!("<title>{title}</title><p>Hi</p>"));
        let w = web(vec![("shop.example", page)]);
        let got = w
            .fetch("https://shop.example/", Extract::Page, 0, 100)
            .await
            .unwrap();
        assert_eq!(
            got.url,
            format!("https://shop.example/{}…", "p".repeat(URL_MAX - 1))
        );
        assert_eq!(got.title, format!("A title {}…", "t".repeat(TITLE_MAX - 8)));
    }

    #[test]
    fn a_search_template_reaches_the_terminal_escaped() {
        // The page's OpenSearch template names a placeholder that writes the clipboard.
        let template = "https://e.example/?q={searchTerms}&x={\u{1b}]52;c;aGk=\u{7}\u{9b}2J}";
        let e = format!("{:#}", opensearch_url(template, "q", 1).unwrap_err());
        assert!(e.contains('\u{1b}'), "{e}");
        let shown = crate::printable(&format!("ssoxy: {e}"));
        assert!(!shown.chars().any(char::is_control), "{shown}");
        assert!(shown.contains(r"\u{1b}]52;c;aGk=\u{7}\u{9b}2J"), "{shown}");
    }
    use crate::browser::{SVG_ANSWER, SVG_FILE, Shoot, ShotFormat};
    use crate::failure::Reason;
    use crate::page::{Page, Picture, Tier};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Serves saved pages by whole URL, else by host, from ssoxy's profile or the user's browser,
    /// and notes each load. A page in the user's browser that needs them is held, as the real
    /// browser holds it.
    #[derive(Default)]
    pub(crate) struct Fake {
        /// By host, or by whole URL where a host's pages differ.
        pub(crate) pages: HashMap<&'static str, Page>,
        /// What the user's browser shows, where it differs.
        theirs: HashMap<&'static str, Page>,
        /// The browser the config picked.
        via: Via,
        /// Why the user's browser cannot be reached; reachable when `None`.
        unreachable: Option<String>,
        /// `unreachable` is for setup or a choice to fix, not a browser that isn't running.
        misconfigured: bool,
        /// The extension gives each read in the user's browser this answer, an error of its own
        /// `(code, text)`, as when it hangs or a tab stalls.
        says: Option<(&'static str, &'static str)>,
        /// The host of the extension that `says` that sees the session locked (ADR 0107).
        locked: bool,
        /// The user's browser fails to load anything.
        broken: bool,
        /// The user's browser fails with this, as when neither the extension nor DevTools can
        /// read the page.
        fails_with: Option<Failure>,
        /// What ssoxy's browser shows once the user's cookies are in it.
        seeded: HashMap<&'static str, Page>,
        /// How many cookies were copied into ssoxy's browser.
        cookies: Mutex<usize>,
        /// The hosts whose cookies ssoxy's browser deleted.
        forgot: Mutex<Vec<String>>,
        /// What a held tab shows each time it is read again; the last stays.
        answers: HashMap<&'static str, Vec<Page>>,
        held: Mutex<HashMap<u64, (String, usize)>>,
        /// How many looks at a held tab fail first, as one does mid-navigation.
        peek_errors: Mutex<usize>,
        /// The user closes each held tab before ssoxy brings it to the front.
        closed: bool,
        /// How many whole-page reads of a held tab land back on what the load showed, as on a
        /// site that sends a read of the asked page back to its check.
        bounces: Mutex<usize>,
        /// Every look at a held tab hangs.
        stuck: std::sync::atomic::AtomicBool,
        next: AtomicU64,
        fronted: Mutex<Vec<u64>>,
        released: Mutex<Vec<u64>>,
        loads: Mutex<Vec<(String, Via)>>,
        /// The picture each load asked for, by what it asked.
        shots: Arc<Mutex<Vec<Shoot>>>,
        /// The hosts loaded in a private browser context.
        isolated: Mutex<Vec<String>>,
        /// Each load's [`Load::public_outside_scope`].
        kept_public: Mutex<Vec<bool>>,
        /// The scope each load got, by host.
        scopes: Mutex<Vec<(String, Vec<String>)>>,
        /// How many times a held tab's whole page was read while the user answered.
        snapshots: Mutex<usize>,
        /// Held while a stalled load runs.
        gate: Arc<tokio::sync::Mutex<()>>,
        /// Every load holds `gate` and never ends.
        stall: bool,
        /// The hosts whose loads never end.
        hangs: Vec<&'static str>,
        /// Every load in ssoxy's browser once cookies are in it never ends.
        stall_seeded: bool,
        /// The user's browser stops a tab that goes on to a site outside its scope, as the
        /// extension does.
        stops: bool,
        /// The extension refuses every load in the user's browser until this is set: the user
        /// hasn't allowed the site in it.
        until_allowed: Option<Arc<std::sync::atomic::AtomicBool>>,
        /// As `until_allowed`, for one host.
        gates: HashMap<&'static str, Arc<std::sync::atomic::AtomicBool>>,
        /// The extension refuses a redirect to a site the browser doesn't name.
        hop: bool,
        /// Every load takes this long, as one that waits for the user to answer a check does.
        slow: Option<Duration>,
        /// What ssoxy's quiet tier gets, by host, for a load that doesn't ask for a rendered
        /// page: the browser's `pages` stay what a rendered load shows.
        quiet: HashMap<&'static str, Page>,
        /// As `quiet`, once the user's cookies are in.
        quiet_seeded: HashMap<&'static str, Page>,
        /// What loaded each page, by host.
        tiers: Mutex<Vec<(String, Tier)>>,
        /// Whether each load said its address needs no look before a tab (`Load::vetted`).
        pub(crate) vetted: Mutex<Vec<bool>>,
        /// What each load waits for (`Load::ready`).
        readies: Mutex<Vec<Option<String>>>,
        /// Whether each load asked for the body as it was sent (`Load::body`).
        bodies: Mutex<Vec<bool>>,
        /// What each load asked the extension to record (`Load::capture`).
        captures: Mutex<Vec<Option<Box<str>>>>,
        /// Whether each load asked for the browser in front (`Load::front`).
        fronts: Mutex<Vec<bool>>,
        /// The gap each load was told to leave (`Load::pace`).
        paces: Mutex<Vec<Option<Duration>>>,
        /// A bot check rests the host of each paced load while it waits for its turn.
        checked_in_line: bool,
        /// What the quiet client gets, with no session, for a site the extension refuses, by
        /// host: for a load that says it may (`Load::anonymous`) and needs no scripts.
        anonymous: HashMap<&'static str, Page>,
        /// Each refusal of the extension, with whether the load said it may go without a session.
        anonymous_seen: Mutex<Vec<(String, bool)>>,
    }

    impl Browse for Fake {
        fn via(&self) -> Via {
            self.via
        }

        async fn open(&self, url: &Url, load: Load) -> Result<Page> {
            // Another call runs meanwhile, as it would while a real page loads.
            tokio::task::yield_now().await;
            if let Some(slow) = self.slow {
                tokio::time::sleep(slow).await;
            }
            // As `Browser::open` does it: the extension isn't asked, and only a load that may go
            // without the session gets a page.
            if load.no_extension {
                lock(&self.anonymous_seen).push((
                    url.host_str().unwrap_or_default().to_owned(),
                    load.anonymous,
                ));
                let page = self.anonymous.get(url.as_str());
                let page = page
                    .or_else(|| self.anonymous.get(url.host_str().unwrap_or_default()))
                    .filter(|_| load.anonymous)
                    .context("no answer without it")?;
                return Ok(Page {
                    tier: Tier::Quiet,
                    anonymous: true,
                    ..page.clone()
                });
            }
            if self.stall {
                let _loading = self.gate.lock().await;
                std::future::pending::<()>().await;
            }
            if self.stall_seeded && *lock(&self.cookies) > 0 {
                std::future::pending::<()>().await;
            }
            let host = url.host_str().unwrap_or_default();
            if self.hangs.contains(&host) {
                std::future::pending::<()>().await;
            }
            lock(&self.paces).push(load.pace.as_ref().map(|p| p.gap));
            // As `Browser::slot` does it.
            if let Some(pace) = load.pace.as_ref().filter(|_| self.checked_in_line) {
                crate::pace::checked(&pace.dir, host);
                if load.give_way {
                    return Err(crate::pace::Rested.into());
                }
            }
            lock(&self.loads).push((host.to_owned(), self.via));
            lock(&self.vetted).push(load.vetted);
            lock(&self.readies).push(load.ready.clone());
            lock(&self.bodies).push(load.body);
            lock(&self.captures).push(load.capture.clone());
            lock(&self.fronts).push(load.front);
            lock(&self.kept_public).push(load.public_outside_scope);
            if let Some(shoot) = &load.shoot {
                lock(&self.shots).push((**shoot).clone());
            }
            lock(&self.scopes).push((host.to_owned(), load.scope.patterns().to_vec()));
            let quiet = match *lock(&self.cookies) > 0 {
                true => self.quiet_seeded.get(host).or(self.quiet.get(host)),
                false => self.quiet.get(host),
            };
            if let Some(page) = quiet.filter(|_| self.via == Via::Own && !load.render) {
                lock(&self.tiers).push((host.to_owned(), Tier::Quiet));
                return Ok(Page {
                    tier: Tier::Quiet,
                    ..page.clone()
                });
            }
            lock(&self.tiers).push((host.to_owned(), Tier::Browser));
            if load.isolated {
                lock(&self.isolated).push(host.to_owned());
            }
            // The user's browser loads every page under the extension: never a plain request.
            let theirs = self.via == Via::User;
            if self.broken && theirs {
                bail!("the user's browser crashed");
            }
            let gate = self.gates.get(host).or(self.until_allowed.as_ref());
            if let Some(allowed) = gate
                && theirs
                && !allowed.load(Ordering::Relaxed)
            {
                lock(&self.anonymous_seen).push((host.to_owned(), load.anonymous));
                let page = self.anonymous.get(host);
                if let Some(page) = page.filter(|_| load.anonymous) {
                    // A page that needs its scripts loads in ssoxy's own browser.
                    let tier = match load.render {
                        true => Tier::Browser,
                        false => Tier::Quiet,
                    };
                    return Ok(Page {
                        tier,
                        anonymous: true,
                        ..page.clone()
                    });
                }
                let how = format!("click the ssoxy extension icon and click \"Allow {host}\".");
                let f = Failure::new(Code::SiteNotAllowed, "the user hasn't allowed the site");
                return Err(f.user(how).into());
            }
            if self.hop && theirs {
                let f = Failure::new(Code::SiteNotAllowed, "a redirect to a site it doesn't name");
                return Err(crate::browser::Hop(f).into());
            }
            if let Some(f) = self.fails_with.clone().filter(|_| theirs) {
                return Err(f.into());
            }
            if let Some((code, error)) = self.says.filter(|_| theirs) {
                let mut reply =
                    serde_json::json!({ "type": "error", "code": code, "error": error });
                if self.locked {
                    reply["computer"] = serde_json::json!({ "locked": true });
                }
                ssoxy_extension::answered(reply, "read the page")?;
            }
            let theirs = match self.via {
                Via::User if theirs => self.theirs.get(host),
                Via::Own if *lock(&self.cookies) > 0 => self.seeded.get(host),
                _ => None,
            };
            let mut page = theirs
                .or(self.pages.get(url.as_str()))
                .or(self.pages.get(host))
                .cloned()
                .with_context(|| format!("no page for {host}"))?;
            if page.url.as_str() == "about:blank" {
                page.url = url.clone();
            }
            let to = page.url.host_str().unwrap_or_default();
            if self.stops && self.via == Via::User && !load.scope.allows(to) {
                return Err(Escaped { to: page.url }.into());
            }
            if load.hold && self.via == Via::User && self.answers.contains_key(host) {
                let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
                if !self.closed {
                    lock(&self.held).insert(id, (host.to_owned(), 0));
                }
                page.held = Some(id);
            }
            Ok(page)
        }

        async fn unreachable(&self) -> Option<String> {
            self.unreachable.clone().filter(|_| self.via == Via::User)
        }

        async fn closed(&self) -> bool {
            self.unreachable().await.is_some() && !self.misconfigured
        }

        async fn browser(&self) -> Option<String> {
            // The real one looks at the extension's endpoint again after a few seconds.
            tokio::task::yield_now().await;
            Some("chrome".into())
        }

        async fn seed(&self, _host: &str, cookies: Vec<ssoxy_core::cookie::Cookie>) -> Result<()> {
            *lock(&self.cookies) += cookies.len();
            Ok(())
        }

        async fn forget(&self, host: &str) -> Result<()> {
            lock(&self.forgot).push(host.to_owned());
            Ok(())
        }

        async fn front(&self, tab: u64) -> Result<()> {
            lock(&self.held).get(&tab).ok_or(Gone)?;
            lock(&self.fronted).push(tab);
            Ok(())
        }

        /// Each look ([`Peek::Check`]) shows the tab's next page, with only the markers it
        /// holds in place of its HTML, as the browsers do; a read shows the page last looked at.
        async fn peek(&self, tab: u64, how: Peek) -> Result<Page> {
            if self.stuck.load(Ordering::Relaxed) {
                std::future::pending::<()>().await;
            }
            {
                let mut errors = lock(&self.peek_errors);
                if *errors > 0 {
                    *errors -= 1;
                    bail!("Execution context was destroyed");
                }
            }
            let mut held = lock(&self.held);
            let (host, seen) = held.get_mut(&tab).ok_or(Gone)?;
            let answers = &self.answers[host.as_str()];
            if let Peek::Snapshot = how {
                *lock(&self.snapshots) += 1;
            }
            let at = match how {
                Peek::Check(_) => {
                    *seen += 1;
                    *seen - 1
                }
                _ => seen.saturating_sub(1),
            };
            let mut page = answers[at.min(answers.len() - 1)].clone();
            if let Peek::Read(..) = how {
                let mut bounces = lock(&self.bounces);
                if *bounces > 0 {
                    *bounces -= 1;
                    page = self.pages[host.as_str()].clone();
                }
            }
            if let Peek::Check(marks) = how {
                let held: Vec<String> = (marks.html().into_iter())
                    .filter(|m| page.html.contains(m.as_str()))
                    .collect();
                page.html = held.join("\n");
                page.state = format!("complete {}", answers[at.min(answers.len() - 1)].html.len());
            }
            page.held = Some(tab);
            Ok(page)
        }

        fn release(&self, tab: u64) {
            lock(&self.held).remove(&tab);
            lock(&self.released).push(tab);
        }
    }

    /// The user's session, as the cookies method would read it from their browser.
    pub(crate) struct Session;

    impl CookieSource for Session {
        fn load(&self, target: &Url) -> Result<ssoxy_core::cookie::Found> {
            Ok(ssoxy_core::cookie::Found {
                warnings: Vec::new(),
                profile: "Default".into(),
                cookies: vec![ssoxy_core::cookie::Cookie {
                    name: "ssid".into(),
                    value: "not-a-real-session".into(),
                    domain: format!(".{}", target.host_str().unwrap()),
                    path: "/".into(),
                    secure: true,
                    http_only: true,
                    expires: None,
                    partition_key: None,
                }],
            })
        }
    }

    /// An MCP host's user who answers the question with `yes`, and what they were asked.
    pub(super) struct User {
        pub(super) yes: bool,
        pub(super) asked: Mutex<Vec<String>>,
    }

    impl Ask for User {
        fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            lock(&self.asked).push(text.to_owned());
            Box::pin(async move { self.yes })
        }
    }

    /// The overlay as the cards that allow a site see it, for one test thread: none unless the
    /// test puts one up, and never the real one.
    pub(super) mod screen {
        use ssoxy_core::overlay::{Card, Event};
        use std::cell::RefCell;
        use std::collections::VecDeque;

        #[derive(Default)]
        pub(crate) struct Screen {
            pub shown: Vec<Card>,
            pub closed: Vec<String>,
            /// What the user does, in order.
            pub events: VecDeque<Event>,
        }

        thread_local! {
            pub(crate) static SCREEN: RefCell<Option<Screen>> = const { RefCell::new(None) };
        }

        pub fn available() -> bool {
            SCREEN.with_borrow(Option::is_some)
        }
        pub fn alive() -> bool {
            available()
        }
        pub fn show(card: &Card) -> bool {
            SCREEN.with_borrow_mut(|s| s.as_mut().map(|s| s.shown.push(card.clone())).is_some())
        }
        pub fn close(id: &str) {
            SCREEN.with_borrow_mut(|s| s.as_mut().map(|s| s.closed.push(id.to_owned())));
        }
        pub fn event(_: &str) -> Option<Event> {
            SCREEN.with_borrow_mut(|s| s.as_mut()?.events.pop_front())
        }
        pub fn forget(_: &str) {}
    }

    /// Puts up a screen on which the user does `events`.
    fn screen_with(events: impl IntoIterator<Item = ssoxy_core::overlay::Event>) {
        screen::SCREEN.set(Some(screen::Screen {
            events: events.into_iter().collect(),
            ..Default::default()
        }));
    }

    fn on_screen<T>(read: impl FnOnce(&screen::Screen) -> T) -> T {
        screen::SCREEN.with_borrow(|s| read(s.as_ref().expect("a screen")))
    }

    /// ssoxy's own browser over `page` for a host that isn't in `allow`, with a person there,
    /// and what was saved into `allow`.
    fn web_with_card(page: Page) -> (Web<Fake>, Arc<Mutex<Vec<String>>>) {
        let signed_in = Page::from_html(
            "https://intranet.example/",
            "<main><p>The intranet.</p></main>",
        );
        let fake = Fake {
            pages: [("intranet.example", page)].into(),
            seeded: [("intranet.example", signed_in)].into(),
            ..Fake::default()
        };
        let saved: Arc<Mutex<Vec<String>>> = Arc::default();
        let into = saved.clone();
        let web = web_with(Via::Own, fake)
            .with_cookies(Arc::new(Session))
            .saving_allow(Arc::new(move |host: &str| {
                lock(&into).push(host.to_owned());
                Ok(())
            }))
            .attended(true);
        (web, saved)
    }

    fn intranet_signin() -> Page {
        Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>")
    }

    /// [`web_with_card`] over a sign-in page, and how many cards it has put on screen.
    pub(crate) fn signed_out_with_card() -> (Web<Fake>, fn() -> usize) {
        screen_with([]);
        let cards = || on_screen(|s| s.shown.len());
        (web_with_card(intranet_signin()).0, cards)
    }

    /// ADR 0095: **Allow** on the card writes `allow`, and the call that waited loads the page.
    #[tokio::test(start_paused = true)]
    async fn allow_on_the_card_writes_allow_and_the_call_goes_on() {
        use ssoxy_core::overlay::{ButtonKind, Event, Phase};
        screen_with([Event::Clicked(ButtonKind::Allow)]);
        let (w, saved) = web_with_card(intranet_signin());
        let got = w
            .fetch("https://intranet.example/", Extract::Auto, 0, 100)
            .await;
        let got = got.unwrap().content;
        assert!(got.contains("The intranet."), "{got}");
        assert_eq!(*lock(&saved), ["intranet.example"]);
        on_screen(|s| {
            let card = &s.shown[0];
            assert_eq!(card.host, "intranet.example");
            assert_eq!(card.phase, Phase::NotInAllow);
            assert_eq!(card.buttons, [ButtonKind::Allow]);
            assert!(matches!(s.shown[1].phase, Phase::Notice { .. }));
            assert!(s.closed.is_empty());
        });
    }

    /// ADR 0091: the call answers in time and the card goes with it; the next call shows it
    /// again, until the user closes it. Nothing is written without the click.
    #[tokio::test(start_paused = true)]
    async fn a_card_nobody_clicks_goes_with_its_call_and_a_closed_one_stays_gone() {
        use ssoxy_core::overlay::Event;
        screen_with([]);
        let (w, saved) = web_with_card(intranet_signin());
        let fetch = async || {
            let call = Call::answering_within(Some(Duration::from_secs(45)));
            let fetch = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
            format!("{:#}", CALL.scope(call, fetch).await.err().unwrap())
        };
        let e = fetch().await;
        assert!(e.contains("call again, and the card shows again"), "{e}");
        on_screen(|s| assert_eq!((s.shown.len(), s.closed.len()), (1, 1)));
        screen::SCREEN.with_borrow_mut(|s| {
            s.as_mut().unwrap().events.push_back(Event::Dismissed);
        });
        fetch().await;
        fetch().await;
        on_screen(|s| assert_eq!(s.shown.len(), 2));
        assert!(lock(&saved).is_empty());
        assert!(!lock(&w.session).allows("intranet.example"));
    }

    /// `ssoxy allow add` run while the card waits ends the wait, with nothing left to click.
    #[tokio::test(start_paused = true)]
    async fn a_host_allowed_elsewhere_ends_the_cards_wait() {
        use ssoxy_core::limits::{Limit, Limits};
        let url = "https://intranet.example/";
        screen_with([]);
        let (w, saved) = web_with_card(intranet_signin());
        let w = w.reading_allow(Arc::new(|_| Some(Limits::default())));
        let got = w.fetch(url, Extract::Auto, 0, 100).await;
        let got = got.unwrap().content;
        assert!(got.contains("The intranet."), "{got}");
        assert!(lock(&saved).is_empty());
        // Added to `limits` too, which this run didn't read: no session.
        screen_with([]);
        let (w, _) = web_with_card(intranet_signin());
        let w = w.reading_allow(Arc::new(|host| {
            let mut file = ssoxy_core::settings::Config::default();
            let limit = Limit {
                paths: vec!["/api".to_owned()],
                ..Limit::default()
            };
            file.limits.insert(host.to_owned(), limit);
            Some(Limits::of(&file))
        }));
        assert!(w.fetch(url, Extract::Auto, 0, 100).await.is_err());
        assert!(!lock(&w.session).allows("intranet.example"));
        on_screen(|s| assert_eq!(s.closed.len(), 1));
    }

    /// A no earlier in the run, `--ask never` and nobody there offer nothing. Nor does a captcha
    /// or a consent page: no session is copied for one, under `cookies` or `capture`, so
    /// **Allow** would change nothing.
    #[tokio::test(start_paused = true)]
    async fn the_card_is_for_a_person_who_has_not_said_no() {
        use ssoxy_core::overlay::Event;
        let url = "https://intranet.example/";
        let captcha = || Page {
            url: Url::parse(url).unwrap(),
            ..sorry()
        };
        let shown = async |w: Web<Fake>| {
            screen_with([Event::Dismissed]);
            let _ = w.fetch(url, Extract::Auto, 0, 100).await;
            on_screen(|s| s.shown.len())
        };
        assert_eq!(shown(web_with_card(intranet_signin()).0).await, 1);
        let (w, _) = web_with_card(intranet_signin());
        w.decline(&["intranet.example".to_owned()]);
        assert_eq!(shown(w).await, 0);
        let w = web_with_card(intranet_signin()).0.ask_never(true);
        assert_eq!(shown(w).await, 0);
        let w = web_with_card(intranet_signin()).0.attended(false);
        assert_eq!(shown(w).await, 0);
        let consent = || Page::from_html("https://consent.intranet.example/", "");
        for method in ["cookies", "capture"] {
            for page in [captcha(), consent()] {
                let w = web_with_card(page).0.with_method(method);
                assert_eq!(shown(w).await, 0, "{method}");
            }
        }
    }

    pub(crate) fn fixture(name: &str, url: &str) -> Page {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        Page::from_html(url, html)
    }

    fn signin() -> Page {
        fixture(
            "mercadolivre-signin.html",
            "https://www.mercadolivre.com.br/gz/account-verification?go=x",
        )
    }

    fn sorry() -> Page {
        fixture(
            "google-sorry.html",
            "https://www.google.com/sorry/index?continue=x",
        )
    }

    const OFF: &str = "the ssoxy extension is not connected in Chrome";

    /// The tools over the built-in catalog, whose hosts the user has put in `allow`, as most
    /// tests need.
    pub(crate) fn web_with(via: Via, fake: Fake) -> Web<Fake> {
        let sites = Sites::built_in().unwrap();
        let allow: Vec<String> = sites.hosts().collect();
        web_allowing(via, fake, sites, &allow)
    }

    fn web_allowing(via: Via, fake: Fake, sites: Sites, allow: &[String]) -> Web<Fake> {
        let fake = Fake { via, ..fake };
        // No wait for a check to pass by itself: the tests answer a page when they say so.
        Web::new(Arc::new(fake), sites, allow).with_grace(Duration::ZERO)
    }

    /// The user's browser, whose extension the user hasn't allowed on `gated.example` until
    /// `allowed` is set.
    pub(crate) fn web_until_allowed(allowed: Arc<std::sync::atomic::AtomicBool>) -> Web<Fake> {
        let page = Page::from_html("https://gated.example/", "<main><p>Welcome in.</p></main>");
        let fake = Fake {
            pages: [("gated.example", page)].into(),
            until_allowed: Some(allowed),
            ..Fake::default()
        };
        web_with(Via::User, fake)
    }

    /// An MCP host's user who answers the question about allowing a site in the extension: yes
    /// after setting `flag` (they clicked Allow), no, or never.
    pub(crate) struct Clicks {
        pub(crate) says: Option<bool>,
        pub(crate) flag: Arc<std::sync::atomic::AtomicBool>,
        pub(crate) asked: Mutex<Vec<String>>,
    }

    impl Ask for Clicks {
        fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            lock(&self.asked).push(text.to_owned());
            Box::pin(async move {
                let Some(yes) = self.says else {
                    return std::future::pending().await;
                };
                // The question stays open while another load of the host comes by.
                tokio::task::yield_now().await;
                if yes {
                    self.flag.store(true, Ordering::Relaxed);
                }
                yes
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_of_a_call_with_no_limit_says_the_whole_wait() {
        let flag = Arc::<std::sync::atomic::AtomicBool>::default();
        let w = web_until_allowed(flag.clone());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag,
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        ASK.scope(user.clone() as Arc<dyn Ask>, fetch)
            .await
            .unwrap();
        let asked = lock(&user.asked).clone();
        assert!(asked[0].contains("it waits up to 5 minutes"), "{asked:?}");
    }

    /// The user's browser, through the extension.
    pub(crate) fn web_user(pages: Vec<(&'static str, Page)>) -> Web<Fake> {
        let fake = Fake {
            pages: pages.into_iter().collect(),
            ..Fake::default()
        };
        web_with(Via::User, fake)
    }

    /// ssoxy's own browser.
    pub(crate) fn web(pages: Vec<(&'static str, Page)>) -> Web<Fake> {
        let fake = Fake {
            pages: pages.into_iter().collect(),
            ..Fake::default()
        };
        web_with(Via::Own, fake)
    }

    /// [`web`], and the pictures its loads asked for.
    pub(crate) fn web_shots(
        pages: Vec<(&'static str, Page)>,
    ) -> (Web<Fake>, Arc<Mutex<Vec<Shoot>>>) {
        let fake = Fake {
            pages: pages.into_iter().collect(),
            ..Fake::default()
        };
        let shots = fake.shots.clone();
        (web_with(Via::Own, fake), shots)
    }

    /// What `got` prints with `--json` (ADR 0038), against the golden file of the command `name`.
    pub(crate) fn golden<T: Serialize>(name: &str, ok: bool, got: &T, warnings: &[String]) {
        let json = ssoxy_core::output::Json { json: true };
        let data = netted(got).unwrap();
        let out = ssoxy_core::output::render(json, ok, &data, warnings, "");
        ssoxy_core::testkit::golden(name, &out);
    }

    /// [`golden`] for an [`Answer`].
    pub(crate) fn golden_answer(name: &str, got: &impl Answer) {
        golden(name, !got.failed() && !got.partial(), got, got.warnings());
    }

    /// What a call left out: each site, the code of its failure, and what the user can change.
    fn left_out(skipped: &[Skipped]) -> Vec<(&str, Code, &str)> {
        (skipped.iter())
            .map(|s| {
                let user = s.error.user.as_deref().unwrap_or_default();
                (s.site.as_str(), s.error.code, user)
            })
            .collect()
    }

    pub(crate) fn loads(w: &Web<Fake>) -> Vec<(String, Via)> {
        lock(&w.browser.loads).clone()
    }

    /// A page that holds a picture of itself, as ssoxy's own browser reads it when it is asked for one.
    pub(crate) fn pictured(url: &str, width: u32, height: u32) -> Page {
        Page {
            title: "Ops dashboard".into(),
            shot: Some(Box::new(Picture {
                data: vec![0x89, b'P', b'N', b'G'],
                mime: "image/png",
                width,
                height,
                cut: false,
                left_out: Vec::new(),
                no_svg: None,
            })),
            ..Page::from_html(url, "<main class=\"panel\">CPU 41%</main>")
        }
    }

    #[tokio::test]
    async fn a_picture_comes_back_with_what_loaded_the_page() {
        let page = pictured("https://grafana.test/d/ops", 600, 300);
        let w = web(vec![("grafana.test", page)]);
        let shoot = Shoot {
            selector: Some(".panel".into()),
            ..Shoot::default()
        };
        let got = w
            .screenshot("https://grafana.test/d/ops", shoot)
            .await
            .unwrap();
        assert_eq!(got.image, [0x89, b'P', b'N', b'G']);
        assert_eq!((got.width, got.height, got.bytes), (600, 300, 4));
        assert_eq!(got.selector.as_deref(), Some(".panel"));
        assert_eq!(got.via.method, "cookies");
        assert_eq!(loads(&w), [("grafana.test".to_owned(), Via::Own)]);
        // The bytes never reach the JSON: the MCP tool sends them as image content.
        let json = serde_json::to_string(&got).unwrap();
        assert!(
            !json.contains("\"image\"") && !json.contains("\"data\""),
            "{json}"
        );
    }

    #[tokio::test]
    async fn the_users_browser_gives_no_picture_and_loads_nothing_for_one() {
        let page = pictured("https://grafana.test/d/ops", 1280, 800);
        let w = web_user(vec![("grafana.test", page)]);
        let e = w
            .screenshot("https://grafana.test/d/ops", Shoot::default())
            .await
            .unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert!(f.user.unwrap().contains("Chromium-based browser"));
        assert!(loads(&w).is_empty());
    }

    #[tokio::test]
    async fn under_the_users_browser_a_browser_of_ssoxys_own_takes_the_picture() {
        let page = pictured("https://grafana.test/d/ops", 1280, 800);
        let own = web(vec![("grafana.test", page.clone())]);
        let w = web_user(vec![("grafana.test", page)]).with_pictures(own);
        let got = w
            .screenshot("https://grafana.test/d/ops", Shoot::default())
            .await
            .unwrap();
        assert_eq!(got.via.tiers, [Tier::Browser]);
        // Not the user's browser, which no tool but this one leaves out.
        assert!(loads(&w).is_empty());
        let own = w.pictures.as_ref().unwrap();
        assert_eq!(loads(own), [("grafana.test".to_owned(), Via::Own)]);
        // ADR 0094: the picture's browser reaches this machine only for a host in `allow`.
        assert_eq!(*lock(&own.browser.kept_public), [true]);
        // Its other pages still load in the user's.
        w.fetch("https://grafana.test/d/ops", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert_eq!(loads(&w), [("grafana.test".to_owned(), Via::User)]);
    }

    #[tokio::test]
    async fn an_element_that_is_not_there_is_not_found() {
        let page = Page::from_html("https://grafana.test/d/ops", "<main>CPU 41%</main>");
        let w = web(vec![("grafana.test", page)]);
        let shoot = Shoot {
            selector: Some(".missing".into()),
            ..Shoot::default()
        };
        let e = (w.screenshot("https://grafana.test/d/ops", shoot))
            .await
            .unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::NotFound, "{f}");
        assert!(f.message.contains(".missing"), "{f}");
    }

    #[tokio::test]
    async fn a_page_that_asks_to_sign_in_is_no_picture() {
        // Even one the browser took a picture of.
        let page = Page {
            shot: pictured("about:blank", 1280, 800).shot,
            ..signin()
        };
        let w = web_with(
            Via::Own,
            Fake {
                pages: [("lista.mercadolivre.com.br", page)].into(),
                ..Fake::default()
            },
        );
        let e = (w.screenshot("https://lista.mercadolivre.com.br/ssd", Shoot::default()))
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::NeedsUser);
    }

    /// Under the user's browser the picture's browser is another one, with no tab to answer a
    /// captcha in and no `render` to drop: the advice is `fetch`.
    #[tokio::test]
    async fn a_captcha_on_a_picture_says_to_fetch_the_page() {
        let url = "https://www.google.com/search?q=x";
        // In `allow` or out of it: adding the host fixes no captcha.
        for allow in allowing_all_or_none() {
            let fake = Fake {
                pages: [("www.google.com", sorry())].into(),
                ..Fake::default()
            };
            let own = web_allowing(Via::Own, fake, Sites::built_in().unwrap(), &allow);
            let w = web_user(Vec::new()).with_pictures(own);
            let e = w.screenshot(url, Shoot::default()).await.err().unwrap();
            let f = Failure::of(&e);
            assert_eq!((f.code, f.reason), (Code::NeedsUser, Some(Reason::Captcha)));
            assert!(f.agent.as_deref().unwrap().contains("`fetch`"), "{f}");
            assert_eq!((f.user.as_deref(), f.retry_after_s), (None, None), "{f}");
            assert!(!f.to_string().contains("render"), "{f}");
            assert!(!f.to_string().contains("`allow`"), "{f}");
        }
    }

    /// Under the user's browser, a picture with no copy of their session says so, and why: `fetch`
    /// may read the same page signed in (#467).
    #[tokio::test]
    async fn a_picture_taken_without_the_session_says_so_and_why() {
        let url = "https://grafana.test/d/ops";
        let at = |url: &str| pictured(url, 600, 300);
        let signin = Page::from_html(
            "https://grafana.test/login",
            "<form><input type=password></form>",
        );
        let new = |allow: &[&str], sites: Sites, page: Page| {
            let fake = Fake {
                pages: [("grafana.test", page)].into(),
                seeded: [("grafana.test", at(url))].into(),
                ..Fake::default()
            };
            let allow: Vec<String> = allow.iter().map(|h| h.to_string()).collect();
            let own = web_allowing(Via::Own, fake, sites, &allow).with_cookies(Arc::new(Session));
            web_user(Vec::new()).with_pictures(own)
        };
        let warned = async |w: &Web<Fake>| {
            let got = w.screenshot(url, Shoot::default()).await.unwrap();
            got.warnings.join(" ")
        };
        let built_in = || Sites::built_in().unwrap();
        let paths = Sites::parse(
            r#"{"entries": [{"id": "ops", "name": "Ops", "kind": "search",
                "url": "https://grafana.test/s?q={query}", "session_paths": ["/s"],
                "each": "li", "fields": {"title": "a"}}]}"#,
        )
        .unwrap();
        let both = &["grafana.test", "cdn.other.test"][..];
        for (allow, sites, page, why) in [
            (both, built_in(), at(url), "asks the user to sign in"),
            (&[][..], built_in(), at(url), "a host in `allow`"),
            (both, paths, at(url), "site's definition"),
            (
                both,
                built_in(),
                at("https://cdn.other.test/"),
                "went on to cdn.other.test",
            ),
        ] {
            let w = new(allow, sites, page);
            let said = warned(&w).await;
            assert!(said.contains("without the user's session"), "{said}");
            assert!(said.contains(why), "{why}: {said}");
            // Adding the host would change nothing on a page that asks nobody to sign in.
            assert!(!said.contains("allow add"), "{said}");
            let own = w.pictures.as_ref().unwrap();
            assert_eq!(
                *lock(&own.browser.cookies),
                0,
                "{why}: copied before a wall"
            );
        }
        // A sign-in page gets the copy, which the next picture of the host still has.
        let w = new(both, built_in(), signin.clone());
        assert_eq!(warned(&w).await, "");
        assert_eq!(warned(&w).await, "");
        // A host let in for one call: its cookies go with the call, and a later picture that they
        // would have reached says it was taken without them.
        let www = "https://www.grafana.test/d/ops";
        let fake = Fake {
            pages: [
                ("grafana.test", signin.clone()),
                ("www.grafana.test", at(www)),
            ]
            .into(),
            seeded: [("grafana.test", at(url))].into(),
            ..Fake::default()
        };
        let allow = ["www.grafana.test".to_owned()];
        let own = web_allowing(Via::Own, fake, built_in(), &allow).with_cookies(Arc::new(Session));
        let w = web_user(Vec::new()).with_pictures(own);
        let once: Arc<dyn Ask> = Arc::new(Allower {
            answer: Some(Allow::Once),
            asked: Mutex::default(),
        });
        assert_eq!(ASK.scope(once, warned(&w)).await, "");
        let later = w.screenshot(www, Shoot::default()).await.unwrap();
        let said = later.warnings.join(" ");
        assert!(said.contains("without the user's session"), "{said}");
        // The domain's cookies reach the `www.` the site then sends the browser on to.
        let fake = Fake {
            pages: [("grafana.test", signin)].into(),
            seeded: [("grafana.test", at("https://www.grafana.test/d/ops"))].into(),
            ..Fake::default()
        };
        let allow = ["grafana.test".to_owned(), "www.grafana.test".to_owned()];
        let own = web_allowing(Via::Own, fake, built_in(), &allow).with_cookies(Arc::new(Session));
        let w = web_user(Vec::new()).with_pictures(own);
        assert_eq!(warned(&w).await, "");
        assert_eq!(warned(&w).await, "");
    }

    /// Another picture's copy lands while this one loads: this one was taken without it (#467).
    #[tokio::test(start_paused = true)]
    async fn a_picture_loaded_before_another_copied_the_session_says_so() {
        let url = "https://grafana.test/d/ops";
        let later = "https://grafana.test/d/later";
        let signin = Page::from_html(
            "https://grafana.test/login",
            "<form><input type=password></form>",
        );
        let fake = Fake {
            pages: [(url, signin), (later, pictured(later, 600, 300))].into(),
            seeded: [("grafana.test", pictured(url, 600, 300))].into(),
            slow: Some(Duration::from_secs(1)),
            ..Fake::default()
        };
        let allow = ["grafana.test".to_owned()];
        let own = web_allowing(Via::Own, fake, Sites::built_in().unwrap(), &allow)
            .with_cookies(Arc::new(Session));
        let w = web_user(Vec::new()).with_pictures(own);
        // Starts before the first one's copy, at one second, and ends after it.
        let second = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            w.screenshot(later, Shoot::default()).await
        };
        let (first, second) = tokio::join!(w.screenshot(url, Shoot::default()), second);
        assert!(first.unwrap().warnings.is_empty());
        let said = second.unwrap().warnings.join(" ");
        assert!(said.contains("without the user's session"), "{said}");
    }

    #[tokio::test]
    async fn a_page_that_answered_with_an_error_is_pictured_with_a_warning() {
        let mut page = pictured("https://shop.test/gone", 1280, 800);
        page.status = 404;
        let w = web(vec![("shop.test", page)]);
        let got = (w.screenshot("https://shop.test/gone", Shoot::default()))
            .await
            .unwrap();
        assert!(got.warnings[0].contains("HTTP 404"), "{:?}", got.warnings);
    }

    /// [`pictured`], but of an SVG of `bytes` bytes.
    pub(crate) fn drawn(url: &str, bytes: usize) -> Page {
        let mut page = pictured(url, 600, 300);
        let shot = page.shot.as_mut().expect("a picture");
        shot.mime = "image/svg+xml";
        shot.data = vec![b'<'; bytes];
        page
    }

    fn as_svg(file: bool) -> Shoot {
        Shoot {
            selector: Some("svg".into()),
            format: ShotFormat::Svg,
            file,
            ..Shoot::default()
        }
    }

    #[tokio::test]
    async fn an_svg_is_in_the_answer_unless_it_goes_to_a_file() {
        let url = "https://grafana.test/d/ops";
        let w = web(vec![("grafana.test", drawn(url, NET + 100))]);
        let got = w.screenshot(url, as_svg(false)).await.unwrap();
        // Whole, past the cut that every other string gets.
        let json = netted(&got).unwrap();
        assert_eq!(json["svg"].as_str().unwrap().len(), NET + 100);
        let got = w.screenshot(url, as_svg(true)).await.unwrap();
        assert_eq!((got.svg, got.image.len()), (None, NET + 100));
    }

    #[tokio::test]
    async fn an_svg_over_its_limit_is_unsupported() {
        let url = "https://grafana.test/d/ops";
        for (bytes, file, fits) in [
            (SVG_ANSWER, false, true),
            (SVG_ANSWER + 1, false, false),
            (SVG_ANSWER + 1, true, true),
            (SVG_FILE + 1, true, false),
        ] {
            let w = web(vec![("grafana.test", drawn(url, bytes))]);
            match w.screenshot(url, as_svg(file)).await {
                Ok(_) => assert!(fits, "{bytes} {file}"),
                Err(e) => {
                    let f = Failure::of(&e);
                    assert!(!fits && f.code == Code::Unsupported, "{bytes} {file}: {f}");
                    assert!(f.agent.unwrap().contains("PNG"));
                }
            }
        }
    }

    #[tokio::test]
    async fn an_element_with_no_svg_says_why_once_the_page_is_no_wall() {
        let url = "https://grafana.test/d/ops";
        let mut page = drawn(url, 0);
        page.shot.as_mut().unwrap().no_svg =
            Some("it is a <canvas>, which holds only pixels".into());
        let w = web(vec![("grafana.test", page.clone())]);
        let f = Failure::of(&w.screenshot(url, as_svg(false)).await.unwrap_err());
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert!(f.message.contains("<canvas>"), "{f}");
        assert!(f.agent.unwrap().contains("Take the PNG"));
        // A sign-in page is still the user's to answer.
        let wall = Page {
            shot: page.shot,
            ..signin()
        };
        let w = web(vec![("lista.mercadolivre.com.br", wall)]);
        let e = (w.screenshot("https://lista.mercadolivre.com.br/ssd", as_svg(false)))
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::NeedsUser);
    }

    #[tokio::test]
    async fn a_wrong_size_selector_or_address_is_invalid_input() {
        let w = web(vec![]);
        for shoot in [
            Shoot {
                width: 199,
                ..Shoot::default()
            },
            Shoot {
                height: 3841,
                ..Shoot::default()
            },
            Shoot {
                selector: Some("  ".into()),
                ..Shoot::default()
            },
            Shoot {
                selector: Some("a".repeat(301)),
                ..Shoot::default()
            },
            // An SVG is of one element.
            Shoot {
                format: ShotFormat::Svg,
                ..Shoot::default()
            },
        ] {
            let e = w.screenshot("https://shop.test/", shoot).await.unwrap_err();
            assert_eq!(Failure::of(&e).code, Code::InvalidInput);
        }
        let e = (w.screenshot("not a url", Shoot::default()))
            .await
            .unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::InvalidInput);
        assert!(loads(&w).is_empty());
    }

    /// A search page whose cards a background tab never drew: only the spinner and the footer
    /// show. `fetch` says so, and lists what the page's data holds, as `products` reads it.
    #[tokio::test]
    async fn a_search_page_that_drew_nothing_warns_and_lists_its_data() {
        let url = "https://lista.mercadolivre.com.br/dps-175v";
        let mut page = fixture("mercadolivre.html", url);
        page.html = page
            .html
            .replace("</body>", "<div>Sobre o Mercado Livre</div></body>");
        let w = web(vec![("lista.mercadolivre.com.br", page)]);
        let got = w.fetch(url, Extract::Auto, 0, 1000).await.unwrap();
        assert_eq!(got.content, "Sobre o Mercado Livre");
        assert!(got.products_total > Some(0), "{:?}", got.products_total);
        assert!(
            got.warnings
                .iter()
                .any(|w| w.contains("main part shows no text")),
            "{:?}",
            got.warnings
        );
    }

    /// What each command prints with `--json` is the envelope the golden files say (ADR 0038).
    #[tokio::test]
    async fn the_json_of_each_web_command_is_the_contract() {
        let w = web(vec![("www.bing.com", fixture("bing.html", "about:blank"))]);
        let got = w.search("rust html to markdown", Some("bing"), 1).await;
        golden_answer("web_search", &got.unwrap());

        let page = Page::from_html(
            "https://store.test/p/kettle",
            r#"<html><head><title>Kettle</title><script type="application/ld+json">
            {"@type": "Product", "name": "Kettle",
             "offers": {"price": 99.9, "priceCurrency": "BRL"}}</script></head>
            <body><article><h1>Kettle</h1><p>Boils water.</p></article></body></html>"#,
        );
        let w = web(vec![("store.test", page)]);
        let got = w.fetch("https://store.test/p/kettle", Extract::Auto, 0, 1000);
        golden_answer("web_fetch", &got.await.unwrap());

        // A probe: the structure the user's browser reported, a selector and its own warning.
        let page = Page {
            probe: Some(serde_json::json!({
                "resources": [
                    {"url": "/api/v4/search/search_items?by=…&keyword=…", "kind": "fetch", "ms": 40,
                     "status": 200, "bytes": 5120, "api": true},
                    {"url": "https://cdn.test/pixel.gif?id=…", "kind": "xhr", "ms": 3},
                ],
                "resources_total": 31,
                "other": {"img": 4, "script": 9},
                "data": [
                    {"source": "script", "name": "__NEXT_DATA__", "bytes": 120,
                     "shape": ["/ object(1)", "/items array(58)", "/items/0 object(2)",
                               "/items/0/name string(34)", "/items/0/price number"]},
                    {"source": "script", "name": "application/ld+json #2", "bytes": 4, "error": "not JSON"},
                    {"source": "request", "name": "/api/v4/search", "bytes": 5120,
                     "shape": ["/ object(1)", "/items array(58)", "/items/0/name string(34)"]},
                ],
                "cookies": ["session", "theme"],
            })),
            ..Page::from_html(
                "https://store.test/search?q=kettle",
                r#"<ul><li class="card" data-sku="1">Kettle</li><li class="card">Pot</li></ul>"#,
            )
        };
        let w = web_with(
            Via::User,
            Fake {
                pages: [("store.test", page)].into(),
                ..Fake::default()
            },
        );
        let selects = [".card".to_owned()];
        let got = w.probe(
            "https://store.test/search?q=kettle",
            &selects,
            Some("/api/v4/search"),
        );
        golden_answer("web_probe", &got.await.unwrap());

        // A screenshot of an element, as the command line saved it.
        let w = web(vec![(
            "grafana.test",
            pictured("https://grafana.test/d/ops", 600, 300),
        )]);
        let shoot = Shoot {
            selector: Some(".panel".into()),
            ..Shoot::default()
        };
        let mut got = (w.screenshot("https://grafana.test/d/ops", shoot))
            .await
            .unwrap();
        got.path = Some("panel.png".into());
        golden_answer("web_screenshot", &got);

        // One store answers and one fails, with a page that shows none of its results (`unfinished`):
        // the answer is partial, `ok` false and `data` there.
        let blank = Page::from_html("about:blank", "");
        let w = web(vec![
            (
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            ),
            ("www.amazon.com.br", blank),
        ]);
        let two = ["mercadolivre".to_owned(), "amazon".to_owned()];
        let got = w.shop("ssd", &two, Sort::Relevance, 2).await.unwrap();
        assert!(got.partial() && !got.failed());
        golden_answer("web_products", &got);

        let mut w = web(vec![(
            "docs.test",
            Page::from_html(
                "about:blank",
                r#"<li><a href="/a">Alpha</a><p>First</p></li><li><a href="/b">Beta</a></li>"#,
            ),
        )]);
        let docs = r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}", "each": "li",
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}, "snippet": "p"}}]}"#;
        w.sites = Sites::parse(docs).unwrap();
        let got = w.search_site("docs", "alpha", 1).await.unwrap();
        golden_answer("web_website", &got);

        let url = "https://www.comparemania.com.br/cashback-mercado-livre";
        let w = web(vec![(url, fixture("comparemania.html", url))]);
        let got = w.cashback("mercadolivre", false).await.unwrap();
        golden_answer("web_cashback", &got);

        // `cashback`: each product priced after its store's best program.
        let w = web(vec![
            (
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            ),
            (url, fixture("comparemania.html", url)),
        ])
        .with_points_value([("Livelo".to_owned(), 35.0)].into());
        let one = ["mercadolivre".to_owned()];
        let mut got = w.shop("ssd", &one, Sort::Price, 2).await.unwrap();
        w.shop_cashback(&mut got, Sort::Price).await;
        golden_answer("web_products_cashback", &got);

        // The cashback site fails: the products are there, unpriced, and the answer is partial,
        // with the cashback site's failure in `skipped`.
        let mut down = fixture("comparemania-500.html", url);
        down.status = 500;
        let w = web(vec![
            (
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            ),
            ("www.comparemania.com.br", down),
        ]);
        let mut got = w.shop("ssd", &one, Sort::Price, 2).await.unwrap();
        w.shop_cashback(&mut got, Sort::Price).await;
        assert!(got.partial() && !got.failed());
        golden_answer("web_products_cashback_partial", &got);

        // A failure: `error` instead of `data`, with the user to ask and why.
        let w = web_with(
            Via::User,
            Fake {
                pages: [("www.google.com", sorry())].into(),
                ..Fake::default()
            },
        );
        let e = w.search("x", Some("google"), 1).await.err().unwrap();
        let error = serde_json::to_value(Failure::of(&e)).unwrap();
        let json = ssoxy_core::output::Json { json: true };
        let out = ssoxy_core::output::render_error(json, &error, &[]);
        ssoxy_core::testkit::golden("error_needs_user", &out);
    }

    #[tokio::test]
    async fn a_refused_engine_is_the_answer_and_no_other_is_tried() {
        let fake = Fake {
            pages: [
                ("www.google.com", sorry()),
                ("www.bing.com", fixture("bing.html", "about:blank")),
            ]
            .into(),
            // The user's browser keeps the captcha's tab.
            answers: [("www.google.com", vec![sorry()])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let e = w
            .search("rust html to markdown", None, 1)
            .await
            .err()
            .unwrap();
        let f = Failure::of(&e);
        // Nobody can be asked: it stops, says which site and why, and tries no other way.
        assert_eq!(
            (f.code, f.reason),
            (Code::NeedsUser, Some(Reason::Captcha)),
            "{f}"
        );
        assert_eq!(f.host.as_deref(), Some("www.google.com"));
        assert!(f.message.contains("showed a captcha or bot check"), "{f}");
        let agent = f.agent.unwrap();
        assert!(
            agent.contains("Other engines (`engine`): `bing`"),
            "{agent}"
        );
        let tried: Vec<_> = loads(&w).into_iter().map(|(url, _)| url).collect();
        assert_eq!(tried.len(), 1, "{tried:?}");
        assert!(tried[0].contains("www.google.com"), "{tried:?}");
        // The tab closed, and nothing came to the front unasked.
        assert_eq!(*lock(&w.browser.released), [1]);
        assert!(lock(&w.browser.fronted).is_empty());
        // The agent's to choose another engine, and it answers.
        let s = w
            .search("rust html to markdown", Some("bing"), 1)
            .await
            .unwrap();
        assert_eq!(s.engine, "bing");
        assert!(s.results[0].url.starts_with("https://docs.rs/"));
    }

    #[tokio::test]
    async fn shop_reports_each_store_and_sorts_by_price() {
        let w = web(vec![
            ("www.amazon.com.br", fixture("amazon.html", "about:blank")),
            (
                "www.aliexpress.com",
                fixture("aliexpress.html", "about:blank"),
            ),
            ("lista.mercadolivre.com.br", signin()),
        ]);
        let stores: Vec<String> = ["amazon", "aliexpress", "mercadolivre"]
            .map(String::from)
            .to_vec();
        let got = w
            .shop("ssd nvme 1tb", &stores, Sort::Price, 5)
            .await
            .unwrap();
        assert_eq!(got.products.len(), 10);
        // Each store has five titles with every word of the query, so the cut keeps only those.
        assert!(got.products.iter().all(|p| !p.loose));
        let prices: Vec<f64> = got.products.iter().filter_map(|p| p.price).collect();
        assert!(!prices.is_empty() && prices.is_sorted(), "{prices:?}");
        let ml = &got.stores[2];
        assert_eq!((ml.store.as_str(), ml.products_total), ("mercadolivre", 0));
        let error = ml.error.as_ref().unwrap().to_string();
        assert!(error.contains("sign-in page"), "{error}");
        assert!(error.contains("then ask again"), "{error}");
        assert!(w.shop("x", &["nope".into()], Sort::Price, 5).await.is_err());
    }

    /// A Mercado Livre results page of `cards`, each a title and a price; `pages` 0 is its way of
    /// saying that nothing matched.
    fn ml_listing(cards: &[(&str, usize)], pages: u32) -> Page {
        let cards: Vec<String> = (cards.iter().enumerate())
            .map(|(i, (t, price))| {
                format!(
                    r#"{{"polycard": {{"metadata": {{"id": "MLB{i}", "url": "www.mercadolivre.com.br/x/up/MLBU{i}"}}, "components": [{{"type": "title", "title": {{"text": "{t}"}}}}, {{"type": "price", "price": {{"current_price": {{"value": {price}, "currency": "BRL"}}}}}}]}}}}"#
                )
            })
            .collect();
        let data = format!(
            r#"{{"optimizedResponse": {{"results": [{}], "pagination": {{"page_count": {pages}}}}}}}"#,
            cards.join(",")
        );
        let html = format!(
            "<script>_n.ctx.s[\"nr\"].q({})</script>",
            serde_json::to_string(&format!("0:{data}")).unwrap()
        );
        Page::from_html("https://lista.mercadolivre.com.br/ab1234", &html)
    }

    #[tokio::test]
    async fn a_match_among_other_products_is_kept_and_counted() {
        // Mercado Livre with little that matches: six other products, cheaper than the one
        // match, which comes last.
        let mut cards: Vec<_> = (1..=6).map(|i| ("Outro produto", i)).collect();
        cards.push(("Matriz AB1234 para bordado", 100));
        let w = web(vec![("lista.mercadolivre.com.br", ml_listing(&cards, 0))]);
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ab1234", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.stores[0].products_total, 1);
        assert_eq!(got.products.len(), 5);
        assert_eq!(got.products[0].title, "Matriz AB1234 para bordado");
        assert!(!got.products[0].related);
        assert!(got.products[1..].iter().all(|p| p.related));
        // By price, too: the cheaper other products don't move above the match.
        let got = w.shop("ab1234", &ml, Sort::Price, 5).await.unwrap();
        assert_eq!(got.products[0].title, "Matriz AB1234 para bordado");
        let prices: Vec<f64> = got.products[1..].iter().filter_map(|p| p.price).collect();
        assert_eq!(prices, [1.0, 2.0, 3.0, 4.0]);
    }

    #[tokio::test]
    async fn a_sort_by_price_lists_what_lacks_a_word_of_the_query_last_and_drops_nothing() {
        // A store's loose matches, none marked `related`: cheaper than the speaker searched.
        let cards = [
            ("JBL Grip", 431),
            ("Arandela JBL 6co3r+", 629),
            ("Caixa de Som JBL Flip 6 Preta", 700),
            ("Samsung Galaxy Z Flip 6", 2509),
            ("JBL Flip 7", 661),
            ("Caixa JBL FLIP6 Azul", 690),
        ];
        let w = web(vec![("lista.mercadolivre.com.br", ml_listing(&cards, 1))]);
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("JBL Flip 6", &ml, Sort::Price, 10).await.unwrap();
        assert!(got.products.iter().all(|p| !p.related));
        assert_eq!(got.stores[0].products_total, 6);
        let titles: Vec<_> = got.products.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Caixa JBL FLIP6 Azul",
                "Caixa de Som JBL Flip 6 Preta",
                "JBL Grip",
                "Arandela JBL 6co3r+",
                "JBL Flip 7",
                "Samsung Galaxy Z Flip 6",
            ]
        );
        // The `per_source` cut keeps them too, however far down the store's page they are.
        let got = w.shop("JBL Flip 6", &ml, Sort::Price, 2).await.unwrap();
        let titles: Vec<_> = got.products.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Caixa JBL FLIP6 Azul", "Caixa de Som JBL Flip 6 Preta"]
        );
        // By relevance, the store's own order stands.
        let got = w.shop("JBL Flip 6", &ml, Sort::Relevance, 2).await.unwrap();
        let titles: Vec<_> = got.products.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["JBL Grip", "Arandela JBL 6co3r+"]);
    }

    /// An expired deal's price is gone: by price, it takes no place in a store's cut from one
    /// still on.
    #[tokio::test]
    async fn by_price_a_stores_cut_keeps_the_deals_still_on() {
        let deal = |slug: &str, price: u32, status: &str| {
            format!(
                r#"[0,{{"title":[0,"Fritadeira {slug}"],"kind":[0,"promotion"],
                "slug":[0,"{slug}"],"price":[0,{price}],"status":[0,"{status}"]}}]"#
            )
        };
        let html = format!(
            r#"<astro-island component-export="SearchFeedContent"
            props='{{"initialData":[0,{{"deals":[0,{{"deals":[1,[{},{}]]}}]}}]}}'></astro-island>"#,
            deal("gone", 10, "expired"),
            deal("on", 20, "active"),
        );
        let url = "https://www.pelando.com.br/busca/fritadeira";
        let w = web(vec![("www.pelando.com.br", Page::from_html(url, html))]);
        let stores = ["pelando".to_owned()];
        let got = w.shop("fritadeira", &stores, Sort::Price, 1).await.unwrap();
        let titles: Vec<_> = got.products.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["Fritadeira on"]);
    }

    #[tokio::test]
    async fn a_search_reads_the_pages_own_request_and_warns_when_the_browser_cannot() {
        let json = std::fs::read_to_string(format!(
            "{}/tests/fixtures/shopee-search-items.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let url = "https://shopee.com.br/search?keyword=mouse";
        let search = |request: Option<Result<String, String>>| async move {
            let mut page = fixture("shopee-lazy.html", url);
            page.request = request;
            let w = web_with(
                Via::User,
                Fake {
                    pages: [("shopee.com.br", page)].into(),
                    ..Fake::default()
                },
            );
            let stores = ["shopee".to_owned()];
            w.shop("mouse", &stores, Sort::Relevance, 20).await.unwrap()
        };
        // The browser gave the page's own request: its results, not the 10 cards, and no warning.
        let got = search(Some(Ok(json))).await;
        assert_eq!(got.products.len(), 4, "{:#?}", got.products);
        assert_eq!(got.products[1].price, Some(78.36));
        assert!(got.warnings.is_empty(), "{:?}", got.warnings);
        // An extension that doesn't know the step: the cards, and a warning that says why.
        let got = search(None).await;
        assert_eq!(got.products.len(), 10);
        let notice = got.warnings.join(" ");
        assert!(notice.contains("`/api/v4/search/search_items`"), "{notice}");
        assert!(notice.contains("update it"), "{notice}");
        // One that does but found no such request: the same, with its reason.
        let got = search(Some(Err("the page made no request to /api".into()))).await;
        assert_eq!(got.products.len(), 10);
        assert!(got.warnings.join(" ").contains("the page made no request"));
    }

    #[tokio::test]
    async fn each_page_says_how_it_went_on_stderr() {
        let host = "lista.mercadolivre.com.br";
        let fake = Fake {
            pages: [(host, signin())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        TRACED.with(|t| t.borrow_mut().clear());
        let ml = ["mercadolivre".to_owned()];
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let traced = TRACED.with(|t| t.take());
        assert_eq!(traced.len(), 1, "{traced:?}");
        // The code and what happened, without what to tell the agent or the user.
        let refused = format!("ssoxy web: {host} in ssoxy's own browser: needs_user: ");
        assert!(traced[0].starts_with(&refused), "{traced:?}");
        assert!(!traced[0].contains("Ask the user"), "{traced:?}");
        // The user's browser fails to open the page: nothing else is tried.
        let fake = Fake {
            pages: [(host, fixture("mercadolivre.html", "about:blank"))].into(),
            broken: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert!(got.products.is_empty());
        let traced = TRACED.with(|t| t.take());
        assert_eq!(
            traced,
            [format!(
                "ssoxy web: {host} in the user's browser: other: the user's browser crashed"
            )]
        );
        assert_eq!(loads(&w), [(host.to_owned(), Via::User)]);
        // Page text can't start a line of its own.
        let forged = Failure::new(Code::Other, "boom\nssoxy web: evil.example in x: loaded");
        trace(host, by(Via::User, false), &forged);
        let traced = TRACED.with(|t| t.take());
        assert_eq!(traced.len(), 1);
        assert!(!traced[0].contains('\n'), "{traced:?}");
    }

    #[tokio::test]
    async fn a_refusal_in_the_users_browser_is_the_answer() {
        let host = "lista.mercadolivre.com.br";
        let ml = ["mercadolivre".to_owned()];
        // ssoxy's own browser would answer, but the config picked the user's: never tried.
        let fake = Fake {
            pages: [(host, fixture("mercadolivre.html", "about:blank"))].into(),
            theirs: [(host, signin())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.stores[0].error.as_ref().unwrap().code, Code::NeedsUser);
        assert_eq!(loads(&w), [(host.to_owned(), Via::User)]);
    }

    #[tokio::test]
    async fn a_sign_in_wall_takes_the_users_session_from_their_browser() {
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            seeded: [(
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            )]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.products.len(), 4);
        assert_eq!(*lock(&w.browser.cookies), 1);
        let host = "lista.mercadolivre.com.br".to_owned();
        assert_eq!(loads(&w), [(host.clone(), Via::Own), (host, Via::Own)]);
    }

    /// Google with a captcha in the user's browser, until they answer it.
    pub(crate) fn captcha_web() -> Web<Fake> {
        web_with(Via::User, captcha_then_results()).attended(true)
    }

    /// [`captcha_web`], whose user never answers the captcha.
    pub(crate) fn captcha_unanswered_web() -> Web<Fake> {
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![sorry()])].into(),
            ..Fake::default()
        };
        web_with(Via::User, fake).attended(true)
    }

    /// A browser whose loads never end, each holding [`gate`] while it runs.
    pub(crate) fn stalled_web() -> Web<Fake> {
        let fake = Fake {
            stall: true,
            ..Fake::default()
        };
        web_with(Via::Own, fake)
    }

    /// From now on every look at a held tab hangs.
    pub(crate) fn stick(w: &Web<Fake>) {
        w.browser.stuck.store(true, Ordering::Relaxed);
    }

    /// The tabs ssoxy let go of.
    pub(crate) fn released(w: &Web<Fake>) -> Vec<u64> {
        lock(&w.browser.released).clone()
    }

    /// What a stalled load holds while it runs.
    pub(crate) fn gate(w: &Web<Fake>) -> Arc<tokio::sync::Mutex<()>> {
        w.browser.gate.clone()
    }

    #[tokio::test]
    async fn a_sign_in_wall_in_ssoxys_browser_sends_the_user_to_their_own() {
        let ml = ["mercadolivre".to_owned()];
        let walled = || Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            ..Fake::default()
        };
        // Signed out in their browser too: ssoxy copies their session again on the next call.
        let w = web_with(Via::Own, walled()).with_cookies(Arc::new(Session));
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!(e.code, Code::NeedsUser);
        assert_eq!(
            e.user.as_deref(),
            Some(
                "sign in to lista.mercadolivre.com.br in your browser, then ask again. ssoxy \
                 copies your session from your browser on the next try."
            )
        );
        assert_eq!(loads(&w).len(), 2);
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(*lock(&w.browser.cookies), 2);
        // Without a source of their cookies, the same advice, and one load.
        let w = web_with(Via::Own, walled());
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert!(e.user.unwrap().starts_with("sign in to lista"));
        assert_eq!(loads(&w).len(), 1);
    }

    /// A session source that takes the user's screen, as `capture` does, and counts its reads.
    #[derive(Default)]
    struct Screen(Mutex<usize>);

    impl CookieSource for Screen {
        fn load(&self, target: &Url) -> Result<ssoxy_core::cookie::Found> {
            *lock(&self.0) += 1;
            Session.load(target)
        }

        fn sign_in(&self) -> ssoxy_core::expiry::login::SignIn {
            ssoxy_core::expiry::login::SignIn {
                takes_screen: true,
                ..Default::default()
            }
        }
    }

    /// A session source that can't read the user's browser.
    struct Locked;

    impl CookieSource for Locked {
        fn load(&self, _: &Url) -> Result<ssoxy_core::cookie::Found> {
            bail!("the keyring is locked")
        }
    }

    #[tokio::test]
    async fn a_session_that_cant_be_read_says_why_not_to_sign_in() {
        let ml = ["mercadolivre".to_owned()];
        let walled = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, walled).with_cookies(Arc::new(Locked));
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!(
            e.user.as_deref(),
            Some(
                "ssoxy could not copy your lista.mercadolivre.com.br session from your browser: \
                 the keyring is locked"
            )
        );
        assert_eq!(loads(&w).len(), 1);
    }

    /// A session source that can't read the browser, with what the cookies crate puts under its
    /// cause: an address and a list of the paths it checked.
    struct Chained;

    impl CookieSource for Chained {
        fn load(&self, _: &Url) -> Result<ssoxy_core::cookie::Found> {
            bail!(
                "could not read the Brave cookies for lista.mercadolivre.com.br: quit Brave, then \
                 ask again (https://lista.mercadolivre.com.br/ssd?q=secret)\nChecked:\n  brave \
                 C:\\Users\\me\\AppData\\Local\\BraveSoftware\\Default\\Network\\Cookies: locked"
            )
        }
    }

    /// What the user and the agent read of a session that can't be read is its first line: the
    /// answer's `message` and `user`, and the notification, carry no list, path or query.
    #[tokio::test]
    async fn a_session_that_cant_be_read_is_said_in_one_redacted_line() {
        let ml = ["mercadolivre".to_owned()];
        TOLD.with(|t| t.borrow_mut().clear());
        let w = web_with(Via::Own, walled()).with_cookies(Arc::new(Chained));
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        let told = TOLD.with(|t| t.take());
        let user = e.user.clone().unwrap();
        assert!(
            user.ends_with("quit Brave, then ask again (https://lista.mercadolivre.com.br/ssd?…)"),
            "{user}"
        );
        for text in [&e.message, &user, &told.concat()] {
            assert!(
                !text.contains("secret") && !text.contains("Checked") && !text.contains("Users"),
                "{text}"
            );
        }
        assert_eq!(told, [crate::failure::sentence(&user)]);
    }

    /// A session source that finds nothing for the host, in these words, as the extension's
    /// `no_cookies` does: a sentence about a parent domain, an address, and a list below.
    struct Nothing(&'static str);

    impl CookieSource for Nothing {
        fn load(&self, _: &Url) -> Result<ssoxy_core::cookie::Found> {
            Err(NoCookies(self.0.into()).into())
        }
    }

    /// A session source that the extension refuses for a site the user hasn't allowed in it.
    struct Refuses;

    impl CookieSource for Refuses {
        fn load(&self, _: &Url) -> Result<ssoxy_core::cookie::Found> {
            let click =
                "click the ssoxy extension icon and click \"Allow lista.mercadolivre.com.br\".";
            Err(ssoxy_extension::NotAllowed(click.into()).into())
        }
    }

    /// The host of a store whose search page is a sign-in wall in `walled`.
    const ML: &str = "lista.mercadolivre.com.br";

    fn walled() -> Fake {
        Fake {
            pages: [(ML, signin())].into(),
            ..Fake::default()
        }
    }

    #[tokio::test]
    async fn the_words_of_a_source_that_finds_no_session_reach_the_answer() {
        let ml = ["mercadolivre".to_owned()];
        let said = "the browser has no cookies for lista.mercadolivre.com.br. Log in to \
                    https://lista.mercadolivre.com.br/ssd?q=secret in the browser that runs the \
                    ssoxy extension, then try again. If you are signed in and the site keeps its \
                    session cookie on mercadolivre.com.br, allow `*.mercadolivre.com.br` in the \
                    ssoxy popup.\nChecked: Default";
        let w = web_with(Via::Own, walled()).with_cookies(Arc::new(Nothing(said)));
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let user = got.stores[0].error.clone().unwrap().user.unwrap();
        // Still the sign-in the page asks for, now with what the source said of where to look.
        assert!(
            user.starts_with("sign in to lista.mercadolivre.com.br in your browser"),
            "{user}"
        );
        assert!(
            user.contains("allow `*.mercadolivre.com.br` in the ssoxy popup"),
            "{user}"
        );
        // Its first line, with the address cut to where it points: no query, no list below.
        assert!(
            !user.contains("secret") && !user.contains("Checked"),
            "{user}"
        );
        assert!(
            user.contains("https://lista.mercadolivre.com.br/ssd?…"),
            "{user}"
        );
        assert_eq!(loads(&w).len(), 1);
    }

    /// The notification says what the answer says: when the extension is what keeps the session
    /// out, that is what the user hears, not only that a sign-in is needed.
    #[tokio::test]
    async fn the_user_is_told_what_the_answer_says() {
        let ml = ["mercadolivre".to_owned()];
        TOLD.with(|t| t.borrow_mut().clear());
        let w = web_with(Via::Own, walled()).with_cookies(Arc::new(Refuses));
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert!(e.user.unwrap().contains("click the ssoxy extension icon"));
        let told = TOLD.with(|t| t.take());
        assert_eq!(
            told,
            [
                "Ssoxy could not copy your lista.mercadolivre.com.br session from your browser: \
                 click the ssoxy extension icon and click \"Allow lista.mercadolivre.com.br\"."
            ]
        );
        // Without a source for the session, the sign-in is the news, once per site.
        let w = web_with(Via::Own, walled());
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        let told = TOLD.with(|t| t.take());
        assert_eq!(told.len(), 1, "{told:?}");
        // Only what they do, so a card that cuts a long text keeps it (not the message before it).
        assert!(
            told[0].starts_with("Sign in to lista.mercadolivre.com.br"),
            "{told:?}"
        );
    }

    #[tokio::test]
    async fn a_source_that_takes_the_screen_copies_only_at_a_sign_in_page() {
        let ml = ["mercadolivre".to_owned()];
        let forbidden = || Fake {
            pages: [(
                "lista.mercadolivre.com.br",
                Page {
                    status: 403,
                    ..Page::from_html("https://lista.mercadolivre.com.br/ssd", "<p>Forbidden</p>")
                },
            )]
            .into(),
            ..Fake::default()
        };
        // A bare 403: no capture, which would take the screen for a bot block.
        let screen = Arc::new(Screen::default());
        let w = web_with(Via::Own, forbidden()).with_cookies(screen.clone());
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(*lock(&screen.0), 0);
        // The cookie store, read silently, is tried there.
        let w = web_with(Via::Own, forbidden()).with_cookies(Arc::new(Session));
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(*lock(&w.browser.cookies), 1);
        // A sign-in page: capture too.
        let walled = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, walled).with_cookies(screen.clone());
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(*lock(&screen.0), 1);
    }

    #[tokio::test]
    async fn only_a_host_let_in_once_keeps_no_session_in_ssoxys_browser() {
        let answered = async |answer, save: Option<SaveAllow>| {
            let fake = Fake {
                pages: [(
                    "intranet.example",
                    Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>"),
                )]
                .into(),
                ..Fake::default()
            };
            let mut w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
            if let Some(save) = save {
                w = w.saving_allow(save);
            }
            let w = Arc::new(w);
            let user = Arc::new(Allower {
                answer: Some(answer),
                asked: Mutex::default(),
            }) as Arc<dyn Ask>;
            let fetch = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
            let _ = ASK.scope(user, fetch).await;
            assert_eq!(*lock(&w.browser.cookies), 1);
            lock(&w.browser.forgot).clone()
        };
        assert_eq!(answered(Allow::Once, None).await, ["intranet.example"]);
        // Always keeps it: the next call would only copy it again.
        let saved = Arc::new(|_: &str| Ok(())) as SaveAllow;
        assert!(answered(Allow::Always, Some(saved)).await.is_empty());
        // Unless it couldn't be saved: then it was for this call alone.
        let failed = Arc::new(|_: &str| Err(anyhow::anyhow!("read-only"))) as SaveAllow;
        assert_eq!(
            answered(Allow::Always, Some(failed)).await,
            ["intranet.example"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_allow_card_s_button_opens_the_browser_and_nothing_else_does() {
        use ssoxy_core::overlay::{ButtonKind, Event};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let events = Arc::new(Mutex::new(std::collections::VecDeque::from([
            Event::Dismissed,
            Event::Clicked(ButtonKind::OpenBrowser),
            Event::Clicked(ButtonKind::StopWaiting),
        ])));
        let opened = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (e, o) = (events.clone(), opened.clone());
        let task = tokio::spawn(answer_clicks(
            "allow-x".into(),
            Arc::new(move |id| {
                assert_eq!(id, "allow-x");
                lock(&e).pop_front()
            }),
            Arc::new(move || {
                o.fetch_add(1, Ordering::Relaxed);
            }),
            stop.clone(),
        ));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            opened.load(Ordering::Relaxed),
            1,
            "only the open button opens"
        );
        assert!(lock(&events).is_empty(), "every click was taken");
        stop.store(true, Ordering::Relaxed);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_let_in_once_is_forgotten_when_its_call_is_cancelled() {
        let fake = Fake {
            pages: [(
                "intranet.example",
                Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>"),
            )]
            .into(),
            stall_seeded: true,
            ..Fake::default()
        };
        let w = Arc::new(web_with(Via::Own, fake).with_cookies(Arc::new(Session)));
        let once = Arc::new(Allower {
            answer: Some(Allow::Once),
            asked: Mutex::default(),
        }) as Arc<dyn Ask>;
        let fetch = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
        let cancelled = tokio::time::timeout(Duration::from_secs(60), ASK.scope(once, fetch));
        assert!(cancelled.await.is_err());
        assert_eq!(*lock(&w.browser.cookies), 1);
        tokio::task::yield_now().await;
        assert_eq!(*lock(&w.browser.forgot), ["intranet.example"]);
    }

    #[tokio::test]
    async fn an_action_never_offers_a_wider_session() {
        let fake = Fake {
            pages: [(
                "intranet.example",
                Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>"),
            )]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let user = Arc::new(Allower {
            answer: Some(Allow::Always),
            asked: Mutex::default(),
        });
        let url = Url::parse("https://intranet.example/").unwrap();
        let own = Scope::new(["shop.example".to_owned()]);
        let read = |_: &Page| ((), Ok(false));
        let visit = w.visit_as(&url, Load::default(), Backend::Auto, &read, Some(own), None);
        let got = ASK.scope(user.clone() as Arc<dyn Ask>, visit).await;
        let e = format!("{:#}", got.err().unwrap());
        assert!(e.contains("is not in `allow`"), "{e}");
        assert!(lock(&user.asked).is_empty());
        assert!(!lock(&w.session).allows("intranet.example"));
    }

    /// A site the user hasn't allowed in the extension: the call asks them through the MCP host
    /// and goes on with the same load once they say they did (ADR 0043).
    #[tokio::test(start_paused = true)]
    async fn an_unallowed_site_is_asked_through_the_host_and_loads_once_allowed() {
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(allowed.clone());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag: allowed,
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let got = ASK
            .scope(user.clone() as Arc<dyn Ask>, fetch)
            .await
            .unwrap();
        assert!(got.content.contains("Welcome in."), "{}", got.content);
        // Asked once, with the click the extension named: looks every 2 s until the question, then
        // the one after the answer.
        let asked = lock(&user.asked).clone();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains("Allow gated.example"), "{}", asked[0]);
        assert!(!asked[0].contains("  "), "{}", asked[0]);
        assert_eq!(lock(&w.browser.loads).len(), 12);
    }

    /// ADR 0066: a site the user hasn't allowed in the extension loads with no session when the
    /// quiet client got an answer for it: nobody is asked, nothing waits, and the answer says the
    /// quiet client loaded it.
    #[tokio::test]
    async fn an_unallowed_site_that_loads_with_no_session_asks_nobody() {
        let page = Page::from_html("https://gated.example/", "<main><p>Open to all.</p></main>");
        let fake = Fake {
            anonymous: [("gated.example", page)].into(),
            until_allowed: Some(Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ..Fake::default()
        };
        // Attended: a refusal would wait five minutes for a click.
        let w = web_with(Via::User, fake).attended(true);
        let got = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await
            .unwrap();
        assert!(got.content.contains("Open to all."), "{}", got.content);
        assert_eq!(got.via.tiers, vec![Tier::Quiet]);
        assert_eq!(got.via.method, "extension");
        assert_eq!(lock(&w.browser.loads).len(), 1);
        assert!(lock(&w.extension_asks).is_empty());
        // The agent is told, with the way to the user's version of the page.
        let said = got.warnings.join(" ");
        assert!(said.contains("without the user's session"), "{said}");
        assert!(said.contains("allow it"), "{said}");
    }

    /// ADR 0094: a page that isn't there says so without a click, and how to see it signed in.
    #[tokio::test]
    async fn a_404_read_with_no_session_is_the_answer_and_asks_nobody() {
        let url = "https://gated.example/";
        // The read with no session was sent on to `www.`: the extension refused the host asked.
        let gone = Page {
            status: 404,
            ..Page::from_html(
                "https://www.gated.example/",
                "<main><p>Not found.</p></main>",
            )
        };
        let fake = Fake {
            anonymous: [("gated.example", gone)].into(),
            until_allowed: Some(Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let e = (w.fetch(url, Extract::Auto, 0, 100).await)
            .err()
            .expect("it fails");
        let f = Failure::of(&e);
        assert_eq!((f.code, f.status), (Code::HttpStatus, Some(404)), "{f}");
        assert!(f.message.contains("without the user's session"), "{f}");
        assert_eq!(f.host.as_deref(), Some("gated.example"), "{f}");
        let agent = f.agent.as_deref().unwrap();
        assert!(agent.contains("`request_access`"), "{agent}");
        assert!(agent.contains("allow gated.example "), "{agent}");
        assert!(lock(&w.extension_asks).is_empty());
        assert_eq!(lock(&w.browser.loads).len(), 1);
    }

    /// A store's address that isn't there to a visitor with no session is a failed store, not one
    /// with no results (#470).
    #[tokio::test]
    async fn a_search_that_meets_a_404_with_no_session_fails_the_store() {
        let file = r#"{"entries": [{"id": "gated", "name": "Gated", "kind": "shop",
            "url": "https://gated.example/s?q={query}", "ready": "li", "each": "li", "fields": {"title": "a"}}]}"#;
        let gone = Page {
            status: 404,
            ..Page::from_html("https://gated.example/s?q=ssd", "<p>Not found.</p>")
        };
        let fake = Fake {
            anonymous: [("gated.example", gone)].into(),
            until_allowed: Some(Arc::new(std::sync::atomic::AtomicBool::new(false))),
            ..Fake::default()
        };
        let w = web_allowing(Via::User, fake, Sites::parse(file).unwrap(), &[]).attended(true);
        let stores = ["gated".to_owned()];
        let got = w.shop("ssd", &stores, Sort::Relevance, 5).await.unwrap();
        let f = got.stores[0].error.as_ref().expect("it fails");
        assert_eq!(f.code, Code::HttpStatus, "{f}");
        assert!(f.message.contains("without the user's session"), "{f}");
        assert!(lock(&w.extension_asks).is_empty());
        // With their session, a blank one is unfinished like any blank page: no empty result.
        let blank = Page {
            status: 404,
            ..Page::from_html(
                "https://gated.example/s?q=ssd",
                "<html><body></body></html>",
            )
        };
        let fake = Fake {
            pages: [("gated.example", blank)].into(),
            ..Fake::default()
        };
        let w = web_allowing(Via::User, fake, Sites::parse(file).unwrap(), &[]);
        let got = w.shop("ssd", &stores, Sort::Relevance, 5).await.unwrap();
        let f = got.stores[0].error.as_ref().expect("it fails");
        assert_eq!(f.code, Code::Unfinished, "{f}");
    }

    /// ADR 0094: a site the catalog reads with the session loads with no session too while the
    /// extension refuses it, so research that meets dozens of sites asks for none of them.
    #[tokio::test]
    async fn an_unallowed_catalog_site_loads_with_no_session_without_asking() {
        let url = "https://lista.mercadolivre.com.br/ssd";
        let open = Page::from_html(url, "<main><p>Open to all.</p></main>");
        let w = gated("lista.mercadolivre.com.br", vec![], open);
        let got = w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
        assert!(got.content.contains("Open to all."), "{}", got.content);
        assert!(lock(&w.extension_asks).is_empty());
        assert_eq!(
            *lock(&w.browser.anonymous_seen),
            [("lista.mercadolivre.com.br".to_owned(), true)]
        );
        let said = got.warnings.join(" ");
        assert!(said.contains("without the user's session"), "{said}");
    }

    /// ADR 0092 with ADR 0094: `limits` hold for a page read with no session too, before it loads
    /// and where a redirect took it.
    #[tokio::test]
    async fn limits_hold_for_a_page_read_with_no_session() {
        let mut config = ssoxy_core::settings::Config::default();
        let limit = ssoxy_core::limits::Limit {
            read_only: true,
            paths: vec!["/open/*".to_owned()],
            ..Default::default()
        };
        config.limits.insert("gated.example".into(), limit);
        let asked = "https://gated.example/open/a";
        // A read with no session of `asked` that ends at `ended`.
        let read = async |asked: &str, ended: &str| {
            let page = Page::from_html(ended, "<main><p>Open to all.</p></main>");
            let w = gated("gated.example", vec![], page)
                .with_limits(ssoxy_core::limits::Limits::of(&config));
            let got = w.fetch(asked, Extract::Auto, 0, 100).await;
            let loads = lock(&w.browser.loads).len();
            (got.map_err(|e| Failure::of(&e).code), loads)
        };
        let (got, _) = read(asked, asked).await;
        assert!(got.unwrap().content.contains("Open to all."));
        let (got, loads) = read("https://gated.example/account", asked).await;
        assert_eq!((got.err(), loads), (Some(Code::NotPermitted), 0));
        let (got, _) = read(asked, "https://gated.example/account").await;
        assert_eq!(got.err(), Some(Code::NotPermitted));
    }

    /// ADR 0066: what the quiet client saw with no session is not kept, so that once the user
    /// allows the site, the next call shows their own load of it, and that one is kept.
    #[tokio::test]
    async fn a_page_loaded_with_no_session_is_not_kept_for_after_the_user_allows_the_site() {
        let open = Page::from_html("https://gated.example/", "<main><p>Open to all.</p></main>");
        let theirs = Page::from_html("https://gated.example/", "<main><p>Welcome in.</p></main>");
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fake = Fake {
            pages: [("gated.example", theirs)].into(),
            anonymous: [("gated.example", open)].into(),
            until_allowed: Some(allowed.clone()),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let fetch = || w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        assert!(fetch().await.unwrap().content.contains("Open to all."));
        // Not kept: the same call loads again.
        assert!(fetch().await.unwrap().content.contains("Open to all."));
        assert_eq!(lock(&w.browser.loads).len(), 2);
        // The user allows the site: their own browser's page, and it is kept.
        allowed.store(true, Ordering::Relaxed);
        assert!(fetch().await.unwrap().content.contains("Welcome in."));
        assert!(fetch().await.unwrap().content.contains("Welcome in."));
        assert_eq!(lock(&w.browser.loads).len(), 3);
    }

    /// ADR 0066, 0094: only a page under the extension that no action reads and whose site doesn't
    /// need the user's browser loads with no session.
    #[test]
    fn only_such_a_page_may_load_without_a_session() {
        for (acting, backend) in [
            (false, Backend::Auto),
            (true, Backend::Auto),
            (false, Backend::User),
        ] {
            assert_eq!(
                may_look_up(acting, backend),
                !acting && backend == Backend::Auto
            );
        }
        for via in [Via::User, Via::Own] {
            for acting in [false, true] {
                for backend in [Backend::Auto, Backend::User] {
                    let want = via == Via::User && !acting && backend == Backend::Auto;
                    assert_eq!(
                        may_load_without_session(via, acting, backend),
                        want,
                        "{via:?} acting={acting} {backend:?}"
                    );
                }
            }
        }
    }

    /// ADR 0066: when the quiet client had no answer, the user is asked as before, and the load
    /// that was tried with no session is not tried again on each look of the wait.
    #[tokio::test(start_paused = true)]
    async fn the_try_with_no_session_is_made_once_and_not_on_every_look_of_the_wait() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        allow_after(&flag, Duration::from_secs(7));
        let got = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        assert!(got.unwrap().content.contains("Welcome in."));
        let seen = lock(&w.browser.anonymous_seen).clone();
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert_eq!(seen[0], ("gated.example".to_owned(), true));
        assert!(seen[1..].iter().all(|(_, may)| !may), "{seen:?}");
    }

    /// ADR 0096: a caller's address is looked at before its first tab and not again before a
    /// reload, and an address a site's definition built never is.
    #[tokio::test(start_paused = true)]
    async fn only_the_first_tab_of_a_callers_address_waits_for_a_look() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        allow_after(&flag, Duration::from_secs(3));
        w.fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await
            .unwrap();
        let seen = lock(&w.browser.vetted).clone();
        assert!(seen.len() > 1 && !seen[0], "{seen:?}");
        assert!(seen[1..].iter().all(|v| *v), "{seen:?}");

        let w = web_user(vec![("www.bing.com", fixture("bing.html", "about:blank"))]);
        w.search("rust html to markdown", Some("bing"), 1)
            .await
            .unwrap();
        let seen = lock(&w.browser.vetted).clone();
        assert!(!seen.is_empty() && seen.iter().all(|v| *v), "{seen:?}");

        // Where a redirect went on from a site's address is looked at: it may be a file.
        let fake = Fake {
            pages: [
                (
                    "www.bing.com",
                    Page::from_html("https://moved.example/a", String::new()),
                ),
                (
                    "moved.example",
                    fixture("bing.html", "https://moved.example/a"),
                ),
            ]
            .into(),
            stops: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let _ = w.search("rust html to markdown", Some("bing"), 1).await;
        let seen = lock(&w.browser.vetted).clone();
        assert_eq!(seen[..2], [true, false], "{seen:?}");
    }

    /// A plain read of a site's search page waits for what its search does, or the page is read
    /// before its scripts draw the results. Another page of the site waits for nothing.
    #[tokio::test]
    async fn a_plain_read_of_a_search_page_waits_for_its_results() {
        let shown = Page::from_html("https://shopee.com.br/", "<main><p>Mouse</p></main>");
        let w = web_user(vec![("shopee.com.br", shown)]);
        for path in ["search?keyword=mouse", "product/1/2"] {
            let url = format!("https://shopee.com.br/{path}");
            w.fetch(&url, Extract::Auto, 0, 100).await.unwrap();
        }
        let seen = lock(&w.browser.readies).clone();
        assert_eq!(seen, [Some("a[href*='-i.']".to_owned()), None]);
    }

    /// The dashboard's strip of what waits for you reads the log: a call that waits for the user to
    /// allow a site says so there, with the host and nothing else, until the wait is over.
    #[tokio::test(start_paused = true)]
    async fn a_wait_to_allow_a_site_is_in_the_log_until_it_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(ssoxy_core::log::FILE);
        ssoxy_core::log::record_waits_to(file.clone(), "web fetch");
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(allowed.clone());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag: allowed,
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/path?q=secret", Extract::Auto, 0, 100);
        ASK.scope(user as Arc<dyn Ask>, fetch).await.unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let (first, last) = (lines.first().unwrap(), lines.last().unwrap());
        assert_eq!(first["outcome"], "waiting", "{text}");
        assert_eq!(first["waiting"], "allow", "{text}");
        assert_eq!(first["host"], "gated.example", "{text}");
        assert!(first["since"].is_string(), "{text}");
        assert_eq!(last["outcome"], "running", "the wait is over: {text}");
        assert!(
            !text.contains("secret") && !text.contains("/path"),
            "{text}"
        );
    }

    /// Two loads of one host while the question is open share it: one question, one answer for
    /// both, and neither is told the user said no.
    #[tokio::test(start_paused = true)]
    async fn a_load_meanwhile_waits_for_the_question_already_open() {
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(allowed.clone());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag: allowed,
            asked: Mutex::default(),
        });
        let both = async {
            tokio::join!(
                w.fetch("https://gated.example/", Extract::Auto, 0, 100),
                w.fetch("https://gated.example/other", Extract::Auto, 0, 100),
            )
        };
        let (a, b) = ASK.scope(user.clone() as Arc<dyn Ask>, both).await;
        assert!(a.is_ok() && b.is_ok(), "{:?} {:?}", a.err(), b.err());
        assert_eq!(lock(&user.asked).len(), 1);
        // A yes leaves nothing behind: the next refusal asks anew.
        assert!(lock(&w.extension_asks).is_empty());
    }

    /// A no to the extension's question is not a no to `allow`'s, and the other way round.
    #[tokio::test(start_paused = true)]
    async fn the_extension_question_and_the_allow_question_do_not_silence_each_other() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone());
        let user = Arc::new(Clicks {
            says: Some(false),
            flag,
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let _ = ASK.scope(user as Arc<dyn Ask>, fetch).await;
        assert!(lock(&w.not_allowed).is_empty());
        // And a no to `allow`'s question leaves the extension's to be asked.
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w2 = web_until_allowed(allowed.clone());
        lock(&w2.not_allowed).insert("gated.example".into());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag: allowed,
            asked: Mutex::default(),
        });
        let fetch = w2.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let got = ASK.scope(user.clone() as Arc<dyn Ask>, fetch).await;
        assert!(got.is_ok(), "{:?}", got.err());
        assert_eq!(lock(&user.asked).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_who_declines_leaves_the_site_unallowed_and_is_not_asked_again() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone());
        let user = Arc::new(Clicks {
            says: Some(false),
            flag,
            asked: Mutex::default(),
        });
        for n in 0..2 {
            let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
            let e = ASK.scope(user.clone() as Arc<dyn Ask>, fetch).await;
            let f = Failure::of(&e.err().unwrap());
            assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
            assert!(f.message.contains("chose not to allow"), "{f}");
            // The second load only reads the answer given before.
            assert_eq!(f.message.contains("earlier in this run"), n == 1, "{f}");
            // The extension's own words stay, for the agent to pass on.
            assert!(f.user.unwrap().contains("Allow gated.example"));
        }
        assert_eq!(lock(&user.asked).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_who_never_answers_ends_the_wait_after_five_minutes() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone());
        let user = Arc::new(Clicks {
            says: None,
            flag,
            asked: Mutex::default(),
        });
        let started = tokio::time::Instant::now();
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let e = ASK.scope(user as Arc<dyn Ask>, fetch).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.message.contains("within 5 minutes"), "{f}");
        assert_eq!(started.elapsed(), ANSWER_WITHIN);
    }

    /// A host that can't ask gets the failure at once, with the extension's words for the user,
    /// and ssoxy loads nothing again by itself.
    #[tokio::test]
    async fn without_a_host_that_can_ask_an_unallowed_site_fails_at_once() {
        let w = web_until_allowed(Arc::default());
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.user.unwrap().contains("Allow gated.example"));
        assert_eq!(lock(&w.browser.loads).len(), 1);
    }

    /// They said they did, and the extension still refuses: one question, one load after the answer.
    #[tokio::test(start_paused = true)]
    async fn a_yes_the_extension_does_not_bear_out_is_said_so() {
        let w = web_until_allowed(Arc::default());
        let user = Arc::new(Clicks {
            says: Some(true),
            flag: Arc::default(),
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let e = ASK.scope(user.clone() as Arc<dyn Ask>, fetch).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.message.contains("still refuses"), "{f}");
        assert_eq!(lock(&user.asked).len(), 1);
        assert_eq!(lock(&w.browser.loads).len(), 12);
    }

    /// The user allows the host `after` from now, in the browser: what the extension's permission
    /// does, without anybody telling ssoxy.
    fn allow_after(flag: &Arc<std::sync::atomic::AtomicBool>, after: Duration) {
        let flag = flag.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            flag.store(true, Ordering::Relaxed);
        });
    }

    /// ADR 0049: nobody in the MCP host to ask, a person at the terminal or the desktop: ssoxy
    /// tells them, keeps the call open, looks every POLL, and goes on with it the moment the
    /// extension serves the host. Nothing else is asked or retried by the agent.
    #[tokio::test(start_paused = true)]
    async fn a_call_waits_for_the_user_to_allow_the_site_and_goes_on_by_itself() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        allow_after(&flag, Duration::from_secs(7));
        let started = tokio::time::Instant::now();
        let got = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await
            .unwrap();
        assert!(got.content.contains("Welcome in."), "{}", got.content);
        // The look after they allowed it: at 8 s, as looks come every 2 s.
        assert_eq!(started.elapsed(), Duration::from_secs(8));
        assert_eq!(lock(&w.browser.loads).len(), 5);
        // The first look after telling the user brings their browser forward, once (ADR 0103).
        assert_eq!(*lock(&w.browser.fronts), [false, true, false, false, false]);
        assert!(lock(&w.extension_asks).is_empty());
    }

    /// The same wait in an MCP host that asks and whose user allows the site in the browser
    /// without answering: the host isn't asked at all when that is soon, and otherwise the question
    /// never ends the call, the permission does.
    #[tokio::test(start_paused = true)]
    async fn an_open_question_does_not_keep_a_call_waiting_once_the_site_is_allowed() {
        for (after, asked) in [(10, 0), (30, 1)] {
            let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let w = web_until_allowed(flag.clone());
            let user = Arc::new(Clicks {
                says: None,
                flag: Arc::default(),
                asked: Mutex::default(),
            });
            allow_after(&flag, Duration::from_secs(after));
            let started = tokio::time::Instant::now();
            let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
            let got = ASK.scope(user.clone() as Arc<dyn Ask>, fetch).await;
            let got = got.unwrap();
            assert!(got.content.contains("Welcome in."), "{}", got.content);
            assert_eq!(started.elapsed(), Duration::from_secs(after));
            assert_eq!(lock(&user.asked).len(), asked, "allowed at {after} s");
            assert!(lock(&w.extension_asks).is_empty());
        }
    }

    /// Two loads of one host wait together, and both go on when the user allows it.
    #[tokio::test(start_paused = true)]
    async fn loads_of_one_site_wait_together_for_the_user_to_allow_it() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        allow_after(&flag, Duration::from_secs(5));
        let (a, b) = tokio::join!(
            w.fetch("https://gated.example/", Extract::Auto, 0, 100),
            w.fetch("https://gated.example/other", Extract::Auto, 0, 100),
        );
        assert!(a.is_ok() && b.is_ok(), "{:?} {:?}", a.err(), b.err());
        assert!(lock(&w.extension_asks).is_empty());
    }

    /// Past the limit the call fails as it always did, with the extension's words for the user,
    /// and the user is not waited on again in this run.
    #[tokio::test(start_paused = true)]
    async fn a_call_waits_five_minutes_for_the_user_and_then_fails_as_before() {
        let w = web_until_allowed(Arc::default()).attended(true);
        let started = tokio::time::Instant::now();
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.message.contains("within 5 minutes"), "{f}");
        assert!(f.user.unwrap().contains("Allow gated.example"));
        assert_eq!(started.elapsed(), ANSWER_WITHIN);
        // One look at the start, then one every 2 seconds up to the limit.
        assert_eq!(lock(&w.browser.loads).len(), 151);
        // The next call in the run doesn't wait another five minutes.
        let again = tokio::time::Instant::now();
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert!(f.message.contains("earlier in this run"), "{f}");
        assert_eq!(again.elapsed(), Duration::ZERO);
    }

    /// `--ask never --notify never` off a terminal: nobody can be told, so nothing waits.
    #[tokio::test(start_paused = true)]
    async fn with_nobody_to_tell_a_call_fails_at_once_and_loads_once() {
        let w = web_until_allowed(Arc::default()).attended(false);
        let started = tokio::time::Instant::now();
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(lock(&w.browser.loads).len(), 1);
    }

    /// A redirect to a site the browser doesn't name has nothing to allow: it fails at once, and
    /// the page that redirected is not loaded again every two seconds.
    #[tokio::test(start_paused = true)]
    async fn a_redirect_to_a_site_the_browser_hides_is_not_waited_for() {
        let fake = Fake {
            pages: [(
                "gated.example",
                Page::from_html("https://gated.example/", "<p>x</p>"),
            )]
            .into(),
            hop: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let started = tokio::time::Instant::now();
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(lock(&w.browser.loads).len(), 1);
        // The answer's `error` says it was for a hop, whoever built the failure.
        assert!(f.hop);
        assert_eq!(netted(&f).unwrap()["hop"], true);
    }

    /// The user allowed the site the call started on, and it sent the browser on to another one:
    /// the failure is for that hop, and doesn't claim the allowed site is still refused.
    #[tokio::test(start_paused = true)]
    async fn a_hop_after_a_yes_does_not_say_the_allowed_site_is_refused() {
        let flag = Arc::<std::sync::atomic::AtomicBool>::default();
        let page = Page::from_html("https://gated.example/", "<p>x</p>");
        let fake = Fake {
            pages: [("gated.example", page)].into(),
            until_allowed: Some(flag.clone()),
            hop: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let user = Arc::new(Clicks {
            says: Some(true),
            flag,
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let e = ASK.scope(user as Arc<dyn Ask>, fetch).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.hop, "{f}");
        assert!(!f.message.contains("still refuses"), "{f}");
    }

    /// An MCP host whose user says no after `after`, while the call waits.
    struct LateNo(Duration);

    impl Ask for LateNo {
        fn ask<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            Box::pin(async move {
                tokio::time::sleep(self.0).await;
                false
            })
        }
    }

    /// A no that comes while the call waits and polls ends the wait there, and says so.
    #[tokio::test(start_paused = true)]
    async fn a_no_during_the_wait_ends_it() {
        let w = web_until_allowed(Arc::default());
        let started = tokio::time::Instant::now();
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let user = Arc::new(LateNo(Duration::from_secs(5))) as Arc<dyn Ask>;
        let e = ASK.scope(user, fetch).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.message.contains("chose not to allow"), "{f}");
        assert_eq!(started.elapsed(), QUESTION_AFTER + Duration::from_secs(5));
        // Looks every 2 s from 0 to 24 s, and no more after the no.
        assert_eq!(lock(&w.browser.loads).len(), 13);
    }

    /// A headless MCP host: it declines by itself, at once.
    struct Headless(Mutex<u32>);

    impl Ask for Headless {
        fn ask<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            *lock(&self.0) += 1;
            Box::pin(async { false })
        }
        fn nobody(&self) -> bool {
            true
        }
    }

    /// ADR 0093: its decline ends that wait, and the next call asks again.
    #[tokio::test(start_paused = true)]
    async fn a_headless_decline_of_the_extensions_question_is_kept_for_no_other() {
        let w = web_until_allowed(Arc::default());
        let host = Arc::new(Headless(Mutex::default()));
        for asked in 1..=2 {
            let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
            let e = ASK.scope(host.clone(), fetch).await.err().unwrap();
            assert!(!format!("{e:#}").contains("earlier in this run"), "{e:#}");
            assert_eq!(*lock(&host.0), asked);
        }
    }

    /// `--ask never` fails at once even where somebody could be told (a terminal, notifications).
    #[tokio::test(start_paused = true)]
    async fn ask_never_fails_at_once_whatever_the_terminal_says() {
        let w = web_until_allowed(Arc::default())
            .attended(true)
            .ask_never(true);
        let started = tokio::time::Instant::now();
        let e = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(lock(&w.browser.loads).len(), 1);
    }

    /// A call cancelled mid-wait leaves nothing that blocks the next one, which doesn't tell the
    /// user again within a minute, and does after.
    #[tokio::test(start_paused = true)]
    async fn a_cancelled_wait_leaves_nothing_behind_and_does_not_tell_twice() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let cancelled = tokio::time::timeout(Duration::from_secs(10), fetch).await;
        assert!(cancelled.is_err());
        assert!(lock(&w.extension_silent).is_empty());
        // Told when it began: not due again within a minute, due after.
        assert!(!w.tell_due("gated.example"));
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(w.tell_due("gated.example"));
        // And the next call waits and goes on as ever.
        allow_after(&flag, Duration::from_secs(3));
        let got = w
            .fetch("https://gated.example/", Extract::Auto, 0, 100)
            .await;
        assert!(got.is_ok(), "{:?}", got.err());
    }

    /// Two calls share the question, but each keeps its own five minutes: the first giving up
    /// doesn't end the wait of one that began later.
    #[tokio::test(start_paused = true)]
    async fn each_call_keeps_its_own_five_minutes() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone());
        let user = Arc::new(Clicks {
            says: None,
            flag: Arc::default(),
            asked: Mutex::default(),
        });
        allow_after(&flag, Duration::from_secs(450));
        let first = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let later = async {
            tokio::time::sleep(Duration::from_secs(200)).await;
            w.fetch("https://gated.example/other", Extract::Auto, 0, 100)
                .await
        };
        let (a, b) = ASK
            .scope(user as Arc<dyn Ask>, async { tokio::join!(first, later) })
            .await;
        let f = Failure::of(&a.err().unwrap());
        assert!(f.message.contains("within 5 minutes"), "{f}");
        assert!(b.is_ok(), "{:?}", b.err());
    }

    /// An MCP host's user who answers whether a host may load with their session.
    struct Allower {
        answer: Option<Allow>,
        asked: Mutex<Vec<String>>,
    }

    impl Ask for Allower {
        fn ask<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            Box::pin(async { false })
        }
        fn allow<'a>(
            &'a self,
            text: &'a str,
            _: bool,
        ) -> Pin<Box<dyn Future<Output = Option<Allow>> + Send + 'a>> {
            lock(&self.asked).push(text.to_owned());
            Box::pin(async move { self.answer })
        }
    }

    #[tokio::test]
    async fn the_user_decides_whether_an_outside_host_gets_their_session() {
        let url = "https://intranet.example/";
        TOLD.with(|t| t.borrow_mut().clear());
        // In ssoxy's own browser: the user's browser needs no such question, as it holds its own
        // session and the extension's permission is the gate.
        let fake = || Fake {
            pages: [(
                "intranet.example",
                Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>"),
            )]
            .into(),
            seeded: [(
                "intranet.example",
                Page::from_html(url, "<main><p>The intranet.</p></main>"),
            )]
            .into(),
            ..Fake::default()
        };
        let web = |save: &SaveAllow| {
            let web = web_with(Via::Own, fake()).with_cookies(Arc::new(Session));
            Arc::new(web.saving_allow(save.clone()))
        };
        let saved: Arc<Mutex<Vec<String>>> = Arc::default();
        let save = {
            let saved = saved.clone();
            Arc::new(move |host: &str| {
                lock(&saved).push(host.to_owned());
                Ok(())
            }) as SaveAllow
        };
        let fetch = |w: &Arc<Web<Fake>>, user: &Arc<Allower>| {
            let (w, user) = (w.clone(), user.clone() as Arc<dyn Ask>);
            async move {
                ASK.scope(user, async { w.fetch(url, Extract::Auto, 0, 100).await })
                    .await
            }
        };
        let user = |answer| {
            Arc::new(Allower {
                answer,
                asked: Mutex::default(),
            })
        };
        // Once: this call loads with the session; the next asks again.
        let w = web(&save);
        let once = user(Some(Allow::Once));
        assert!(
            fetch(&w, &once)
                .await
                .unwrap()
                .content
                .contains("The intranet.")
        );
        let asked = lock(&once.asked).clone();
        assert!(
            asked[0].starts_with("intranet.example showed a sign-in page"),
            "{asked:?}"
        );
        assert!(
            asked[0].contains("Always writes it into `allow`"),
            "{asked:?}"
        );
        // `allow` is the one list: the user hears that it also opens the host to the commands.
        assert!(
            asked[0].contains("`ssoxy run`, `mcp`, `request` and `cookies` read your cookies"),
            "{asked:?}"
        );
        assert!(lock(&saved).is_empty());
        assert_eq!(*lock(&w.browser.isolated), ["intranet.example"]);
        // (A page read lately comes from memory: a new run asks again.)
        let w = web(&save);
        fetch(&w, &once).await.unwrap();
        assert_eq!(lock(&once.asked).len(), 2);
        // Always: written into the config, and no question again in this run.
        let always = user(Some(Allow::Always));
        let w = web(&save);
        fetch(&w, &always).await.unwrap();
        assert_eq!(*lock(&saved), ["intranet.example"]);
        assert!(w.session.lock().unwrap().allows("intranet.example"));
        // No: the hint says so, nothing is saved, and the user isn't asked again.
        let no = user(Some(Allow::No));
        let w = web(&save);
        let e = format!("{:#}", fetch(&w, &no).await.err().unwrap());
        assert!(
            e.contains("The user chose not to let intranet.example"),
            "{e}"
        );
        assert!(!e.contains("Ask the user"), "{e}");
        fetch(&w, &no).await.err().unwrap();
        assert_eq!(lock(&no.asked).len(), 1);
        assert_eq!(*lock(&saved), ["intranet.example"]);
        assert!(!w.session.lock().unwrap().allows("intranet.example"));
        // They were asked, and said so: no notification that a sign-in needs them, before their
        // yes loads the page again or after their no.
        assert!(TOLD.with(|t| t.borrow().is_empty()));
        // A question closed with no answer is no "no": the next load asks again.
        let closed = user(None);
        let w = web(&save);
        fetch(&w, &closed).await.err().unwrap();
        fetch(&w, &closed).await.err().unwrap();
        assert_eq!(lock(&closed.asked).len(), 2);
    }

    #[tokio::test]
    async fn a_page_without_its_results_data_is_not_an_empty_result() {
        let host = "lista.mercadolivre.com.br";
        let ml = ["mercadolivre".to_owned()];
        let ml = &ml;
        let error = |html: String| async move {
            let fake = Fake {
                theirs: [(host, Page::from_html("about:blank", html))].into(),
                ..Fake::default()
            };
            let w = web_with(Via::User, fake);
            let got = w.shop("dps", ml, Sort::Relevance, 5).await.unwrap();
            got.markdown()
        };
        let data = |json: &str| {
            let literal = serde_json::to_string(&format!("0:{json}")).unwrap();
            format!(
                "<title>Dps | Mercado Livre</title><script>_n.ctx.s[\"nr\"].q({literal})</script>"
            )
        };
        // Its footer and title, without the data the results come from; or the data without the
        // list: the page didn't finish.
        for html in [
            "<title>Dps | Mercado Livre</title><footer>Mercado Livre</footer>".to_owned(),
            data(r#"{"optimizedResponse":{}}"#),
        ] {
            let e = error(html).await;
            assert!(e.contains("came without the data ssoxy reads"), "{e}");
            assert!(!e.contains("found nothing"), "{e}");
        }
        // The data with an empty list is an empty result.
        let e = error(data(r#"{"optimizedResponse":{"results":[]}}"#)).await;
        assert!(e.contains("found nothing"), "{e}");
    }

    #[tokio::test]
    async fn a_cancelled_load_leaves_nothing_behind() {
        let w = web_with(Via::Own, Fake::default());
        let load = || {
            let key = (
                "https://a.test/".to_owned(),
                Reader::Page(Extract::Auto, false),
            );
            let never = Box::pin(std::future::pending::<Result<Rendered>>());
            tokio::time::timeout(Duration::from_millis(50), w.page(key, never))
        };
        // Alone, then with a call waiting on it, both cancelled.
        assert!(load().await.is_err());
        assert!(lock(&w.loading).is_empty());
        let (a, b) = tokio::join!(load(), load());
        assert!(a.is_err() && b.is_err());
        assert!(lock(&w.loading).is_empty());
    }

    #[tokio::test]
    async fn a_page_still_loading_is_not_an_empty_result() {
        let amazon = ["amazon".to_owned()];
        let amazon = &amazon;
        let error = |html: &'static str| async move {
            let fake = Fake {
                theirs: [("www.amazon.com.br", Page::from_html("about:blank", html))].into(),
                ..Fake::default()
            };
            let w = web_with(Via::User, fake);
            let got = w.shop("ssd", amazon, Sort::Relevance, 5).await.unwrap();
            got.markdown()
        };
        // Read before its results drew (a background tab can stall them): an empty main part,
        // or nothing but the page's header and footer, wherever they are marked as the page's,
        // or what shows only without scripts.
        for shell in [
            "<main></main><div class=\"spinner\"></div>",
            "<footer><a href=\"/ajuda\">Ajuda</a> Amazon.com.br</footer>",
            "<main><div role=banner>Loja</div><div id=r></div><p role=contentinfo>(c)</p></main>",
            "<html><head><noscript>Ative o JavaScript</noscript></head><body><main></main></body>",
        ] {
            let e = error(shell).await;
            assert!(e.contains("may not have finished loading"), "{e}");
            assert!(!e.contains("found nothing"), "{e}");
        }
        // Its own text without results, or what it waits for with nothing to read in it: an
        // empty result.
        for none in [
            "<div><span>Nenhum resultado para ssd.</span></div><footer>Amazon.com.br</footer>",
            "<main><div data-component-type=\"s-search-result\"></div></main>",
            "<main><header><h1>0 resultados para ssd</h1></header><div id=grid></div></main>",
            "<main></main><p>Nenhum resultado para ssd.</p>",
            "<article></article><p>Mostrando 0 resultados</p>",
            "<form><p>Nenhum resultado.</p><select><option>Ordenar</option></select></form>",
            "<div role=region><header>0 resultados para ssd</header></div>",
            // A header in the main part is that part's, as ARIA has it, whatever it says: the
            // page may say there are no results there.
            "<main><header>Loja</header><div id=r></div><footer>(c)</footer></main>",
        ] {
            let e = error(none).await;
            assert!(e.contains("found nothing"), "{e}");
        }
    }

    #[test]
    fn a_shared_failure_is_said_once_and_nothing_found_is_an_answer() {
        let answer = |store: &str, error: Option<&str>| StoreAnswer {
            store: store.into(),
            url: format!("https://{store}.test/"),
            products_total: 0,
            more: false,
            pages_read: 1,
            // Each store's own site, as `visit` sets it: a shared failure is still one.
            error: error.map(|e| Failure::new(Code::Other, e).host(format!("{store}.test"))),
        };
        let mut stores = vec![
            answer("a", Some("browser down")),
            answer("b", None),
            answer("c", Some("browser down")),
            answer("d", Some("other")),
        ];
        said_once(&mut stores);
        let errors: Vec<_> = (stores.iter())
            .map(|s| s.error.as_ref().map(|e| e.message.as_str()))
            .collect();
        let c = stores[2].error.as_ref().unwrap();
        assert_eq!(c.host.as_deref(), Some("c.test"));
        // A refused hop keeps saying so when it is collapsed.
        let hopped = |store: &str| StoreAnswer {
            error: Some(Failure::new(Code::SiteNotAllowed, "hop").host(store).hop()),
            ..answer(store, None)
        };
        let mut hops = vec![hopped("e.test"), hopped("f.test")];
        said_once(&mut hops);
        let f = hops[1].error.as_ref().unwrap();
        assert_eq!(f.message, "the same as e.test");
        assert!((f.hop, f.host.as_deref()) == (true, Some("f.test")));
        assert_eq!(
            errors,
            [
                Some("browser down"),
                None,
                Some("the same as a"),
                Some("other")
            ]
        );
        let shopped = |stores| Shopped {
            via: Default::default(),
            products: Vec::new(),
            stores,
            skipped: Vec::new(),
            warnings: Vec::new(),
        };
        // A store that found nothing answered: not a failure.
        let got = shopped(stores);
        assert!(!got.failed());
        assert!(
            got.markdown()
                .contains("\n- b: found nothing (https://b.test/)")
        );
        assert!(shopped(vec![answer("a", Some("x"))]).failed());
    }

    #[tokio::test]
    async fn search_site_past_the_end_of_a_site_that_waits_for_results() {
        let mut w = web(vec![
            ("https://docs.test/search?q=r", listing_of(1, 10)),
            (
                "https://docs.test/search?q=r&p=2",
                Page::from_html("about:blank", "<p>No more results for r.</p>"),
            ),
        ]);
        w.sites = Sites::parse(
            r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}", "wait": "li", "each": "li",
            "paging": {"param": "p", "first": 1, "step": 1},
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}}]}"#,
        )
        .unwrap();
        let got = w.search_site("docs", "r", 2).await.unwrap();
        assert!(got.past_end, "{}", got.markdown());
    }

    #[tokio::test]
    async fn a_refusal_again_with_the_users_session_is_said_once() {
        let mut refused = Page::from_html("https://lista.mercadolivre.com.br/ssd", "");
        refused.status = 403;
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", refused)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(loads(&w).len(), 2);
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!((e.code, e.status), (Code::HttpStatus, Some(403)));
        // The answer says how the stores loaded, once.
        assert!(e.via.is_none() && got.via.method != "extension");
        let e = e.to_string();
        assert_eq!(e.matches("refused the request").count(), 1, "{e}");
        assert!(e.contains("also with the user's session"), "{e}");
    }

    /// Google shows a captcha in the user's browser, twice more while they answer it, then the
    /// results.
    fn captcha_then_results() -> Fake {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![sorry(), sorry(), results])].into(),
            ..Fake::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_captcha_in_the_users_browser_waits_for_them_in_that_tab() {
        let w = web_with(Via::User, captcha_then_results()).attended(true);
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        // The same tab, to the front, read again without a new load, then closed.
        assert_eq!(loads(&w).len(), 1);
        assert_eq!(*lock(&w.browser.fronted), [1]);
        assert_eq!(*lock(&w.browser.released), [1]);
    }

    /// ADR 0109: a check the user had to pass is in the answer and the log. Searches that name no
    /// engine then use another, in every process that shares the pace folder, and Google's pages
    /// load one at a time over them all.
    #[tokio::test(start_paused = true)]
    async fn after_a_check_the_user_passed_searches_use_another_engine() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(ssoxy_core::log::FILE);
        ssoxy_core::log::record_waits_to(log.clone(), "mcp");
        let pace = dir.path().join("pace");
        let w = web_with(Via::User, captcha_then_results())
            .attended(true)
            .paced_in(pace.clone());
        let got = w.search("x", None, 1).await.unwrap();
        assert_eq!(got.engine, "google");
        let warnings = got.warnings.join("\n");
        let prefer = "prefer another engine (`engine`: `bing`, `duckduckgo`)";
        assert!(
            warnings.contains("was asked to pass a bot check") && warnings.contains(prefer),
            "{warnings}"
        );
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(
            logged.contains(r#"{"event":"check","at":"#)
                && logged.contains(r#""host":"www.google.com""#),
            "{logged}"
        );

        // Another process of the same user.
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let fake = Fake {
            pages: [
                ("www.google.com", results),
                ("www.bing.com", fixture("bing.html", "about:blank")),
            ]
            .into(),
            ..Fake::default()
        };
        let other = web_with(Via::User, fake).paced_in(pace);
        let got = other.search("x", None, 1).await.unwrap();
        assert_eq!(got.engine, "bing");
        let [skipped] = &got.skipped[..] else {
            panic!("{:?}", got.skipped)
        };
        assert_eq!(skipped.site, "google");
        assert_eq!(skipped.error.code, Code::RateLimited);
        assert!(skipped.error.retry_after_s.unwrap() > 1_700);
        // Named, it is searched all the same.
        let got = other.search("x", Some("google"), 1).await.unwrap();
        assert!(
            got.warnings.join("\n").contains(prefer),
            "{:?}",
            got.warnings
        );
    }

    /// A check met while a search waited for its turn sends it on, as one met before would.
    #[tokio::test(start_paused = true)]
    async fn a_search_waiting_for_its_turn_gives_way_to_a_check() {
        let dir = tempfile::tempdir().unwrap();
        let google = fixture("google-search.html", "https://www.google.com/search?q=x");
        let fake = Fake {
            pages: [
                ("www.google.com", google),
                ("www.bing.com", fixture("bing.html", "about:blank")),
            ]
            .into(),
            checked_in_line: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).paced_in(dir.path().to_owned());
        let got = w.search("x", None, 1).await.unwrap();
        assert_eq!(got.engine, "bing");
        assert_eq!(got.skipped[0].site, "google");
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.engine, "google", "a named engine never gives way");
        // Google's gap reached the browser, and Bing has none.
        let gap = Some(Duration::from_secs(10));
        assert_eq!(*lock(&w.browser.paces), [gap, None, gap]);
    }

    /// Only a call's first load gives way: the page a redirect goes on to is the call's own.
    #[tokio::test(start_paused = true)]
    async fn a_redirect_hop_does_not_give_way() {
        let dir = tempfile::tempdir().unwrap();
        let google = fixture("google-search.html", "https://www.google.com/search?q=x");
        // A site outside the catalog, whose tab goes on to Google.
        let fake = Fake {
            pages: [
                ("start.example", google.clone()),
                ("www.google.com", google),
            ]
            .into(),
            stops: true,
            checked_in_line: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).paced_in(dir.path().to_owned());
        let url = Url::parse("https://start.example/").unwrap();
        let load = Load {
            give_way: true,
            ..Load::default()
        };
        let got = w.visit(&url, load, Backend::Auto, |_| ((), Ok(true))).await;
        assert!(got.is_ok(), "{:?}", got.err());
        let gap = Some(Duration::from_secs(10));
        assert_eq!(*lock(&w.browser.paces), [None, gap]);
    }

    /// With every default engine resting, a search that names none still searches the first, one
    /// check more or not.
    #[tokio::test(start_paused = true)]
    async fn with_every_engine_resting_the_first_is_searched() {
        let dir = tempfile::tempdir().unwrap();
        let google = fixture("google-search.html", "https://www.google.com/search?q=x");
        let fake = Fake {
            pages: [("www.google.com", google)].into(),
            checked_in_line: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).paced_in(dir.path().to_owned());
        for engine in w.sites.of(Kind::Search) {
            crate::pace::checked(dir.path(), &engine.host().unwrap());
        }
        let got = w.search("x", None, 1).await.unwrap();
        assert_eq!(got.engine, "google");
        assert!(got.skipped.is_empty());
    }

    /// A call told to run again for the tab it left open gets the engine that holds it.
    #[tokio::test(start_paused = true)]
    async fn an_engine_with_a_tab_left_for_the_user_is_not_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let w = web_with(Via::User, captcha_answered_late())
            .attended(true)
            .paced_in(dir.path().to_owned());
        let search = || CALL.scope(a_call(), w.search("x", None, 1));
        let f = Failure::of(&search().await.err().unwrap());
        assert!(f.message.contains("left the tab open"), "{f}");
        let got = search().await.unwrap();
        assert_eq!(got.engine, "google", "{:?}", got.skipped);
    }

    /// The page read once the user has answered a check has its private blocks left out too.
    #[tokio::test(start_paused = true)]
    async fn a_page_read_after_a_check_leaves_out_who_the_user_is() {
        let url = "https://www.google.com/search?q=x";
        let html = "<div id=gb>Alex</div><div id=botstuff><p>Boils water.</p></div>";
        let answers = vec![sorry(), Page::from_html(url, html)];
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", answers)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let got = w.fetch(url, Extract::Page, 0, 1000).await.unwrap().content;
        assert!(
            got.contains("Boils water") && !got.contains("Alex"),
            "{got}"
        );
    }

    /// ADR 0111: a check the user gives no answer to is marked so, for the loads that waited.
    #[tokio::test(start_paused = true)]
    async fn a_check_with_no_answer_is_said_to_the_loads_behind_it() {
        for yes in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let pace = dir.path().join("pace");
            let w = web_with(Via::User, captcha_then_results()).paced_in(pace.clone());
            let user = Arc::new(User {
                yes,
                asked: Mutex::default(),
            });
            let ask: Arc<dyn Ask> = user.clone();
            let _ = ASK.scope(ask, w.search("x", Some("google"), 1)).await;
            assert!(!crate::pace::asking(&pace, "www.google.com"));
            assert_eq!(crate::pace::unanswered(&pace, "www.google.com"), !yes);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_mcp_host_asks_the_user_first() {
        for yes in [true, false] {
            let w = web_with(Via::User, captcha_then_results());
            let user = Arc::new(User {
                yes,
                asked: Mutex::default(),
            });
            let ask: Arc<dyn Ask> = user.clone();
            let got = ASK.scope(ask, w.search("x", Some("google"), 1)).await;
            let asked = lock(&user.asked).clone();
            assert_eq!(
                asked,
                [
                    "google.com shows a captcha or bot check in a tab of your browser, which ssoxy \
                  brought to the front. Answer it there: ssoxy never answers one for you. It \
                  goes on by itself once the page is past it, for up to 5 minutes."
                ]
            );
            assert_eq!(*lock(&w.browser.fronted), [1]);
            assert_eq!(*lock(&w.browser.released), [1]);
            match yes {
                true => assert_eq!(got.unwrap().results.len(), 10),
                false => {
                    let e = Failure::of(&got.err().unwrap()).message;
                    assert!(e.ends_with("The user chose not to answer it."), "{e}");
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_waiting_on_anothers_load_tells_the_host() {
        // The first call waits about 20 seconds for the user to pass a captcha; the second
        // needs the same page meanwhile.
        let url = "https://www.amazon.com.br/bread";
        let host = "www.amazon.com.br";
        let check = || Page::from_html(url, "<div class=\"g-recaptcha\"></div>");
        let post = Page::from_html(
            url,
            format!("<main><p>{}</p></main>", "Bread. ".repeat(300)),
        );
        let mut answers = vec![check(); 10];
        answers.push(post);
        let fake = Fake {
            pages: [(host, check())].into(),
            answers: [(host, answers)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let into = heard.clone();
        let progress: Progress = Arc::new(move |what: &str| lock(&into).push(what.to_owned()));
        let own: Arc<Mutex<Vec<String>>> = Arc::default();
        let into = own.clone();
        let loading: Progress = Arc::new(move |what: &str| lock(&into).push(what.to_owned()));
        let first = PROGRESS.scope(loading, w.fetch(url, Extract::Auto, 0, 100));
        let second = PROGRESS.scope(progress, async {
            tokio::task::yield_now().await;
            w.fetch(url, Extract::Auto, 0, 100).await
        });
        let (a, b) = tokio::join!(first, second);
        assert_eq!(a.unwrap().content, b.unwrap().content);
        assert_eq!(loads(&w).len(), 1);
        let heard = lock(&heard);
        assert!(!heard.is_empty());
        let what = format!("Waiting for another call to load {url}");
        assert!(heard.iter().all(|h| *h == what), "{heard:?}");
        // The call loading it reports only its own wait.
        let own = lock(&own);
        assert!(!own.is_empty());
        assert!(
            own.iter().all(|h| h.starts_with("Waiting for the user")),
            "{own:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_comment_forms_captcha_is_not_waited_on() {
        // Past the check, a short post whose comment form has a reCAPTCHA: its look still holds
        // the widget's marker, and the whole page tells it is the post.
        let text = "A short post about baking bread at home, with flour, water, salt and time. ";
        let post = format!(
            "<html><body><main><h1>Bread</h1><p>{}</p><form><div class=\"g-recaptcha\"></div></form></main></body></html>",
            text.repeat(4)
        );
        // A catalog host: only a page that may carry the session is held for the user.
        let url = "https://www.amazon.com.br/bread";
        let host = "www.amazon.com.br";
        let fake = Fake {
            pages: [(
                host,
                Page::from_html(url, "<div class=\"g-recaptcha\"></div>"),
            )]
            .into(),
            answers: [(host, vec![Page::from_html(url, post)])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let start = tokio::time::Instant::now();
        let got = w.fetch(url, Extract::Auto, 0, 5000).await.unwrap();
        assert!(got.content.contains("baking bread"), "{}", got.content);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_dump_holds_the_page_as_judged() {
        let dir = tempfile::tempdir().unwrap();
        let page = Page::from_html("https://shop.test/s?q=x", "<main><p>Kettle</p></main>");
        let refused = Err(Refusal::RateLimited {
            site: "shop.test".into(),
        });
        dump_to(dir.path(), &page, Via::User, false, &refused);
        let mut files: Vec<_> = (std::fs::read_dir(dir.path()).unwrap())
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        assert_eq!(files.len(), 2, "{files:?}");
        assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), page.html);
        let about: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&files[1]).unwrap()).unwrap();
        assert_eq!(about["url"], "https://shop.test/s?q=x");
        assert_eq!(about["via"], "user");
        assert_eq!(about["found"], false);
        assert_eq!(about["main_characters"], 6);
        assert!(about["refusal"].as_str().unwrap().contains("slow down"));
        // An IPv6 host makes a file name Windows takes too.
        let dir = tempfile::tempdir().unwrap();
        dump_to(
            dir.path(),
            &Page::from_html("http://[::1]:8080/", ""),
            Via::User,
            false,
            &refused,
        );
        let names: Vec<_> = (std::fs::read_dir(dir.path()).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.iter().all(|n| n.contains("-___1_.")), "{names:?}");
    }

    #[tokio::test]
    async fn a_page_that_sent_the_browser_elsewhere_says_so() {
        // A removed listing sends the browser to the store's search.
        let asked = "https://produto.mercadolivre.com.br/MLB-123-removido";
        let landed = Page::from_html(
            "https://lista.mercadolivre.com.br/removido",
            "<main><p>Resultados da busca</p></main>",
        );
        let fake = Fake {
            pages: [("produto.mercadolivre.com.br", landed)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w.fetch(asked, Extract::Auto, 0, 100).await.unwrap();
        let notice = got.warnings.join(" ");
        assert!(
            notice.contains(
                "https://produto.mercadolivre.com.br/MLB-123-removido led to \
                 https://lista.mercadolivre.com.br/removido: what follows is that page"
            ),
            "{notice}"
        );
        // The same page, or only `www.` and a trailing slash apart: nothing to say.
        let same = Page::from_html("https://shop.test/p/", "<main><p>Kettle</p></main>");
        let fake = Fake {
            pages: [("www.shop.test", same)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w.fetch("https://www.shop.test/p", Extract::Auto, 0, 100);
        assert!(got.await.unwrap().warnings.is_empty());
        // Shopee's traffic block is a bot check, not a page. Shopee loads only in the user's
        // browser.
        let blocked = Page::from_html(
            "https://shopee.com.br/verify/traffic/error?is_initial=true",
            "",
        );
        let fake = Fake {
            pages: [("shopee.com.br", blocked)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let e = w.fetch("https://shopee.com.br/x-i.1.2", Extract::Auto, 0, 100);
        let e = format!("{:#}", e.await.err().unwrap());
        assert!(e.contains("captcha or bot check"), "{e}");
        assert!(e.contains("path \"/verify/traffic\""), "{e}");
    }

    #[tokio::test]
    async fn a_page_that_shows_no_text_is_an_empty_page() {
        // A page built by script that hasn't run (#153): a title, navigation and a footer. And a
        // body with only a bullet, which holds no letter or digit.
        let shell = fixture("agoda-terms-shell.html", "https://www.agoda.com/terms");
        let bullet = Page::from_html("https://shop.test/terms", "<main><p>•</p></main>");
        for (host, page) in [("www.agoda.com", shell), ("shop.test", bullet)] {
            let w = web_with(
                Via::User,
                Fake {
                    pages: [(host, page)].into(),
                    ..Fake::default()
                },
            );
            let url = format!("https://{host}/terms");
            let e = w.fetch(&url, Extract::Auto, 0, 100).await.err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::EmptyPage, "{f}");
            assert_eq!(f.host.as_deref(), Some(host));
            // The page loaded, and the failure says how, as one of the load does.
            assert!(
                f.via.as_ref().is_some_and(|v| v.method == "extension"),
                "{f}"
            );
            assert_eq!(f.retry_after_s, Some(crate::failure::UNFINISHED_WAIT_S));
            assert!(f.agent.is_some_and(|a| a.contains("another source")));
            assert!(f.user.is_some_and(|u| u.contains("your own browser")));
            assert!(!f.message.contains("  "), "{}", f.message);
        }
        // One word is a page.
        let w = web_with(
            Via::User,
            Fake {
                pages: [(
                    "shop.test",
                    Page::from_html("about:blank", "<main>Closed</main>"),
                )]
                .into(),
                ..Fake::default()
            },
        );
        let got = w.fetch("https://shop.test/", Extract::Auto, 0, 100).await;
        assert!(got.unwrap().content.contains("Closed"));
    }

    #[tokio::test]
    async fn every_answer_says_how_its_pages_loaded() {
        let page = || Page::from_html("about:blank", "<main><p>Kettle for sale</p></main>");
        // The user's browser, named as the extension reports it.
        let user = web_with(
            Via::User,
            Fake {
                pages: [("shop.test", page())].into(),
                ..Fake::default()
            },
        );
        let got = user.fetch("https://shop.test/", Extract::Auto, 0, 100);
        let via = got.await.unwrap().via;
        let want = Loaded {
            tiers: vec![Tier::Browser],
            method: "extension".into(),
            started_by: StartedBy::User,
            browser: Some("chrome".into()),
        };
        assert_eq!(via, want);
        let json = serde_json::to_value(&via).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "tiers": ["browser"], "method": "extension", "started_by": "user",
                "browser": "chrome"
            })
        );
        // ssoxy's own browser, under the method the config named.
        let own = web_with(
            Via::Own,
            Fake {
                pages: [("shop.test", page())].into(),
                ..Fake::default()
            },
        )
        .with_method("capture");
        let got = own.fetch("https://shop.test/", Extract::Auto, 0, 100);
        let via = got.await.unwrap().via;
        assert_eq!(via.method, "capture");
        assert_eq!(via.started_by, StartedBy::Ssoxy);
    }

    /// `via.method` stays where the session comes from (ADR 0038), so `extension` with `render`
    /// says `extension` too: `started_by` says that ssoxy's own browser loaded the pages.
    #[tokio::test]
    async fn the_answer_says_who_started_the_browser_that_loaded_the_pages() {
        let page = || Page::from_html("about:blank", "<main><p>Kettle for sale</p></main>");
        let fake = || Fake {
            pages: [("shop.test", page())].into(),
            ..Fake::default()
        };
        let render = web_with(Via::Own, fake()).with_method("extension");
        let got = render.fetch("https://shop.test/", Extract::Auto, 0, 100);
        let via = got.await.unwrap().via;
        assert_eq!(
            (via.method.as_str(), via.started_by),
            ("extension", StartedBy::Ssoxy)
        );
        let json = serde_json::to_value(&via).unwrap();
        assert_eq!(json["started_by"], "ssoxy", "{json}");
        let plain = web_with(Via::User, fake());
        let got = plain.fetch("https://shop.test/", Extract::Auto, 0, 100);
        assert_eq!(got.await.unwrap().via.started_by, StartedBy::User);
        // Some pages in the user's browser, some in ssoxy's with no session: their session may be
        // in the answer.
        let pages: std::collections::BTreeSet<_> =
            [(Tier::Browser, true), (Tier::Browser, false)].into();
        let mixed = TIERS.scope(std::cell::RefCell::new(pages), plain.loaded());
        assert_eq!(mixed.await.started_by, StartedBy::User);
        // A failure of a load says it too.
        let render = web_with(Via::Own, Fake::default()).with_method("extension");
        let e = render
            .fetch("https://shop.test/", Extract::Auto, 0, 100)
            .await;
        let via = Failure::of(&e.err().unwrap()).via.unwrap();
        assert_eq!(
            (via.method.as_str(), via.started_by),
            ("extension", StartedBy::Ssoxy)
        );
    }

    #[tokio::test]
    async fn a_url_that_is_not_http_is_invalid_input() {
        let w = web_with(Via::User, Fake::default());
        for url in ["ftp://shop.test/x", "file:///etc/passwd", "javascript:1"] {
            let e = w.fetch(url, Extract::Auto, 0, 100).await.err().unwrap();
            assert_eq!(Failure::of(&e).code, Code::InvalidInput, "{url}");
        }
        assert!(loads(&w).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_bot_check_that_passes_by_itself_costs_the_user_nothing() {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let fake = |answers: Vec<Page>| Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", answers)].into(),
            ..Fake::default()
        };
        // Past the check on the second look: nobody was asked, and the tab never came forward.
        let w = web_with(Via::User, fake(vec![sorry(), results]));
        let w = w.with_grace(PASS_BY_ITSELF);
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        assert!(lock(&w.browser.fronted).is_empty());
        assert_eq!(*lock(&w.browser.released), [1]);
        // A check that stays is the user's to answer, after a look of 8 seconds at most.
        let w = web_with(Via::User, fake(vec![sorry()])).with_grace(PASS_BY_ITSELF);
        let start = tokio::time::Instant::now();
        let e = w.search("x", Some("google"), 1).await.err().unwrap();
        assert!(format!("{e:#}").contains("captcha"), "{e:#}");
        let waited = start.elapsed();
        assert!(
            (PASS_BY_ITSELF..PASS_BY_ITSELF + POLL).contains(&waited),
            "{waited:?}"
        );
        assert!(lock(&w.browser.fronted).is_empty());
    }

    /// Pages that each redirect to the next of `sites`, as the user's browser sees them, and the
    /// last page `last`: the extension stops a tab at each site's edge.
    fn chain(sites: &[&'static str], last: Page) -> Web<Fake> {
        chain_with(sites, last, None)
    }

    fn chain_with(sites: &[&'static str], last: Page, slow: Option<Duration>) -> Web<Fake> {
        let mut pages: HashMap<&'static str, Page> = HashMap::new();
        for pair in sites.windows(2) {
            let next = Page::from_html(&format!("https://{}/next", pair[1]), "");
            pages.insert(pair[0], next);
        }
        pages.insert(sites[sites.len() - 1], last);
        let fake = Fake {
            pages,
            stops: true,
            slow,
            ..Fake::default()
        };
        web_with(Via::User, fake)
    }

    #[tokio::test]
    async fn a_redirect_through_several_sites_loads_each_as_a_page_of_its_own() {
        let shop = Page::from_html("about:blank", "<main><p>Kettle for sale</p></main>");
        let w = chain(&["t.example", "bit.example", "shop.example"], shop);
        let got = w.fetch("https://t.example/r", Extract::Auto, 0, 100).await;
        let got = got.unwrap();
        assert!(got.content.contains("Kettle"), "{}", got.content);
        assert_eq!(got.url, "https://shop.example/next");
        let hosts: Vec<_> = loads(&w).into_iter().map(|(host, _)| host).collect();
        assert_eq!(hosts, ["t.example", "bit.example", "shop.example"]);
        // Each stays on its own site.
        let scopes: Vec<_> = lock(&w.browser.scopes)
            .iter()
            .map(|(_, s)| s[0].clone())
            .collect();
        assert_eq!(scopes, ["*.t.example", "*.bit.example", "*.shop.example"]);
    }

    #[tokio::test]
    async fn a_redirect_through_too_many_sites_stops_naming_where() {
        let sites = [
            "a.example",
            "b.example",
            "c.example",
            "d.example",
            "e.example",
        ];
        let all = [&sites[..], &["f.example", "g.example"]].concat();
        let w = chain(
            &all,
            Page::from_html("about:blank", "<main><p>End</p></main>"),
        );
        let e = w.fetch("https://a.example/", Extract::Auto, 0, 100).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert_eq!(f.host.as_deref(), Some("a.example"));
        assert!(
            f.message.contains("more than 5 other sites"),
            "{}",
            f.message
        );
        assert!(f.message.contains("g.example"), "{}", f.message);
        // The failure says how it loaded, as an answer does.
        let via = Loaded {
            method: "extension".into(),
            started_by: StartedBy::User,
            browser: Some("chrome".into()),
            ..Default::default()
        };
        assert_eq!(f.via, Some(Box::new(via)));
        // Five other sites on the way, and the page is the sixth.
        let w = chain(
            &all[..6],
            Page::from_html("about:blank", "<main><p>End</p></main>"),
        );
        w.fetch("https://a.example/", Extract::Auto, 0, 100)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_actions_list_follows_a_redirect_as_any_page_does() {
        let end = Page::from_html("about:blank", "<main><p>End</p></main>");
        let fake = Fake {
            pages: [
                (
                    "a.example",
                    Page::from_html("https://b.example/next", "<main></main>"),
                ),
                ("b.example", end),
            ]
            .into(),
            stops: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let own = Scope::new(["a.example".to_owned()]);
        let url = Url::parse("https://a.example/list").unwrap();
        let read = |_: &Page| ((), Ok(true));
        let got = w
            .visit_on(&url, Load::default(), Backend::Auto, read, Some(own))
            .await;
        assert!(got.is_ok(), "{:#}", got.err().unwrap());
        let hosts: Vec<_> = loads(&w).into_iter().map(|(host, _)| host).collect();
        assert_eq!(hosts, ["a.example", "b.example"]);
        // The first stays on the action's origins, the second on its own site.
        let scopes: Vec<_> = lock(&w.browser.scopes)
            .iter()
            .map(|(_, s)| s[0].clone())
            .collect();
        assert_eq!(scopes, ["a.example", "*.b.example"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_chain_of_slow_hops_stops_after_the_time_one_page_gets() {
        // Each page takes 200 seconds, as one waiting for a bot check does: the chain is past
        // the five minutes when the second escapes, so the third is the one that is refused.
        let sites = [
            "a.example",
            "b.example",
            "c.example",
            "d.example",
            "e.example",
        ];
        let end = Page::from_html("about:blank", "<main><p>End</p></main>");
        let w = chain_with(&sites, end, Some(Duration::from_secs(200)));
        let start = tokio::time::Instant::now();
        let e = w.fetch("https://a.example/", Extract::Auto, 0, 100).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::Unfinished, "{f}");
        assert!(f.message.contains("for 5 minutes"), "{}", f.message);
        assert!(f.message.contains("c.example"), "{}", f.message);
        assert_eq!(start.elapsed(), Duration::from_secs(400));
        assert_eq!(f.host.as_deref(), Some("a.example"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_time_the_user_takes_to_allow_a_hop_is_not_the_chains() {
        // b and c each wait three minutes to be allowed: past the chain's five minutes when c
        // escapes, though no page was slow.
        let gate = || Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (b, c) = (gate(), gate());
        let next = |host: &str| Page::from_html(&format!("https://{host}/next"), "");
        let fake = Fake {
            pages: [
                ("a.example", next("b.example")),
                ("b.example", next("c.example")),
                ("c.example", next("d.example")),
                (
                    "d.example",
                    Page::from_html("about:blank", "<main><p>End</p></main>"),
                ),
            ]
            .into(),
            gates: [("b.example", b.clone()), ("c.example", c.clone())].into(),
            stops: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        allow_after(&b, Duration::from_secs(180));
        allow_after(&c, Duration::from_secs(360));
        let start = tokio::time::Instant::now();
        let got = w.fetch("https://a.example/", Extract::Auto, 0, 100).await;
        assert!(got.unwrap().content.contains("End"));
        assert!(start.elapsed() > ANSWER_WITHIN);
    }

    #[tokio::test]
    async fn redirects_in_a_circle_say_so() {
        let to = |host: &str| Page::from_html(&format!("https://{host}/next"), "");
        let fake = Fake {
            pages: [
                ("a.example", to("b.example")),
                ("b.example", to("a.example")),
            ]
            .into(),
            stops: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let e = w.fetch("https://a.example/", Extract::Auto, 0, 100).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert!(f.message.contains("redirects in a loop"), "{}", f.message);
        assert!(f.message.contains("/next"), "{}", f.message);
    }

    #[tokio::test(start_paused = true)]
    async fn a_bot_check_reached_through_a_redirect_gets_the_same_look() {
        // KDE's Bugzilla through a link shortener (#165): the check passes by itself.
        let anubis = || {
            fixture(
                "anubis-challenge.html",
                "https://bugs.example.org/show_bug.cgi",
            )
        };
        let page = Page::from_html(
            "https://bugs.example.org/show_bug.cgi?id=1",
            "<main><p>Bug 1: a crash on startup, with steps to reproduce it and a backtrace.</p></main>",
        );
        let fake = Fake {
            pages: [
                (
                    "t.example",
                    Page::from_html("https://bugs.example.org/show_bug.cgi?id=1", ""),
                ),
                ("bugs.example.org", anubis()),
            ]
            .into(),
            answers: [("bugs.example.org", vec![anubis(), page])].into(),
            stops: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).with_grace(PASS_BY_ITSELF);
        let got = w.fetch("https://t.example/r", Extract::Auto, 0, 100).await;
        assert!(got.unwrap().content.contains("a crash on startup"));
        assert!(lock(&w.browser.fronted).is_empty());
    }

    #[tokio::test]
    async fn a_blank_page_is_looked_at_again_and_an_image_is_not_worth_it() {
        let blank = Page::from_html("about:blank", "<main><p>•</p></main>");
        let fake = Fake {
            pages: [("shop.test", blank)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        for _ in 0..2 {
            let e = w.fetch("https://shop.test/p", Extract::Auto, 0, 100).await;
            assert_eq!(Failure::of(&e.err().unwrap()).code, Code::EmptyPage);
        }
        // Not kept for 10 minutes while the error says to try in 10 seconds.
        assert_eq!(loads(&w).len(), 2);
        let mut image = Page::from_html("about:blank", "<img src=\"k.png\">");
        image.content_type = "image/png".into();
        let fake = Fake {
            pages: [("shop.test", image)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let e = w
            .fetch("https://shop.test/k.png", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!((f.code, f.retry_after_s), (Code::Unsupported, None), "{f}");
        assert!(f.message.contains("image/png"), "{}", f.message);
    }

    /// #391: a look shows no check, and reading the asked page sends the tab back to it. That
    /// check is the user's to answer in the tab, which stays open for them.
    #[tokio::test(start_paused = true)]
    async fn a_read_that_lands_back_on_the_check_leaves_the_tab_to_the_user() {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let answers = vec![results.clone(), sorry(), sorry(), sorry(), sorry(), results];
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", answers)].into(),
            bounces: Mutex::new(1),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake)
            .attended(true)
            .with_grace(PASS_BY_ITSELF);
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        assert_eq!(*lock(&w.browser.fronted), [1]);
        assert_eq!(*lock(&w.browser.released), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn results_that_mention_a_captcha_end_the_wait() {
        // Past Google's check, a results page whose text names a captcha widget: its look holds
        // the marker, and the load's own reader finds the results in the whole page.
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let html = (results.html.clone())
            .replace("</body>", "<p>How to add g-recaptcha to a form</p></body>");
        let mentions = Page::from_html(results.url.as_str(), html);
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![sorry(), mentions])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let start = tokio::time::Instant::now();
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}",
            start.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_fills_in_is_read_again() {
        // The look holds a captcha's marker (in a script) throughout, with the same address and
        // title, and the first whole-page read comes before the results do.
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let script = "<script>var widget = \"g-recaptcha\";</script>";
        let url = results.url.as_str();
        let partial = Page::from_html(url, format!("<html><body>{script}</body></html>"));
        let full = Page::from_html(
            url,
            results.html.replace("</body>", &format!("{script}</body>")),
        );
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![sorry(), partial, full])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let start = tokio::time::Instant::now();
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(*lock(&w.browser.snapshots), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_whole_page_is_read_once_per_look_and_only_in_scope() {
        let widget = |url: &str| Page::from_html(url, "<div class=\"g-recaptcha\"></div>");
        let url = "https://www.google.com/search?q=x";
        for (shown, reads) in [(url, 1), ("https://example.org/x", 0)] {
            let fake = Fake {
                pages: [("www.google.com", widget(url))].into(),
                answers: [("www.google.com", vec![widget(shown)])].into(),
                ..Fake::default()
            };
            let w = web_with(Via::User, fake).attended(true);
            let e = w.search("x", Some("google"), 1).await.err().unwrap();
            assert!(format!("{e:#}").contains("within 5 minutes"), "{e:#}");
            // The same look the whole wait: one read, and none of a page outside the scope.
            assert_eq!(*lock(&w.browser.snapshots), reads, "{shown}");
        }
    }

    #[tokio::test]
    async fn a_note_stays_with_its_call() {
        // One call notes, then waits (as `search_site` loads a second page) while another
        // answers.
        let w = web_with(Via::Own, Fake::default());
        let (noted, answered) = tokio::sync::oneshot::channel();
        let first = w.in_call(async {
            note("mine".into());
            answered.await?;
            Ok(w.warnings())
        });
        let second = w.in_call(async {
            tokio::task::yield_now().await;
            let warnings = w.warnings();
            let _ = noted.send(());
            Ok(warnings)
        });
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first.unwrap(), ["mine"]);
        assert!(second.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_calls_notes_go_with_its_error_as_warnings() {
        let w = web_with(Via::Own, Fake::default());
        let failed = w.in_call(async {
            note("A note.".into());
            Err::<(), _>(anyhow::anyhow!("It failed."))
        });
        let e = failed.await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!((f.code, f.message.as_str()), (Code::Other, "It failed."));
        assert_eq!(Failure::warnings_of(&e), ["A note."]);
        // Not in the `error` object, which is the same as ever.
        assert!(serde_json::to_value(&f).unwrap().get("warnings").is_none());
    }

    #[tokio::test]
    async fn a_server_error_is_an_error() {
        let mut failed = Page::from_html(
            "https://example.org/manual.pdf",
            "<title>500 Internal Server Error</title><h1>Internal Server Error</h1>",
        );
        failed.status = 500;
        let fake = Fake {
            pages: [("example.org", failed)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w
            .fetch("https://example.org/manual.pdf", Extract::Auto, 0, 100)
            .await;
        let f = Failure::of(&got.err().unwrap());
        assert!(
            f.message.contains("failed on the site's side (HTTP 500)"),
            "{f}"
        );
        assert_eq!((f.code, f.status), (Code::HttpStatus, Some(500)));
        assert_eq!(f.host.as_deref(), Some("example.org"));
        assert!(f.via.as_ref().is_some_and(|v| v.method == "cookies"), "{f}");
        assert_eq!(f.retry_after_s, Some(crate::failure::RATE_LIMIT_WAIT_S));
        assert!(f.agent.unwrap().contains("another source"));
    }

    /// A definition that reads the page's own object answers over schema.org's product when it
    /// has a price or says the price is gone. One that reads elements only fills a page that
    /// schema.org says nothing of.
    #[tokio::test]
    async fn only_a_definition_of_the_pages_own_object_wins_over_schema_org() {
        let url = "https://www.pelando.com.br/d/exemplo";
        for (price, status, read, availability) in [
            ("199.9", "active", Some(199.9), None),
            ("null", "expired", None, Some("expired")),
            ("0", "expired", None, Some("expired")),
            ("null", "active", Some(500.0), None),
        ] {
            let html = format!(
                r#"<script type="application/ld+json">{{"@type": "Product", "name": "Air fryer",
                    "offers": {{"price": "500", "priceCurrency": "BRL"}}}}</script><h1>Air fryer</h1>
                    <astro-island component-export="DealAlertAction" props='{{"deal": [0, {{
                    "title": [0, "Air fryer"], "price": [0, {price}], "status": [0, "{status}"]}}]}}'>
                    </astro-island>"#
            );
            let w = web(vec![("www.pelando.com.br", Page::from_html(url, html))]);
            let got = w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
            let [product] = got.products.as_slice() else {
                panic!("{price} {status}: {:?}", got.products);
            };
            assert_eq!(product.price, read, "{price} {status}");
            assert_eq!(
                product.availability.as_deref(),
                availability,
                "{price} {status}"
            );
        }

        let url = "https://www.amazon.com.br/dp/B000000000";
        let html = r#"<script type="application/ld+json">[
            {"@type": "Product", "name": "Split 9000", "url": "/dp/A",
             "offers": {"price": "100", "priceCurrency": "BRL"}},
            {"@type": "Product", "name": "Split 12000", "url": "/dp/B",
             "offers": {"price": "200", "priceCurrency": "BRL"}}]</script>
            <h1 id="productTitle">Split 9000</h1>
            <div class="priceToPay"><span class="a-offscreen">R$ 90,00</span></div>"#;
        let w = web(vec![("www.amazon.com.br", Page::from_html(url, html))]);
        let got = w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
        let read: Vec<_> = (got.products.iter())
            .map(|p| (p.price, p.store.as_str()))
            .collect();
        let store = "www.amazon.com.br";
        assert_eq!(read, [(Some(100.0), store), (Some(200.0), store)]);
    }

    #[tokio::test]
    async fn fetch_sums_up_a_pages_price_history_in_its_first_part() {
        let url = "https://www.zoom.com.br/fritadeira/exemplo";
        let html = concat!(
            r#"<script type="application/ld+json">{"@type": "Product", "name": "Air fryer","#,
            r#""offers": {"price": "250", "priceCurrency": "BRL"}}</script>"#,
            r#"<h1>Air fryer</h1><p>A page long enough to come in two parts.</p>"#,
            r#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"page":{"productID":"13"}},"#,
            r#""initialReduxState":{"priceHistory":{"priceHistory":{"13":{"days":["#,
            r#"{"date":"2026-12-01","price":300},{"date":"2026-12-02","price":250}]}}}}}}</script>"#,
        );
        let w = web(vec![("www.zoom.com.br", Page::from_html(url, html))]);
        let first = w.fetch(url, Extract::Auto, 0, 20).await.unwrap();
        let history = first.price_history.as_ref().unwrap();
        assert_eq!((history.lowest, history.days), (250.0, 2));
        assert_eq!(first.products[0].price, Some(250.0));
        assert!(first.markdown().contains("Price history, 2026-12-01"));
        let next = first.next_start_index.unwrap();
        let rest = w.fetch(url, Extract::Auto, next, 1000).await.unwrap();
        assert_eq!(rest.price_history, None);
    }

    #[test]
    fn a_price_history_reads_as_a_short_block() {
        let days = vec![("2026-12-01".into(), 300.0), ("2026-12-02".into(), 250.0)];
        let h = items::price_history(days, Some("One store's offers are left out.".into()));
        assert_eq!(
            history_markdown(&h.unwrap()),
            "\n\nPrice history, 2026-12-01 to 2026-12-02 (2 days): now 250.00, lowest 250.00 \
             (2026-12-02), usual 275.00, highest 300.00.\nLows: 2026-12-01 300.00, 2026-12-02 \
             250.00.\nOne store's offers are left out."
        );
    }

    #[test]
    fn by_price_expired_deals_come_last() {
        let product = |title: &str, price, expired: bool, loose| Product {
            title: title.into(),
            price: Some(price),
            availability: expired.then(|| "expired".to_owned()),
            loose,
            ..Product::default()
        };
        let list = vec![
            product("gone", 1.0, true, false),
            product("loose", 2.0, false, true),
            product("on", 3.0, false, false),
        ];
        let titles = |sort| {
            let got = merge_products(vec![list.clone()], sort, |p| p.price);
            got.into_iter().map(|p| p.title).collect::<Vec<_>>()
        };
        assert_eq!(titles(Sort::Price), ["on", "loose", "gone"]);
        assert_eq!(titles(Sort::Relevance), ["gone", "loose", "on"]);
    }

    /// Mercado Livre's schema.org has no delivery date: its definition reads it from the page.
    #[tokio::test]
    async fn a_product_page_adds_what_its_schema_leaves_out() {
        let html = r#"<script type="application/ld+json">{"@type": "Product", "name": "Split",
            "offers": {"price": "2849", "priceCurrency": "BRL"}}</script>
            <div class="ui-pdp-container__col"><ul><li>Compra Garantida</li>
            <li>Chega de calor no verão</li><li>Chega a 300 Mbps</li>
            <li>Chega em 200 °C em 3 minutos</li><li>Chega na temperatura ideal em segundos</li>
            </ul><ul><li>
            <span>Chegará entre 10 e 12/fev</span><a href="/x">Mais detalhes e formas de entrega</a>
            </li></ul></div>"#;
        for url in [
            "https://www.mercadolivre.com.br/split/p/MLB1",
            "https://produto.mercadolivre.com.br/MLB-1-split-_JM",
        ] {
            let host = match url.contains("produto.") {
                true => "produto.mercadolivre.com.br",
                false => "www.mercadolivre.com.br",
            };
            let w = web(vec![(host, Page::from_html(url, html))]);
            let got = w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
            let shipping = got.products[0].shipping.as_deref();
            assert_eq!(shipping, Some("Chegará entre 10 e 12/fev"), "{url}");
        }
        // Where the page describes two products, the date is nobody's in particular.
        let url = "https://www.mercadolivre.com.br/split/p/MLB2";
        let two = format!(
            r#"<script type="application/ld+json">{{"@type": "Product", "name": "Other",
                "offers": {{"price": "1"}}}}</script>{html}"#
        );
        let w = web(vec![("www.mercadolivre.com.br", Page::from_html(url, two))]);
        let got = w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(got.products[0].shipping, None);
    }

    /// A PDF was loaded again in a tab of the user's browser, which downloaded it, without end.
    #[tokio::test]
    async fn the_users_browser_never_loads_a_quiet_page_again() {
        let mut page = Page::from_html("https://example.org/data", "");
        page.content_type = "application/json".into();
        page.tier = Tier::Quiet;
        let fake = Fake {
            pages: [("example.org", page)].into_iter().collect(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let _ = w
            .fetch("https://example.org/data", Extract::Auto, 0, 100)
            .await;
        assert_eq!(lock(&w.browser.vetted).len(), 1);
    }

    #[tokio::test]
    async fn a_pdf_says_what_to_do() {
        for kind in ["application/pdf", "application/x-pdf"] {
            let mut pdf = Page::from_html("https://example.org/manual.pdf", "");
            pdf.content_type = kind.into();
            let w = web(vec![("example.org", pdf)]);
            let got = w.fetch("https://example.org/manual.pdf", Extract::Auto, 0, 100);
            let f = Failure::of(&got.await.err().unwrap());
            assert_eq!(f.code, Code::Unsupported, "{kind}");
            assert!(f.agent.unwrap().contains("another source"));
        }
    }

    #[tokio::test]
    async fn cashback_takes_a_store_id_and_passes_a_site_failure_on() {
        let url = "https://www.comparemania.com.br/cashback-mercado-livre";
        let w = web(vec![(url, fixture("comparemania.html", url))]);
        let got = w.cashback("mercadolivre", false).await.unwrap();
        assert_eq!(
            (got.url.as_str(), got.store.as_str()),
            (url, "Mercado Livre")
        );
        assert!(!got.offers.is_empty());
        assert_eq!(w.cashback("Mercado Livre", false).await.unwrap().url, url);
        // "Amazon.com.br" in the catalog, "Amazon" there.
        let amazon = "https://www.comparemania.com.br/cashback-amazon";
        let w = web(vec![(amazon, fixture("comparemania.html", amazon))]);
        assert_eq!(w.cashback("amazon", false).await.unwrap().url, amazon);
        // CompareMania down, as on 2026-12-05: its error page is no "no cashback".
        let mut down = fixture("comparemania-500.html", url);
        down.status = 500;
        let w = web(vec![("www.comparemania.com.br", down)]);
        let f = Failure::of(&w.cashback("amazon", false).await.err().unwrap());
        assert_eq!((f.code, f.status), (Code::HttpStatus, Some(500)));
        assert_eq!(f.retry_after_s, Some(crate::failure::RATE_LIMIT_WAIT_S));
        assert!(f.message.contains("cashback-amazon"), "{f}");
    }

    /// CompareMania, as on 2026-12-09: the page of a store it doesn't know has no offers (HTTP
    /// 200), its list names "Booking" and "Hoteis.com", and "Trip.com" is `tripcom`.
    fn comparemania(pages: &[(&'static str, &str)]) -> Web<Fake> {
        web(comparemania_pages(pages))
    }

    /// The pages of [`comparemania`], each with its address.
    fn comparemania_pages(pages: &[(&'static str, &str)]) -> Vec<(&'static str, Page)> {
        let pages = pages.iter().map(|&(path, fixture_name)| {
            let url: &'static str =
                Box::leak(format!("https://www.comparemania.com.br/{path}").into_boxed_str());
            let mut page = fixture(fixture_name, url);
            // Its server error page is HTTP 500.
            if fixture_name.contains("500") {
                page.status = 500;
            }
            (url, page)
        });
        pages.collect()
    }

    #[tokio::test]
    async fn cashback_finds_a_store_its_site_names_otherwise() {
        let w = comparemania(&[
            ("cashback", "comparemania-index.html"),
            ("cashback-booking-com", "comparemania-empty.html"),
            ("cashback-booking", "comparemania-booking.html"),
            ("cashback-hoteis-com", "comparemania-empty.html"),
            ("cashback-hoteiscom", "comparemania-booking.html"),
            ("cashback-trip-com", "comparemania-empty.html"),
            ("cashback-tripcom", "comparemania-booking.html"),
            ("cashback-expedia-com-br", "comparemania-empty.html"),
            ("cashback-expediacombr", "comparemania-empty.html"),
            ("cashback-expedia", "comparemania-booking.html"),
        ]);
        let at = |s: &str| format!("https://www.comparemania.com.br/{s}");
        // In its list of stores, as "Booking" and as "Hoteis.com".
        let got = w.cashback("Booking.com", false).await.unwrap();
        assert_eq!(
            (got.url, got.store.as_str()),
            (at("cashback-booking"), "Booking")
        );
        assert!(!got.offers.is_empty());
        assert_eq!(
            w.cashback("Hoteis.com", false).await.unwrap().url,
            at("cashback-hoteiscom")
        );
        // Not in its list: its punctuation gone, or else without the domain.
        assert_eq!(
            w.cashback("Trip.com", false).await.unwrap().url,
            at("cashback-tripcom")
        );
        assert_eq!(
            w.cashback("Expedia.com.br", false).await.unwrap().url,
            at("cashback-expedia")
        );
        // One read of the list for all of them.
        let listed = loads(&w)
            .iter()
            .filter(|(h, _)| h == "www.comparemania.com.br")
            .count();
        assert!(listed < 15, "{listed}");
    }

    #[tokio::test]
    async fn cashback_goes_on_past_an_address_that_fails() {
        let pages = |tripcom: &'static str, trip: &'static str| {
            comparemania(&[
                ("cashback", "comparemania-index.html"),
                ("cashback-trip-com", "comparemania-empty.html"),
                ("cashback-tripcom", tripcom),
                ("cashback-trip", trip),
            ])
        };
        // `tripcom` fails to load and `trip` answers: that is the answer.
        let w = pages("comparemania-500.html", "comparemania-booking.html");
        let got = w.cashback("Trip.com", false).await.unwrap();
        assert!(got.url.ends_with("/cashback-trip"), "{}", got.url);
        // One failed and the other is empty: nobody knows the store has no cashback.
        let w = pages("comparemania-500.html", "comparemania-empty.html");
        let f = Failure::of(&w.cashback("Trip.com", false).await.err().unwrap());
        assert_eq!((f.code, f.status), (Code::HttpStatus, Some(500)));
        assert!(f.via.is_some());
        // Every one is empty: it has none.
        let w = pages("comparemania-empty.html", "comparemania-empty.html");
        let f = Failure::of(&w.cashback("Trip.com", false).await.err().unwrap());
        assert_eq!(f.code, Code::NotFound);
        // With the browser closed, a `404` fails as without the browser (ADR 0106), and the next
        // spelling is still tried.
        let mut closed = comparemania_pages(&[
            ("cashback", "comparemania-index.html"),
            ("cashback-trip-com", "comparemania-empty.html"),
            ("cashback-tripcom", "comparemania-empty.html"),
            ("cashback-trip", "comparemania-booking.html"),
        ]);
        closed[2].1.status = 404;
        let fake = Fake {
            unreachable: Some(OFF.into()),
            anonymous: closed.into_iter().collect(),
            ..Fake::default()
        };
        let got = web_with(Via::User, fake).cashback("Trip.com", false).await;
        let url = got.unwrap().url;
        assert!(url.ends_with("/cashback-trip"), "{url}");
    }

    #[tokio::test]
    async fn cashback_names_the_closest_stores_when_it_finds_none() {
        let w = comparemania(&[
            ("cashback", "comparemania-index.html"),
            ("cashback-hoteis", "comparemania-empty.html"),
            ("cashback-zzzzzz", "comparemania-empty.html"),
        ]);
        let f = Failure::of(&w.cashback("Hoteis", false).await.err().unwrap());
        assert_eq!(f.code, Code::NotFound);
        assert!(
            f.message.contains("Closest names there: `Hoteis.com`."),
            "{f}"
        );
        // Its list shows only some stores: the agent is told so, and which pages were tried.
        assert!(f.message.contains("pages tried:"), "{f}");
        let agent = f.agent.unwrap();
        assert!(agent.contains("such as `Hoteis.com`"), "{agent}");
        assert!(agent.contains("shows only some of them"), "{agent}");
        // Nothing close: no names, and the rest of the advice stays.
        let f = Failure::of(&w.cashback("Zzzzzz", false).await.err().unwrap());
        assert_eq!(f.code, Code::NotFound);
        assert!(!f.message.contains("Closest"), "{f}");
        assert!(f.agent.unwrap().contains("`fetch` an address"));
        // Its list can't be read: the answer is the same, without names.
        let w = comparemania(&[("cashback-hoteis", "comparemania-empty.html")]);
        let f = Failure::of(&w.cashback("Hoteis", false).await.err().unwrap());
        assert_eq!(f.code, Code::NotFound);
        assert!(!f.message.contains("Closest"), "{f}");
    }

    /// Neither turns its results pages with a GET: a later page is none, never the first again.
    #[tokio::test]
    async fn a_later_page_of_duckduckgo_or_booking_is_not_the_first_again() {
        let w = web(Vec::new());
        let got = w.search("x", Some("duckduckgo"), 2).await.unwrap();
        assert!(got.one_page && got.results.is_empty(), "{}", got.url);
        assert!(loads(&w).is_empty());
        let url = "https://www.booking.com/searchresults.pt-br.html?ss=Hotel+Exemplo";
        let w = web(vec![(url, fixture("booking.html", url))]);
        let got = w.search_site("booking", "Hotel Exemplo", 2).await.unwrap();
        assert!(got.one_page && got.past_end && got.results.is_empty());
    }

    #[tokio::test]
    async fn search_site_takes_the_domain_of_a_defined_site() {
        let url = "https://www.booking.com/searchresults.pt-br.html?ss=Hotel+Exemplo";
        // No home page: nothing loads to look for an OpenSearch description first.
        let fake = Fake {
            pages: [(url, fixture("booking.html", url))].into(),
            ..Fake::default()
        };
        // ssoxy's own browser loads it (ADR 0081).
        let w = web_with(Via::Own, fake);
        // As an agent has it from a stay's result: its id, its domain or its address.
        for site in ["booking", "booking.com", "https://www.booking.com/"] {
            let got = w.search_site(site, "Hotel Exemplo", 1).await.unwrap();
            assert_eq!(
                (got.site.as_str(), got.results.len()),
                ("booking", 4),
                "{site}"
            );
        }
        assert!(loads(&w).iter().all(|(host, _)| host == "www.booking.com"));
        // A store is searched with `search_products`, as it was before.
        let w = web(Vec::new());
        let f = Failure::of(
            &w.search_site("shopee.com.br", "mouse", 1)
                .await
                .err()
                .unwrap(),
        );
        assert_eq!(f.code, Code::WrongTool);
        assert!(f.agent.unwrap().contains("`sources: [\"shopee\"]`"));
    }

    #[tokio::test]
    async fn a_users_browser_that_reads_nothing_keeps_its_code() {
        let f = Failure::new(Code::SiteNotAllowed, "not allowed in the extension")
            .agent("Ask the user (see `user`), or use another source.")
            .user("allow html.duckduckgo.com in the ssoxy extension");
        let fake = Fake {
            fails_with: Some(f),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let e = w.search("ssd", Some("duckduckgo"), 1).await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert!(f.user.unwrap().contains("ssoxy extension"));
        assert!(
            f.message.contains("not allowed in the extension"),
            "{}",
            f.message
        );
    }

    #[tokio::test]
    async fn a_status_past_599_is_no_server_error() {
        // LinkedIn answers 999 to visitors it doesn't trust.
        let text = "Some words a page holds. ".repeat(100);
        let mut odd = Page::from_html(
            "https://example.org/in/someone",
            format!("<title>Someone</title><main><p>{text}</p></main>"),
        );
        odd.status = 999;
        let w = web(vec![("example.org", odd)]);
        let got = w
            .fetch("https://example.org/in/someone", Extract::Auto, 0, 100)
            .await;
        assert!(got.is_ok(), "{:#}", got.err().unwrap());
    }

    #[test]
    fn product_lines_name_the_brand() {
        let p = Product {
            title: "T".into(),
            store: "mercadolivre".into(),
            url: "https://s.test/p".into(),
            seller: Some("Loja".into()),
            brand: Some("CLAMPER".into()),
            ..Product::default()
        };
        let line = products_markdown(&[p], 1);
        assert!(line.contains("seller Loja · brand CLAMPER"), "{line}");
    }

    #[test]
    fn product_lines_give_the_card_price_beside_the_price() {
        let p = Product {
            title: "T".into(),
            store: "kabum".into(),
            url: "https://s.test/p".into(),
            price: Some(1149.99),
            card_price: Some(1352.93),
            was_price: Some(1499.0),
            currency: Some("BRL".into()),
            ..Product::default()
        };
        let line = products_markdown(&[p], 1);
        assert!(
            line.contains(": BRL 1149.99 (list 1352.93) (was 1499.00) · kabum"),
            "{line}"
        );
    }

    #[tokio::test]
    async fn a_product_page_lists_every_variant_from_its_own_script_request() {
        // The answer of the listing of #461, cut to what is read.
        let answer = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/aliexpress-variants.json"
        ))
        .unwrap();
        let url = "https://pt.aliexpress.com/item/1005005292676126.html";
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org",
            "@type":"Product","name":"Adapter","offers":{"price":"22.62","priceCurrency":"BRL"}}
            </script><main><p>Adapter</p></main>"#;
        // A load of `asked` that ends on the item page.
        let load = |via, asked: &'static str, request, limits| async move {
            let mut page = Page::from_html(url, html);
            page.request = request;
            let pages = [("pt.aliexpress.com", page)].into();
            let w = web_with(
                via,
                Fake {
                    pages,
                    ..Fake::default()
                },
            )
            .with_limits(limits);
            let got = w.fetch(asked, Extract::Auto, 0, 10_000).await.unwrap();
            let captures = lock(&w.browser.captures).clone();
            (got, captures)
        };
        let recorded = [Some("/mtop.aliexpress.pdp.pc.query/1.0/".into())];
        let fetch = async |via, request: Option<Result<String, String>>| {
            let (got, captures) = load(via, url, request, Default::default()).await;
            assert_eq!(captures, recorded);
            got
        };

        let got = fetch(Via::User, Some(Ok(answer.clone()))).await;
        assert!(got.warnings.is_empty(), "{:?}", got.warnings);
        assert_eq!(got.products_total, Some(9));
        let listed: Vec<_> = (got.products.iter())
            .map(|p| (p.variant.as_deref().unwrap(), p.price.unwrap()))
            .collect();
        assert_eq!(listed.len(), 9);
        assert_eq!(listed[..2], [("Micro F", 22.81), ("Mini M", 22.69)]);
        assert!(listed.contains(&("Typec F", 27.81)), "{listed:?}");
        let p = &got.products[1];
        // Only the first variant says the product's long title whole.
        let (whole, cut) = (&got.products[0].title, &p.title);
        assert!(
            cut.starts_with("Usb 2.0 fêmea") && cut.ends_with('…'),
            "{cut}"
        );
        assert!(whole.chars().count() > cut.chars().count(), "{whole}");
        assert!(whole.starts_with(cut.trim_end_matches('…')), "{whole}");
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.availability.as_deref(), Some("InStock"));
        assert_eq!(p.store, "aliexpress");
        // Its own id, not `skuId`, which JavaScript rounded to its neighbor's.
        assert_eq!(
            p.url,
            format!("{url}?pdp_ext_f=%7B%22sku_id%22%3A%2212000032517102405%22%7D")
        );

        // Prices as a site that groups thousands with a no-break space writes them, and with a dot.
        let grouped =
            (answer.replace("R$22,81", "1\u{a0}234,56 zł")).replace("R$22,69", "R$1.234,56");
        let got = fetch(Via::User, Some(Ok(grouped))).await;
        let prices: Vec<_> = got.products.iter().filter_map(|p| p.price).collect();
        assert_eq!(prices[..2], [1234.56, 1234.56]);

        // No answer, one that lists nothing or no price, and ssoxy's own browser: what the page
        // describes, and why.
        let one = |got: &Fetched, why: &str| {
            assert_eq!(got.products.len(), 1, "{:?}", got.products);
            assert_eq!(got.products[0].title, "Adapter");
            let notice = got.warnings.join(" ");
            assert!(notice.contains(why), "{notice}");
            assert!(
                notice.contains("only what the page itself describes"),
                "{notice}"
            );
        };
        let got = fetch(Via::User, Some(Err("the page got no answer".into()))).await;
        one(&got, "the page got no answer");
        let token = r#"{"ret":["FAIL_SYS_TOKEN_EMPTY::"],"data":{}}"#.to_owned();
        let got = fetch(Via::User, Some(Ok(token))).await;
        one(&got, "no list of results at `/data/result/SKU/skuPaths`");
        let empty = r#"{"data":{"result":{"SKU":{"skuPaths":[]}}}}"#.to_owned();
        one(
            &fetch(Via::User, Some(Ok(empty))).await,
            "answered with no priced variant",
        );
        let unpriced = answer.replace("skuPriceInfoMap", "elsewhere");
        one(
            &fetch(Via::User, Some(Ok(unpriced.clone()))).await,
            "answered with no priced variant",
        );
        one(&fetch(Via::User, None).await, "update it");
        one(
            &fetch(Via::Own, None).await,
            "ssoxy's own browser doesn't read it",
        );

        // An address that is no item page and leads to one: nothing was recorded, so the warning
        // names the page to fetch.
        let short = "https://pt.aliexpress.com/e/_abc";
        let (got, captures) = load(Via::User, short, None, Default::default()).await;
        assert_eq!(captures, [None]);
        one(&got, &format!("fetch {url} to list its variants"));

        // A host kept to its `paths` is asked for nothing more.
        let mut config = ssoxy_core::settings::Config::default();
        let limit = ssoxy_core::limits::Limit {
            paths: vec!["/item/*".to_owned()],
            ..Default::default()
        };
        config.limits.insert("pt.aliexpress.com".into(), limit);
        let limits = ssoxy_core::limits::Limits::of(&config);
        let (got, captures) = load(Via::User, url, None, limits).await;
        assert_eq!(captures, [None]);
        one(&got, "keeps this host to its `paths`");

        // The limit is on the host asked for, and the page ends on another one of the site.
        let asked = "https://www.aliexpress.com/item/1005005292676126.html";
        let mut config = ssoxy_core::settings::Config::default();
        let limit = ssoxy_core::limits::Limit {
            paths: vec!["/item/*".to_owned()],
            ..Default::default()
        };
        config.limits.insert("www.aliexpress.com".into(), limit);
        let w = web_user(vec![("www.aliexpress.com", Page::from_html(url, html))])
            .with_limits(ssoxy_core::limits::Limits::of(&config));
        let got = w.fetch(asked, Extract::Auto, 0, 10_000).await.unwrap();
        assert_eq!(*lock(&w.browser.captures), [None]);
        one(&got, "keeps this host to its `paths`");

        // No product of the page's own to keep: the variants are listed without their prices.
        let mut page = Page::from_html(url, "<main><p>Adapter</p></main>");
        page.request = Some(Ok(unpriced));
        let w = web_user(vec![("pt.aliexpress.com", page)]);
        let got = w.fetch(url, Extract::Auto, 0, 10_000).await.unwrap();
        assert_eq!(got.products_total, Some(9));
        assert!(got.products.iter().all(|p| p.price.is_none()));
        let notice = got.warnings.join(" ");
        assert!(notice.contains("lists them without one"), "{notice}");
    }

    #[tokio::test]
    async fn a_store_product_page_without_schema_org_is_read_by_its_definition() {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/amazon-product.html"
        ))
        .unwrap();
        let url = "https://www.amazon.com.br/Disjuntor-Tripolar-MCB-Curva-Elgin/dp/B0B2K9M1G4?th=1";
        let w = web(vec![("www.amazon.com.br", Page::from_html(url, &html))]);
        let got = w.fetch(url, Extract::Auto, 0, 10_000).await.unwrap();
        let p = &got.products[0];
        assert_eq!(p.title, "Disjuntor Tripolar MCB Curva C 63A Elgin");
        assert_eq!(p.store, "amazon");
        assert_eq!(p.price, Some(36.66));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.rating, Some(5.0));
        assert_eq!(p.reviews, Some(6));
        assert_eq!(p.availability.as_deref(), Some("Somente 1 em estoque."));
        assert_eq!(p.seller.as_deref(), Some("Amazon.com.br"));
        assert_eq!(p.brand.as_deref(), Some("Elgin"));
        assert!(
            p.shipping
                .as_deref()
                .unwrap()
                .starts_with("Entrega GRÁTIS Sexta-feira")
        );
        assert_eq!(
            p.url,
            "https://www.amazon.com.br/Disjuntor-Tripolar-MCB-Curva-Elgin/dp/B0B2K9M1G4"
        );
        assert!(
            !got.content.contains("Atalho do teclado"),
            "{}",
            got.content
        );
        assert!(got.content.contains("curva C"), "{}", got.content);
    }

    /// An MCP host whose user never answers the question.
    struct Away;

    impl Ask for Away {
        fn ask<'a>(&'a self, _text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            Box::pin(std::future::pending())
        }
        fn allow<'a>(
            &'a self,
            _text: &'a str,
            _: bool,
        ) -> Pin<Box<dyn Future<Output = Option<Allow>> + Send + 'a>> {
            Box::pin(std::future::pending())
        }
    }

    /// A call of `ssoxy mcp` that is no task (ADR 0091).
    fn a_call() -> Arc<Call> {
        Call::answering_within(Some(ssoxy_core::allow::CALL_WITHIN))
    }

    /// #392: the call answers in its own time, whatever is left of the user's, and the next one
    /// waits for them again.
    #[tokio::test(start_paused = true)]
    async fn a_call_answers_before_its_host_gives_up_and_the_next_one_goes_on() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = web_until_allowed(flag.clone()).attended(true);
        let fetch = || w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let started = tokio::time::Instant::now();
        let e = CALL.scope(a_call(), fetch()).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(started.elapsed(), ssoxy_core::allow::CALL_WITHIN);
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(f.host.as_deref(), Some("gated.example"));
        assert!(f.message.contains("call again once they have"), "{f}");
        assert!(f.user.unwrap().contains("Allow gated.example"));
        // Not "earlier in this run": the next call waits, and sees them allow it.
        allow_after(&flag, Duration::from_secs(3));
        let got = CALL.scope(a_call(), fetch()).await;
        assert!(got.is_ok(), "{:?}", got.err());
    }

    /// The question comes 20 seconds into the call's time, and says what is left of it then.
    #[tokio::test(start_paused = true)]
    async fn a_late_question_says_how_long_is_left_when_it_comes() {
        let w = web_until_allowed(Arc::default());
        let user = Arc::new(Clicks {
            says: None,
            flag: Arc::default(),
            asked: Mutex::default(),
        });
        let fetch = w.fetch("https://gated.example/", Extract::Auto, 0, 100);
        let call = CALL.scope(a_call(), fetch);
        assert!(ASK.scope(user.clone() as Arc<dyn Ask>, call).await.is_err());
        let asked = lock(&user.asked).clone();
        assert!(asked[0].contains("up to 25 seconds"), "{}", asked[0]);
    }

    /// The check stays for the whole of the first call's time, then the user has answered it.
    fn captcha_answered_late() -> Fake {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let mut answers = vec![sorry(); 23];
        answers.push(results);
        Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", answers)].into(),
            ..Fake::default()
        }
    }

    /// #391, #392: the call ends before the user's time does, and leaves their tab for the next
    /// one to take up.
    #[tokio::test(start_paused = true)]
    async fn a_captcha_a_call_cannot_wait_out_keeps_its_tab_for_the_next_one() {
        let w = web_with(Via::User, captcha_answered_late()).attended(true);
        let e = CALL.scope(a_call(), w.search("x", Some("google"), 1)).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::NeedsUser, "{f}");
        assert_eq!(f.host.as_deref(), Some("www.google.com"));
        let user = f.user.unwrap();
        assert!(user.contains("in the tab ssoxy left open"), "{user}");
        assert_eq!(f.retry_after_s, None);
        assert!(released(&w).is_empty());
        let got = CALL.scope(a_call(), w.search("x", Some("google"), 1)).await;
        assert_eq!(got.unwrap().results.len(), 10);
        // The second load's tab went at once, and the first one's once it was read.
        assert_eq!(released(&w), [2, 1]);
    }

    /// A left tab the user has since closed is let go of, and the new load's tab is waited on.
    #[tokio::test(start_paused = true)]
    async fn a_left_tab_that_is_gone_gives_way_to_the_new_one() {
        let w = web_with(Via::User, captcha_answered_late()).attended(true);
        let call = || CALL.scope(a_call(), w.search("x", Some("google"), 1));
        assert!(call().await.is_err());
        lock(&w.browser.held).clear();
        assert!(call().await.is_err());
        assert_eq!(released(&w), [1]);
        assert_eq!(*lock(&w.browser.fronted), [1, 2]);
    }

    /// A load of the host that needs nothing says nothing of the tab the user may be answering.
    #[tokio::test(start_paused = true)]
    async fn another_load_of_the_host_keeps_the_tab_the_user_answers() {
        let other = "https://www.google.com/other";
        let welcome = Page::from_html(other, "<main><p>Welcome.</p></main>");
        let fake = Fake {
            pages: [("www.google.com", sorry()), (other, welcome)].into(),
            answers: [("www.google.com", vec![sorry()])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let search = CALL.scope(a_call(), w.search("x", Some("google"), 1));
        assert!(search.await.is_err());
        let got = CALL.scope(a_call(), w.fetch(other, Extract::Auto, 0, 100));
        let got = got.await;
        assert!(got.is_ok(), "{:?}", got.err());
        assert!(!released(&w).contains(&1), "{:?}", released(&w));
    }

    /// The tab stays only when somebody was asked and the call's time ran out on them: with
    /// nobody to ask, or a tab that is lost, the answer is what it was, however late the call.
    #[tokio::test(start_paused = true)]
    async fn only_a_wait_that_ran_out_keeps_its_tab() {
        let late_call = || Call::answering_within(Some(Duration::ZERO));
        let w = web_with(Via::User, captcha_answered_late());
        let e = CALL.scope(late_call(), w.search("x", Some("google"), 1));
        let f = Failure::of(&e.await.err().unwrap());
        assert!(!f.message.contains("left the tab open"), "{f}");
        assert_eq!(released(&w), [1]);
        let fake = Fake {
            closed: true,
            ..captcha_answered_late()
        };
        let w = web_with(Via::User, fake).attended(true);
        let e = CALL.scope(late_call(), w.search("x", Some("google"), 1));
        let f = Failure::of(&e.await.err().unwrap());
        assert!(f.message.contains("lost the tab"), "{f}");
    }

    /// A check that passes by itself is looked at within the grace, even by a call that is
    /// already out of time.
    #[tokio::test(start_paused = true)]
    async fn a_check_that_passes_by_itself_is_looked_at_however_late() {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![results])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).with_grace(Duration::from_secs(8));
        let call = Call::answering_within(Some(Duration::ZERO));
        let got = CALL.scope(call, w.search("x", Some("google"), 1)).await;
        assert_eq!(got.unwrap().results.len(), 10);
    }

    /// Cancelled during its look at a left tab, a call leaves neither tab to the extension's
    /// alarm.
    #[tokio::test(start_paused = true)]
    async fn a_call_cancelled_while_it_looks_at_a_left_tab_strands_none() {
        let w = web_with(Via::User, captcha_answered_late()).attended(true);
        let search = || CALL.scope(a_call(), w.search("x", Some("google"), 1));
        assert!(search().await.is_err());
        w.browser.stuck.store(true, Ordering::Relaxed);
        let cancelled = tokio::time::timeout(Duration::from_secs(1), search()).await;
        assert!(cancelled.is_err());
        let mut gone = released(&w);
        gone.sort_unstable();
        assert_eq!(gone, [1, 2]);
    }

    /// The reads of a tab that its site sends back to the check are one wait's, grace included.
    #[tokio::test(start_paused = true)]
    async fn a_wait_reads_the_asked_page_three_times_at_most() {
        let results = fixture("google-search.html", "https://www.google.com/search?q=x");
        let looks = [results, sorry()].into_iter().cycle().take(40);
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", looks.collect())].into(),
            bounces: Mutex::new(20),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).with_grace(POLL).attended(true);
        let search = CALL.scope(a_call(), w.search("x", Some("google"), 1));
        assert!(search.await.is_err());
        assert_eq!(20 - *lock(&w.browser.bounces), READS as usize);
    }

    /// Two calls at once on a host with a left tab: whichever runs out of time last, the tab the
    /// user has had the longest stays, and it alone.
    #[tokio::test(start_paused = true)]
    async fn of_two_waits_on_a_host_the_tab_held_first_stays() {
        for (second, third) in [(45, 30), (30, 45)] {
            let fake = Fake {
                pages: [("www.google.com", sorry())].into(),
                answers: [("www.google.com", vec![sorry()])].into(),
                ..Fake::default()
            };
            let w = web_with(Via::User, fake).attended(true);
            let search = |q: &'static str, secs| {
                let call = Call::answering_within(Some(Duration::from_secs(secs)));
                CALL.scope(call, w.search(q, Some("google"), 1))
            };
            assert!(search("x", 45).await.is_err());
            let (a, b) = tokio::join!(search("y", second), search("z", third));
            assert!(a.is_err() && b.is_err());
            let open: Vec<u64> = lock(&w.browser.held).keys().copied().collect();
            assert_eq!(open, [1], "{second}, {third}: {:?}", released(&w));
        }
    }

    /// A question about `allow` that outlasts the call's time is no "no".
    #[tokio::test(start_paused = true)]
    async fn an_allow_question_a_call_cannot_wait_out_is_no_no() {
        let url = "https://intranet.example/login";
        let fake = Fake {
            pages: [("intranet.example", Page::from_html(url, "<p>Sign in</p>"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let started = tokio::time::Instant::now();
        let ask: Arc<dyn Ask> = Arc::new(Away);
        let fetch = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
        let e = CALL.scope(a_call(), ASK.scope(ask, fetch)).await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(started.elapsed(), ssoxy_core::allow::CALL_WITHIN);
        assert!(lock(&w.not_allowed).is_empty());
    }

    /// The failure of `call`, made as an MCP call that is no task, and how long it took. It fails
    /// here rather than hang when nothing ends it.
    async fn cut<T>(call: impl Future<Output = Result<T>>) -> (Failure, Duration) {
        let started = tokio::time::Instant::now();
        let got = tokio::time::timeout(Duration::from_secs(600), CALL.scope(a_call(), call)).await;
        let e = got
            .expect("the call ends by itself")
            .err()
            .expect("it fails");
        (Failure::of(&e), started.elapsed())
    }

    /// A tool's future doesn't carry its call's ([`Web::in_call`]): it did, several times over,
    /// and the test below overflowed its thread's 2 MiB on Windows.
    #[test]
    fn a_tools_future_is_small() {
        let w = web_with(Via::User, Fake::default());
        let fetch = w.fetch("https://a.example/", Extract::Auto, 0, 100);
        let bytes = std::mem::size_of_val(&fetch);
        assert!(bytes < 1024, "{bytes}");
    }

    /// #392: a page that never loads (a stuck tab, a silent extension, a wait for a free tab)
    /// ends in the call's time, and so does a call that waits on another's load of it.
    #[tokio::test(start_paused = true)]
    async fn a_page_that_never_loads_is_timed_out_before_the_host_gives_up() {
        use ssoxy_core::allow::READ_WITHIN;
        let fake = || Fake {
            stall: true,
            ..Fake::default()
        };
        let w = web_with(Via::User, fake());
        let fetch = || w.fetch("https://slow.example/", Extract::Auto, 0, 100);
        let (f, took) = cut(fetch()).await;
        assert_eq!((f.code, took), (Code::TimedOut, READ_WITHIN), "{f}");
        assert_eq!(f.host.as_deref(), Some("slow.example"));
        assert_eq!(f.retry_after_s, Some(10));
        assert!(f.message.contains("hadn't loaded 100 seconds"), "{f}");
        // Its own load's answer, not the shared one's, which says no more than the host.
        assert!(f.via.is_some(), "{f:?}");
        // A redirect that stalls is the hop's failure.
        let moved = Fake {
            pages: [(
                "start.example",
                Page::from_html("https://hop.example/", "<p>moved</p>"),
            )]
            .into(),
            stops: true,
            hangs: vec!["hop.example"],
            ..Fake::default()
        };
        let w2 = web_with(Via::User, moved);
        let (f, took) = cut(w2.fetch("https://start.example/", Extract::Auto, 0, 100)).await;
        assert_eq!((f.code, took), (Code::TimedOut, READ_WITHIN), "{f}");
        assert_eq!(f.host.as_deref(), Some("hop.example"), "{f}");
        assert!(f.via.is_some(), "{f:?}");
        // The first of these two has no limit, as a task has none.
        let w = web_with(Via::User, fake());
        let fetch = || w.fetch("https://slow.example/", Extract::Auto, 0, 100);
        let second = async {
            tokio::task::yield_now().await;
            cut(fetch()).await
        };
        let (f, took) = tokio::select! {
            _ = fetch() => unreachable!("it never loads"),
            got = second => got,
        };
        let shared = READ_WITHIN + SHARED_GRACE;
        assert_eq!((f.code, took), (Code::TimedOut, shared), "{f}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_store_that_never_loads_leaves_the_others_answers() {
        let fake = Fake {
            pages: [(
                "www.aliexpress.com",
                fixture("aliexpress.html", "about:blank"),
            )]
            .into(),
            hangs: vec!["www.amazon.com.br"],
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let stores = ["aliexpress", "amazon"].map(String::from);
        let started = tokio::time::Instant::now();
        let shop = w.shop("ssd nvme 1tb", &stores, Sort::Relevance, 5);
        let got = tokio::time::timeout(Duration::from_secs(600), CALL.scope(a_call(), shop));
        let got = got.await.expect("the call ends by itself").unwrap();
        assert_eq!(started.elapsed(), ssoxy_core::allow::READ_WITHIN);
        assert_eq!(got.products.len(), 5);
        assert_eq!(
            got.stores[1].error.as_ref().map(|e| e.code),
            Some(Code::TimedOut)
        );
    }

    /// Loads one after another, each in its own time, share the call's: here a redirect through
    /// three sites.
    #[tokio::test(start_paused = true)]
    async fn loads_one_after_another_share_the_calls_time() {
        let end = Page::from_html("about:blank", "<main><p>Kettle for sale</p></main>");
        let sites = ["t.example", "bit.example", "shop.example"];
        let w = chain_with(&sites, end, Some(Duration::from_secs(40)));
        let (f, took) = cut(w.fetch("https://t.example/r", Extract::Auto, 0, 100)).await;
        assert_eq!(
            (f.code, took),
            (Code::TimedOut, ssoxy_core::allow::READ_WITHIN),
            "{f}"
        );
        assert_eq!(f.host.as_deref(), Some("shop.example"));
    }

    /// A look at a tab held for the user that never answers ends too.
    #[tokio::test(start_paused = true)]
    async fn a_held_tab_that_never_answers_a_look_is_timed_out() {
        let w = web_with(Via::User, captcha_then_results()).attended(true);
        w.browser.stuck.store(true, Ordering::Relaxed);
        let (f, took) = cut(w.search("x", Some("google"), 1)).await;
        assert_eq!(
            (f.code, took),
            (Code::TimedOut, ssoxy_core::allow::READ_WITHIN),
            "{f}"
        );
        assert_eq!(released(&w), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_question_counts_in_the_five_minutes() {
        let w = web_with(Via::User, captcha_then_results());
        let start = tokio::time::Instant::now();
        let ask: Arc<dyn Ask> = Arc::new(Away);
        let ticks: Arc<Mutex<Vec<(Duration, String)>>> = Arc::default();
        let heard = ticks.clone();
        let progress: Progress = Arc::new(move |what: &str| {
            lock(&heard).push((start.elapsed(), what.to_owned()));
        });
        let call = PROGRESS.scope(progress, w.search("x", Some("google"), 1));
        let e = ASK.scope(ask, call).await;
        let e = format!("{:#}", e.err().unwrap());
        assert!(e.contains("within 5 minutes"), "{e}");
        assert!(start.elapsed() <= ANSWER_WITHIN + Duration::from_secs(1));
        assert_eq!(*lock(&w.browser.released), [1]);
        // The host heard from the question on, every ten seconds, until the wait ended.
        let ticks = lock(&ticks);
        assert!(ticks.len() >= 30, "{ticks:?}");
        let what = "Waiting for the user to answer a captcha or bot check on google.com";
        assert!(ticks.iter().all(|(_, w)| w == what), "{ticks:?}");
        let at: Vec<u64> = ticks.iter().map(|(t, _)| t.as_secs()).collect();
        assert!(at.windows(2).all(|t| t[1] == t[0] + 10), "{at:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_tab_closed_before_it_comes_to_the_front_is_lost() {
        let fake = Fake {
            closed: true,
            ..captcha_then_results()
        };
        let w = web_with(Via::User, fake).attended(true);
        let e = format!(
            "{:#}",
            w.search("x", Some("google"), 1).await.err().unwrap()
        );
        assert!(e.contains("ssoxy lost the tab: the tab is gone"), "{e}");
        assert_eq!(*lock(&w.browser.released), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_look_that_fails_while_the_user_answers_is_tried_again() {
        let fake = captcha_then_results();
        *lock(&fake.peek_errors) = 3;
        let w = web_with(Via::User, fake).attended(true);
        let got = w.search("x", Some("google"), 1).await.unwrap();
        assert_eq!(got.results.len(), 10);
        assert_eq!(*lock(&w.browser.released), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_comes_to_the_front_unasked() {
        let w = web_with(Via::User, captcha_then_results());
        let e = w.search("x", Some("google"), 1).await.err().unwrap();
        assert!(format!("{e:#}").contains("captcha"), "{e:#}");
        // No tab stays for the user, so the words for them name none (#391).
        assert_eq!(
            Failure::of(&e).user.as_deref(),
            Some("open google.com in your own browser and answer its captcha or bot check.")
        );
        assert!(lock(&w.browser.fronted).is_empty());
        assert_eq!(*lock(&w.browser.released), [1]);
        // A page that answered is never held.
        let fake = Fake {
            pages: [("www.bing.com", fixture("bing.html", "about:blank"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        w.search("x", Some("bing"), 1).await.unwrap();
        assert!(lock(&w.browser.released).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_for_the_user_ends() {
        // After five minutes.
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            answers: [("www.google.com", vec![sorry()])].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake).attended(true);
        let e = w.search("x", Some("google"), 1).await.err().unwrap();
        let e = Failure::of(&e);
        assert!(
            e.message
                .ends_with("The user didn't answer it within 5 minutes. Don't retry right away."),
            "{e}"
        );
        // What to do instead: the same advice once, and the other engines.
        assert_eq!(e.code, Code::NeedsUser);
        assert_eq!(e.retry_after_s, Some(300));
        let agent = e.agent.unwrap();
        assert!(
            agent.contains("Other engines (`engine`): `bing`"),
            "{agent}"
        );
        assert_eq!(*lock(&w.browser.released), [1]);
        // When the tool call is cancelled: the tab closes too.
        let w = web_with(Via::User, captcha_then_results()).attended(true);
        let cancelled =
            tokio::time::timeout(Duration::from_secs(3), w.search("x", Some("google"), 1)).await;
        assert!(cancelled.is_err());
        assert_eq!(*lock(&w.browser.released), [1]);
    }

    #[tokio::test]
    async fn sites_that_need_the_users_browser_get_it() {
        let fake = || Fake {
            pages: [(
                "www.google.com",
                fixture("google-shopping.html", "about:blank"),
            )]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake());
        let gs = ["google_shopping".to_owned()];
        let got = w.shop("air fryer", &gs, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.products.len(), 5);
        assert_eq!(loads(&w), [("www.google.com".to_owned(), Via::User)]);
        // `fetch` of a page on that site too.
        w.fetch("https://www.google.com/search?q=x", Extract::Auto, 0, 100)
            .await
            .unwrap();
        assert_eq!(loads(&w)[1], ("www.google.com".to_owned(), Via::User));
        assert!(lock(&w.browser.isolated).is_empty());
        // ssoxy's own browser never loads them: left out unless named, and said so.
        let w = web_with(Via::Own, fake());
        let got = w.shop("x", &[], Sort::Relevance, 5).await.unwrap();
        assert!(got.stores.iter().all(|s| s.store != "google_shopping"));
        let why = "ssoxy's config has its own browser load pages.";
        let own = Code::ExtensionRequired;
        assert_eq!(
            left_out(&got.skipped),
            ["magalu", "casasbahia", "google_shopping"].map(|s| (s, own, why))
        );
        let first = &got.skipped[0].error;
        assert_eq!(
            first.message,
            format!("magalu loads only in the user's browser. {why}")
        );
        let got = w.shop("x", &gs, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!(e.code, Code::ExtensionRequired);
        assert!(
            e.user
                .unwrap()
                .contains("set `web.method` (or `method`) to `extension`")
        );
        // The other stores loaded; Google Shopping never did.
        assert!(loads(&w).iter().all(|(host, _)| host != "www.google.com"));
    }

    /// The hosts of the built-in catalog, as a user's `allow` may list all of them or none.
    fn allowing_all_or_none() -> [Vec<String>; 2] {
        [Vec::new(), Sites::built_in().unwrap().hosts().collect()]
    }

    /// ADR 0085: `"browser": "user"` says where a site's pages load, not whether they get the
    /// session. In `allow` or out of it, on its `session_paths` or off them, ssoxy's own browser
    /// never loads them (its quiet fetch neither), and the extension loads them in the user's.
    #[tokio::test]
    async fn a_site_of_the_users_browser_loads_nowhere_else_whatever_allow_says() {
        let file = r#"{"entries": [{"id": "walled", "name": "Walled", "kind": "search",
            "browser": "user", "url": "https://walled.test/search?q={query}",
            "session_paths": ["/search"], "each": "li", "fields": {"title": "a"}}]}"#;
        let pad = "<p>A paragraph of a page that has text.</p>".repeat(100);
        let page = Page::from_html(
            "https://walled.test/search?q=x",
            format!("<ul><li><a>First</a></li></ul>{pad}"),
        );
        let new = |via, allow: &[String]| {
            let fake = Fake {
                pages: [("walled.test", page.clone())].into(),
                quiet: [("walled.test", page.clone())].into(),
                ..Fake::default()
            };
            web_allowing(via, fake, Sites::parse(file).unwrap(), allow)
        };
        for allow in [Vec::new(), vec!["walled.test".to_owned()]] {
            let w = new(Via::Own, &allow);
            let e = w.search("x", Some("walled"), 1).await.err().unwrap();
            assert_eq!(
                Failure::of(&e).code,
                Code::ExtensionRequired,
                "{allow:?}: {e:#}"
            );
            // A page of its search, and one off its `session_paths`.
            for url in [
                "https://walled.test/search?q=x",
                "https://walled.test/about",
            ] {
                let e = w.fetch(url, Extract::Auto, 0, 100).await.err().unwrap();
                let code = Failure::of(&e).code;
                assert_eq!(code, Code::ExtensionRequired, "{allow:?} {url}: {e:#}");
            }
            assert!(loads(&w).is_empty(), "{allow:?}");
            assert!(tiers(&w).is_empty(), "{allow:?}");
            // The extension: the user's browser loads all of it, with no quiet fetch first.
            let w = new(Via::User, &allow);
            w.search("x", Some("walled"), 1).await.unwrap();
            w.fetch("https://walled.test/about", Extract::Auto, 0, 100)
                .await
                .unwrap();
            let want = vec![("walled.test".to_owned(), Via::User); 2];
            assert_eq!(loads(&w), want, "{allow:?}");
        }
    }

    /// ADR 0085: a page is of the site whose address it fits, not the first one on its host.
    /// Google Shopping's address is Google's with `udm=28`: ssoxy's own browser refuses it, and
    /// loads a Google search address.
    #[tokio::test]
    async fn a_shopping_address_is_guarded_as_shopping_and_a_search_address_is_not() {
        let (search, shopping) = (
            "https://www.google.com/search?q=x",
            "https://www.google.com/search?q=x&udm=28",
        );
        for allow in allowing_all_or_none() {
            let fake = Fake {
                pages: [("www.google.com", long(search))].into(),
                ..Fake::default()
            };
            let w = web_allowing(Via::Own, fake, Sites::built_in().unwrap(), &allow);
            let e = w
                .fetch(shopping, Extract::Auto, 0, 100)
                .await
                .err()
                .unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::ExtensionRequired, "{e:#}");
            // It names the site that turns browsers away, not the host a search loads from.
            let said = "Google Shopping turns automated browsers away (on www.google.com):";
            assert!(f.message.starts_with(said), "{}", f.message);
            assert!(loads(&w).is_empty());
            w.fetch(search, Extract::Auto, 0, 100).await.unwrap();
            assert_eq!(loads(&w).len(), 1);
        }
    }

    /// The user's browser, whose extension refuses `host` until the user allows it, and ssoxy's
    /// quiet client, which gets `open` from it when a load says it may go with no session.
    pub(crate) fn gated(
        host: &'static str,
        pages: Vec<(&'static str, Page)>,
        open: Page,
    ) -> Web<Fake> {
        let fake = Fake {
            pages: pages.into_iter().collect(),
            anonymous: [(host, open)].into(),
            gates: [(host, Arc::new(std::sync::atomic::AtomicBool::new(false)))].into(),
            stops: true,
            ..Fake::default()
        };
        web_allowing(Via::User, fake, Sites::built_in().unwrap(), &[])
    }

    /// ADR 0085: under the extension, a site of the user's browser is read there once the user
    /// allows it, never by ssoxy's quiet client with no session (ADR 0066), as a site with no mark
    /// is while the extension refuses it. A host outside the catalog's sessions (an actions-only
    /// site's, as Méliuz's) is a page that may.
    #[tokio::test]
    async fn the_extension_refuses_a_site_of_the_users_browser_no_quiet_read_in_its_place() {
        let url = "https://www.meliuz.com.br/desconto/x";
        let open = || Page::from_html(url, "<main><p>Open to all.</p></main>");
        // A site with no mark is read with no session, as ADR 0066 says.
        let w = gated(
            "unmarked.test",
            vec![],
            Page::from_html("https://unmarked.test/", "<p>Open to all.</p>"),
        );
        let got = w
            .fetch("https://unmarked.test/", Extract::Auto, 0, 100)
            .await
            .unwrap();
        assert!(got.content.contains("Open to all."), "{}", got.content);
        assert_eq!(
            *lock(&w.browser.anonymous_seen),
            [("unmarked.test".to_owned(), true)]
        );
        // Méliuz's is not.
        let w = gated(
            "www.meliuz.com.br",
            vec![("www.meliuz.com.br", long(url))],
            open(),
        );
        let e = w.fetch(url, Extract::Auto, 0, 100).await.err().unwrap();
        assert_eq!(Failure::of(&e).code, Code::SiteNotAllowed, "{e:#}");
        assert_eq!(
            *lock(&w.browser.anonymous_seen),
            [("www.meliuz.com.br".to_owned(), false)]
        );
    }

    /// ADR 0085: where the user's browser is sent on is a page of its own site, whose `browser` is
    /// the one that counts, not the first page's.
    #[tokio::test]
    async fn a_redirect_to_a_site_of_the_users_browser_is_not_read_with_no_session() {
        let url = "https://www.meliuz.com.br/next";
        let pages = vec![
            ("t.example", Page::from_html(url, "")),
            ("www.meliuz.com.br", long(url)),
        ];
        let w = gated(
            "www.meliuz.com.br",
            pages,
            Page::from_html(url, "<p>Open to all.</p>"),
        );
        let e = (w.fetch("https://t.example/r", Extract::Auto, 0, 100))
            .await
            .err()
            .unwrap();
        assert_eq!(Failure::of(&e).code, Code::SiteNotAllowed, "{e:#}");
        let seen = lock(&w.browser.anonymous_seen).clone();
        assert_eq!(seen, [("www.meliuz.com.br".to_owned(), false)]);
    }

    /// The other way round: a page of a site of the user's browser that sends it on to a site with
    /// no mark. The target is that site's page, which ssoxy's quiet fetch may read with no session
    /// while the extension refuses it (ADR 0066), as for a link to it.
    #[tokio::test]
    async fn a_redirect_from_a_site_of_the_users_browser_takes_the_next_sites_mark() {
        let url = "https://t.example/next";
        let pages = vec![
            ("www.casasbahia.com.br", Page::from_html(url, "")),
            ("t.example", long(url)),
        ];
        let w = gated(
            "t.example",
            pages,
            Page::from_html(url, "<p>Open to all.</p>"),
        );
        let got = (w.fetch("https://www.casasbahia.com.br/r", Extract::Auto, 0, 100))
            .await
            .unwrap();
        assert!(got.content.contains("Open to all."), "{}", got.content);
        let seen = lock(&w.browser.anonymous_seen).clone();
        assert_eq!(seen, [("t.example".to_owned(), true)]);
    }

    /// ADR 0085: the pictures of `screenshot` are taken in ssoxy's own browser, also under the
    /// extension: a site of the user's browser has none, whether its host is in `allow` or not.
    #[tokio::test]
    async fn a_site_of_the_users_browser_has_no_picture_in_allow_or_out_of_it() {
        let url = "https://www.casasbahia.com.br/x/p/1";
        let fake = || Fake {
            pages: [("www.casasbahia.com.br", pictured(url, 600, 300))].into(),
            ..Fake::default()
        };
        let new =
            |via, allow: &[String]| web_allowing(via, fake(), Sites::built_in().unwrap(), allow);
        for allow in allowing_all_or_none() {
            let e = (new(Via::Own, &allow).screenshot(url, Shoot::default()))
                .await
                .unwrap_err();
            assert_eq!(Failure::of(&e).code, Code::ExtensionRequired, "{e:#}");
            let w = new(Via::User, &allow).with_pictures(new(Via::Own, &allow));
            let e = w.screenshot(url, Shoot::default()).await.err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::Unsupported, "{e:#}");
            let said = "Casas Bahia turns automated browsers away (on www.casasbahia.com.br):";
            assert!(f.message.starts_with(said), "{}", f.message);
            assert!(loads(w.pictures.as_ref().unwrap()).is_empty());
        }
    }

    /// ADR 0085: a site of actions only, such as Méliuz, has the hosts its actions act on, so a
    /// page there is its page and carries its mark. None of its hosts is a catalog host, so
    /// `allow` has nothing to say about them either way.
    #[tokio::test]
    async fn a_page_on_the_host_of_an_actions_only_site_of_the_users_browser_is_refused() {
        let url = "https://www.meliuz.com.br/desconto/x";
        let fake = Fake {
            pages: [("www.meliuz.com.br", long(url))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let e = w.fetch(url, Extract::Auto, 0, 100).await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::ExtensionRequired, "{e:#}");
        assert!(
            f.message
                .starts_with("Méliuz turns automated browsers away (on www.meliuz.com.br):"),
            "{}",
            f.message
        );
        assert!(loads(&w).is_empty());
    }

    #[tokio::test]
    async fn without_the_users_browser_errors_say_how_to_reach_it() {
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            unreachable: Some(OFF.into()),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        // Left out unless named, and said so.
        let got = w.shop("x", &[], Sort::Relevance, 5).await.unwrap();
        assert!(got.stores.iter().all(|s| s.store != "google_shopping"));
        let off = Code::ExtensionNotConnected;
        assert_eq!(
            left_out(&got.skipped),
            ["magalu", "casasbahia", "google_shopping"].map(|s| (s, off, OFF))
        );
        let gs = ["google_shopping".to_owned()];
        let got = w.shop("x", &gs, Sort::Relevance, 5).await.unwrap();
        assert!(got.failed());
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!(e.code, Code::ExtensionNotConnected);
        // The fact in the message, what the user can change in `user`, each once.
        assert_eq!(
            e.message,
            "ssoxy can't reach the user's browser to load www.google.com."
        );
        let user = format!("ssoxy can't reach your browser: {OFF}");
        assert_eq!(e.user.as_deref(), Some(user.as_str()));
        assert!(
            e.agent.as_deref().is_some_and(|a| a.contains("`user`")),
            "{e}"
        );
        // Any other site the same, and nothing loads anywhere else.
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("x", &ml, Sort::Relevance, 5).await.unwrap();
        let e = got.stores[0].error.clone().unwrap();
        assert_eq!(e.code, Code::ExtensionNotConnected);
        assert!(loads(&w).is_empty());
    }

    /// An action's list and plan read before the user says yes: in ssoxy's own browser they copy
    /// the user's session for a host only when `allow` names it, whatever the recipe's catalog
    /// entry claims (ADR 0040). The confirmed run is the user's yes for its own sites, as
    /// `in_ssoxys_own_browser_a_sign_in_copies_the_session_and_runs_again` has it.
    #[tokio::test]
    async fn an_actions_list_and_plan_copy_the_session_only_for_a_host_in_allow() {
        let entry = r##"{"entries": [{"id": "shop", "name": "Shop", "actions": {"claim": {
            "title": "Claim", "effect": "Claims.", "origins": ["https://free.shop.test"],
            "signed_out": "a.login",
            "list": {"page": {"url": "https://free.shop.test/", "each": "li",
                "fields": {"id": {"css": "a", "attr": "href"}, "title": "a"}}},
            "steps": [{"goto": "https://free.shop.test/{id}"}, {"expect": {"shown": "p"}}]}}}]}"##;
        let page = |html: &str| Page::from_html("https://free.shop.test/", html);
        let new = |via, allow: &[String]| {
            let fake = Fake {
                pages: [("free.shop.test", page(r#"<a class="login">Sign in</a>"#))].into(),
                seeded: [(
                    "free.shop.test",
                    page(r#"<ul><li><a href="/free-game">Free game</a></li></ul>"#),
                )]
                .into(),
                ..Fake::default()
            };
            let sites = Sites::parse(entry).unwrap();
            web_allowing(via, fake, sites, allow).with_cookies(Arc::new(Session))
        };
        let none = std::collections::BTreeMap::new();

        // `allow` empty, ssoxy's own browser: the list loads in a private context, signed out,
        // and the user's cookies are not read; the answer says what lets it.
        let w = new(Via::Own, &[]);
        let got = w.list_actions("shop", None, &none).await.unwrap();
        assert_eq!(got.actions[0].signed_in, Some(false));
        assert!(got.actions[0].items.as_ref().unwrap().is_empty());
        assert_eq!(*lock(&w.browser.cookies), 0);
        assert_eq!(*lock(&w.browser.isolated), ["free.shop.test"]);
        let notice = got.warnings.join(" ");
        assert!(
            notice.contains("ssoxy allow add free.shop.test"),
            "{notice}"
        );
        // The plan reads the list too, before any yes: nothing copied either.
        let w = new(Via::Own, &[]);
        let _ = w.plan_action("shop", "claim", &none, &[]).await;
        assert_eq!(*lock(&w.browser.cookies), 0);

        // In `allow`: the list loads with the session, copied at the sign-in page.
        let w = new(Via::Own, &["free.shop.test".to_owned()]);
        let got = w.list_actions("shop", None, &none).await.unwrap();
        assert_eq!(got.actions[0].items.as_ref().unwrap().len(), 1);
        assert_eq!(*lock(&w.browser.cookies), 1);
        assert!(lock(&w.browser.isolated).is_empty());

        // The user's own browser: the extension's permission for the site decides, not `allow`.
        let w = new(Via::User, &[]);
        let _ = w.list_actions("shop", None, &none).await.unwrap();
        assert_eq!(*lock(&w.browser.cookies), 0);
        assert!(lock(&w.browser.isolated).is_empty());
    }

    /// A catalog entry says which hosts it uses; only the user's `allow` says whose session ssoxy
    /// copies (ADR 0040), so an entry, built-in or one an agent added, can't widen it.
    #[tokio::test]
    async fn a_catalog_entrys_session_hosts_need_allow_to_copy_the_session() {
        let entry = r#"{"entries": [{"id": "claim", "name": "Claim", "kind": "site",
            "url": "https://claim.example/?q={query}", "each": "li",
            "session": ["claim.example", "*.claim.example"], "fields": {"title": "a"}}],
            "challenges": {"sign_in": {"paths": ["/login"]}}}"#;
        let wall = || Page::from_html("https://claim.example/login?next=x", "<p>Sign in</p>");
        let fake = |via| Fake {
            via,
            pages: [("claim.example", wall())].into(),
            seeded: [("claim.example", wall())].into(),
            ..Fake::default()
        };
        let fetch = |w: Web<Fake>| async move {
            let got = w
                .fetch("https://claim.example/", Extract::Auto, 0, 100)
                .await;
            let (code, text) = match got {
                Ok(_) => (None, String::new()),
                Err(e) => (Some(Failure::of(&e).code), format!("{e:#}")),
            };
            (code, text, w)
        };
        let new = |via, allow: &[String]| {
            let sites = Sites::parse(entry).unwrap();
            web_allowing(via, fake(via), sites, allow).with_cookies(Arc::new(Session))
        };

        // ssoxy's own browser, `allow` empty: the claim copies nothing and the page loads
        // without the session, in a context of its own.
        let (code, e, w) = fetch(new(Via::Own, &[])).await;
        assert_eq!(code, Some(Code::SiteNotAllowed), "{e}");
        assert!(e.contains("in ssoxy's catalog but not in `allow`"), "{e}");
        assert!(e.contains("ssoxy allow add claim.example"), "{e}");
        assert_eq!(*lock(&w.browser.cookies), 0);
        assert_eq!(*lock(&w.browser.isolated), ["claim.example"]);

        // In `allow`, it copies the session.
        let (_, _, w) = fetch(new(Via::Own, &["claim.example".to_owned()])).await;
        assert_eq!(*lock(&w.browser.cookies), 1);
        assert!(lock(&w.browser.isolated).is_empty());

        // The user's own browser, whose extension asks the user itself (ADR 0040, "Accepted"):
        // the claim stays where a tab may roam, and `allow` is not read.
        let (_, _, w) = fetch(new(Via::User, &[])).await;
        assert!(lock(&w.browser.isolated).is_empty());
    }

    #[tokio::test]
    async fn only_the_hosts_in_allow_load_with_the_users_session() {
        let page = || Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>");
        let fake = || Fake {
            pages: [("intranet.example", page())].into(),
            seeded: [("intranet.example", page())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake()).with_cookies(Arc::new(Session));
        let e = w
            .fetch("https://intranet.example/", Extract::Auto, 0, 100)
            .await
            .err()
            .unwrap();
        let e = format!("{e:#}");
        assert!(e.contains("Ask the user"), "{e}");
        assert_eq!(loads(&w), [("intranet.example".to_owned(), Via::Own)]);
        // In a private browser context, so cookies copied for another site can't reach it.
        assert_eq!(*lock(&w.browser.isolated), ["intranet.example"]);
        assert_eq!(*lock(&w.browser.cookies), 0);
        // Allowed in the config, it may.
        let w = Web::new(
            Arc::new(Fake {
                via: Via::Own,
                ..fake()
            }),
            Sites::built_in().unwrap(),
            &["*.example".to_owned()],
        )
        .with_cookies(Arc::new(Session));
        w.fetch("https://intranet.example/", Extract::Auto, 0, 100)
            .await
            .err()
            .unwrap();
        assert_eq!(loads(&w).len(), 2);
        assert_eq!(*lock(&w.browser.cookies), 1);
        assert!(lock(&w.browser.isolated).is_empty());
        // Under the extension, the user's browser loads it too (ADR 0030), in a tab that stays on
        // the host's own site, and nothing asks about `allow`.
        let w = web_with(Via::User, fake()).attended(true);
        let e = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
        let e = format!("{:#}", e.await.err().unwrap());
        assert!(
            e.contains("sign in to intranet.example in your own browser"),
            "{e}"
        );
        assert!(!e.contains("allow"), "{e}");
        assert_eq!(loads(&w), [("intranet.example".to_owned(), Via::User)]);
        assert_eq!(*lock(&w.browser.isolated), ["intranet.example"]);
        assert_eq!(
            *lock(&w.browser.scopes),
            [(
                "intranet.example".to_owned(),
                vec!["*.intranet.example".to_owned()]
            )]
        );
        assert!(lock(&w.browser.fronted).is_empty());
    }

    #[tokio::test]
    async fn an_unwrapped_target_loads_as_a_direct_link_to_it_does() {
        let page = |url: &str| Page::from_html(url, "<main><p>A page.</p></main>");
        for (host, target) in [
            ("evil.example", "https://evil.example/x"),
            ("www.amazon.com.br", "https://www.amazon.com.br/dp/B0"),
        ] {
            let inner: String = url::form_urlencoded::byte_serialize(target.as_bytes()).collect();
            let wrapped = format!("https://www.google.com/url?q={inner}");
            let mut seen = Vec::new();
            for url in [target, wrapped.as_str()] {
                let fake = Fake {
                    pages: [(host, page(target))].into(),
                    ..Fake::default()
                };
                let w = web_with(Via::Own, fake);
                w.fetch(url, Extract::Auto, 0, 100).await.unwrap();
                seen.push((loads(&w), lock(&w.browser.isolated).clone()));
            }
            // Not as Google's page, which only the user's browser loads.
            assert_eq!(seen[0], seen[1], "{target}");
        }
    }

    #[tokio::test]
    async fn a_catalog_sites_redirect_never_carries_the_session() {
        let page = |url: &str| Page::from_html(url, "<main><p>A page.</p></main>");
        let fake = Fake {
            pages: [
                ("docs.rs", page("about:blank")),
                ("www.google.com", page("https://example.org/landing")),
            ]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        // Bing's target is in the link: straight there, as any page outside the catalog.
        let bing = "https://www.bing.com/ck/a?!&&p=x&u=a1aHR0cHM6Ly9kb2NzLnJzL21hcmtkb3duLw&ntb=1";
        let got = w.fetch(bing, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(got.url, "https://docs.rs/markdown/");
        // Google's isn't: its redirect loads without the session, and follows from there.
        let goto = "https://www.google.com/goto?url=CAESWAHEIkXX";
        w.fetch(goto, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(*lock(&w.browser.isolated), ["docs.rs", "www.google.com"]);

        // Wrapped five deep, still a redirect: never with the session.
        let mut deep = "https://www.google.com/goto?url=CAES".to_owned();
        for _ in 0..5 {
            let inner: String = url::form_urlencoded::byte_serialize(deep.as_bytes()).collect();
            deep = format!("https://www.google.com/url?q={inner}");
        }
        w.fetch(&deep, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(lock(&w.browser.isolated).last().unwrap(), "www.google.com");
        // A site without `session_paths`: only the redirect check holds it.
        let site = r#"{"entries": [{"id": "t", "name": "T", "kind": "search", "each": "li",
            "url": "https://www.t.example/s?q={query}", "redirects": ["/r"],
            "fields": {"url": {"css": "a", "attr": "href", "unwrap": "to"}}}]}"#;
        let fake = Fake {
            pages: [("www.t.example", page("about:blank"))].into(),
            ..Fake::default()
        };
        let allow = ["www.t.example".to_owned()];
        let t = Web::new(Arc::new(fake), Sites::parse(site).unwrap(), &allow);
        let mut deep = "https://www.t.example/private".to_owned();
        for _ in 0..5 {
            let inner: String = url::form_urlencoded::byte_serialize(deep.as_bytes()).collect();
            deep = format!("https://www.t.example/r?to={inner}");
        }
        t.fetch(&deep, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(*lock(&t.browser.isolated), ["www.t.example"]);
        // Four deep, it unwraps to the page itself, with the session.
        let mut shallow = "https://www.t.example/private".to_owned();
        for _ in 0..4 {
            let inner: String = url::form_urlencoded::byte_serialize(shallow.as_bytes()).collect();
            shallow = format!("https://www.t.example/r?to={inner}");
        }
        let got = t.fetch(&shallow, Extract::Auto, 0, 100).await.unwrap();
        assert_eq!(got.url, "https://www.t.example/private");
        assert_eq!(lock(&t.browser.isolated).len(), 1);
        // Paths outside Google's own search, however they're spelled.
        for path in [
            "/%67oto?url=x",
            "/aclk?adurl=https://x.example",
            "/amp/s/x.example/",
            "/%73earch?q=x",
        ] {
            lock(&w.browser.isolated).clear();
            w.fetch(
                &format!("https://www.google.com{path}"),
                Extract::Auto,
                0,
                100,
            )
            .await
            .unwrap();
            assert_eq!(*lock(&w.browser.isolated), ["www.google.com"], "{path}");
        }
        // Turned away, the hint says why it loads without the session, not to ask for
        // `allow`.
        let fake = Fake {
            pages: [("www.google.com", sorry())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let e = format!(
            "{:#}",
            w.fetch(goto, Extract::Auto, 0, 100).await.err().unwrap()
        );
        assert!(
            e.contains("loads without the user's session on purpose"),
            "{e}"
        );
        assert!(!e.contains("Ask the user"), "{e}");
    }

    #[tokio::test]
    async fn only_web_pages_load() {
        let home = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="file:///etc/passwd?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://evil.test/",
                r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">"#,
            )
        };
        let w = web(vec![("evil.test", home)]);
        let e = w.search_site("evil.test", "x", 1).await.err().unwrap();
        assert!(
            format!("{e:#}").contains("loads only http and https pages, not file:///etc/passwd"),
            "{e:#}"
        );
        assert!(
            w.fetch("chrome://settings/", Extract::Auto, 0, 10)
                .await
                .is_err()
        );
        // Only the home page loaded.
        assert_eq!(loads(&w), [("evil.test".to_owned(), Via::Own)]);
    }

    #[tokio::test]
    async fn fetch_answers_a_response_that_is_no_web_page_with_its_body() {
        let url = "https://api.test/reviews";
        // What the DOM holds, as a viewer drew it, is left aside. `[]` is an answer too.
        for body in [r#"{"country":"AU"}"#, "[]"] {
            let page = Page {
                content_type: "application/json".into(),
                body: Some(body.into()),
                ..Page::from_html(url, "<main>country : AU</main>")
            };
            let w = web_user(vec![("api.test", page)]);
            let got = w.fetch(url, Extract::Auto, 0, 1000).await.unwrap();
            assert_eq!(got.content, body);
            assert_eq!(*lock(&w.browser.bodies), [true]);
        }
        // A host with `paths` is asked for nothing more.
        let mut config = ssoxy_core::settings::Config::default();
        let paths = vec!["/reviews".to_owned()];
        let limit = ssoxy_core::limits::Limit {
            paths,
            ..Default::default()
        };
        config.limits.insert("api.test".into(), limit);
        let w = web_user(vec![("api.test", Page::from_html(url, "<pre>words</pre>"))])
            .with_limits(ssoxy_core::limits::Limits::of(&config));
        w.fetch(url, Extract::Auto, 0, 1000).await.unwrap();
        assert_eq!(*lock(&w.browser.bodies), [false]);
    }

    #[tokio::test]
    async fn fetch_pages_through_a_long_page_with_one_load() {
        let body: String = (0..400)
            .map(|i| format!("<p>Paragraph {i} of a long page about something.</p>"))
            .collect();
        let w = web(vec![(
            "long.test",
            Page::from_html(
                "https://long.test/a",
                format!("<html><body>{body}</body></html>"),
            ),
        )]);
        let first = w
            .fetch("https://long.test/a", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert!(first.content.starts_with("Paragraph 0"));
        let next = first.next_start_index.unwrap();
        let second = w
            .fetch("https://long.test/a", Extract::Auto, next, 1000)
            .await
            .unwrap();
        assert_eq!(second.start_index, next);
        assert!(!second.content.contains("Paragraph 0 "));
        assert_eq!(loads(&w).len(), 1);
    }

    /// A long page: what a fetch counts as a page with its content in it.
    fn long(url: &str) -> Page {
        let body: String = (0..400)
            .map(|i| format!("<p>Paragraph {i} of a long page about something.</p>"))
            .collect();
        Page::from_html(url, format!("<html><body>{body}</body></html>"))
    }

    /// A page that waits for its scripts, and says so: a `<noscript>` that asks for them, and an
    /// empty app root with a module to fill it.
    fn shell(url: &str) -> Page {
        let html = "<html><body><noscript>You need to enable JavaScript to run this app.</noscript>\
                    <div id=root></div><script type=module src=/app.js></script></body></html>";
        Page::from_html(url, html)
    }

    /// A quiet page of `html` that the site served with `status`.
    fn served(url: &str, status: u16, html: &str) -> Page {
        Page {
            status,
            ..Page::from_html(url, html)
        }
    }

    fn tiers(w: &Web<Fake>) -> Vec<Tier> {
        lock(&w.browser.tiers).iter().map(|(_, t)| *t).collect()
    }

    #[tokio::test]
    async fn a_page_with_its_content_in_the_response_loads_in_the_quiet_tier_alone() {
        let fake = Fake {
            quiet: [("long.test", long("https://long.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w
            .fetch("https://long.test/a", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert!(got.content.starts_with("Paragraph 0"));
        assert_eq!(tiers(&w), [Tier::Quiet]);
        assert_eq!(got.via.tiers, [Tier::Quiet]);
        // A call of its own that finds the page cached says no tier: nothing loaded.
        let again = w
            .fetch("https://long.test/a", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert!(again.via.tiers.is_empty());
    }

    #[tokio::test]
    async fn an_extension_that_cannot_be_reached_is_an_error_and_no_other_client_loads_the_page() {
        let fake = Fake {
            unreachable: Some(OFF.into()),
            quiet: [("long.test", long("https://long.test/a"))].into(),
            pages: [("long.test", long("https://long.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let e = w
            .fetch("https://long.test/a", Extract::Auto, 0, 1000)
            .await
            .err()
            .expect("it fails");
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::ExtensionNotConnected, "{e:#}");
        assert!(f.user.as_deref().is_some_and(|u| u.contains(OFF)), "{f:?}");
        // Not a load: not the user's browser, and no tier either.
        assert!(loads(&w).is_empty() && tiers(&w).is_empty());
        assert_eq!(f.via.as_deref().map(|v| v.tiers.is_empty()), Some(true));
    }

    /// A public page on `long.test` as the quiet client reads it with no session.
    fn public() -> HashMap<&'static str, Page> {
        [("long.test", long("https://long.test/a"))].into()
    }

    #[tokio::test]
    async fn with_the_browser_closed_a_public_page_is_read_with_no_session() {
        let fake = Fake {
            unreachable: Some(OFF.into()),
            anonymous: public(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let fetch = || w.fetch("https://long.test/a", Extract::Auto, 0, 1000);
        let got = fetch().await.unwrap();
        assert_eq!(got.via.started_by, StartedBy::Ssoxy);
        assert_eq!(got.via.tiers, [Tier::Quiet]);
        let said = got.warnings.join(" ");
        assert!(said.contains("can't reach their browser"), "{said}");
        assert!(said.contains(OFF), "{said}");
        // Not kept: once the browser is back, the user's own load shows.
        fetch().await.unwrap();
        assert_eq!(lock(&w.browser.anonymous_seen).len(), 2);
    }

    #[tokio::test]
    async fn with_the_browser_closed_a_page_that_needs_the_user_fails_as_before() {
        let fake = Fake {
            unreachable: Some(OFF.into()),
            anonymous: [("lista.mercadolivre.com.br", signin())].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let url = "https://lista.mercadolivre.com.br/x";
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::ExtensionNotConnected, "{e:#}");
        assert!(f.user.as_deref().is_some_and(|u| u.contains(OFF)), "{f:?}");
        assert!(f.message.contains("could not be read"), "{f:?}");
        // A site whose entry says it needs the user signed in is never tried that way.
        let url = "https://www.comparemania.com.br/promocoes-bonificadas";
        lock(&w.browser.anonymous_seen).clear();
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        assert_eq!(Failure::of(&e).code, Code::ExtensionNotConnected);
        assert!(lock(&w.browser.anonymous_seen).is_empty());
        // A private page answers a stranger 404: the browser is still what is missing.
        let gone = Page {
            status: 404,
            ..long("https://long.test/a")
        };
        let fake = Fake {
            unreachable: Some(OFF.into()),
            anonymous: [("long.test", gone)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let url = "https://long.test/a";
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::ExtensionNotConnected, "{e:#}");
        assert!(f.message.contains("answered HTTP 404"), "{f:?}");
        assert_eq!(f.status, Some(404));
    }

    #[tokio::test]
    async fn a_setup_or_choice_to_fix_is_not_hidden_by_a_read_with_no_session() {
        let fake = Fake {
            unreachable: Some("connected in Chrome and Brave: pick one".into()),
            misconfigured: true,
            anonymous: public(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let url = "https://long.test/a";
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::ExtensionNotConnected, "{e:#}");
        assert!(f.user.is_some_and(|u| u.contains("pick one")));
        assert!(lock(&w.browser.anonymous_seen).is_empty());
    }

    /// A PDF under the extension: fetched by the quiet client, so the user's browser loaded none.
    #[tokio::test]
    async fn a_page_the_quiet_client_fetched_is_ssoxys_load() {
        let pdf = Page {
            tier: Tier::Quiet,
            ..long("https://long.test/a.pdf")
        };
        let fake = Fake {
            pages: [("long.test", pdf)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::User, fake);
        let url = "https://long.test/a.pdf";
        let got = w.fetch(url, Extract::Auto, 0, 1000).await.unwrap();
        assert_eq!(got.via.started_by, StartedBy::Ssoxy);
    }

    #[tokio::test]
    async fn an_extension_that_gives_no_answer_reads_a_public_page_with_no_session() {
        let new = |says, anonymous| {
            let fake = Fake {
                says: Some(says),
                anonymous,
                ..Fake::default()
            };
            web_with(Via::User, fake)
        };
        let url = "https://long.test/a";
        let hung = ("no_answer", "the browser extension did not answer in time");
        let w = new(hung, public());
        let got = w.fetch(url, Extract::Auto, 0, 1000).await.unwrap();
        assert_eq!(got.via.started_by, StartedBy::Ssoxy);
        let said = got.warnings.join(" ");
        assert!(said.contains("gave no answer"), "{said}");
        // Nothing to answer with: the failure is the timeout it was.
        let w = new(hung, HashMap::new());
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        assert_eq!(Failure::of(&e).code, Code::TimedOut, "{e:#}");
        // With what its host saw, and the advice that follows from it (ADR 0107).
        let locked = Fake {
            says: Some(hung),
            locked: true,
            ..Fake::default()
        };
        let e = web_with(Via::User, locked)
            .fetch(url, Extract::Auto, 0, 1000)
            .await;
        let f = Failure::of(&e.err().unwrap());
        assert_eq!((f.code, f.retry_after_s), (Code::TimedOut, None), "{f}");
        assert!(f.message.contains("the session is locked"), "{f}");
        // A tab that stalled is one page's trouble in a browser that answers: not read elsewhere.
        let stalled = (
            "read_failed",
            "the tab didn't answer in time (frozen or busy)",
        );
        let w = new(stalled, public());
        let e = w.fetch(url, Extract::Auto, 0, 1000).await.err().unwrap();
        assert_eq!(Failure::of(&e).code, Code::TimedOut, "{e:#}");
        assert!(lock(&w.browser.anonymous_seen).is_empty());
    }

    #[tokio::test]
    async fn a_page_that_came_without_its_content_loads_again_in_the_browser() {
        let fake = Fake {
            quiet: [("spa.test", shell("https://spa.test/a"))].into(),
            pages: [("spa.test", long("https://spa.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w
            .fetch("https://spa.test/a", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert!(got.content.starts_with("Paragraph 0"));
        assert_eq!(tiers(&w), [Tier::Quiet, Tier::Browser]);
        assert_eq!(got.via.tiers, [Tier::Quiet, Tier::Browser]);
    }

    /// The quiet answer for `host`'s page and what the call made of it, with a long page ready in
    /// the browser, which must not be asked for unless it says it needs its scripts.
    async fn quiet_then(host: &'static str, page: Page) -> (Result<Fetched>, Vec<Tier>) {
        let url = format!("https://{host}/a");
        let fake = Fake {
            quiet: [(host, page)].into(),
            pages: [(host, long(&url))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let got = w.fetch(&url, Extract::Auto, 0, 1000).await;
        let tiers = tiers(&w);
        (got, tiers)
    }

    #[tokio::test]
    async fn only_a_page_that_says_it_needs_scripts_loads_again_in_the_browser() {
        let url = |h: &str| format!("https://{h}/a");
        // It says so: a noscript wall, an empty app root with scripts.
        let wall = "<body><noscript>Please turn on JavaScript.</noscript></body>";
        let root = "<body><div id=app></div><script src=/bundle.js></script></body>";
        for (host, html) in [("wall.test", wall), ("root.test", root)] {
            let (got, tiers) = quiet_then(host, served(&url(host), 200, html)).await;
            assert!(got.is_ok(), "{host}");
            assert_eq!(tiers, [Tier::Quiet, Tier::Browser], "{host}");
        }
        // It says nothing: a script-only stub no mark knows, an empty 202, a blank page. They may
        // be a check, and the browser is not the way around one.
        let stub = "<html><head><script>window.__x=1</script></head><body></body></html>";
        for (host, status, html) in [
            ("stub.test", 200, stub),
            ("accepted.test", 202, ""),
            ("blank.test", 200, "<html><body></body></html>"),
        ] {
            let (_, tiers) = quiet_then(host, served(&url(host), status, html)).await;
            assert_eq!(tiers, [Tier::Quiet], "{host}");
        }
        // A short real page and a page of no results are just short: the answer.
        let terms = "<main><h1>Terms</h1><p>We sell kettles, and that is all.</p></main>";
        let none = "<main><p>No results for kettle.</p></main>";
        for (host, html) in [("terms.test", terms), ("none.test", none)] {
            let (got, tiers) = quiet_then(host, served(&url(host), 200, html)).await;
            assert_eq!(tiers, [Tier::Quiet], "{host}");
            let got = got.unwrap_or_else(|e| panic!("{host}: {e:#}"));
            assert!(got.content.contains("kettle"), "{host}");
        }
    }

    #[tokio::test]
    async fn a_bot_managements_header_on_a_thin_response_is_a_check_for_the_user() {
        let url = "https://shield.test/a";
        let stub = "<html><body><script src=/akam/13/pixel.js></script></body></html>";
        let page = Page {
            headers: "server: akamaighost\ncookie _abck\ncookie bm_sz".into(),
            ..served(url, 200, stub)
        };
        let (got, tiers) = quiet_then("shield.test", page).await;
        let e = got.err().expect("it is a check");
        assert_eq!(Failure::of(&e).code, Code::NeedsUser, "{e:#}");
        assert_eq!(tiers, [Tier::Quiet]);
        // The same cookie on a page with its content is an ordinary page.
        let page = Page {
            headers: "cookie _abck".into(),
            ..long(url)
        };
        let (got, tiers) = quiet_then("shield.test", page).await;
        assert!(got.is_ok());
        assert_eq!(tiers, [Tier::Quiet]);
    }

    #[tokio::test]
    async fn a_shell_that_carries_a_bot_managements_cookie_is_a_check_and_not_loaded_again() {
        // It asks for scripts, and it carries Akamai's cookie with no text: the safe side wins. A
        // user whose site does this sets `web.quiet: false`.
        let url = "https://shield.test/a";
        let page = Page {
            headers: "cookie _abck".into(),
            ..shell(url)
        };
        let (got, tiers) = quiet_then("shield.test", page).await;
        let e = got.err().expect("it is a check");
        assert_eq!(Failure::of(&e).code, Code::NeedsUser, "{e:#}");
        assert_eq!(tiers, [Tier::Quiet]);
    }

    #[tokio::test]
    async fn a_bot_check_in_the_quiet_tier_is_never_loaded_again_in_the_browser() {
        let check = Page {
            title: "Just a moment...".into(),
            ..Page::from_html(
                "https://shield.test/a",
                "<html><head><title>Just a moment...</title></head><body><h1>Checking your browser</h1></body></html>",
            )
        };
        let fake = Fake {
            quiet: [("shield.test", check)].into(),
            // The browser would get through, and must not be asked.
            pages: [("shield.test", long("https://shield.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let e = w
            .fetch("https://shield.test/a", Extract::Auto, 0, 1000)
            .await
            .err()
            .unwrap_or_else(|| panic!("it loaded; tiers {:?}", tiers(&w)));
        assert_eq!(Failure::of(&e).code, Code::NeedsUser, "{e:#}");
        assert_eq!(tiers(&w), [Tier::Quiet]);
    }

    #[tokio::test]
    async fn a_page_the_quiet_tier_got_an_error_status_for_is_not_loaded_again() {
        let gone = Page {
            status: 404,
            ..shell("https://gone.test/a")
        };
        let fake = Fake {
            quiet: [("gone.test", gone)].into(),
            pages: [("gone.test", long("https://gone.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let e = w
            .fetch("https://gone.test/a", Extract::Auto, 0, 1000)
            .await
            .err()
            .expect("it fails");
        assert_eq!(Failure::of(&e).code, Code::HttpStatus, "{e:#}");
        assert_eq!(tiers(&w), [Tier::Quiet]);
    }

    #[tokio::test]
    async fn a_site_that_needs_a_rendered_page_skips_the_quiet_tier() {
        let load = Load {
            render: true,
            ..Load::default()
        };
        let fake = Fake {
            quiet: [("spa.test", long("https://spa.test/a"))].into(),
            pages: [("spa.test", long("https://spa.test/a"))].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake);
        let url = Url::parse("https://spa.test/a").unwrap();
        w.visit(&url, load, Backend::Auto, |_| ((), Ok(true)))
            .await
            .unwrap();
        assert_eq!(tiers(&w), [Tier::Browser]);
    }

    #[tokio::test]
    async fn ssoxys_own_browser_searches_with_the_first_default_engine() {
        // No search engine needs the user's browser (ADR 0081): the first answers, none is left out.
        let w = web(vec![(
            "www.google.com",
            fixture("google-search.html", "https://www.google.com/search?q=x"),
        )]);
        let s = w.search("rust html to markdown", None, 1).await.unwrap();
        assert_eq!(s.engine, "google");
        assert!(s.skipped.is_empty());
        assert_eq!(loads(&w), [("www.google.com".to_owned(), Via::Own)]);
    }

    #[tokio::test]
    async fn fetch_reads_the_products_a_store_page_describes() {
        let html = r#"<html><head><script type="application/ld+json">{"@type": "Product",
            "name": "Kettle", "offers": {"price": 99.9, "priceCurrency": "BRL"}}</script></head>
            <body><article><h1>Kettle</h1><p>Boils water.</p></article></body></html>"#;
        let w = web(vec![(
            "store.test",
            Page::from_html("https://store.test/p/kettle", html),
        )]);
        let got = w
            .fetch("https://store.test/p/kettle", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        let p = &got.products[0];
        assert_eq!((p.title.as_str(), p.price), ("Kettle", Some(99.9)));
        assert_eq!(p.store, "store.test");
        assert_eq!(got.products_total, Some(1));
        // No URL of its own: the page it is on.
        assert_eq!(p.url, "https://store.test/p/kettle");
    }

    /// The account and delivery blocks of the stores the catalog knows are left out of a fetch, in
    /// either mode, unless it asks for them, and the page cache keeps the two apart. The name,
    /// city and address are made up.
    #[tokio::test]
    async fn fetch_leaves_out_who_the_user_is_unless_asked() {
        let shops = [
            (
                "www.amazon.com.br",
                r#"<div id=nav-link-accountList><a>Olá, Alex</a></div>
                <div id=nav-global-location-slot>Enviar para Alex - Exampleville</div>
                <a id=contextualIngressPtLink aria-label="Enviar para Alex - Exampleville">Alex</a>"#,
            ),
            (
                "pt.aliexpress.com",
                r#"<div class="my-account--text--x">Olá, Alex</div>
                <div class="ship-to--text--x">Exampleville</div>"#,
            ),
            (
                "www.mercadolivre.com.br",
                r#"<a class=nav-menu-cp>Enviar para Alex Exampleville</a>
                <div class=nav-header-user><a href=/u><img alt=Alex>Alex</a></div>"#,
            ),
            (
                "www.google.com",
                r#"<header id=gb><a aria-label="Alex (alex@example.com)" href=/out><img></a></header>
                <div class=gb_5><div class=gb_g>alex@example.com</div></div>"#,
            ),
        ];
        for (host, header) in shops {
            let url = format!("https://{host}/item");
            let html = format!("{header}<main><h1>Kettle</h1><p>Boils water.</p></main>");
            let w = web(vec![(host, Page::from_html(&url, &html))]);
            let names = |text: &str| {
                let text = text.to_lowercase();
                text.contains("alex") || text.contains("exampleville")
            };
            for extract in [Extract::Page, Extract::Auto] {
                let got = w.fetch(&url, extract, 0, 20_000).await.unwrap();
                assert!(
                    got.content.contains("Boils water"),
                    "{host}: {}",
                    got.content
                );
                assert!(!names(&got.content), "{host}: {}", got.content);
            }
            let got = w.fetch_showing(&url, Extract::Page, 0, 20_000, true).await;
            let got = got.unwrap().content;
            assert!(names(&got), "{host}: {got}");
        }
    }

    #[tokio::test]
    async fn fetch_lists_a_few_products_once() {
        let items: String = (0..15)
            .map(|i| {
                format!(
                    r#"<script type="application/ld+json">{{"@type": "Product", "name": "P{i}",
                       "url": "/p/{i}"}}</script>"#
                )
            })
            .collect();
        let body = "<p>Lots of words about the products on this page.</p>".repeat(100);
        let w = web(vec![(
            "store.test",
            Page::from_html(
                "https://store.test/c",
                format!("<html><head>{items}</head><body>{body}</body></html>"),
            ),
        )]);
        let first = w
            .fetch("https://store.test/c", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert_eq!(first.products.len(), PRODUCTS);
        assert_eq!(first.products_total, Some(15));
        let next = w
            .fetch("https://store.test/c", Extract::Auto, 1000, 1000)
            .await
            .unwrap();
        assert!(next.products.is_empty());
        assert_eq!(next.products_total, None);
    }

    #[tokio::test]
    async fn search_site_uses_a_defined_site() {
        let mut w = web(vec![(
            "docs.test",
            Page::from_html(
                "about:blank",
                r#"<li><a href="/a">Alpha</a><p>First</p></li><li><a href="/b">Beta</a></li>"#,
            ),
        )]);
        let docs = r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}", "each": "li",
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}, "snippet": "p"}}]}"#;
        w.sites = Sites::parse(docs).unwrap();
        let got = w.search_site("docs", "alpha", 1).await.unwrap();
        assert_eq!(got.results.len(), 2);
        assert_eq!(got.results[0].url, "https://docs.test/a");
        assert_eq!(got.results[0].snippet.as_deref(), Some("First"));
        assert_eq!(
            (got.results_first, got.results_total, got.more),
            (1, 2, false)
        );
        assert!(got.one_page);
        assert!(
            got.markdown()
                .contains("Results 1–2 of 2 on its first page from docs")
        );

        // Ten per tool page, sliced from the site's page of 48, which loads once.
        let items = |page: usize, n: usize| -> String {
            (0..n)
                .map(|i| format!(r#"<li><a href="/s{page}-{i}">S{page}-{i}</a></li>"#))
                .collect()
        };
        let mut w = web(vec![(
            "docs.test",
            Page::from_html("about:blank", items(1, 48)),
        )]);
        w.sites = Sites::parse(docs).unwrap();
        let got = w.search_site("docs", "r", 1).await.unwrap();
        assert_eq!((got.results.len(), got.results_total), (10, 48));
        let got = w.search_site("docs", "r", 2).await.unwrap();
        assert_eq!(
            (got.results_first, got.results[0].title.as_str()),
            (11, "S1-10")
        );
        assert!(
            got.markdown()
                .contains("Results 11–20 of 48 on its first page from docs")
        );
        assert!(got.markdown().contains("\n11. [S1-10]"));
        let got = w.search_site("docs", "r", 5).await.unwrap();
        assert_eq!((got.results_first, got.results.len()), (41, 8));
        // Without `paging`, no more past its first page, not that page again.
        let got = w.search_site("docs", "r", 6).await.unwrap();
        assert!(got.results.is_empty());
        assert!(got.markdown().contains(
            "No more results from docs (https://docs.test/search?q=r): its first page lists 48, \
             and ssoxy can't turn its pages."
        ));
        assert_eq!(loads(&w).len(), 1);

        // With `paging`, the tool pages follow the site's pages as each turns out: 48, a larger
        // 60, then 30 and 20, then none.
        let page = |n: usize| -> &'static str {
            Box::leak(format!("https://docs.test/search?q=r&p={n}").into_boxed_str())
        };
        let mut w = web(vec![
            ("docs.test", Page::from_html("about:blank", items(1, 48))),
            (page(2), Page::from_html("about:blank", items(2, 60))),
            (page(3), Page::from_html("about:blank", items(3, 30))),
            (page(4), Page::from_html("about:blank", items(4, 20))),
            (page(5), Page::from_html("about:blank", "")),
        ]);
        let paged = docs.replace(
            r#""kind": "site","#,
            r#""kind": "site", "paging": {"param": "p", "first": 1, "step": 1},"#,
        );
        w.sites = Sites::parse(&paged).unwrap();
        let read = async |n| {
            let got = w.search_site("docs", "r", n).await.unwrap();
            let titles: Vec<String> = got.results.iter().map(|h| h.title.clone()).collect();
            (got, titles)
        };
        let (got, _) = read(1).await;
        assert_eq!(
            (got.results_total, got.more, got.one_page),
            (48, true, false)
        );
        assert!(
            got.markdown()
                .contains("Results 1–10 of 48 or more from docs")
        );
        let (got, titles) = read(6).await;
        assert_eq!((got.results_first, got.results_total), (49, 108));
        assert_eq!(titles[0], "S2-0");
        // The larger page's last ten, which page 1's size would have skipped.
        let (got, titles) = read(11).await;
        assert_eq!(
            (got.results_first, titles.first().unwrap().as_str()),
            (99, "S2-50")
        );
        assert_eq!(titles.last().unwrap(), "S2-59");
        let (got, titles) = read(12).await;
        assert_eq!(
            (got.results_first, got.results_total, titles[0].as_str()),
            (109, 138, "S3-0")
        );
        // Shorter pages leave no empty tool page between them.
        let (got, titles) = read(16).await;
        assert_eq!(
            (got.results_first, got.results.len(), titles[0].as_str()),
            (149, 10, "S4-10")
        );
        assert!(
            got.markdown()
                .contains("Results 149–158 of 158 or more from docs")
        );
        let (got, _) = read(17).await;
        assert!(!got.more && got.results.is_empty());
        assert!(got.markdown().contains(
            "No more results from docs (https://docs.test/search?q=r&p=5): it lists 158."
        ));
        // Each site page loaded once, the empty one included.
        assert_eq!(loads(&w).len(), 5);

        // A later page needs what the ones before it hold; a call reads at most WALK of them
        // anew, and keeps what they held, so asking again reads on.
        let mut w = web(vec![(
            "docs.test",
            Page::from_html("about:blank", items(1, 10)),
        )]);
        w.sites = Sites::parse(&paged).unwrap();
        let e = format!("{:#}", w.search_site("docs", "r", 7).await.err().unwrap());
        assert!(e.contains("ask for page 7 again"), "{e}");
        assert_eq!(
            w.search_site("docs", "r", 7).await.unwrap().results_first,
            61
        );
        assert_eq!(loads(&w).len(), 7);

        // A site page with nothing on it says so.
        let mut w = web(vec![("docs.test", Page::from_html("about:blank", ""))]);
        w.sites = Sites::parse(docs).unwrap();
        let got = w.search_site("docs", "r", 1).await.unwrap();
        assert!(got.markdown().starts_with("No results from docs"));
    }

    /// A site page that lists `n` results, `S{page}-{i}`.
    fn listing_of(page: usize, n: usize) -> Page {
        let items: String = (0..n)
            .map(|i| format!(r#"<li><a href="/s{page}-{i}">S{page}-{i}</a></li>"#))
            .collect();
        Page::from_html("about:blank", items)
    }

    /// A site whose first two results pages list `first` and `second` results.
    fn two_pages(first: usize, second: usize) -> Web<Fake> {
        let mut w = web(vec![
            ("https://docs.test/search?q=r", listing_of(1, first)),
            ("https://docs.test/search?q=r&p=2", listing_of(2, second)),
            ("https://docs.test/search?q=r&p=3", listing_of(3, 0)),
        ]);
        w.sites = Sites::parse(
            r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}", "each": "li",
            "paging": {"param": "p", "first": 1, "step": 1},
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}}]}"#,
        )
        .unwrap();
        w
    }

    fn titles(got: &SiteSearched) -> Vec<String> {
        got.results.iter().map(|h| h.title.clone()).collect()
    }

    /// The site's first page lists `n` results from now on, and its whole copy is gone from
    /// the page cache, as other pages read meanwhile push it out; what it held is still known.
    fn relist(w: &mut Web<Fake>, n: usize) {
        lock(&w.pages).map.clear();
        let fake = Arc::get_mut(&mut w.browser).unwrap();
        fake.pages
            .insert("https://docs.test/search?q=r", listing_of(1, n));
    }

    #[tokio::test]
    async fn search_site_answers_from_a_page_that_lists_fewer_now() {
        // A first page of 30 that now lists 15: page 3 is the second site page's first ten,
        // not a false end.
        let mut w = two_pages(30, 15);
        w.search_site("docs", "r", 1).await.unwrap();
        relist(&mut w, 15);
        let got = w.search_site("docs", "r", 3).await.unwrap();
        assert_eq!((got.results_first, titles(&got)[0].as_str()), (16, "S2-0"));
        assert!(got.markdown().contains("Results 16–25 of 30 or more"));
    }

    #[tokio::test]
    async fn search_site_answers_from_a_page_that_lists_more_now() {
        // A first page of 20 that now lists 30: its last ten come before the second page's.
        let mut w = two_pages(20, 15);
        w.search_site("docs", "r", 1).await.unwrap();
        relist(&mut w, 30);
        let got = w.search_site("docs", "r", 2).await.unwrap();
        assert_eq!((got.results_first, got.results_total), (11, 30));
        let got = w.search_site("docs", "r", 3).await.unwrap();
        assert_eq!((got.results_first, titles(&got)[0].as_str()), (21, "S1-20"));
        let got = w.search_site("docs", "r", 4).await.unwrap();
        assert_eq!((got.results_first, titles(&got)[0].as_str()), (31, "S2-0"));
    }

    #[tokio::test]
    async fn search_site_counts_a_defined_site_apart_from_opensearch() {
        // The same results URL, read with a site definition and as an OpenSearch page.
        let page = |text: &str| Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://docs.test/search?q={searchTerms}&amp;p={startPage}"/>
                   </OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "about:blank",
                format!(
                    r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
                    <main><p>{text}</p></main>"#
                ),
            )
        };
        let mut w = web(vec![
            ("mirror.test", page("Home")),
            ("https://docs.test/search?q=r&p=1", page("Text one")),
            ("https://docs.test/search?q=r&p=2", page("Text two")),
        ]);
        w.sites = Sites::parse(
            r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}&p=1", "each": "li",
            "paging": {"param": "p", "first": 1, "step": 1},
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}}]}"#,
        )
        .unwrap();
        // The definition finds no results on its first page: that's its end.
        assert!(
            w.search_site("docs", "r", 1)
                .await
                .unwrap()
                .results
                .is_empty()
        );
        // Another domain whose OpenSearch description leads to the same results URL: a domain
        // with a definition is searched with it, and this one has none.
        let got = w.search_site("mirror.test", "r", 2).await.unwrap();
        assert!(got.content.unwrap().contains("Text two"));
    }

    /// A site that turns its pages, ten results on each, and the site loads so far.
    fn ten_a_page() -> (Web<Fake>, impl Fn(&Web<Fake>) -> usize) {
        let items: String = (0..10)
            .map(|i| format!(r#"<li><a href="/r{i}">R{i}</a></li>"#))
            .collect();
        let mut w = web(vec![
            ("docs.test", Page::from_html("about:blank", items)),
            ("other.test", Page::from_html("about:blank", "<p>Other</p>")),
        ]);
        w.sites = Sites::parse(
            r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "site",
            "url": "https://docs.test/search?q={query}", "each": "li",
            "paging": {"param": "p", "first": 1, "step": 1},
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}}]}"#,
        )
        .unwrap();
        let site_loads = |w: &Web<Fake>| loads(w).iter().filter(|(h, _)| h == "docs.test").count();
        (w, site_loads)
    }

    #[tokio::test]
    async fn search_site_reads_each_later_page_once() {
        // One site page per tool page, well past what the page cache holds.
        let (w, site_loads) = ten_a_page();
        for page in 1..=30 {
            let got = w.search_site("docs", "r", page).await.unwrap();
            assert_eq!(got.results_first, (page as usize - 1) * 10 + 1);
            assert_eq!(site_loads(&w), page as usize, "page {page}");
        }

        // Other pages read between them leave what the site's pages held.
        let (w, site_loads) = ten_a_page();
        for page in 1..=10 {
            let got = w.search_site("docs", "r", page).await.unwrap();
            assert_eq!(got.results_first, (page as usize - 1) * 10 + 1);
            for i in 0..5 {
                let url = format!("https://other.test/{page}-{i}");
                w.fetch(&url, Extract::Auto, 0, 100).await.unwrap();
            }
        }
        assert_eq!(site_loads(&w), 10);
    }

    #[tokio::test]
    async fn search_site_numbers_products_apart_from_results() {
        let listed: Vec<String> = (0..30)
            .map(|i| format!(r#"{{"name": "Entry {i}", "url": "https://mix.test/e{i}"}}"#))
            .collect();
        let products: String = (0..12)
            .map(|i| {
                format!(
                    r#"<script type="application/ld+json">{{"@type": "Product", "name": "Product {i}",
                      "url": "https://mix.test/p{i}", "offers": {{"price": "{i}"}}}}</script>"#
                )
            })
            .collect();
        let mix = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://mix.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://mix.test/",
                format!(
                    r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
                    <script type="application/ld+json">{{"@type": "ItemList",
                    "itemListElement": [{}]}}</script>{products}"#,
                    listed.join(",")
                ),
            )
        };
        let w = web(vec![("mix.test", mix)]);
        let got = w.search_site("mix.test", "q", 2).await.unwrap();
        assert_eq!(
            (got.results_first, got.products_first, got.products.len()),
            (11, 11, 2)
        );
        assert!(
            got.markdown()
                .contains("Products 11–12 of 12 on its first page:")
        );
        let got = w.search_site("mix.test", "q", 3).await.unwrap();
        assert_eq!((got.results_first, got.products.len()), (21, 0));
        let got = w.search_site("mix.test", "q", 4).await.unwrap();
        assert!(got.markdown().starts_with("No more results from mix.test"));
    }

    #[tokio::test]
    async fn search_site_turns_the_pages_of_a_site_that_shows_only_text() {
        let text = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://text.test/s?q={searchTerms}&amp;p={startPage}"/>
                   </OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://text.test/",
                r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
                <main><p>Some found text.</p></main>"#,
            )
        };
        let w = web(vec![("text.test", text)]);
        let got = w.search_site("text.test", "q", 1).await.unwrap();
        assert!(got.more && got.content.is_some());
        let loaded = loads(&w).len();
        let got = w.search_site("text.test", "q", 2).await.unwrap();
        assert!(got.content.is_some());
        // Its second page, not the first again from the cache.
        assert_eq!(loads(&w).len(), loaded + 1);

        // Without `{startPage}`, its first page is all: no second one, rather than no results.
        let one = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://one.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://one.test/",
                r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
                <main><p>Some found text.</p></main>"#,
            )
        };
        let w = web(vec![("one.test", one)]);
        let got = w.search_site("one.test", "q", 2).await.unwrap();
        assert!(got.past_end && got.content.is_none());
        assert!(
            got.markdown()
                .ends_with("its first page shows only text, and ssoxy can't turn its pages."),
            "{}",
            got.markdown()
        );
    }

    #[tokio::test]
    async fn search_site_says_where_it_cut_a_sites_text() {
        let lines: String = (0..600)
            .map(|i| format!("<p>Found line {i}.</p>"))
            .collect();
        let text = Page {
            linked: Some(
                r#"<OpenSearchDescription><Url type="text/html"
                   template="https://text.test/s?q={searchTerms}"/></OpenSearchDescription>"#
                    .into(),
            ),
            ..Page::from_html(
                "https://text.test/",
                format!(
                    r#"<link rel="search" type="application/opensearchdescription+xml" href="/os.xml">
                    <main>{lines}</main>"#
                ),
            )
        };
        let w = web(vec![("text.test", text)]);
        let got = w.search_site("text.test", "q", 1).await.unwrap();
        let (next, total) = (got.next_start_index.unwrap(), got.total_length.unwrap());
        let content = got.content.clone().unwrap();
        assert_eq!(content.chars().count(), next);
        assert!(next < total);
        let said = format!("call fetch with `{}` and start_index={next}", got.url);
        assert!(got.markdown().contains(&said), "{}", got.markdown());
        // `fetch` reads on from there, to the end.
        let rest = (w.fetch(&got.url, Extract::Auto, next, 100_000))
            .await
            .unwrap();
        assert_eq!(next + rest.content.chars().count(), total);
        assert!(rest.content.contains("Found line 599."));
    }

    #[tokio::test]
    async fn a_note_made_twice_in_a_call_is_said_once() {
        let ((), said) = noted(async {
            note("a".into());
            note("b".into());
            note("a".into());
        })
        .await;
        assert_eq!(said, ["a", "b"]);
    }

    #[tokio::test]
    async fn search_site_looks_again_at_a_page_that_was_empty() {
        // A second page empty at first, as a site still loading shows it, lists ten later.
        let mut w = two_pages(10, 0);
        assert!(
            w.search_site("docs", "r", 2)
                .await
                .unwrap()
                .results
                .is_empty()
        );
        let fake = Arc::get_mut(&mut w.browser).unwrap();
        fake.pages
            .insert("https://docs.test/search?q=r&p=2", listing_of(2, 10));
        let got = w.search_site("docs", "r", 2).await.unwrap();
        assert_eq!((got.results_first, titles(&got)[0].as_str()), (11, "S2-0"));

        // Nor does an empty page end the walk to a later one for long.
        let mut w = two_pages(10, 0);
        assert_eq!(
            w.search_site("docs", "r", 3).await.unwrap().results_total,
            10
        );
        let fake = Arc::get_mut(&mut w.browser).unwrap();
        fake.pages
            .insert("https://docs.test/search?q=r&p=2", listing_of(2, 10));
        assert_eq!(
            w.search_site("docs", "r", 3).await.unwrap().results_total,
            20
        );
    }

    #[tokio::test]
    async fn reads_of_one_page_at_once_share_its_load() {
        let w = two_pages(10, 10);
        let (a, b, c) = tokio::join!(
            w.search_site("docs", "r", 1),
            w.search_site("docs", "r", 2),
            w.search_site("docs", "r", 2),
        );
        assert_eq!(
            (
                a.unwrap().results_first,
                b.unwrap().results_first,
                c.unwrap().results_first
            ),
            (1, 11, 11)
        );
        assert_eq!(loads(&w).len(), 2);

        // A load that fails too: each call gets its error, from one call's loads.
        let broken = || {
            let mut w = two_pages(10, 10);
            Arc::get_mut(&mut w.browser).unwrap().pages.clear();
            w
        };
        let one = broken();
        assert!(one.search_site("docs", "r", 1).await.is_err());
        let w = broken();
        let (a, b) = tokio::join!(w.search_site("docs", "r", 1), w.search_site("docs", "r", 1));
        let (a, b) = (
            format!("{:#}", a.err().unwrap()),
            format!("{:#}", b.err().unwrap()),
        );
        assert!(b.contains("no page for docs.test"), "{a}\n{b}");
        assert_eq!(loads(&w).len(), loads(&one).len());
    }

    #[tokio::test]
    async fn two_sites_at_one_url_read_it_their_own_way() {
        let mut w = web(vec![(
            "docs.test",
            Page::from_html(
                "about:blank",
                r#"<li><a href="/a">Link</a><b>Bold</b></li>"#,
            ),
        )]);
        w.sites = Sites::parse(
            r#"{"entries": [
            {"id": "links", "name": "Links", "kind": "site",
             "url": "https://docs.test/search?q={query}", "each": "li",
             "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}},
            {"id": "bolds", "name": "Bolds", "kind": "site",
             "url": "https://docs.test/search?q={query}", "each": "li",
             "fields": {"title": "b", "url": {"css": "a", "attr": "href"}}}]}"#,
        )
        .unwrap();
        let links = w.search_site("links", "r", 1).await.unwrap();
        let bolds = w.search_site("bolds", "r", 1).await.unwrap();
        assert_eq!(
            (titles(&links), titles(&bolds)),
            (vec!["Link".into()], vec!["Bold".into()])
        );
    }

    #[tokio::test]
    async fn a_page_read_again_still_loads_anew_ten_minutes_after_its_load() {
        let w = web(vec![(
            "news.test",
            Page::from_html("https://news.test/", "<p>x</p>"),
        )]);
        let read = || w.fetch("https://news.test/", Extract::Auto, 0, 10);
        let back = |by: u64| {
            for (at, _) in lock(&w.pages).map.values_mut() {
                *at = at.checked_sub(Duration::from_secs(by * 60)).unwrap();
            }
        };
        read().await.unwrap();
        back(9);
        read().await.unwrap();
        assert_eq!(loads(&w).len(), 1);
        back(1);
        read().await.unwrap();
        assert_eq!(loads(&w).len(), 2);
    }

    #[test]
    fn kept_things_last_ten_minutes() {
        let key = |s: &str| (s.to_owned(), Reader::Page(Extract::Auto, false));
        let ago = |m: u64| {
            Instant::now()
                .checked_sub(Duration::from_secs(m * 60))
                .unwrap()
        };
        // Pages: from when they were stored, however often read since, so a page changed
        // meanwhile loads again.
        let mut pages = Kept::new(2, false);
        pages.put(key("a"), 1);
        pages.map.get_mut(&key("a")).unwrap().0 = ago(9);
        assert_eq!(pages.get(&key("a")), Some(1));
        assert!(pages.map[&key("a")].0.elapsed() >= Duration::from_secs(9 * 60));
        pages.map.get_mut(&key("a")).unwrap().0 = ago(10);
        assert_eq!(pages.get(&key("a")), None);
        // Counts: from their last use.
        let mut kept = Kept::new(2, true);
        kept.put(key("a"), 1);
        kept.put(key("b"), 2);
        kept.map.get_mut(&key("a")).unwrap().0 = ago(9);
        kept.map.get_mut(&key("b")).unwrap().0 = ago(8);
        // Used nine minutes on, `a` is kept ten more; `b`, used less lately, makes room.
        assert_eq!(kept.get(&key("a")), Some(1));
        kept.put(key("c"), 3);
        assert_eq!((kept.get(&key("a")), kept.get(&key("b"))), (Some(1), None));
        kept.map.get_mut(&key("a")).unwrap().0 = ago(10);
        assert_eq!(kept.get(&key("a")), None);
    }

    #[tokio::test]
    async fn search_has_no_more_past_an_engine_that_turns_no_pages() {
        let mut w = web(vec![(
            "docs.test",
            Page::from_html("about:blank", "<li><a href=/a>A</a></li>"),
        )]);
        let engine = r#"{"entries": [{"id": "docs", "name": "Docs", "kind": "search",
            "url": "https://docs.test/search?q={query}", "each": "li",
            "fields": {"title": "a", "url": {"css": "a", "attr": "href"}}}]}"#;
        w.sites = Sites::parse(engine).unwrap();
        assert_eq!(
            w.search("a", Some("docs"), 1).await.unwrap().results.len(),
            1
        );
        let got = w.search("a", Some("docs"), 2).await.unwrap();
        assert!(got.one_page && got.results.is_empty());
        assert_eq!(
            got.markdown(),
            "No more results from docs (https://docs.test/search?q=a): ssoxy can't turn its \
             results pages."
        );
    }

    #[test]
    fn reads_opensearch_descriptions() {
        let page = Page::from_html(
            "https://en.wikipedia.org/wiki/Main_Page",
            r#"<link rel="search" type="application/opensearchdescription+xml" href="/w/rest.php/v1/search" title="Wikipedia (en)">"#,
        );
        assert_eq!(
            opensearch_link(&page).unwrap().as_str(),
            "https://en.wikipedia.org/w/rest.php/v1/search"
        );
        let xml = r#"<?xml version="1.0"?><OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
            <Url type="application/x-suggestions+json" template="https://x.test/suggest?q={searchTerms}"/>
            <Url type="text/html" method="get" template="https://x.test/s?q={searchTerms}&amp;p={startPage?}&amp;n={count?}"/>
            </OpenSearchDescription>"#;
        let t = opensearch_template(xml).unwrap();
        assert_eq!(
            t,
            "https://x.test/s?q={searchTerms}&p={startPage?}&n={count?}"
        );
        assert_eq!(
            opensearch_url(&t, "rust & go", 2)
                .unwrap()
                .unwrap()
                .as_str(),
            "https://x.test/s?q=rust%20%26%20go&p=2&n="
        );
        assert!(opensearch_url("https://x.test/{geo:box}", "a", 1).is_err());
        // A template without `{startPage}` has one page.
        let one = "https://x.test/s?q={searchTerms}";
        assert!(opensearch_url(one, "a", 1).unwrap().is_some());
        assert!(opensearch_url(one, "a", 2).unwrap().is_none());
        assert_eq!(home("github.com").unwrap().as_str(), "https://github.com/");
        assert_eq!(
            home("https://en.wikipedia.org/wiki/X").unwrap().as_str(),
            "https://en.wikipedia.org/"
        );
        assert!(home("docs").is_err());
    }

    #[test]
    fn relevance_takes_turns_between_stores() {
        let p = |store: &str, n: u8| Product {
            title: format!("{store}{n}"),
            store: store.into(),
            ..Product::default()
        };
        let merged = merge(
            vec![vec![p("a", 1), p("a", 2), p("a", 3)], vec![p("b", 1)]],
            Sort::Relevance,
            |p| p.price,
        );
        let titles: Vec<_> = merged.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["a1", "b1", "a2", "a3"]);
    }

    #[tokio::test]
    async fn bad_input_is_a_failure_the_agent_can_fix() {
        let w = web(Vec::new());
        let code = |e: anyhow::Error| Failure::of(&e).code;
        let blank = w.shop("  ", &[], Sort::Relevance, 5).await.err().unwrap();
        assert_eq!(code(blank), Code::InvalidInput);
        let none = w.shop("ssd", &[], Sort::Relevance, 0).await.err().unwrap();
        let f = Failure::of(&none);
        assert_eq!(f.code, Code::InvalidInput);
        assert!(f.message.contains("`per_source`"), "{f}");
        let zero = w.fetch("https://a.test/", Extract::Auto, 0, 0).await;
        assert_eq!(code(zero.err().unwrap()), Code::InvalidInput);
        let engine = w.search("x", Some("nope"), 1).await.err().unwrap();
        assert_eq!(code(engine), Code::InvalidInput);
        // Nothing loaded.
        assert!(loads(&w).is_empty());
    }

    #[tokio::test]
    async fn search_site_names_the_tool_that_reads_a_store_or_engine() {
        let w = web(Vec::new());
        for (site, call) in [
            (
                "mercadolivre.com.br",
                r#"Call `search_products` with `query: "ssd"` and `sources: ["mercadolivre"]`."#,
            ),
            (
                "www.mercadolivre.com.br",
                r#"Call `search_products` with `query: "ssd"` and `sources: ["mercadolivre"]`."#,
            ),
            (
                "amazon.com.br",
                r#"Call `search_products` with `query: "ssd"` and `sources: ["amazon"]`."#,
            ),
            (
                "https://www.google.com/",
                r#"Call `search` with `query: "ssd"` and `engine: "google"`."#,
            ),
            // A store whose host another entry, its coupons, shares.
            (
                "pelando.com.br",
                r#"Call `search_products` with `query: "ssd"` and `sources: ["pelando"]`."#,
            ),
        ] {
            let e = w.search_site(site, "ssd", 1).await.err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::WrongTool, "{site}");
            assert_eq!(f.agent.as_deref(), Some(call), "{site}");
        }
        // By its id too, whichever tool takes it.
        for (site, call) in [
            (
                "aliexpress",
                r#"Call `search_products` with `query: "ssd"` and `sources: ["aliexpress"]`."#,
            ),
            (
                "bing",
                r#"Call `search` with `query: "ssd"` and `engine: "bing"`."#,
            ),
            (
                "google_hotels",
                r#"Call `search_stays` with `sources: ["google_hotels"]`, `place`, `checkin` and `checkout`."#,
            ),
            (
                "comparemania",
                "Call `search_cashback` with `store`, a store's name.",
            ),
        ] {
            let e = w.search_site(site, "ssd", 1).await.err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::WrongTool, "{site}");
            assert_eq!(f.agent.as_deref(), Some(call), "{site}");
        }
        assert!(loads(&w).is_empty());
        // Another host of the same site searches what that host holds.
        for site in ["ajuda.mercadolivre.com.br", "developers.google.com"] {
            let e = w.search_site(site, "ssd", 1).await.err().unwrap();
            assert_ne!(Failure::of(&e).code, Code::WrongTool, "{site}");
        }
    }

    #[tokio::test]
    async fn the_allow_hint_only_where_a_session_could_answer() {
        let mut api = Page::from_html("https://api.example/items", "");
        api.status = 403;
        let fake = Fake {
            pages: [("api.example", api)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let e = w.fetch("https://api.example/items", Extract::Auto, 0, 100);
        let f = Failure::of(&e.await.err().unwrap());
        assert_eq!((f.code, f.status), (Code::HttpStatus, Some(403)));
        // No advice to allow it: their session wouldn't change the answer.
        assert!(
            f.user.is_none() && !f.to_string().contains("ssoxy allow"),
            "{f:?}"
        );
        // A sign-in page: the user's session could get past it.
        let page = Page::from_html("https://intranet.example/login?next=x", "<p>Sign in</p>");
        let fake = Fake {
            pages: [("intranet.example", page)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let e = w.fetch("https://intranet.example/", Extract::Auto, 0, 100);
        let f = Failure::of(&e.await.err().unwrap());
        // What to fix first: the host isn't in the user's list. Signing in comes after.
        assert_eq!(f.code, Code::SiteNotAllowed);
        assert!(f.user.unwrap().contains("`allow`"));
        // A bot check: ssoxy copies no session for one, so there is nothing to allow.
        let page = Page {
            title: "Just a moment...".into(),
            ..Page::from_html("https://www.reclameaqui.com.br/empresa/x/", "")
        };
        let fake = Fake {
            pages: [("www.reclameaqui.com.br", page)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let e = w.fetch(
            "https://www.reclameaqui.com.br/empresa/x/",
            Extract::Auto,
            0,
            100,
        );
        let f = Failure::of(&e.await.err().unwrap());
        assert_eq!(f.code, Code::NeedsUser);
        let said = f.user.as_deref().unwrap_or_default();
        assert!(
            said.contains("switch to the extension method") && !said.contains("allow"),
            "{f:?}"
        );
        assert!(!f.agent.unwrap().contains("engine"));
    }

    #[tokio::test]
    async fn a_capped_store_list_says_so() {
        let w = web(vec![(
            "lista.mercadolivre.com.br",
            fixture("mercadolivre.html", "about:blank"),
        )]);
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ssd", &ml, Sort::Relevance, 2).await.unwrap();
        let s = &got.stores[0];
        assert_eq!((s.products_total, s.more, s.pages_read), (4, true, 1));
        assert!(!got.partial(), "every store answered");
        let got = w.shop("ssd", &ml, Sort::Relevance, 100).await.unwrap();
        let s = &got.stores[0];
        assert!(!s.more && s.pages_read == 1 && s.products_total < 100);
        // More on the page than ssoxy keeps of it.
        let sites = Sites::parse(
            r#"{"entries": [{"id": "s", "name": "S", "kind": "shop",
                 "url": "https://s.example/?q={query}", "each": {"schema": "Product"}}]}"#,
        )
        .unwrap();
        let html: String = (0..=items::ITEMS_MAX)
            .map(|n| {
                format!(
                    r#"<script type="application/ld+json">{{"@type": "Product",
                        "name": "Kettle {n}", "url": "/p/{n}"}}</script>"#
                )
            })
            .collect();
        let fake = Fake {
            pages: [(
                "s.example",
                Page::from_html("https://s.example/?q=k", &html),
            )]
            .into(),
            ..Fake::default()
        };
        let w = Web::new(Arc::new(fake), sites, &[]);
        let got = w
            .shop("k", &["s".to_owned()], Sort::Relevance, 100)
            .await
            .unwrap();
        let s = &got.stores[0];
        assert_eq!((s.products_total, s.more), (items::ITEMS_MAX, true));
    }

    /// What [`Web::tell_user`] sends for a sign-in page is the `user` text of its failure, and
    /// nothing of what is for the agent.
    #[test]
    fn the_user_hears_only_their_part() {
        let e = Refusal::SignIn {
            site: "shop.test".into(),
            url: "https://shop.test/login".into(),
        };
        TOLD.with(|t| t.borrow_mut().clear());
        let w = web_with(Via::Own, Fake::default());
        w.tell_user(&e.page().unwrap(), &e, &Failure::from(&e).into());
        let told = TOLD.with(|t| t.take());
        assert_eq!(told.len(), 1, "{told:?}");
        let text = &told[0];
        assert!(
            text.starts_with("Sign in to shop.test in your own browser"),
            "{text}"
        );
        assert!(
            !text.contains("`user`") && !text.contains("Ask the user"),
            "{text}"
        );
    }

    /// The card shows three short lines, so a sign-in opens with what to do: with the parent
    /// domain to allow under the extension, which the source's own long words name too late.
    #[tokio::test]
    async fn a_sign_in_opens_with_the_parent_domain_the_card_would_cut() {
        let e = Refusal::SignIn {
            site: "shop.example.org".into(),
            url: "https://shop.example.org/login".into(),
        };
        for (method, parent) in [
            (
                "extension",
                " Signed in? Allow *.example.org in the ssoxy popup.",
            ),
            ("cookies", ""),
        ] {
            let w = web_with(Via::Own, Fake::default()).with_method(method);
            let walled = Walled::NoCookies("the browser has no cookies for it".into());
            let failed = w
                .refused(
                    e.clone(),
                    "shop.example.org",
                    false,
                    true,
                    walled,
                    None,
                    false,
                )
                .await;
            let user = Failure::of(&failed).user.unwrap();
            let first = format!(
                "sign in to shop.example.org in your browser, then ask again.{parent} ssoxy copies"
            );
            assert!(user.starts_with(&first), "{user}");
            assert!(user.contains("What ssoxy found there"), "{user}");
        }
    }

    /// A bot check in ssoxy's own browser is not for the user to answer in a tab of theirs, as it is
    /// under the extension: under `cookies` and `capture` they switch method, and under `extension`
    /// with `render` (ssoxy's own browser too) they drop `render`.
    #[tokio::test]
    async fn a_bot_check_in_ssoxys_own_browser_has_no_tab_for_the_user() {
        let check = || Refusal::Challenge {
            site: "shop.test".into(),
            url: "https://shop.test/sorry".into(),
            by: "its path".into(),
        };
        let user = |via, method: &'static str| async move {
            let w = web_with(via, Fake::default()).with_method(method);
            let failed = w
                .refused(check(), "shop.test", false, false, Walled::No, None, false)
                .await;
            Failure::of(&failed).user.unwrap()
        };
        for method in ["cookies", "capture"] {
            let own = user(Via::Own, method).await;
            assert!(
                own.starts_with("a captcha or bot check on shop.test met ssoxy's own browser")
                    && own.contains("switch to the extension method")
                    && !own.contains("render")
                    && !own.contains("tab of your own browser"),
                "{method}: {own}"
            );
        }
        let render = user(Via::Own, "extension").await;
        assert!(
            render.starts_with("a captcha or bot check on shop.test met ssoxy's own browser")
                && render.contains("drop `render`")
                && !render.contains("switch to the extension method"),
            "{render}"
        );
        assert_eq!(
            user(Via::User, "extension").await,
            "open shop.test in your own browser and answer its captcha or bot check."
        );
        // A consent page is the same, and no session is copied for it either.
        let w = web_with(Via::Own, Fake::default()).with_method("cookies");
        let consent = Refusal::Consent {
            site: "shop.test".into(),
            url: "https://consent.shop.test/".into(),
        };
        let failed = w
            .refused(consent, "shop.test", true, false, Walled::No, None, false)
            .await;
        let failed = Failure::of(&failed);
        assert_eq!(failed.code, Code::NeedsUser);
        let said = failed.user.unwrap();
        assert!(
            said.starts_with("a cookie-consent page on shop.test met ssoxy's own browser")
                && !said.contains("allow add"),
            "{said}"
        );
        // Nor is `allow` the fix for a host outside it: a bot check copies no session.
        for (method, fix) in [
            ("cookies", "switch to the extension method"),
            ("capture", "switch to the extension method"),
            ("extension", "drop `render`"),
        ] {
            let w = web_with(Via::Own, Fake::default()).with_method(method);
            let failed = w
                .refused(check(), "shop.test", true, false, Walled::No, None, false)
                .await;
            let said = Failure::of(&failed).user.unwrap();
            assert!(
                said.contains(fix) && !said.contains("allow add"),
                "{method}: {said}"
            );
        }
    }

    /// One engine, or one store, that needs the user's browser, in a catalog of its own.
    fn only_theirs(kind: &str) -> Web<Fake> {
        let sites = Sites::parse(&format!(
            r#"{{"entries": [{{"id": "t", "name": "T", "kind": "{kind}", "each": "li",
                "url": "https://t.example/s?q={{query}}", "browser": "user"}}]}}"#
        ))
        .unwrap();
        let fake = Fake {
            via: Via::User,
            unreachable: Some(OFF.into()),
            ..Fake::default()
        };
        Web::new(Arc::new(fake), sites, &[])
    }

    #[tokio::test]
    async fn nothing_searchable_without_the_users_browser_says_so() {
        let e = only_theirs("search")
            .search("x", None, 1)
            .await
            .err()
            .unwrap();
        assert_eq!(Failure::of(&e).code, Code::ExtensionNotConnected);
        let e = only_theirs("shop")
            .shop("x", &[], Sort::Relevance, 5)
            .await
            .err()
            .unwrap();
        assert_eq!(Failure::of(&e).code, Code::ExtensionNotConnected);
    }

    /// Two engines of their own, `a.example` and `b.example`, showing `pages`.
    fn two_engines(pages: Vec<(&'static str, Page)>) -> Web<Fake> {
        let engine = |id: &str| {
            format!(
                r#"{{"id": "{id}", "name": "{id}", "kind": "search", "each": "li",
                    "url": "https://{id}.example/s?q={{query}}"}}"#
            )
        };
        let catalog = format!(r#"{{"entries": [{}, {}]}}"#, engine("a"), engine("b"));
        let fake = Fake {
            pages: pages.into_iter().collect(),
            ..Fake::default()
        };
        let sites = Sites::parse(&catalog).unwrap();
        Web::new(Arc::new(fake), sites, &[])
    }

    #[tokio::test]
    async fn an_engines_wait_is_its_own_and_no_other_is_tried() {
        let slow = |host| {
            let mut p = Page::from_html(&format!("https://{host}/s?q=x"), "");
            p.status = 429;
            p
        };
        // One asks to slow down: that is the answer, with its site and its wait. The other is
        // for the agent to choose.
        let w = two_engines(vec![("a.example", slow("a.example"))]);
        let f = Failure::of(&w.search("x", None, 1).await.err().unwrap());
        assert_eq!(f.code, Code::RateLimited, "{f}");
        assert_eq!(f.host.as_deref(), Some("a.example"));
        assert_eq!(f.retry_after_s, Some(crate::failure::RATE_LIMIT_WAIT_S));
        assert!(f.agent.unwrap().contains("Other engines (`engine`): `b`"));
        assert_eq!(loads(&w).len(), 1);
    }

    #[tokio::test]
    async fn a_site_that_is_no_domain_is_bad_input() {
        let e = web(Vec::new())
            .search_site("nodots", "x", 1)
            .await
            .err()
            .unwrap();
        assert_eq!(Failure::of(&e).code, Code::InvalidInput);
    }

    #[tokio::test]
    async fn no_advice_to_ask_the_user_when_their_session_cant_help() {
        // A Google page outside its search: private on purpose, whoever's session.
        let page = Page::from_html("https://www.google.com/login?next=x", "<p>Sign in</p>");
        let fake = Fake {
            pages: [("www.google.com", page)].into(),
            ..Fake::default()
        };
        let w = web_with(Via::Own, fake).with_cookies(Arc::new(Session));
        let e = w.fetch("https://www.google.com/preferences", Extract::Auto, 0, 100);
        let f = Failure::of(&e.await.err().unwrap());
        assert_eq!(f.code, Code::NeedsUser, "{f}");
        assert_eq!(f.user, None, "{f}");
        assert!(!f.agent.unwrap_or_default().contains("`user`"));
    }
}
