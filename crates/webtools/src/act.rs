//! The browser side of actions (ADR 0019): a tab that stays open across an action's steps, in the
//! browser its site runs in, and does only what a recipe may do. It loads pages as
//! [`browser`](crate::browser) does, and clicks with DevTools input events, the way a person's
//! mouse would. It never types.
//!
//! Every read and every lookup runs in an isolated world: the page's DOM, seen through
//! ssoxy's own copy of the DOM functions, so the page's scripts can't change what ssoxy reads or
//! where it clicks. A click finds its element again as it acts, on the action's origins and with
//! the recipe's text, and lands only where that element is the one on top.
//!
//! What the tab doesn't stop: a page's own frames load where the page sends them, and a tab a
//! click opens starts loading before ssoxy sees it. ssoxy follows that tab and acts in it only
//! on the action's origins: every click checks the origin first, and every read is checked by
//! the guards, which hand a page elsewhere to the user.
use crate::actions::guard::{self, Halt, Snapshot};
use crate::actions::run::{Aimed, Locate, Unconfirmed, Veto};
use crate::browser::{Browse, Browser, Escaped, Held, Load, Scope, Tab, Via};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp::mux::Mux;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::mpsc::UnboundedReceiver;
use url::Url;

pub mod extension;

/// How long a DevTools command may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long after a click a tab it opened may take to show up.
const NEW_TAB: Duration = Duration::from_millis(900);
/// How often `follow` looks whether the tab it waits for failed to get the disguise.
const SETUP_POLL: Duration = Duration::from_millis(200);
/// How long a tab may take to list an address: a tab a click opened, before it starts loading
/// a web page, or one whose load the guard just stopped, before its error page commits.
const COMMIT: Duration = Duration::from_secs(10);

/// A browser that can run an action: [`Browser`] in use, a fake in tests.
pub trait Acts: Browse {
    type Tab: crate::actions::run::Tab + 'static;
    /// Opens a tab in `via` for one action's steps, whose pages keep to `scope`'s hosts: a
    /// redirect or a click that would take the tab elsewhere is stopped before it goes out.
    /// `challenge`: the site's own captcha selectors, a recipe's `challenge`.
    fn tab(
        &self,
        via: Via,
        scope: Scope,
        challenge: Vec<String>,
    ) -> impl Future<Output = Result<Self::Tab>> + Send;
    /// Closes `tab` and every tab it followed; with `hand_over`, all but the page it shows,
    /// which it leaves open for the user, unguarded: theirs now.
    fn close_tab(&self, tab: Self::Tab, hand_over: bool) -> impl Future<Output = ()> + Send;
    /// Leaves the page `tab` shows open for the user, as a held tab for [`Browse::front`] and
    /// [`Browse::peek`], free to go anywhere the user takes it; `None` when it isn't in the
    /// user's browser.
    fn hold(&self, tab: &Self::Tab) -> impl Future<Output = Option<u64>> + Send;
    /// Lets go of a held tab and leaves it open: the user's now, out of the run.
    fn unhold(&self, id: u64) -> impl Future<Output = ()> + Send;
    /// Lets go of a held tab that is still one of the run's own, leaving it to
    /// [`Acts::close_tab`].
    fn forget_hold(&self, id: u64);
    /// Starts or reaches the browser `via`, so that nothing is left to fail after the user's yes.
    fn ready(&self, via: Via) -> impl Future<Output = Result<()>> + Send;
}

/// The tab of a [`Browser`]'s run: over DevTools in ssoxy's own browser, or through the
/// extension in the user's ([`Browser::act_through`]).
pub enum ActTab {
    Cdp(Box<CdpTab>),
    Extension(extension::ExtTab),
}

impl Browser {
    /// Runs every action in the user's browser through the extension's act host from now on,
    /// never over DevTools.
    pub fn act_through(&self, host: Arc<dyn extension::ActHost>) {
        let _ = self.act_host.set(host);
    }

    /// ssoxy's own browser, for an action's tab there, and the disguise its tabs show sites.
    async fn act_mux(&self, via: Via) -> Result<(Arc<Mux>, Arc<Value>)> {
        match via {
            Via::Own => self.own().await,
            Via::User => {
                bail!("actions in the user's browser run only through the ssoxy extension")
            }
        }
    }
}

impl Acts for Browser {
    type Tab = ActTab;

    async fn tab(&self, via: Via, scope: Scope, challenge: Vec<String>) -> Result<ActTab> {
        if let Some(host) = self.act_host.get().filter(|_| via == Via::User) {
            let paced = self.paced.clone();
            let tab = extension::ExtTab::open(host.clone(), &scope, challenge, paced).await?;
            return Ok(ActTab::Extension(tab));
        }
        // Held until the action ends, so the idle close leaves ssoxy's own profile running.
        let permit = self.tabs.clone().acquire_owned().await?;
        let (mux, disguise) = self.act_mux(via).await?;
        let paced = self.paced.clone();
        let tab = CdpTab::open(mux, Some(disguise), scope, paced, permit, challenge).await?;
        Ok(ActTab::Cdp(Box::new(tab)))
    }

    async fn close_tab(&self, tab: ActTab, hand_over: bool) {
        match tab {
            ActTab::Cdp(tab) => tab.close(hand_over).await,
            ActTab::Extension(tab) => tab.close(hand_over).await,
        }
    }

    /// A run through the extension frees its tab's guard and keeps it as a page read's tab is, so
    /// `front` and `peek` work on it while the user answers (ADR 0043). Nothing is held in
    /// ssoxy's own browser, which has no window to show the user, nor through an extension that
    /// doesn't know the `hold` op: the item stops at `needs_user`, as it did before.
    async fn hold(&self, tab: &ActTab) -> Option<u64> {
        let ActTab::Extension(tab) = tab else {
            return None;
        };
        let (run, tab, url) = tab.hold().await?;
        Some(self.keep_held(Held {
            tab: i64::try_from(tab).ok()?,
            url,
            run: Some(run),
        }))
    }

    /// The run's tab, handed to the user as it is: the run ends, and the tab stays open.
    async fn unhold(&self, id: u64) {
        let (Some(held), Some(host)) = (self.unkeep(id), self.act_host.get()) else {
            return;
        };
        if let (Some(run), Ok(tab)) = (held.run, u64::try_from(held.tab)) {
            let op = extension::wire::Op::Close {
                run,
                keep: Some(tab),
            };
            if let Ok(op) = serde_json::to_value(op) {
                let _ = host.act(op).await;
            }
        }
    }

    /// The tab stays the run's, whose close ends it.
    fn forget_hold(&self, id: u64) {
        self.unkeep(id);
    }

    async fn ready(&self, via: Via) -> Result<()> {
        if let Some(host) = self.act_host.get().filter(|_| via == Via::User) {
            return host.reachable().await;
        }
        self.act_mux(via).await.map(drop)
    }
}

impl crate::actions::run::Tab for ActTab {
    async fn pace(&mut self, host: &str, gap: Duration) {
        match self {
            ActTab::Cdp(t) => t.pace(host, gap).await,
            ActTab::Extension(t) => t.pace(host, gap).await,
        }
    }

    async fn goto(&mut self, url: &Url) -> Result<Snapshot> {
        match self {
            ActTab::Cdp(t) => t.goto(url).await,
            ActTab::Extension(t) => t.goto(url).await,
        }
    }

    async fn enter_frame(&mut self, css: &str) -> Result<()> {
        match self {
            ActTab::Cdp(t) => t.enter_frame(css).await,
            ActTab::Extension(t) => t.enter_frame(css).await,
        }
    }

    async fn read(&mut self) -> Result<Snapshot> {
        match self {
            ActTab::Cdp(t) => t.read().await,
            ActTab::Extension(t) => t.read().await,
        }
    }

    async fn url(&mut self) -> Result<Url> {
        match self {
            ActTab::Cdp(t) => t.url().await,
            ActTab::Extension(t) => t.url().await,
        }
    }

    fn handed(&self) -> bool {
        match self {
            ActTab::Cdp(t) => t.handed(),
            ActTab::Extension(t) => t.handed(),
        }
    }

    async fn click(
        &mut self,
        at: &Locate<'_>,
        veto: Veto<'_>,
        leaves: bool,
    ) -> Result<Option<Halt>> {
        match self {
            ActTab::Cdp(t) => t.click(at, veto, leaves).await,
            ActTab::Extension(t) => t.click(at, veto, leaves).await,
        }
    }
}

/// A tab an action runs in.
pub struct CdpTab {
    mux: Arc<Mux>,
    /// The hosts its pages keep to.
    scope: Scope,
    /// The tab the action opened, which closes with it unless the user keeps it.
    own: Tab,
    /// The page read and clicked now, as a [`Tab`]: `own`, or a tab a click opened.
    page: Tab,
    paced: Arc<Mutex<HashMap<String, Instant>>>,
    /// The page read and clicked now. A tab that a click opened takes over.
    target: String,
    top: Doc,
    /// Every tab opened or followed, to close at the end.
    opened: Vec<String>,
    /// The iframe being read, after a `frame` step.
    frame: Option<Frame>,
    /// What counts as a captcha while it shows: [`guard::CHALLENGE`] and the site's own.
    challenge: Vec<String>,
    _permit: OwnedSemaphorePermit,
}

/// A document ssoxy reads: a frame, in the session that runs it, and ssoxy's world there.
struct Doc {
    session: String,
    frame: String,
    /// The isolated world's context, made on first use and again after each navigation.
    world: Option<i64>,
}

struct Frame {
    /// The `iframe` element in the page, to place clicks inside it.
    css: String,
    doc: Doc,
}

impl CdpTab {
    async fn open(
        mux: Arc<Mux>,
        disguise: Option<Arc<Value>>,
        scope: Scope,
        paced: Arc<Mutex<HashMap<String, Instant>>>,
        permit: OwnedSemaphorePermit,
        challenge: Vec<String>,
    ) -> Result<CdpTab> {
        // Never isolated: an action acts in the user's session, on its own origins.
        let own = Tab::open(mux.clone(), false, disguise.clone()).await?;
        // For `Target.targetCreated`, to follow a tab a click opens.
        let discover = json!({ "discover": true });
        mux.call("Target.setDiscoverTargets", discover, None, COMMAND)
            .await?;
        Ok(CdpTab {
            mux,
            scope,
            opened: vec![own.target.clone()],
            top: Doc {
                session: own.session.clone(),
                frame: own.target.clone(),
                world: None,
            },
            target: own.target.clone(),
            page: own.clone(),
            own,
            paced,
            frame: None,
            challenge: [guard::CHALLENGE.to_owned()]
                .into_iter()
                .chain(challenge)
                .collect(),
            _permit: permit,
        })
    }

    /// The page's own tab, for [`Tab`]'s calls.
    fn page(&self) -> Tab {
        self.page.clone()
    }

    /// Runs the function `js` with `args` in the document being read: the frame entered, or
    /// the page.
    async fn here(&mut self, js: &str, args: &Value) -> Result<Value> {
        let doc = match &mut self.frame {
            Some(f) => &mut f.doc,
            None => &mut self.top,
        };
        call(&self.mux, doc, js, args).await
    }

    /// Closes the tab and every tab it followed; with `hand_over`, all but the page it shows,
    /// which it leaves open for the user, unguarded.
    async fn close(self, hand_over: bool) {
        if hand_over {
            self.page.unguard().await;
            self.page.keep();
        }
        for target in &self.opened[1..] {
            if hand_over && *target == self.target {
                continue;
            }
            let params = json!({ "targetId": target });
            let _ = self
                .mux
                .call("Target.closeTarget", params, None, COMMAND)
                .await;
        }
        if !(hand_over && self.target == self.own.target) {
            self.own.close().await;
        }
    }

    /// [`READ`]'s argument.
    fn read_args(&self) -> Value {
        json!({ "challenge": self.challenge.join(", ") })
    }

    /// Runs the function `js` with `args` in the top page.
    async fn on_top(&mut self, js: &str, args: &Value) -> Result<Value> {
        call(&self.mux, &mut self.top, js, args).await
    }

    async fn read_top(&mut self) -> Result<Snapshot> {
        let args = self.read_args();
        let mut s = snapshot(&self.on_top(READ, &args).await?)?;
        // An error page. Off the hosts, it is the guard's stop: DevTools still lists the address
        // it was stopped at, which is what the guards and the user need to see. On them, the
        // page failed to load, which no step may read as an empty page.
        if s.url.scheme() == "chrome-error" {
            let at = crate::actions::run::Tab::url(self).await?;
            if self.scope.allows(at.host_str().unwrap_or_default()) {
                bail!("{} did not load", guard::short(&at));
            }
            s = Snapshot::new(at, "");
        }
        Ok(s)
    }

    /// Moves to the tab the last click opened, if it opened one, once it loads a web page: a store
    /// a cashback site sends the user to opens in a new tab. `created`: the browser's events since
    /// right before the click. The tab is held to the action's hosts from then on, as the
    /// action's own tab is, unless the click was the hand-off (`leaves`).
    async fn follow(&mut self, mut created: UnboundedReceiver<Value>, leaves: bool) -> Result<()> {
        let mut new: Option<String> = None;
        let mut end = tokio::time::Instant::now() + NEW_TAB;
        loop {
            // A window that couldn't take the disguise stays paused: stop at once, not at `end`.
            if let Some(why) = new.as_deref().and_then(crate::browser::window_failure) {
                bail!("ssoxy stopped following the tab the click opened: {why}");
            }
            let step = (tokio::time::Instant::now() + SETUP_POLL).min(end);
            let ev = match tokio::time::timeout_at(step, created.recv()).await {
                Ok(Some(ev)) => ev,
                Ok(None) => break,
                Err(_) if step >= end => break,
                Err(_) => continue,
            };
            let info = &ev["params"]["targetInfo"];
            let id = info["targetId"].as_str().unwrap_or_default();
            if new.is_none()
                && ev["method"] == "Target.targetCreated"
                && info["type"] == "page"
                && info["openerId"] == self.target.as_str()
            {
                new = Some(id.to_owned());
                // A new tab starts at about:blank: wait for it to commit the page it opens.
                end = tokio::time::Instant::now() + COMMIT;
            }
            let url = info["url"].as_str().unwrap_or_default();
            if new.as_deref() == Some(id)
                && (url.starts_with("http://") || url.starts_with("https://"))
            {
                break;
            }
        }
        let Some(new) = new else { return Ok(()) };
        self.opened.push(new.clone());
        let params = json!({ "targetId": new, "flatten": true });
        let attached = self
            .mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        self.page = Tab::borrowed(self.mux.clone(), new.clone(), session.clone());
        // The window took the disguise before it loaded ([`disguise_windows`]); one that
        // couldn't stays paused, and says why.
        if let Some(why) = self.page.setup_failure() {
            bail!("ssoxy stopped following the tab the click opened: {why}");
        }
        if !leaves {
            self.page.guard(Some(&self.scope), None).await?;
        }
        self.top = Doc {
            session,
            frame: new.clone(),
            world: None,
        };
        self.target = new;
        self.frame = None;
        Ok(())
    }
}

/// Runs the function `js` with `args` in ssoxy's world in `doc`, making the world when the
/// document has none yet: at first, and after a navigation took the last one away.
async fn call(mux: &Mux, doc: &mut Doc, js: &str, args: &Value) -> Result<Value> {
    let expression = format!("({js})({args})");
    let mut tries = 0;
    loop {
        tries += 1;
        let world = match doc.world {
            Some(w) => Ok(w),
            None => {
                let params = json!({ "frameId": doc.frame, "worldName": "ssoxy" });
                mux.call(
                    "Page.createIsolatedWorld",
                    params,
                    Some(&doc.session),
                    COMMAND,
                )
                .await
                .and_then(|w| w["executionContextId"].as_i64().context("no world"))
            }
        };
        let done = match world {
            Ok(w) => {
                doc.world = Some(w);
                let params = json!({
                    "expression": expression, "contextId": w,
                    "returnByValue": true, "awaitPromise": true,
                });
                mux.call("Runtime.evaluate", params, Some(&doc.session), COMMAND)
                    .await
            }
            Err(e) => Err(e),
        };
        match done {
            Ok(v) => {
                if let Some(ex) = v.get("exceptionDetails") {
                    let why = ex["exception"]["description"].as_str();
                    bail!("{}", why.or(ex["text"].as_str()).unwrap_or("script failed"));
                }
                return Ok(v["result"]["value"].clone());
            }
            // A page mid-navigation has no document to run in yet.
            Err(_) if tries < 5 => {
                doc.world = None;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

fn snapshot(v: &Value) -> Result<Snapshot> {
    let url = v["url"]
        .as_str()
        .and_then(|u| Url::parse(u).ok())
        .context("the page has no URL")?;
    let challenges = v["challenges"].as_array().map(|a| {
        (a.iter())
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    });
    Ok(Snapshot {
        challenges,
        ..Snapshot::new(url, v["html"].as_str().unwrap_or_default())
    })
}

/// `at` as the scripts below take it.
fn args(at: &Locate<'_>) -> Value {
    let origins: Vec<String> = at
        .origins
        .iter()
        .map(|o| o.origin().ascii_serialization())
        .collect();
    let lower = |t: &Option<String>| t.as_ref().map(|t| t.to_lowercase());
    json!({
        "origins": origins,
        "css": at.target.css,
        "text": lower(&at.target.text),
        "zero": at.zero.map(|z| json!({ "css": z.css, "text": lower(&z.text) })),
        "row": at.row.as_ref().map(|(each, r)| {
            json!({ "each": each, "index": r.index, "count": r.count, "text": r.text })
        }),
    })
}

/// Why a script below didn't find or reach its element, as the error or halt to report.
fn refused(v: &Value, at: &Locate<'_>) -> Result<Option<Halt>> {
    let t = at.target;
    let what = match &t.text {
        Some(text) => format!("`{}` with \"{text}\"", t.css),
        None => format!("`{}`", t.css),
    };
    match v["why"].as_str() {
        None => Ok(None),
        Some("origin") => bail!(
            "the page moved to {}, off this action's sites, so nothing was done",
            v["url"]
                .as_str()
                .and_then(|u| Url::parse(u).ok())
                .map_or("another site".into(), |u| guard::short(&u))
        ),
        Some("row") => {
            bail!("the list's rows changed before the click on {what}, so nothing was done")
        }
        Some("count") => bail!(
            "{} elements match {what} on the page, where one should: the page changed, so \
             nothing was done",
            v["n"]
        ),
        Some("hidden") => bail!("{what} is on the page but not shown, so nothing was done"),
        Some("covered") => Ok(Some(Halt::Covered(match v["by"].as_str() {
            Some(by) => format!("Another element ({by})"),
            None => "The edge of the window".into(),
        }))),
        Some(other) => bail!("{what}: {other}"),
    }
}

/// The page or frame as it is: `{url, html}`, with what each open shadow root holds appended as a
/// `div` of its own, so the guards see it too. A closed shadow root can't be read.
const READ: &str = r#"async (a) => {
    // A document just committed has no root element until its parser makes one: a frame read
    // as its page arrives. Not loaded yet, so wait for it, up to 5 s.
    for (let i = 0; !document.documentElement && i < 100; i++) {
        await new Promise(r => setTimeout(r, 50));
    }
    const shadows = [], roots = [document];
    const walk = root => {
        for (const e of root.querySelectorAll('*')) {
            if (!e.shadowRoot) continue;
            roots.push(e.shadowRoot);
            shadows.push('<div data-ssoxy-shadow>' + e.shadowRoot.innerHTML + '</div>');
            walk(e.shadowRoot);
        }
    };
    walk(document);
    // A captcha counts only once the user could see it: sites keep one ready, hidden. The
    // option names are current, then their historic aliases for an older Chrome (MDN:
    // https://developer.mozilla.org/en-US/docs/Web/API/Element/checkVisibility).
    const shown = e => e.checkVisibility({
            opacityProperty: true, visibilityProperty: true,
            checkOpacity: true, checkVisibilityCSS: true,
        })
        && (r => r.width > 0 && r.height > 0)(e.getBoundingClientRect());
    const what = e => {
        const src = e.getAttribute('src');
        if (src) {
            try {
                const u = new URL(src, location.href);
                return e.localName + ' ' + u.host + u.pathname;
            } catch {}
        }
        return e.localName + (e.id ? '#' + e.id : '')
            + [...e.classList].slice(0, 2).map(c => '.' + c).join('');
    };
    const challenges = roots.flatMap(r => [...r.querySelectorAll(a.challenge)])
        .filter(shown).map(what);
    return {
        url: location.href,
        html: (document.documentElement?.outerHTML ?? '') + shadows.join(''),
        challenges,
    };
}"#;

/// The start of every script that acts on an element `a` locates: on one of `a.origins`, the
/// only element matching `a.css` whose text contains `a.text`, as `e`. With `a.row`, only inside
/// the item's row, found by its place among `a.row.each`, while there are still as many rows
/// and that one still reads as it did.
macro_rules! find {
    () => {
        r#"(a) => {
        // As Rust's `list::squash`: Unicode white space and U+FEFF.
        const squash = s => (s ?? '').split(/[\s\u0085]+/).filter(Boolean).join(' ');
        const name = n => n.tagName.toLowerCase() + (n.id ? '#' + n.id : '')
            + [...n.classList].slice(0, 2).map(c => '.' + c).join('');
        if (!a.origins.includes(location.origin)) return {why: 'origin', url: location.href};
        let root = document;
        if (a.row) {
            const rows = document.querySelectorAll(a.row.each);
            if (rows.length !== a.row.count) return {why: 'row'};
            root = rows[a.row.index];
            if (squash(root.textContent) !== a.row.text) return {why: 'row'};
        }
        const all = [...root.querySelectorAll(a.css)].filter(e =>
            a.text === null || squash(e.textContent).toLowerCase().includes(a.text));
        if (all.length !== 1) return {why: 'count', n: all.length};
        const e = all[0];
        "#
    };
}

/// Scrolls the element into view (at once, whatever the page's `scroll-behavior`: what follows
/// measures it) and gives its centre, when it is what a click there would hit,
/// and the text of what the click activates: the button, link or label around the spot it hits
/// (a label's control too, and across shadow roots), with image alt text, `aria-label`,
/// `aria-labelledby`, labels and what an open shadow root holds. With it, in the same
/// evaluation, the text of each element `a.zero` matches.
const AIM: &str = concat!(
    find!(),
    r#"
        e.scrollIntoView({block: 'center', inline: 'center', behavior: 'instant'});
        const r = e.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) return {why: 'hidden'};
        const x = r.left + r.width / 2, y = r.top + r.height / 2;
        // The innermost element there, down through open shadow roots.
        let hit = document.elementFromPoint(x, y);
        while (hit?.shadowRoot) {
            const inner = hit.shadowRoot.elementFromPoint(x, y);
            if (!inner || inner === hit) break;
            hit = inner;
        }
        const within = n => { for (let p = n; p; p = p.parentNode ?? p.host) if (p === e) return true; return false; };
        if (!hit || !within(hit)) return {why: 'covered', by: hit && name(hit)};
        const sel = 'button,a,[role=button],input,summary,label';
        // Up the flat tree, as the click's events go: a slotted node's slot, then out of each shadow root.
        const up = n => { for (let p = n; p; p = p.assignedSlot ?? p.parentElement ?? p.getRootNode().host) if (p.matches(sel)) return p; return null; };
        const act = up(hit) ?? hit;
        const ctl = act.tagName === 'LABEL' && act.control ? act.control : act;
        const words = n => [
            n.textContent, n.shadowRoot?.textContent, n.value, n.getAttribute('alt'),
            n.getAttribute('aria-label'), n.getAttribute('title'),
            ...[...n.querySelectorAll('img[alt]')].map(i => i.getAttribute('alt')),
            ...(n.getAttribute('aria-labelledby') ?? '').split(/\s+/).filter(Boolean)
                .map(id => document.getElementById(id)?.textContent),
            ...[...(n.labels ?? [])].map(l => l.textContent),
        ];
        const said = [...new Set([ctl, act, hit, e])].flatMap(words);
        const totals = !a.zero ? [] : [...document.querySelectorAll(a.zero.css)].map(z => squash(z.textContent))
            .filter(t => a.zero.text === null || t.toLowerCase().includes(a.zero.text));
        return {x, y, totals, text: squash(said.filter(s => typeof s === 'string').join(' '))};
    }"#
);

/// The frame `a.css` locates, scrolled into view.
const FRAME_INTO_VIEW: &str = concat!(
    find!(),
    r#"
        e.scrollIntoView({block: 'center', inline: 'center', behavior: 'instant'});
        return {};
    }"#
);

/// The point in the page of `a.x`, `a.y` in the frame `a.css` locates, when a click there
/// would land in the frame.
const FRAME_POINT: &str = concat!(
    find!(),
    r#"
        const r = e.getBoundingClientRect(), s = getComputedStyle(e);
        const x = r.left + e.clientLeft + parseFloat(s.paddingLeft) + a.x;
        const y = r.top + e.clientTop + parseFloat(s.paddingTop) + a.y;
        const hit = document.elementFromPoint(x, y);
        if (hit !== e) return {why: 'covered', by: hit && name(hit)};
        return {x, y};
    }"#
);

impl crate::actions::run::Tab for CdpTab {
    async fn pace(&mut self, host: &str, gap: Duration) {
        crate::browser::pace(&self.paced, host, gap).await;
    }

    async fn goto(&mut self, url: &Url) -> Result<Snapshot> {
        self.frame = None;
        let load = Load {
            scope: self.scope.clone(),
            ..Load::default()
        };
        if let Err(e) = self.page().go(url, &load).await {
            // Stopped before it left the action's hosts: the guards say what the page is.
            return match e.downcast_ref::<Escaped>() {
                Some(x) => Ok(Snapshot::new(x.to.clone(), "")),
                None => Err(e),
            };
        }
        self.top.world = None;
        self.read().await
    }

    async fn url(&mut self) -> Result<Url> {
        // Right after the guard stops a load, DevTools lists no address until the error page
        // commits (about 100 ms in headless Chrome).
        let end = tokio::time::Instant::now() + COMMIT;
        loop {
            let params = json!({ "targetId": self.target });
            let info = self
                .mux
                .call("Target.getTargetInfo", params, None, COMMAND)
                .await?;
            let url = info["targetInfo"]["url"].as_str().unwrap_or_default();
            if url.is_empty() && tokio::time::Instant::now() < end {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            return Url::parse(url).with_context(|| format!("the page has no URL ({url})"));
        }
    }

    async fn enter_frame(&mut self, css: &str) -> Result<()> {
        if self.frame.is_some() {
            bail!("a frame inside a frame is not supported");
        }
        // The node itself, as an object to describe: from ssoxy's world too.
        let found = format!("document.querySelector({})", json!(css));
        let mut tries = 0;
        let object = loop {
            tries += 1;
            if self.top.world.is_none() {
                self.read_top().await?;
            }
            let params = json!({ "expression": found, "contextId": self.top.world });
            let v = self.page().call("Runtime.evaluate", params).await;
            match v {
                Ok(v) => match v["result"]["objectId"].as_str() {
                    Some(o) => break o.to_owned(),
                    None => bail!("no frame matches `{css}`"),
                },
                Err(_) if tries < 3 => self.top.world = None,
                Err(e) => return Err(e),
            }
        };
        let node = self
            .page()
            .call("DOM.describeNode", json!({ "objectId": object }))
            .await?;
        let frame = node["node"]["frameId"]
            .as_str()
            .with_context(|| format!("`{css}` is not a frame"))?
            .to_owned();
        // A frame from another site runs in a process of its own: a target whose id is the
        // frame's, with a session of its own. One from the same site runs in the page's.
        let params = json!({ "targetId": frame, "flatten": true });
        let session = match self
            .mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await
        {
            Ok(v) => v["sessionId"].as_str().unwrap_or_default().to_owned(),
            Err(_) => self.top.session.clone(),
        };
        self.frame = Some(Frame {
            css: css.to_owned(),
            doc: Doc {
                session,
                frame,
                world: None,
            },
        });
        Ok(())
    }

    async fn read(&mut self) -> Result<Snapshot> {
        let args = self.read_args();
        let Some(f) = &mut self.frame else {
            return self.read_top().await;
        };
        let css = f.css.clone();
        let inside = call(&self.mux, &mut f.doc, READ, &args).await;
        let top = self.read_top().await?;
        match inside {
            Ok(v) => {
                let mut s = snapshot(&v)?;
                s.top = Some(Box::new(top));
                Ok(s)
            }
            // A frame that went away, as a checkout does once the order is placed, leaves the
            // page: read that from then on.
            Err(_)
                if !dom_query::Document::from(top.html.as_str())
                    .select(&css)
                    .exists() =>
            {
                self.frame = None;
                Ok(top)
            }
            Err(e) => Err(e),
        }
    }

    async fn click(
        &mut self,
        at: &Locate<'_>,
        veto: Veto<'_>,
        leaves: bool,
    ) -> Result<Option<Halt>> {
        let a = args(at);
        let frame = self.frame.as_ref().map(|f| f.css.clone());
        // Inside a frame, the frame's place in the page comes first.
        let frame_at = |css: &str| json!({ "origins": a["origins"], "css": css, "text": null });
        if let Some(css) = &frame {
            let v = self.on_top(FRAME_INTO_VIEW, &frame_at(css)).await?;
            if let Some(h) = refused(&v, at)? {
                return Ok(Some(h));
            }
        }
        let v = self.here(AIM, &a).await?;
        if let Some(h) = refused(&v, at)? {
            return Ok(Some(h));
        }
        let aimed = Aimed {
            text: v["text"].as_str().unwrap_or_default().to_owned(),
            totals: serde_json::from_value(v["totals"].clone()).unwrap_or_default(),
        };
        if let Some(h) = veto(&aimed) {
            return Ok(Some(h));
        }
        let (mut x, mut y) = (v["x"].clone(), v["y"].clone());
        if let Some(css) = &frame {
            let mut p = frame_at(css);
            p["x"] = x;
            p["y"] = y;
            let v = self.on_top(FRAME_POINT, &p).await?;
            if let Some(h) = refused(&v, at)? {
                return Ok(Some(h));
            }
            (x, y) = (v["x"].clone(), v["y"].clone());
        }
        let created = self.mux.browser_events();
        let page = self.page();
        if leaves {
            // The hand-off to another site: the page may leave the origins this once. The run
            // reads only its address from then on, and ends.
            page.unguard().await;
        }
        let mouse = |kind: &str| {
            let mut e = json!({ "type": kind, "x": x, "y": y });
            if kind != "mouseMoved" {
                e["button"] = json!("left");
                e["clickCount"] = json!(1);
            }
            page.call("Input.dispatchMouseEvent", e)
        };
        mouse("mouseMoved").await?;
        // From the press on, an error leaves it open that the click was made.
        let sent = async {
            mouse("mousePressed").await?;
            mouse("mouseReleased").await?;
            self.follow(created, leaves).await
        };
        sent.await.map_err(|e| e.context(Unconfirmed))?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::list::Row;
    use crate::actions::recipe::Target;
    use crate::actions::run::Tab as _;
    use ssoxy_core::config::BrowserKind;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Requests for `/secret` on either lab server: none may come from a tab held to the hosts.
    static SECRET_HITS: AtomicUsize = AtomicUsize::new(0);

    /// Two lab origins on two sites, so a frame from the second runs in a process of its own.
    const MAIN: &str = "http://127.0.0.1:18851";
    const OTHER: &str = "http://localhost:18852";

    fn page(path: &str) -> String {
        let body = match path {
            "/" => format!(
                r#"<button id="b" onclick="this.textContent='Clicked'">Add</button>
                <iframe id="far" src="{OTHER}/frame" style="margin: 40px; border: 7px solid; padding: 5px"></iframe>
                <iframe id="near" src="/frame"></iframe>
                <a id="open" href="/next" target="_blank">Open</a>
                <a id="hand" href="/away">Go to the store</a>
                <button id="jump" onclick="location.href = '{OTHER}/next'">Sign in</button>
                <button id="under">Under</button>
                <button id="buy"><span id="in-buy">Buy</span></button>
                <label id="lbl" for="place">Confirm</label> <button id="place">Place order</button>
                <button id="icon"><img alt="Buy" width="20" height="20" src="data:image/gif;base64,R0lGODlhAQABAAAAACw="></button>
                <div id="open-root"></div><div id="closed-root"></div><div id="wc"></div>
                <my-btn id="mb"><span id="slot-get">Get</span></my-btn>
                <a id="broken" href="/broken">Broken</a>
                <p id="total">R$ 0,00</p>
                <ul><li class="row">Tea <button class="apply" onclick="this.textContent='On'">Apply</button></li>
                <li class="row">Cake <button class="apply" onclick="this.textContent='On'">Apply</button></li></ul>
                <ul><li class="odd">Pie&#xFEFF; <span id="nel"></span>crust<template>Hidden</template> <button class="odd-apply">Use</button></li></ul>
                <script>
                    document.querySelector('#nel').textContent = '\u0085';
                    document.querySelector('#mb').attachShadow({{mode: 'open'}}).innerHTML = '<button>Buy for R$ 9,99 <slot></slot></button>';
                    document.querySelector('#wc').attachShadow({{mode: 'open'}}).innerHTML = '<button>Buy ' + 'now</button>';
                    document.querySelector('#open-root').attachShadow({{mode: 'open'}}).innerHTML = '<p>in an ' + 'open root</p>';
                    document.querySelector('#closed-root').attachShadow({{mode: 'closed'}}).innerHTML = '<p>in a ' + 'closed root</p>';
                </script>
                <div style="position: fixed; inset: 0; background: transparent" id="veil" hidden></div>"#
            ),
            "/frame" => r#"<button id="c" onclick="this.textContent='Placed'">Place</button>"#.into(),
            // A page that scrolls smoothly, with a button and a frame far below.
            "/smooth" => r#"<style>html { scroll-behavior: smooth }</style><div style="height:4000px"></div>
                <button id="b" onclick="this.textContent='Clicked'">Add</button>
                <div style="height:4000px"></div><iframe id="near" src="/frame"></iframe>
                <div style="height:4000px"></div>"#
                .into(),
            // Captchas kept ready, none of them showing: as `*.localhost`, their frames load from
            // the lab server.
            "/ready" => {
                let hc = "http://newassets.hcaptcha.com.localhost:18852/captcha/v1/x/static/hcaptcha.html#frame=challenge";
                let rc = "http://www.recaptcha.localhost:18852/recaptcha/api2";
                format!(
                    r#"<div id="hc" style="visibility: hidden; position: absolute; top: -10000px"><iframe src="{hc}"></iframe></div>
                    <div style="opacity: 0"><iframe src="{hc}"></iframe></div>
                    <iframe style="display: none" src="{hc}"></iframe>
                    <iframe style="width: 0; height: 0; border: 0" src="{hc}"></iframe>
                    <iframe src="{rc}/anchor?k=x&size=invisible"></iframe>
                    <div style="visibility: hidden"><iframe src="{rc}/bframe?k=x"></iframe></div>
                    <button class="g-recaptcha" data-sitekey="x">Submit</button>"#
                )
            }
            // A store's buy button: the checkout mounts in an animation frame.
            "/raf" => r#"<button id="get" onclick="requestAnimationFrame(() =>
                document.body.insertAdjacentHTML('beforeend', '<div id=checkout>Checkout</div>'))">Get</button>"#
                .into(),
            // A store whose "Get" opens its checkout in a dialog, as a frame of its own.
            "/shop" | "/shop-check" | "/shop-blank" => format!(
                r#"<button id="get" onclick="document.body.insertAdjacentHTML('beforeend',
                '<section role=dialog><iframe src=/checkout{}?offers=x></iframe></section>')">Get</button>"#,
                &path[5..]
            ),
            // The site's own security check, hidden until it asks: shown on `-check`. On `-blank`,
            // the checkout sends its own frame to about:blank once the game is added.
            "/checkout" | "/checkout-check" | "/checkout-blank" => format!(
                r#"<p>This is free.</p>
                <button onclick="{}">Add to library</button>
                <div id="security_check_lab" style="display: {}">Please complete a security check</div>"#,
                match path.ends_with("-blank") {
                    true => "location.href = 'about:blank'",
                    false => "this.textContent = 'Added'",
                },
                if path.ends_with("-check") { "block" } else { "none" }
            ),
            "/fake" => r#"<p>real</p><script>
                Object.defineProperty(Element.prototype, 'outerHTML', {get() { return '<html>fake</html>' }});
                document.querySelectorAll = () => [];</script>"#
                .into(),
            _ => "<h1>Next</h1>".into(),
        };
        format!("<!doctype html><html><body style=\"margin: 30px\">{body}</body></html>")
    }

    /// A one-file-per-path HTTP server on `port`, enough for a browser.
    async fn serve(port: u16) {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .unwrap();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = c.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.split(' ').nth(1).unwrap_or("/").to_owned();
                    // The checkout's page takes a while: its frame shows about:blank till then.
                    let path = match path.split_once('?') {
                        Some((p, _)) if p.starts_with("/checkout") => {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            p.to_owned()
                        }
                        _ => path,
                    };
                    if path == "/secret" {
                        SECRET_HITS.fetch_add(1, Ordering::SeqCst);
                    }
                    let body = page(&path);
                    let head = match path.as_str() {
                        "/away" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: {OTHER}/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        _ => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        ),
                    };
                    // A page that never loads: the connection closes with no answer.
                    if path == "/broken" {
                        return;
                    }
                    let body = if path == "/away" { String::new() } else { body };
                    let _ = c.write_all(head.as_bytes()).await;
                    let _ = c.write_all(body.as_bytes()).await;
                });
            }
        });
    }

    fn locate<'a>(target: &'a Target, origins: &'a [Url]) -> Locate<'a> {
        Locate {
            target,
            origins,
            zero: None,
            row: None,
        }
    }

    fn target(css: &str) -> Target {
        Target {
            css: css.into(),
            text: None,
            in_item: false,
        }
    }

    /// Clicks, both kinds of frame, a tab a click opens, a hand-off, and the refusals, in a real
    /// headless Chrome on a throwaway profile. Runs only with `SSOXY_REQUIRE_BROWSER` set, as the
    /// other real-browser tests do, so a routine check never starts a browser.
    #[tokio::test(flavor = "multi_thread")]
    async fn drives_a_real_page() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        serve(18851).await;
        serve(18852).await;
        // The browser an action runs in, started as `Acts::tab` starts it: its own profile, its
        // flags, and the disguise it gives its tabs and the windows a page opens.
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let (mux, disguise) = browser.own().await.unwrap();
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .acquire_owned()
            .await
            .unwrap();
        // The main origin's host only: `localhost` is the other site's.
        let scope = Scope::new(["127.0.0.1".to_owned()]);
        let mut tab = CdpTab::open(
            mux.clone(),
            Some(disguise),
            scope,
            Default::default(),
            permit,
            vec![],
        )
        .await
        .unwrap();
        let home = Url::parse(&format!("{MAIN}/")).unwrap();
        let origins = [home.clone(), Url::parse(&format!("{OTHER}/")).unwrap()];
        let at = |t| locate(t, &origins);
        let pass: Veto = &|_| None;

        let read = tab.goto(&home).await.unwrap();
        // An open shadow root is read with the page; a closed one can't be.
        assert!(read.html.contains("in an open root"), "{}", read.html);
        assert!(!read.html.contains("in a closed root"));
        let b = target("#b");
        assert_eq!(tab.click(&at(&b), pass, false).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Clicked"));

        // The veto sees the text of what the click activates: the button around a span, the
        // button a label is for, an image's alt text, a button in an open shadow root.
        let buy: Veto = &|a| guard::purchase(&a.text).then(|| Halt::Payment(a.text.clone()));
        for (css, says) in [
            ("#in-buy", "Buy"),
            ("#lbl", "Place order"),
            ("#icon", "Buy"),
            ("#wc", "Buy now"),
            ("#slot-get", "Buy for R$ 9,99"),
        ] {
            let t = target(css);
            match tab.click(&locate(&t, &origins), buy, false).await {
                Ok(Some(Halt::Payment(t))) => assert!(t.contains(says), "{css}: {t}"),
                other => panic!("{css}: {other:?}"),
            }
        }
        let under = target("#under");
        assert_eq!(tab.click(&at(&under), buy, false).await.unwrap(), None);

        // In an item's row: the button in that row, of two alike, and nothing once the rows
        // are not the ones the step read.
        let apply = target(".apply");
        let err = tab.click(&at(&apply), pass, false).await.unwrap_err();
        assert!(err.to_string().starts_with("2 elements"), "{err}");
        let in_row = |count, text: &str| Locate {
            row: Some((
                ".row",
                Row {
                    index: 1,
                    count,
                    text: text.into(),
                },
            )),
            ..at(&apply)
        };
        // A row that no longer reads as the list read it, as after a reorder: nothing.
        let err = tab
            .click(&in_row(2, "Tea Apply"), pass, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rows changed"), "{err}");
        assert_eq!(
            tab.click(&in_row(2, "Cake Apply"), pass, false)
                .await
                .unwrap(),
            None
        );
        let read = tab.read().await.unwrap().html;
        assert_eq!(
            (
                read.matches(">Apply<").count(),
                read.matches(">On<").count()
            ),
            (1, 1)
        );
        assert!(read.find(">Apply<") < read.find(">On<"), "the second row's");
        let err = tab
            .click(&in_row(3, "Cake On"), pass, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rows changed"), "{err}");
        // A row's text as ssoxy reads it is what the browser checks there, though it holds a
        // zero-width no-break space, a next-line character and a template.
        let html = tab.read().await.unwrap().html;
        let doc = dom_query::Document::from(html.as_str());
        let text = crate::actions::list::row_text(&doc.select(".odd"));
        assert_eq!(text, "Pie crust Use");
        let odd = target(".odd-apply");
        let in_odd = Locate {
            row: Some((
                ".odd",
                Row {
                    index: 0,
                    count: 1,
                    text,
                },
            )),
            ..at(&odd)
        };
        assert_eq!(tab.click(&in_odd, pass, false).await.unwrap(), None);

        // The `zero` total is read as the click aims: a built-in recipe's veto lets a purchase
        // button through at zero, and not once the page shows another amount.
        let total = target("#total");
        let in_buy = target("#in-buy");
        let priced = Locate {
            target: &in_buy,
            origins: &origins,
            zero: Some(&total),
            row: None,
        };
        let built_in: Veto = &|a| {
            let zero = !a.totals.is_empty() && a.totals.iter().all(|t| guard::is_zero(t));
            (guard::purchase(&a.text) && !zero).then(|| Halt::Payment(a.text.clone()))
        };
        assert_eq!(tab.click(&priced, built_in, false).await.unwrap(), None);
        tab.top_eval("document.querySelector('#total').textContent = 'R$ 4,99'")
            .await;
        let refused = tab.click(&priced, built_in, false).await.unwrap();
        assert!(matches!(refused, Some(Halt::Payment(_))), "{refused:?}");

        // Something on top of the button: no click.
        tab.top_eval("document.querySelector('#veil').hidden = false")
            .await;
        let covered = tab.click(&at(&under), pass, false).await.unwrap();
        assert!(
            matches!(covered, Some(Halt::Covered(ref by)) if by.contains("#veil")),
            "{covered:?}"
        );
        tab.top_eval("document.querySelector('#veil').hidden = true")
            .await;

        // Off the action's origins: no click.
        let elsewhere = [Url::parse("https://example.com/").unwrap()];
        let away = locate(&b, &elsewhere);
        let err = tab.click(&away, pass, false).await.unwrap_err().to_string();
        assert!(err.contains("off this action's sites"), "{err}");

        // Another site's frame: its own process, placed by the frame's position, border and
        // padding.
        let t_c = target("#c");
        tab.enter_frame("#far").await.unwrap();
        let far = tab.frame.as_ref().unwrap();
        assert_ne!(far.doc.session, tab.top.session, "a session of its own");
        let read = tab.read().await.unwrap();
        assert_eq!(read.url.host_str(), Some("localhost"));
        assert!(read.top.as_ref().unwrap().html.contains("id=\"far\""));
        assert_eq!(tab.click(&at(&t_c), pass, false).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Placed"));

        // The same site's frame: a world in the page's own process.
        tab.goto(&home).await.unwrap();
        tab.enter_frame("#near").await.unwrap();
        assert_eq!(tab.frame.as_ref().unwrap().doc.session, tab.top.session);
        assert_eq!(tab.click(&at(&t_c), pass, false).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Placed"));

        // Captchas a page keeps hidden, an invisible reCAPTCHA and its button: none counts.
        // Once one shows, it does, as its tag and frame address.
        let ready = tab
            .goto(&Url::parse(&format!("{MAIN}/ready")).unwrap())
            .await
            .unwrap();
        assert!(ready.html.contains("hcaptcha.com"), "{}", ready.html);
        assert_eq!(ready.challenges, Some(vec![]));
        tab.top_eval(
            "Object.assign(document.querySelector('#hc').style, {visibility: 'visible', top: '0'})",
        )
        .await;
        let shown = tab.read().await.unwrap().challenges.unwrap();
        assert_eq!(
            shown,
            ["iframe newassets.hcaptcha.com.localhost:18852/captcha/v1/x/static/hcaptcha.html"]
        );

        // A page that fakes its DOM functions: ssoxy's world reads the real page.
        let fake = tab
            .goto(&Url::parse(&format!("{MAIN}/fake")).unwrap())
            .await
            .unwrap();
        assert!(fake.html.contains("<p>real</p>"), "{}", fake.html);

        // A redirect off the action's hosts: stopped before it goes out, and the page comes
        // back at the address it was stopped at, with nothing read.
        let stopped = tab
            .goto(&Url::parse(&format!("{MAIN}/away")).unwrap())
            .await
            .unwrap();
        assert_eq!(stopped.url.as_str(), format!("{OTHER}/next"));
        assert!(stopped.html.is_empty());
        // Right after the stop DevTools lists no address for a moment: the tab's address and a
        // read of the page wait for it (the owner's "the page has no URL ()").
        assert_eq!(tab.url().await.unwrap().as_str(), format!("{OTHER}/next"));
        tab.goto(&Url::parse(&format!("{MAIN}/away")).unwrap())
            .await
            .unwrap();
        let read = tab.read().await.unwrap();
        assert_eq!(read.url.as_str(), format!("{OTHER}/next"));
        assert!(read.html.is_empty());

        // A click whose page redirects off the hosts: stopped too, unless it is the hand-off.
        let hand = target("#hand");
        tab.goto(&home).await.unwrap();
        assert_eq!(tab.click(&at(&hand), pass, false).await.unwrap(), None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Stopped: an error page, read as the address it was stopped at, with nothing on it.
        let stayed = tab.read().await.unwrap();
        assert_eq!(stayed.url.as_str(), format!("{OTHER}/next"));
        assert!(stayed.html.is_empty(), "{}", stayed.html);

        // A page's own script sending it off the hosts: stopped, and read the same way.
        let jump = target("#jump");
        tab.goto(&home).await.unwrap();
        assert_eq!(tab.click(&at(&jump), pass, false).await.unwrap(), None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let stayed = tab.read().await.unwrap();
        assert_eq!(stayed.url.as_str(), format!("{OTHER}/next"));
        assert!(stayed.html.is_empty(), "{}", stayed.html);

        // A page on the action's own hosts that fails to load is an error, never an empty page.
        let broken = target("#broken");
        tab.goto(&home).await.unwrap();
        assert_eq!(tab.click(&at(&broken), pass, false).await.unwrap(), None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let err = tab.read().await.unwrap_err().to_string();
        assert!(err.contains("did not load"), "{err}");

        // A document without its root element yet, as a frame's is while its page arrives, is
        // read once the root is there.
        tab.goto(&home).await.unwrap();
        let rootless = "const root = document.documentElement; document.removeChild(root); \
                        setTimeout(() => document.appendChild(root), 300)";
        tab.top_eval(rootless).await;
        let now = tab.read().await.unwrap();
        assert!(now.html.contains("id=\"broken\""), "{}", now.html);
        tab.goto(&home).await.unwrap();
        assert_eq!(tab.click(&at(&hand), pass, true).await.unwrap(), None);
        // The hand-off: the other site's page really loads.
        let mut now = tab.read().await.unwrap();
        for _ in 0..20 {
            if now.html.contains("Next") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            now = tab.read().await.unwrap();
        }
        assert_eq!(now.url.as_str(), format!("{OTHER}/next"));
        assert!(now.html.contains("Next"), "{}", now.html);

        // A link to a new tab: the tab follows it, once it has loaded a page. A hold taken on
        // the run's own tab before, as a wait for the user takes one, stays with the run.
        let t_open = target("#open");
        tab.goto(&home).await.unwrap();
        let held = tab.page();
        assert_eq!(tab.click(&at(&t_open), pass, false).await.unwrap(), None);
        let now = tab.read().await.unwrap();
        assert_eq!(now.url.path(), "/next", "{}", now.url);
        assert_eq!(tab.opened.len(), 2);
        let ua = tab.page().eval("navigator.userAgent").await.unwrap();
        assert!(!ua.as_str().unwrap().contains("Headless"), "{ua}");

        // The tab it followed is held to the action's hosts too: a page there can't take it
        // elsewhere. Once unguarded, as after a hand-off, it can.
        let leave = format!("location.href = '{OTHER}/secret'");
        tab.top_eval(&leave).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            SECRET_HITS.load(Ordering::SeqCst),
            0,
            "the followed tab left"
        );
        tab.page().unguard().await;
        tab.top_eval(&leave).await;
        // Up to 10 s for the request. A request the guard held may go out when it lifts, and the
        // navigation here may follow it: what counts is that the tab can leave.
        let started = Instant::now();
        while SECRET_HITS.load(Ordering::SeqCst) == 0 && started.elapsed() < Duration::from_secs(10)
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            SECRET_HITS.load(Ordering::SeqCst) >= 1,
            "the control request went out"
        );

        // The hand-off: the hold let go, the run's own tab closes and the page it handed over
        // stays open.
        drop(held);
        let (own, handed) = (tab.own.target.clone(), tab.target.clone());
        assert_ne!(own, handed);
        tab.close(true).await;
        // A closed target leaves the list once Chrome has destroyed it, a moment later.
        let started = Instant::now();
        let open = loop {
            let targets = mux
                .call("Target.getTargets", json!({}), None, COMMAND)
                .await
                .unwrap();
            let open: Vec<String> = (targets["targetInfos"].as_array().unwrap().iter())
                .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
                .collect();
            if !open.contains(&own) || started.elapsed() > Duration::from_secs(5) {
                break open;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(!open.contains(&own), "the run's own tab closed");
        assert!(open.contains(&handed), "the handed tab stays");
        let params = json!({ "targetId": handed });
        let _ = mux.call("Target.closeTarget", params, None, COMMAND).await;
        browser.shutdown().await;
    }

    /// CSS `scroll-behavior: smooth` must not leave the element, or its frame, out of view when
    /// it is looked at.
    #[tokio::test(flavor = "multi_thread")]
    async fn clicks_land_on_a_page_that_scrolls_smoothly() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        serve(18855).await;
        let profile = tempfile::tempdir().unwrap();
        let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
        // Forced on: a machine with its animations off scrolls at once whatever the page says.
        let flags = ["--headless", "--enable-smooth-scrolling"];
        let mux = Arc::new(Mux::launch(&exe, profile.path(), &flags).unwrap());
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .acquire_owned()
            .await
            .unwrap();
        let scope = Scope::new(["127.0.0.1".to_owned()]);
        let mut tab = CdpTab::open(mux, None, scope, Default::default(), permit, vec![])
            .await
            .unwrap();
        let page = Url::parse("http://127.0.0.1:18855/smooth").unwrap();
        let origins = [page.clone()];
        let pass: Veto = &|_| None;
        tab.goto(&page).await.unwrap();
        let b = target("#b");
        assert_eq!(
            tab.click(&locate(&b, &origins), pass, false).await.unwrap(),
            None
        );
        assert!(tab.read().await.unwrap().html.contains(">Clicked<"));
        // The frame is brought into view, then the click's point in the page found.
        tab.enter_frame("#near").await.unwrap();
        let c = target("#c");
        assert_eq!(
            tab.click(&locate(&c, &origins), pass, false).await.unwrap(),
            None
        );
        assert!(tab.read().await.unwrap().html.contains(">Placed<"));
    }

    /// A recipe that enters a checkout frame as soon as its dialog shows, while the frame still
    /// shows its initial about:blank: the frame's page takes 2 s, as a store's checkout did on the
    /// owner's run. The step waits for that page, and the run adds the game, in a real headless
    /// Chrome on a throwaway profile. The checkout keeps the site's own security check hidden,
    /// which counts only once it shows: the recipe's `challenge` reaches the browser's read. A
    /// checkout that sends its frame to about:blank once the game is added reads as that, not
    /// as an error, and counts as gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn enters_a_frame_before_its_page_loads() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        serve(18854).await;
        let profile = tempfile::tempdir().unwrap();
        let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
        let mux = Arc::new(Mux::launch(&exe, profile.path(), &["--headless"]).unwrap());
        let frame = "[role=dialog] iframe[src*='/checkout']";
        let add = json!({ "css": "button", "text": "add to library" });
        let added = json!({ "shown": { "css": "button", "text": "added" } });
        for (shop, shown, expect) in [
            ("/shop", false, added.clone()),
            ("/shop-check", true, added),
            ("/shop-blank", false, json!({ "gone": add })),
        ] {
            let recipe: crate::actions::recipe::Action = serde_json::from_value(json!({
                "title": "Claim",
                "effect": "Adds the game",
                "origins": ["http://127.0.0.1:18854"],
                "challenge": ["[id^=security_check]"],
                "steps": [
                    { "goto": format!("http://127.0.0.1:18854{shop}") },
                    { "click": { "css": "#get" } },
                    { "wait": frame },
                    { "frame": frame },
                    { "wait": add },
                    { "click": add },
                    { "expect": expect },
                ],
            }))
            .unwrap();
            let permit = Arc::new(tokio::sync::Semaphore::new(1))
                .acquire_owned()
                .await
                .unwrap();
            let scope = Scope::new(["127.0.0.1".to_owned()]);
            let mut tab = CdpTab::open(
                mux.clone(),
                None,
                scope,
                Default::default(),
                permit,
                recipe.challenge.clone(),
            )
            .await
            .unwrap();
            let params = Default::default();
            let job = crate::actions::Job {
                site: "lab",
                name: "Lab",
                action: "claim",
                recipe: &recipe,
                params: &params,
                confirmed: crate::actions::log::Confirmed::Form,
                host: None,
                built_in: false,
            };
            let item = crate::actions::list::Item::once(&recipe);
            let out = crate::actions::run::run(&job, &item, &mut tab, &|_| Ok(()), &mut None).await;
            use crate::actions::run::Outcome;
            match shown {
                false => assert!(matches!(out, Outcome::Done { .. }), "{out:?}"),
                true => assert!(
                    matches!(&out, Outcome::NeedsUser { cause: Some(c), .. } if c.contains("security_check")),
                    "{out:?}"
                ),
            }
            tab.close(false).await;
        }
        mux.close(Duration::from_secs(5)).await;
    }

    impl CdpTab {
        /// Evaluates `js` in ssoxy's own world in the page (an isolated one). A blocked
        /// navigation may have replaced the document the world belonged to, so a read first
        /// makes sure of a live one; a script that navigates destroys its own context, which the
        /// browser reports as an error: none.
        async fn top_eval(&self, js: &str) -> Value {
            self.page().eval_again("0").await.unwrap();
            self.page().eval(js).await.unwrap_or_default()
        }
    }
}
