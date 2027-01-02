//! Loads pages in a real browser and reads back the DOM. `ssoxy web` loads every page in the
//! one browser its config's `method` picks, and never tries the other (ADR 0025):
//!
//! - [`Via::User`] (`extension`): the user's running browser, through the ssoxy extension, in a
//!   background tab that closes once read. Every page of a site the user allowed loads there
//!   (ADR 0030). A site they haven't allowed loads first in the quiet client with no session at
//!   all ([`Browser::anonymous`], ADR 0066), and when that gives no answer it fails with
//!   `site_not_allowed`. Nothing else loads a page: no other browser. A tab whose page needs the
//!   user (a captcha, a sign-in) can
//!   stay open for them: see [`Load::hold`]. A page whose host isn't one of [`Load::scope`]'s
//!   ([`Load::isolated`]) loads in a tab that may roam only its own site.
//! - [`Via::Own`] (`cookies` or `capture`, or `extension` with `render`): ssoxy's own browser,
//!   headless, over the DevTools
//!   protocol, on a throwaway profile made for the run and deleted on exit. It starts on the first
//!   request and quits after a few idle minutes. The tools copy the user's cookies into it, read
//!   by that method, for the hosts that may see their session ([`Browse::seed`]). Its pages,
//!   their frames and dedicated workers see no `navigator.webdriver`, no `HeadlessChrome`, and a
//!   desktop's screen; shared and service workers still see `HeadlessChrome`
//!   (docs/adr/0026-own-browser-looks-regular.md). It never solves a captcha.
//!
//! Under `cookies` and `capture`, and under `extension` with `render` (ADR 0068), ssoxy's own
//! browser has a quiet tier in front of it: a page whose content is in the response is fetched
//! over HTTP with Chrome's fingerprint ([`crate::quiet`], ADR 0058). Under `extension` with no
//! `render` the same client is reached only through [`Browser::anonymous`], with no session
//! (ADR 0066).
//!
//! See docs/adr/0017-web-tools.md for why pages are rendered and not fetched.
use crate::failure::{Code, Failure};
use crate::page::{Marks, Page, Picture, Tier};
use crate::quiet::Landing;
use crate::tools::{ANSWER_WITHIN, PROGRESS, Pending, TICK, answer_by};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use ssoxy_cdp::{self as cdp, mux::Mux};
use ssoxy_core::code::Reason;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use ssoxy_core::settings::ExtensionFolder;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use url::Url;

/// How long a CDP command other than a page load may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long a page has to load and show its content.
const LOAD: Duration = Duration::from_secs(25);
/// Tabs open at once. A search across four stores loads them side by side.
const TABS: usize = 4;

/// The desktop's screen that ssoxy's own browser shows pages ([`Browser::launch`]'s `--screen-info`).
const SCREEN: (u32, u32) = (1920, 1080);

/// The page as it was, with what each displayed open shadow root shows added after its host's
/// own children, unless the shadow tree stands in for them. Only additions: `outerHTML` when
/// there is no shadow root. `composed` in the extension's background.js is the same.
// shortcut: shadow text reads after the host's slotted text, not in its slot's place.
const COMPOSED: &str = r#"() => {
    const root = document.documentElement;
    try {
        const all = [...root.querySelectorAll("*")];
        if (!all.some((e) => e.shadowRoot)) return root.outerHTML;
        // A shadow tree with no slot, on a host with text of its own, shows in that text's place
        // (a relative date over the full one): adding it would say the same thing twice.
        // shortcut: one that shows other words is left out too; compare the texts if that matters.
        const adds = (h) => h.shadowRoot && (h.shadowRoot.querySelector("slot") || !h.textContent.trim());
        const out = document.implementation.createHTMLDocument("");
        const copy = out.importNode(root, true);
        const copies = copy.querySelectorAll("*");
        // A shadow tree's node as the page shows it. A slot's assigned nodes stay in their host.
        const shown = (n) => {
            if (n.nodeType !== Node.ELEMENT_NODE) return out.importNode(n);
            if (getComputedStyle(n).display === "none") return "";
            const e = out.importNode(n);
            if (n.localName !== "slot" || !n.assignedNodes().length) for (const k of n.childNodes) e.append(shown(k));
            if (adds(n)) for (const k of n.shadowRoot.childNodes) e.append(shown(k));
            return e;
        };
        // `display: contents` has no box for `checkVisibility` to see: what holds it says.
        const seen = (e) => {
            while (e && getComputedStyle(e).display === "contents") e = e.assignedSlot ?? e.parentElement ?? e.getRootNode().host;
            return !e || e.checkVisibility();
        };
        all.forEach((host, i) => {
            // A hidden host shows nothing.
            if (!adds(host) || !seen(host)) return;
            for (const k of host.shadowRoot.childNodes) copies[i].append(shown(k));
        });
        // A document without scripts escapes a noscript's markup: put it back as `outerHTML` has it.
        const raw = [];
        for (const n of copy.querySelectorAll("noscript")) {
            for (const t of n.childNodes) if (t.nodeType === Node.TEXT_NODE) t.data = `\0${raw.push(t.data) - 1}\0`;
        }
        return copy.outerHTML.replace(/\0(\d+)\0/g, (_, i) => raw[i]);
    } catch {
        // Too deep, or a form control named like a property: the page without its shadow trees.
        return root.outerHTML;
    }
}"#;

/// How long a page stands still before a picture is taken of it, and the most it waits for that.
const QUIET: Duration = Duration::from_millis(1200);
const SHOT_SETTLE: Duration = Duration::from_secs(12);
/// The quality of a JPEG picture: a page's text stays readable, at about half the PNG's size.
const JPEG_QUALITY: u32 = 80;
/// Readies a `full_page` picture, called as `(selector, SHOT_SIDE)` (ADR 0069). Its pane is the
/// selector's match, or else the one scroll container that holds a page whose document is no
/// taller than the window (a dashboard, a mail app): the only one over a quarter of the window,
/// and over half of it. With no pane, the document is scrolled through once, at most `side` far, for what loads
/// when seen. Gives the height the pane hides, whether to wait again, whether the page has panes
/// of which none was picked, and the pane's height.
const UNROLL_JS: &str = "async (selector, side) => { \
    for (const i of document.images) i.loading = 'eager'; \
    const root = document.scrollingElement ?? document.documentElement; \
    const scrolls = (e) => e !== root && e.scrollHeight - e.clientHeight > 1 \
        && /auto|scroll/.test(getComputedStyle(e).overflowY) \
        && e.checkVisibility({ visibilityProperty: true, opacityProperty: true }); \
    let pane, unpicked = false; \
    if (selector) { \
        const e = document.querySelector(selector); \
        if (e && scrolls(e)) pane = e; \
    } else if (root.scrollHeight - innerHeight <= 1) { \
        const share = (e) => { const r = e.getBoundingClientRect(); \
            return Math.max(0, Math.min(r.right, innerWidth) - Math.max(r.left, 0)) \
                * Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0)) \
                / (innerWidth * innerHeight) }; \
        const big = [...document.querySelectorAll('body, body *')] \
            .filter((e) => scrolls(e) && share(e) >= 0.25); \
        const panes = big.filter((e) => !big.some((o) => o !== e && o.contains(e))); \
        if (panes.length === 1 && share(panes[0]) > 0.5) pane = panes[0]; \
        else unpicked = panes.length > 0; \
    } \
    let moved = !!pane; \
    if (!pane) { \
        for (let y = innerHeight; y < Math.min(root.scrollHeight, side); y += innerHeight) { \
            scrollTo({ top: y, behavior: 'instant' }); moved = true; \
            await new Promise((r) => setTimeout(r, 100)); \
        } \
        scrollTo({ top: 0, behavior: 'instant' }); \
    } \
    globalThis.ssoxyPane = pane; \
    return [pane ? pane.scrollHeight - pane.clientHeight : 0, moved, unpicked, \
        pane?.clientHeight ?? 0]; \
}";

/// Hides what each of `selectors` matches, in the document and every open shadow tree, for a
/// picture (ADR 0105): at no opacity, which nothing inside can undo, so nothing moves. The sheet
/// covers what the page draws again before the picture, the inline style what a rule of the page
/// would put back. Gives the first selector the browser can't read, else `null`.
const HIDE_JS: &str = r#"(selectors) => {
    for (const s of selectors) {
        try { document.createDocumentFragment().querySelector(s); } catch { return s; }
    }
    const roots = [document];
    for (const root of roots)
        for (const e of root.querySelectorAll("*")) if (e.shadowRoot) roots.push(e.shadowRoot);
    for (const root of roots) {
        const sheet = new CSSStyleSheet();
        for (const s of selectors) sheet.insertRule(`${s} { transition: none !important; opacity: 0 !important }`);
        root.adoptedStyleSheets = [...root.adoptedStyleSheets, sheet];
        for (const e of root.querySelectorAll(selectors.join(","))) {
            e.style.setProperty("transition", "none", "important");
            e.style.setProperty("opacity", "0", "important");
        }
    }
    return null;
}"#;

/// How long a window gets to answer the disguise before it is resumed to be able to.
const WINDOW_ANSWERS: Duration = Duration::from_millis(300);
/// ssoxy's own browser quits after this long without a request; the next one starts it again,
/// on the same profile.
const IDLE: Duration = Duration::from_secs(300);
/// The least time between two page loads on one site: a person's pace, not a crawler's.
pub(crate) const PACE: Duration = Duration::from_millis(1500);
/// How long ssoxy's own browser has to quit when `ssoxy web` exits.
const CLOSE: Duration = Duration::from_secs(2);
/// The most screens a page scrolls before it is read.
pub const SCROLLS: u8 = 10;
/// How long a look at whether the extension can be reached holds.
const REACH_FOR: Duration = Duration::from_secs(5);
/// What ssoxy's own browser's throwaway profiles are called, in the system's temp folder.
const PROFILE_PREFIX: &str = "ssoxy-webtools-";
/// The file in a profile that its run keeps locked while it lives (see [`sweep`]).
const IN_USE: &str = "ssoxy-in-use";

/// The browser that loads the pages: the config's `method` picks it, and `render` makes the
/// `extension` method pick ssoxy's own (ADR 0068).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// ssoxy's own browser, without a window, on a throwaway profile.
    #[default]
    Own,
    /// The user's running browser, through the ssoxy extension.
    User,
}

/// The hosts whose pages may load with the user's session, in their browser or with their
/// cookies copied into ssoxy's browser: the catalog's sites and the config's `allow`.
/// Each is a host (`www.example.com`), a domain with its subdomains (`*.example.com`), or `*`
/// for every host.
#[derive(Clone, Debug, Default)]
pub struct Scope(Arc<Vec<String>>);

impl Scope {
    pub fn new(patterns: impl IntoIterator<Item = String>) -> Scope {
        Scope(Arc::new(
            patterns
                .into_iter()
                .map(|p| p.to_ascii_lowercase())
                .collect(),
        ))
    }

    pub fn allows(&self, host: &str) -> bool {
        self.0.iter().any(|p| matches(p, host))
    }

    pub fn patterns(&self) -> &[String] {
        &self.0
    }

    /// The site `url` is on, for a tab that may roam it and nothing else: the host's registrable
    /// domain and its subdomains, or the host alone for an address or a name without one.
    pub fn site(url: &Url) -> Scope {
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let domain = match url.host() {
            Some(url::Host::Domain(_)) => psl::domain_str(&host).filter(|d| d.contains('.')),
            _ => None,
        };
        Scope::new([domain.map_or(host.clone(), |d| format!("*.{d}"))])
    }
}

pub use ssoxy_core::allow::{check_allow, check_pattern, matches};

/// What [`Tab::guard`] stopped the tab's own page for.
#[derive(Clone)]
pub(crate) enum Stopped {
    /// It went to a host the tab doesn't stay on.
    Left(Url),
    /// It asked for an address of this machine or its network, for a host outside `allow`.
    Private(Url),
}

/// How to load a page and tell that it has its content.
#[derive(Clone, Debug, Default)]
pub struct Load {
    /// Under the extension, the user was just told that the call waits for them: a refusal also
    /// brings their browser to the front, where its popup opens by itself (ADR 0103).
    pub front: bool,
    /// A CSS selector that matches once the content is in. Without one, the page is read once
    /// its text stops growing.
    pub ready: Option<String>,
    /// Scroll down this many screens before reading, for pages that load more as you scroll.
    pub scroll: u8,
    /// A CSS selector for a `<link>` or `<a>` whose target is fetched, with the browser's own
    /// `fetch` and the page's cookies, for a file the browser would download rather than show (an
    /// OpenSearch description). In ssoxy's own browser it runs in ssoxy's world, not the page's.
    pub linked: Option<String>,
    /// Load the page in a browser, not in the quiet tier: the page needs its scripts to run, as the
    /// site's `render` says, or the quiet tier's answer lacked the content ([`crate::page::needs_scripts`]).
    /// Only ssoxy's own browser starts here: under the extension, the quiet client loads a page
    /// that needs no scripts, and one that does waits for the user's click ([`Browser::anonymous`]).
    pub render: bool,
    /// A URL path: once the page has loaded, the extension calls again, in the page, the latest
    /// request the page made to a path ending with it, on the page's own origin, and the body is
    /// [`Page::request`] (ADR 0048). The extension only; ssoxy's own browser does not.
    pub page_request: Option<String>,
    /// A URL path: the extension records, in the page, the answer the page's own script request
    /// (JSONP) to a path ending with it gets, on any host, and it is [`Page::request`] (ADR 0110).
    /// The extension only. A `Box<str>`, as [`Load::probe_request`] is.
    pub capture: Option<Box<str>>,
    /// Ask the extension for what the page does and holds, as structure only: its requests, the
    /// shape of its JSON data and the names of its cookies, which come back as [`Page::probe`]
    /// (ADR 0052). The extension only.
    pub probe: bool,
    /// With [`Load::probe`]: a URL path, whose request the page made is called again in the page
    /// and comes back as the shape of its answer, as [`Load::page_request`] is called (ADR 0052).
    /// A `Box<str>`, so that [`Load`] stays small: a debug test's stack is close to its limit
    /// (ADR 0069).
    pub probe_request: Option<Box<str>>,
    /// `fetch` answers a response that is no web page (JSON, XML, text) with its body, so the
    /// extension may ask the site for a redrawn one once more, with the user's cookies, for
    /// [`Page::body`] (ADR 0104). Set only for a page read for its text, by `fetch` or by
    /// `search_website` on a site with no definition: the second request can do something twice.
    pub body: bool,
    /// In the user's browser, leave the tab open when the page needs them (as `marks` tell): the
    /// page comes back with [`Page::held`] set, for [`Browse::front`] and [`Browse::peek`].
    pub hold: bool,
    /// The marks of pages that need the user. Their paths also end the wait for content.
    pub marks: Arc<Marks>,
    /// The page's host may not see the user's session (it is no catalog site and not in
    /// `allow`). In ssoxy's own browser it loads in a browser context of its own, with no
    /// cookies or storage, closed with the tab, and is never held. Under the extension it loads in
    /// the user's browser like any other page, and `scope` is its own site.
    pub isolated: bool,
    /// In ssoxy's own browser and quiet client, a host outside `scope` loads only from the public
    /// internet, redirects and frames included (ADR 0094).
    pub public_outside_scope: bool,
    /// Under the extension, a page the extension refuses (the user hasn't allowed its site) may
    /// load without any session in ssoxy's quiet client instead, when the page needs no scripts
    /// and nothing questions what comes back (ADR 0066), or else in [`Browser::sessionless`] (ADR
    /// 0094). Set for a page no action reads, of a site that needs neither the user's browser nor
    /// a sign-in.
    pub anonymous: bool,
    /// Under the extension, the user's browser can't be asked (it is closed, or the extension gave
    /// no answer): read with no session as [`Load::anonymous`] says, or fail (ADR 0106).
    pub no_extension: bool,
    /// Under the extension, ssoxy's quiet client may ask where this address goes, with no session,
    /// before it opens a tab there and when the extension closes its tab at an address it won't
    /// give. Not for a page of a site only the user's browser opens (ADR 0085), nor for an
    /// action's.
    pub lookup: bool,
    /// The address needs no look before a tab of the user's browser: a site's definition built
    /// it or read it off its results, or an earlier load of it was looked at. Any other is a
    /// caller's (ADR 0096).
    pub vetted: bool,
    /// Where the tab may go. A redirect or navigation anywhere else is stopped before it is sent,
    /// and its target loads as a page of its own.
    pub scope: Scope,
    /// Take a picture of the page once it has loaded, which comes back as [`Page::shot`] (ADR
    /// 0069). Only ssoxy's own browser takes one: it loads the page, never the quiet tier.
    pub shoot: Option<Box<Shoot>>,
    /// Give what a site's file marks `private` as the page has it.
    pub show_private: bool,
    /// The blocks to leave out of the page and of its picture, none with `show_private`
    /// (ADR 0105).
    pub private: Arc<crate::page::Private>,
    /// A search that named no engine: when a bot check rested the host while this load waited for
    /// its turn, load nothing and fail, so the call picks another engine (ADR 0109). Only a page's
    /// first load: a later one is the call's own retry.
    pub give_way: bool,
    /// For a page of a site that sets a `pace`: what the load waits for (ADR 0109).
    pub pace: Option<Box<Pace>>,
}

/// What a load of a paced page waits for: a turn at its host, over every ssoxy process that
/// shares `dir`, `gap` after the last one ended.
#[derive(Clone, Debug)]
pub struct Pace {
    pub dir: PathBuf,
    pub gap: Duration,
}

/// What a picture is of, and its size: [`Load::shoot`]. ssoxy's own browser lays the page out in a
/// window of `width` by `height` pixels, with a desktop's screen as it always shows ([`Tab::size`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shoot {
    /// A CSS selector: the picture is of its first match, and the page waits for one as
    /// [`Load::ready`] does. Without one it is of the window, or of the whole page.
    pub selector: Option<String>,
    /// The whole page from its top, as far as [`SHOT_SIDE`] allows, not the window's part of it.
    /// With a selector, its match, in a window grown by what it hides ([`UNROLL_JS`]).
    pub full_page: bool,
    pub format: ShotFormat,
    /// It goes to a file, not into an answer that an agent reads: an SVG then carries the web
    /// fonts its text uses, and may be larger ([`SVG_FILE`]).
    pub file: bool,
    pub width: u32,
    pub height: u32,
    /// The colour scheme the page is asked for. `None` leaves it as the browser has it.
    pub theme: Option<Theme>,
    /// Show the blocks a site's file marks `private`, which are blank otherwise.
    pub show_private: bool,
}

// The colour scheme a picture's page is asked for (ADR 0069): what its `prefers-color-scheme`
// rules and `matchMedia` answer, from before its first script. A page with no style for it looks
// as it always does. Not a doc comment: those go into the MCP tool's schema, token by token.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
}

impl Default for Shoot {
    /// The window of a picture of a page, which ADR 0019 measured at about 1,400 tokens.
    fn default() -> Shoot {
        Shoot {
            selector: None,
            full_page: false,
            format: ShotFormat::Png,
            file: false,
            width: 1280,
            height: 800,
            theme: None,
            show_private: false,
        }
    }
}

/// The most pixels a picture is wide or high: a model downsizes what is larger, and a page that is
/// miles long would be megabytes. A larger page or element is cut at its top left, and says so
/// ([`Picture::cut`]).
pub const SHOT_SIDE: u32 = 6000;

/// What `screenshot` hands back (ADR 0097).
// Not doc comments on the variants: those go into the MCP tool's schema, token by token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShotFormat {
    #[default]
    Png,
    Jpeg,
    // The `<svg>` element of the selector as a file of its own ([`SVG_JS`]).
    Svg,
}

/// The most bytes of an SVG that goes to a file.
pub const SVG_FILE: usize = 2 * 1024 * 1024;
/// The most bytes of an SVG in an answer an agent reads, as much of its context as a list of an
/// API tool takes ([`crate::api::map::RESULT_BYTES`]).
pub const SVG_ANSWER: usize = crate::api::map::RESULT_BYTES;
/// The most elements of an `<svg>` whose styles are copied.
const SVG_ELEMENTS: usize = 20_000;
/// The `<svg>` of a selector as a standalone SVG, called as `(selector, SVG_ELEMENTS, bytes)`.
const SVG_JS: &str = include_str!("svg.js");

/// Something that loads pages. [`Browser`] in use; a fake in tests.
pub trait Browse: Send + Sync + 'static {
    /// The browser every page loads in.
    fn via(&self) -> Via;
    /// Loads `url` as `load` says. A tab that isn't isolated never takes the session to a host
    /// outside `load.scope`: a redirect or navigation there is stopped before it goes out, and
    /// its target loads isolated instead.
    fn open(&self, url: &Url, load: Load) -> impl Future<Output = Result<Page>> + Send;
    /// Why the user's browser can't be reached through the extension, if it can't: closed, or
    /// the extension missing, with what ssoxy can see of it ([`ssoxy_extension::sees`]). Asks
    /// nothing of the user. Never for ssoxy's own browser, which starts with the first page.
    fn unreachable(&self) -> impl Future<Output = Option<String>> + Send;
    /// Whether [`Browse::unreachable`] may be only a browser that isn't running
    /// ([`ssoxy_extension::not_running`]).
    fn closed(&self) -> impl Future<Output = bool> + Send {
        async { false }
    }
    /// The name of the browser that loads the pages, when ssoxy knows it: its own, or the user's
    /// that the extension answers in.
    fn browser(&self) -> impl Future<Output = Option<String>> + Send;
    /// Adds `cookies`, the user's session on `host`, to ssoxy's own browser. Cookies that don't
    /// belong to `host` are left out.
    fn seed(&self, host: &str, cookies: Vec<Cookie>) -> impl Future<Output = Result<()>> + Send;
    /// Deletes the cookies ssoxy's own browser would send to `host`, the ones [`Browse::seed`]
    /// copied in and those its pages set since. When they can't be, its whole profile goes; an
    /// error only when that fails too.
    fn forget(&self, host: &str) -> impl Future<Output = Result<()>> + Send;
    /// Brings the held tab `tab` to the front of the user's browser, for them to answer.
    /// [`Gone`] when the tab is no longer there.
    fn front(&self, tab: u64) -> impl Future<Output = Result<()>> + Send;
    /// Looks at the held tab `tab` again, as [`Peek`] says, without reloading it. [`Gone`] when
    /// the tab is no longer there.
    fn peek(&self, tab: u64, how: Peek) -> impl Future<Output = Result<Page>> + Send;
    /// Closes the held tab `tab`, in the background.
    fn release(&self, tab: u64);
}

/// What to read of a held tab.
pub enum Peek {
    /// Whether it still needs the user: its address, title and status, and the HTML markers of
    /// these marks it holds in place of its HTML.
    Check(Arc<Marks>),
    /// The page at the URL, once it has its content as the [`Load`] says. A tab that is
    /// elsewhere (a sign-in that ended on the home page) goes there first.
    Read(Url, Box<Load>),
    /// The page as it is now, wherever it is: no waiting, scrolling or going back.
    Snapshot,
}

/// The held tab is no longer there: the user closed it, or the browser went away.
#[derive(Debug)]
pub struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the tab is gone")
    }
}

impl std::error::Error for Gone {}

/// A tab with the session was about to leave its hosts for `to`, by a redirect or a
/// navigation: stopped before the request went out. `to` loads isolated. Under the extension
/// [`Browse::open`] passes it on, for [`Web`](crate::tools::Web) to load `to` as a page of its own.
/// A tab whose address the extension hides ends in [`hidden_hop`] instead.
#[derive(Debug)]
pub(crate) struct Escaped {
    pub(crate) to: Url,
}

impl std::fmt::Display for Escaped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the page went on to {}, outside the hosts that load with the user's session",
            crate::page::short(self.to.as_str())
        )
    }
}

impl std::error::Error for Escaped {}

/// Whether a tab with the session at `url` has left `scope`. Only web pages count: an error
/// page or `about:blank` sends nothing.
fn outside(scope: &Scope, url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && !scope.allows(url.host_str().unwrap_or_default())
}

pub struct Browser {
    kind: BrowserKind,
    via: Via,
    /// `--lang` for ssoxy's own browser; the browser's own default without.
    lang: Option<String>,
    /// ssoxy's own browser, once started, and what it tells sites it is ([`disguise`]). Held
    /// while it starts, and while its profile goes.
    own: tokio::sync::Mutex<Option<(Arc<Mux>, Arc<Value>)>>,
    /// Set once ssoxy's own browser said a policy disallows remote debugging, which can reach a
    /// new profile seconds after the browser started, past the policy check: every start after
    /// it fails at once, with that reason.
    blocked: AtomicBool,
    /// Set by [`Browser::shutdown`]: a call still running, which nothing cancels, starts no
    /// browser on a new profile that nothing would delete.
    closed: AtomicBool,
    /// The throwaway profile it runs on: made at its first start, deleted at
    /// [`Browser::shutdown`]. It keeps the cookies copied into it across idle restarts.
    profile: Mutex<Option<Profile>>,
    /// The session cookies it had when it last quit, which its profile doesn't keep: set again
    /// when it starts.
    kept: Mutex<Vec<Cookie>>,
    /// Tabs open now. An action's tab holds a permit too, so the idle close waits for it.
    pub(crate) tabs: Arc<Semaphore>,
    /// When each site's last page load, or an action's last click, started.
    pub(crate) paced: Arc<Mutex<HashMap<String, Instant>>>,
    last_use: Mutex<Instant>,
    /// Tabs left open in the user's browser for them to answer, by id.
    held: Mutex<HashMap<u64, Held>>,
    next_held: AtomicU64,
    /// The last look at the extension, and when.
    reach: Mutex<Option<(Instant, Reach)>>,
    /// The extension's act host, which runs actions in the user's browser: set with the
    /// extension method.
    pub(crate) act_host: std::sync::OnceLock<Arc<dyn crate::act::extension::ActHost>>,
    /// The quiet tier ([`Browser::enable_quiet`]). Under [`Via::User`] it is read only by
    /// [`Browser::anonymous`], which loads with no session (ADR 0066).
    quiet: std::sync::OnceLock<crate::quiet::Quiet>,
    /// The unpacked extensions the user listed, for ssoxy's own browser to load at each start
    /// ([`Browser::use_extensions`]).
    extensions: std::sync::OnceLock<Vec<ExtensionFolder>>,
    /// Set on [`Browser::sessionless`]: it then runs behind `guard`, which lets it reach public
    /// addresses, and these hosts (a test's).
    public_only: std::sync::OnceLock<Vec<String>>,
    /// The proxy that keeps a `public_only` browser off private addresses, started with it.
    guard: tokio::sync::OnceCell<crate::guard::Guard>,
    /// Under [`Via::User`], ssoxy's own browser for a page that needs its scripts and no session
    /// (ADR 0094).
    sessionless: std::sync::OnceLock<Arc<Browser>>,
}

/// A name no site has: ssoxy's browser asking the guard for it shows that it uses the guard.
const CANARY: &str = "ssoxy-guard.invalid";

/// What a look at the extension found.
#[derive(Clone)]
struct Reach {
    /// Why it can't be reached, with what ssoxy can see of it; `None` when it can.
    why: Option<String>,
    /// Whether `why` may be only a browser that isn't running.
    closed: bool,
    /// The browser it answers in, when that is known.
    browser: Option<String>,
}

/// The throwaway profile of ssoxy's own browser, with its [`IN_USE`] file, locked while this
/// run lives.
struct Profile {
    dir: tempfile::TempDir,
    lock: std::fs::File,
}

impl Profile {
    fn new() -> Result<Profile> {
        // A fresh private folder (0700 on Unix), not a name another user could guess and
        // create first.
        let dir = tempfile::Builder::new()
            .prefix(PROFILE_PREFIX)
            .tempdir()
            .context("creating a profile for ssoxy's browser")?;
        // Locked before it takes its name, so a sweep never finds it unlocked.
        let marking = "marking the profile of ssoxy's browser in use";
        let new = dir.path().join(format!("{IN_USE}.new"));
        let lock = std::fs::File::create(&new).context(marking)?;
        lock.try_lock().context(marking)?;
        std::fs::rename(&new, dir.path().join(IN_USE)).context(marking)?;
        Ok(Profile { dir, lock })
    }
}

/// Deletes the profiles in `tmp` that runs left behind when they ended without
/// [`Browser::shutdown`] (a kill, a crash, a power cut), with the user's cookies copied into
/// them: those whose [`IN_USE`] file no process holds locked. The system lets go of a lock when
/// its process ends, however it ends, so a live run's profile always stays. A profile with no
/// such file is one being made, before any cookie went in.
pub fn sweep(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_string_lossy()
            .starts_with(PROFILE_PREFIX);
        // Not a link to a folder elsewhere.
        if !ours || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.path();
        let Ok(lock) = std::fs::File::open(dir.join(IN_USE)) else {
            continue;
        };
        if lock.try_lock().is_ok() && clear(&dir).is_ok() {
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Deletes everything in the profile `dir` but its [`IN_USE`] file, which goes last: a profile
/// that could not be cleared keeps it, for a later [`sweep`] to try again.
fn clear(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == IN_USE {
            continue;
        }
        match entry.file_type()?.is_dir() {
            true => std::fs::remove_dir_all(entry.path())?,
            false => std::fs::remove_file(entry.path())?,
        }
    }
    Ok(())
}

/// A tab the extension keeps open in the user's browser, for the page `url`.
#[derive(Clone)]
pub(crate) struct Held {
    pub(crate) tab: i64,
    pub(crate) url: Url,
    /// The action's run the tab belongs to, when it is one the extension held for the user to
    /// answer (`Acts::hold`): [`Acts::unhold`] hands it over, [`Acts::forget_hold`] leaves it to
    /// the run.
    pub(crate) run: Option<u64>,
}

impl Browser {
    pub fn new(kind: BrowserKind, lang: Option<String>, via: Via) -> Arc<Browser> {
        if via == Via::Own {
            sweep(&std::env::temp_dir());
        }
        let b = Arc::new(Browser {
            kind,
            via,
            lang,
            own: Default::default(),
            blocked: Default::default(),
            closed: Default::default(),
            profile: Default::default(),
            kept: Default::default(),
            tabs: Arc::new(Semaphore::new(TABS)),
            paced: Default::default(),
            last_use: Mutex::new(Instant::now()),
            held: Default::default(),
            next_held: AtomicU64::new(0),
            act_host: Default::default(),
            reach: Default::default(),
            quiet: Default::default(),
            extensions: Default::default(),
            public_only: Default::default(),
            guard: Default::default(),
            sessionless: Default::default(),
        });
        tokio::spawn(close_when_idle(Arc::downgrade(&b)));
        b
    }

    /// Has ssoxy's own browser load these unpacked extensions whenever it starts: the config's
    /// `web.extensions` (ADR 0078). Under [`Via::User`] it does nothing, since the user's own
    /// browser keeps the extensions it has and ssoxy loads none into it.
    pub fn use_extensions(&self, folders: Vec<ExtensionFolder>) {
        if self.via == Via::Own {
            let _ = self.extensions.set(folders);
        }
    }

    /// What [`Browser::use_extensions`] was given, for the tests that build a browser through the
    /// CLI.
    #[cfg(test)]
    pub(crate) fn listed_extensions(&self) -> Option<&[ExtensionFolder]> {
        self.extensions.get().map(Vec::as_slice)
    }

    /// Puts the quiet tier in front of ssoxy's own browser (ADR 0058), sending the Chrome nearest
    /// the installed one. Under the extension it is for the pages the extension refuses, which
    /// load with no session (ADR 0066); the user's own browser loads every other.
    pub fn enable_quiet(&self) -> Result<()> {
        // TODO: a proxy set by a PAC file or WPAD (Windows' "Use setup script" and "Automatically
        // detect settings", macOS' "Auto Proxy Configuration") or by GNOME's `org.gnome.system.proxy`
        // isn't detected, and the quiet client then fails with a message that names `web.quiet`.
        // Look for the settings those write (the registry's `AutoConfigURL`, `scutil --proxy`'s
        // `ProxyAutoConfigURLString`, `gsettings get org.gnome.system.proxy mode`) once someone hits it.
        // A proxy is the browser's to use: the quiet client has none, and a site only the proxy
        // reaches would fail it. One line, once; the browser loads the pages.
        if ssoxy_core::proxy_in_use() {
            // Under the extension the click is the way, and a line on every start of a machine
            // that has a proxy would only be noise.
            if self.via == Via::Own {
                ssoxy_core::eprintln!(
                    "ssoxy web: a proxy is set on this machine, which ssoxy's quiet fetch doesn't use, \
                     so pages load in ssoxy's own browser. Set `web.quiet` to false in the config to \
                     stop this line"
                );
            }
            return Ok(());
        }
        let quiet = crate::quiet::Quiet::new(self.kind, self.lang.as_deref())?;
        let _ = self.quiet.set(quiet);
        Ok(())
    }

    /// The quiet tier, when it is on: only for ssoxy's own browser, with its session.
    fn quiet(&self) -> Option<&crate::quiet::Quiet> {
        self.quiet.get().filter(|_| self.via == Via::Own)
    }

    /// The quiet tier as the extension's path may use it, when it is on: it loads a page with no
    /// session and nothing else ([`crate::quiet::Anonymous`], ADR 0066).
    fn anonymous_quiet(&self) -> Option<crate::quiet::Anonymous<'_>> {
        let quiet = self.quiet.get().filter(|_| self.via == Via::User);
        quiet.map(crate::quiet::Quiet::anonymous)
    }

    /// The Chrome major version the quiet tier sends, when it is on.
    pub fn quiet_version(&self) -> Option<u32> {
        self.quiet.get().map(crate::quiet::Quiet::major)
    }

    /// Ends the run: the tabs held for the user close, ssoxy's own browser quits, and its
    /// profile goes. The user's browser stays.
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let held: Vec<Held> = lock(&self.held).drain().map(|(_, h)| h).collect();
        for h in held {
            close_held(h).await;
        }
        if let Some(own) = self.sessionless.get() {
            own.closed.store(true, Ordering::Relaxed);
            own.drop_profile().await;
        }
        self.drop_profile().await;
    }

    /// Quits ssoxy's own browser and deletes its profile, with every cookie in it; the next page
    /// starts it on a new one. Whether the profile went: one that could not be cleared keeps its
    /// [`IN_USE`] file, unlocked, for a later run's [`sweep`].
    async fn drop_profile(&self) -> bool {
        // Held throughout, so the browser doesn't start again on the folder being cleared.
        let mut own = self.own.lock().await;
        if let Some((m, _)) = own.take() {
            m.close(CLOSE).await;
            self.retire(&m);
        }
        // The session cookies kept from an idle quit go with the profile.
        lock(&self.kept).clear();
        let Some(Profile { dir, lock }) = lock(&self.profile).take() else {
            return true;
        };
        let dir = dir.keep();
        // The browser may take a moment to let go of its files.
        let mut cleared = false;
        for _ in 0..20 {
            cleared = clear(&dir).is_ok();
            if cleared {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(lock);
        if cleared {
            let _ = std::fs::remove_dir_all(&dir);
        }
        cleared
    }

    /// Deletes `host`'s cookies from ssoxy's running browser `mux`, and checks that none is left.
    async fn expire(mux: &Mux, host: &str) -> Result<()> {
        let applying = async || -> Result<Vec<Value>> {
            let got = mux
                .call("Storage.getCookies", json!({}), None, COMMAND)
                .await?;
            Ok((got["cookies"].as_array().into_iter().flatten())
                .filter_map(|c| {
                    let expired = Cookie {
                        value: String::new(),
                        expires: Some(1),
                        ..stored(c)
                    };
                    let mut p = cookie_param(&expired, host)?;
                    // A partitioned (CHIPS) cookie is only reached through its partition.
                    if let Some(key) = c.get("partitionKey") {
                        p["partitionKey"] = key.clone();
                    }
                    Some(p)
                })
                .collect())
        };
        // Each one set again, already expired, which deletes it.
        let gone = applying().await?;
        if gone.is_empty() {
            return Ok(());
        }
        mux.call(
            "Storage.setCookies",
            json!({ "cookies": gone }),
            None,
            COMMAND,
        )
        .await?;
        let left = applying().await?.len();
        if left > 0 {
            bail!("{left} of its cookies were still there");
        }
        Ok(())
    }

    /// The folder of ssoxy's own browser's profile, once it started.
    pub fn profile_dir(&self) -> Option<PathBuf> {
        lock(&self.profile)
            .as_ref()
            .map(|p| p.dir.path().to_owned())
    }

    /// What the extension's hosts say: whether one is listening, and why not if none is. Looked
    /// at off the async threads (it touches the file system) and kept for [`REACH_FOR`].
    async fn reach(&self) -> Reach {
        if let Some((at, r)) = lock(&self.reach).clone()
            && at.elapsed() < REACH_FOR
        {
            return r;
        }
        let r = tokio::task::spawn_blocking(look)
            .await
            .unwrap_or_else(|_| Reach {
                why: Some("ssoxy could not look for the extension".into()),
                closed: false,
                browser: None,
            });
        *lock(&self.reach) = Some((Instant::now(), r.clone()));
        r
    }

    /// ssoxy's own browser and its [`disguise`]: started on the first request, and again after
    /// it quit. One it can't disguise is no browser: it quits, and the error says why.
    pub(crate) async fn own(&self) -> Result<(Arc<Mux>, Arc<Value>)> {
        // Under the extension the user's browser loads every page and nothing else does (ADR 0030).
        if self.via != Via::Own {
            bail!("ssoxy's own browser never starts when the extension loads the pages");
        }
        let mut own = self.own.lock().await;
        if self.closed.load(Ordering::Relaxed) {
            bail!("ssoxy web is stopping");
        }
        if let Some(m) = own.as_ref().filter(|(m, _)| !m.is_closed()) {
            return Ok(m.clone());
        }
        // Its connection ended, but the process may still run on the profile, and a second
        // browser there would exit with "profile in use": kill it first.
        if let Some((m, _)) = own.take() {
            self.retire(&m);
        }
        if self.blocked.load(Ordering::Relaxed) {
            return Err(cdp::policy_blocked(self.kind));
        }
        let kind = self.kind;
        static PASSED: AtomicBool = AtomicBool::new(false);
        tokio::task::spawn_blocking(move || {
            check_policies_once(&PASSED, || cdp::check_policies(kind))
        })
        .await
        .context("policy check panicked")??;
        let dir = {
            let mut profile = lock(&self.profile);
            if profile.is_none() {
                *profile = Some(Profile::new()?);
            }
            profile
                .as_ref()
                .map(|p| p.dir.path().to_owned())
                .unwrap_or_default()
        };
        let m = Arc::new(self.launch(&dir).await.map_err(|e| self.verdict(e))?);
        let d = Arc::new(disguise(&m).await.map_err(|e| self.verdict(e))?);
        disguise_windows(&m, d.clone())
            .await
            .map_err(|e| self.verdict(e))?;
        if let Some(guard) = self.guard.get()
            && let Err(e) = prove(&m, &d, guard).await
        {
            // Dropping it wouldn't end it: `disguise_windows` holds it too.
            m.kill();
            return Err(e);
        }
        // Taken out first: a batch the browser refuses is dropped, not tried at every start.
        let kept = std::mem::take(&mut *lock(&self.kept));
        let kept: Vec<Value> = (kept.iter())
            .filter_map(|c| cookie_param(c, c.domain.trim_start_matches('.')))
            .collect();
        if !kept.is_empty() {
            let params = json!({ "cookies": kept });
            (m.call("Storage.setCookies", params, None, COMMAND))
                .await
                .map_err(|e| self.verdict(e))?;
        }
        *own = Some((m.clone(), d.clone()));
        Ok((m, d))
    }

    /// Starts ssoxy's own browser on the profile `dir`, without a window, and checks that it
    /// answers. Every flag it starts with is here.
    async fn launch(&self, dir: &Path) -> Result<Mux> {
        let name = self.kind.name();
        let exe = cdp::executable(self.kind)?;
        let lang = self.lang.as_ref().map(|l| format!("--lang={l}"));
        // No `navigator.webdriver`, which the pipe turns on, and a desktop's screen less a
        // taskbar rather than headless mode's 800x600 (ADR 0026). No `--restore-last-session`:
        // tabs open at a crash would come back undisguised and unpaced ([`Browser::close_own`]
        // keeps the session cookies instead).
        let mut flags = vec![
            "--headless",
            "--disable-blink-features=AutomationControlled",
            "--screen-info={1920x1080 workAreaBottom=40}", // [`SCREEN`]
            "--window-size=1920,1040",
        ];
        flags.extend(lang.as_deref());
        let guarded = match self.public_only.get() {
            Some(reachable) => {
                let start = || crate::guard::Guard::start(reachable.clone());
                Some(self.guard.get_or_try_init(start).await?.flags())
            }
            None => None,
        };
        flags.extend(guarded.iter().flatten().map(String::as_str));
        // The user's extensions (ADR 0078): the browser gets the flag that lets ssoxy load them
        // only when there is one to load.
        let listed = self.extensions.get().map_or(&[][..], Vec::as_slice);
        let (folders, mut notes) = crate::extensions::vet(listed);
        if !folders.is_empty() {
            flags.push(crate::extensions::FLAG);
        }
        let mux = Mux::launch(&exe, dir, &flags)?;
        let Err(e) = mux
            .call("Browser.getVersion", json!({}), None, cdp::ANSWER)
            .await
        else {
            // Headless Chrome saves a download to the user's Downloads folder, and a page an
            // agent picked must leave no file there.
            let deny = json!({ "behavior": "deny" });
            mux.call("Browser.setDownloadBehavior", deny, None, COMMAND)
                .await?;
            // Before the first page, so that no page loads without what the browser accepted.
            notes.extend(crate::extensions::load(&mux, &folders, name).await);
            notes.into_iter().for_each(crate::tools::note);
            return Ok(mux);
        };
        if e.downcast_ref::<cdp::Stop>() != Some(&cdp::Stop::Closed) {
            return Err(e);
        }
        // It quit at once: say why, by its exit code.
        let mut code = None;
        for _ in 0..20 {
            code = mux.exit_code();
            if code.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(anyhow!(exited_at_once(name, code, dir)))
    }

    /// Ends ssoxy's own browser `m`, taken out of [`Browser::own`]'s slot: whatever is left of
    /// its process is killed and reaped, so it holds no profile, and a policy it reported is
    /// remembered.
    fn retire(&self, m: &Mux) {
        m.kill();
        if m.is_blocked() {
            self.blocked.store(true, Ordering::Relaxed);
        }
    }

    /// `e`, a failure of ssoxy's own browser, as the policy's error when the browser said a
    /// policy disallows remote debugging: remembered, so no start tries again.
    fn verdict(&self, e: anyhow::Error) -> anyhow::Error {
        if e.downcast_ref::<cdp::Stop>() != Some(&cdp::Stop::PolicyBlocked) {
            return e;
        }
        self.blocked.store(true, Ordering::Relaxed);
        cdp::policy_blocked(self.kind)
    }

    /// Waits until `host` has had [`PACE`] since its last page load, and books the next one.
    async fn pace(&self, host: &str) {
        pace(&self.paced, host, PACE).await;
    }

    /// Quits ssoxy's own browser, keeping its session cookies for its next start; the user's
    /// is theirs and stays as it is.
    async fn close_own(&self, within: Duration) {
        let mut own = self.own.lock().await;
        if let Some((m, _)) = own.take() {
            // If it doesn't answer, its session cookies go with it.
            if let Ok(got) = m.call("Storage.getCookies", json!({}), None, COMMAND).await {
                *lock(&self.kept) = (got["cookies"].as_array().into_iter().flatten())
                    .filter(|c| c["session"] == true && c.get("partitionKey").is_none())
                    .map(stored)
                    .collect();
            }
            m.close(within).await;
            self.retire(&m);
        }
    }

    /// Keeps `tab` for the user, as [`Page::held`].
    pub(crate) fn keep_held(&self, tab: Held) -> u64 {
        let id = self.next_held.fetch_add(1, Ordering::Relaxed) + 1;
        lock(&self.held).insert(id, tab);
        id
    }

    /// Forgets the held tab `id` without closing it, for whoever took it over.
    pub(crate) fn unkeep(&self, id: u64) -> Option<Held> {
        lock(&self.held).remove(&id)
    }

    fn held(&self, id: u64) -> Result<Held> {
        lock(&self.held)
            .get(&id)
            .cloned()
            .context("ssoxy no longer holds that tab")
    }

    /// A tab's slot for `load` of a page of `host`, with the host's turn when it is paced. Neither
    /// is waited for while the other is held: a process with no free tab holds up no other
    /// process, and a load waiting for its turn takes no tab.
    async fn slot(&self, host: &str, load: &Load) -> Result<Slot> {
        // Set once this load waits behind a bot check that reached the user: when it stops.
        let mut behind = None;
        loop {
            let tab = Arc::clone(&self.tabs).acquire_owned().await?;
            let Some(pace) = &load.pace else {
                return Ok(Slot {
                    turn: None,
                    _tab: tab,
                });
            };
            // One bot check of a host waits for the user at a time (ADR 0111).
            if crate::pace::asking(&pace.dir, host) {
                drop(tab);
                // Until it reaches the user it may pass by itself: nothing to give up on yet.
                if crate::pace::resting(&pace.dir, host).is_some() {
                    if load.give_way {
                        return Err(crate::pace::Rested.into());
                    }
                    let (until, told, _) = behind.get_or_insert_with(|| {
                        let full = tokio::time::Instant::now() + ANSWER_WITHIN;
                        let until = answer_by().map_or(full, |at| full.min(at));
                        (
                            until,
                            None::<tokio::time::Instant>,
                            Pending::new(Code::NeedsUser),
                        )
                    });
                    if tokio::time::Instant::now() >= *until {
                        return Err(check_waits(host).into());
                    }
                    // Said as any wait for the user is: a call that can be a task becomes one
                    // by it (ADR 0108), and its host doesn't give it up.
                    if told.is_none_or(|at| at.elapsed() >= TICK) {
                        *told = Some(tokio::time::Instant::now());
                        let what = format!("Waiting for the user to answer a bot check on {host}");
                        let _ = PROGRESS.try_with(|p| p(&what));
                    }
                }
                tokio::time::sleep(crate::pace::LOOK).await;
                continue;
            }
            // What this waited behind got no answer: no second tab for it.
            if behind.is_some() && crate::pace::unanswered(&pace.dir, host) {
                return Err(check_waits(host).into());
            }
            match crate::pace::turn(&pace.dir, host, pace.gap) {
                Ok(turn) => {
                    // The check may have come while this waited.
                    if load.give_way && crate::pace::resting(&pace.dir, host).is_some() {
                        if let Some(turn) = &turn {
                            turn.unused();
                        }
                        return Err(crate::pace::Rested.into());
                    }
                    return Ok(Slot { turn, _tab: tab });
                }
                Err(wait) => {
                    drop(tab);
                    tokio::time::sleep(wait).await;
                }
            }
        }
    }

    /// [`Browse::open`] once: an [`Escaped`] error when the page left the session's hosts.
    async fn open_once(&self, url: &Url, load: &Load) -> Result<Page> {
        let host = url.host_str().unwrap_or_default();
        self.pace(host).await;
        // Held by the extension's read too: it loads its tab to the end even when this load is no
        // longer waited for, and the slot and the turn stay taken until then.
        let tab = Arc::new(self.slot(host, load).await?);
        *lock(&self.last_use) = Instant::now();
        let page = match self.via {
            // Nothing to ask the extension: a page with no session, or nothing (ADR 0106).
            Via::User if load.no_extension => {
                Box::pin(self.anonymous(url, load)).await.map_err(|why| {
                    let f =
                        Failure::new(Code::ExtensionNotConnected, "the extension can't be asked");
                    match why {
                        Some(why) => Unread(f, why).into(),
                        None => f.into(),
                    }
                })
            }
            Via::User => match self.through_extension(url, load, &tab).await {
                // The user hasn't allowed the site in the extension: a page that needs no session
                // may load without one (ADR 0066, 0094). The user's browser stays the one for the
                // rest.
                Err(e) if refusal(&e).is_some() => {
                    match Box::pin(self.anonymous(url, load)).await {
                        Ok(page) => Ok(page),
                        Err(why) => {
                            // The first look was not listed in the popup: the site is one the user
                            // is asked about now, so one more look lists it.
                            if load.anonymous {
                                let args = read_args(load, json!({ "prompt": false }));
                                let _ = extension(url, args, Arc::clone(&tab)).await;
                            }
                            Err(not_allowed(url, e, why))
                        }
                    }
                }
                got => got.map_err(|e| not_allowed(url, e, None)),
            },
            Via::Own => {
                // A page whose content is in the response needs no browser. One that the tools
                // found short of it loads again with `render` (ADR 0058).
                let quiet = self.quiet().filter(|_| quiet_fits(load));
                if let Some(quiet) = quiet {
                    let got = quiet.fetch(url, load, &self.paced).await;
                    *lock(&self.last_use) = Instant::now();
                    return got;
                }
                self.in_own(url, load).await
            }
        };
        tab.done(&page);
        *lock(&self.last_use) = Instant::now();
        page
    }

    /// Loads `url` in a tab of ssoxy's own browser, which `load.isolated` gives a context of its
    /// own, without cookies.
    async fn in_own(&self, url: &Url, load: &Load) -> Result<Page> {
        let (mux, disguise) = self.own().await?;
        let page = match Tab::open(mux.clone(), load.isolated, Some(disguise)).await {
            Ok(tab) => {
                let page = tab.load_and_shoot(url, load).await;
                tab.close().await;
                page
            }
            Err(e) => Err(e),
        };
        // A browser that said a policy disallows remote debugging is why its page failed,
        // whatever its last probe was answered just before: the watcher of its stderr sets
        // `blocked` before it ends the connection.
        page.map_err(|e| {
            self.verdict(match mux.is_blocked() {
                true => cdp::Stop::PolicyBlocked.into(),
                false => e,
            })
        })
    }

    /// ssoxy's own browser for pages read with no session, kept off private addresses.
    fn sessionless(&self) -> &Arc<Browser> {
        self.sessionless.get_or_init(|| {
            let own = Browser::new(self.kind, self.lang.clone(), Via::Own);
            let _ = own.public_only.set(Vec::new());
            own
        })
    }

    /// Where `url` goes with no session, as the quiet client finds it, when `load` may ask
    /// (ADR 0066, amended), with `within` for the answer.
    async fn landing(&self, url: &Url, load: &Load, within: Duration) -> Option<Landing> {
        let quiet = self.anonymous_quiet().filter(|_| load.lookup)?;
        let walled = &load.marks.user_only;
        quiet
            .landing(url, &load.scope, walled, &self.paced, within)
            .await
            .ok()
    }

    /// Where a tab the extension closed at no address went: what the look before it found
    /// (`looked`), or one made now, with a page's whole time, as nothing else can tell.
    async fn hidden_landing(
        &self,
        url: &Url,
        load: &Load,
        looked: Option<Landing>,
    ) -> Option<Landing> {
        if looked.is_some() {
            return looked;
        }
        // The browser has just loaded the host's page, so this request is paced too.
        self.pace(url.host_str().unwrap_or_default()).await;
        self.landing(url, load, crate::quiet::TOTAL).await
    }

    /// The PDF at `url`, fetched by ssoxy with no session for the extension's path, where a tab
    /// would download it (ADR 0096, 0098).
    async fn pdf(&self, url: &Url, load: &Load) -> Result<Page> {
        let client = self.anonymous_quiet().ok_or_else(|| a_pdf(url))?;
        client.fetch(url, load, &self.paced).await
    }

    /// The page at `url` with no session, for a site the extension refused (ADR 0066, 0094): from
    /// the quiet client, or from [`Browser::sessionless`] when the page needs its scripts.
    /// `Err(None)` when `load` may not go without the session, else why what came back is no
    /// answer ([`questioned`]), which stays the user's to allow in the extension.
    async fn anonymous(&self, url: &Url, load: &Load) -> Result<Page, Option<String>> {
        if !load.anonymous || load.probe || load.probe_request.is_some() || load.shoot.is_some() {
            return Err(None);
        }
        let why = |why: &str| Some(why.to_owned());
        let private = || why("it is on this machine or your network");
        let Some(client) = self.anonymous_quiet() else {
            return Err(why(
                "reading without your session is off (`web.quiet`, or a proxy)",
            ));
        };
        if quiet_fits(load) {
            let page = client.fetch(url, load, &self.paced).await.map_err(|e| {
                match format!("{e:#}").contains("on this machine or its network") {
                    true => private(),
                    false => why("the connection failed"),
                }
            })?;
            let marked = load.marks.check(&page, false);
            if !crate::page::needs_scripts(&page, &Ok(false), &marked) {
                return answered(page, &load.marks);
            }
        }
        if url.scheme() != "https" {
            return Err(why(
                "it needs a browser, which reads only https pages without your session",
            ));
        }
        let own = self.sessionless();
        let hosts = own.public_only.get().map_or(&[][..], Vec::as_slice);
        if crate::quiet::reach(url, hosts).is_err() {
            return Err(private());
        }
        let load = Load {
            isolated: true,
            hold: false,
            ..load.clone()
        };
        let _tab = own.tabs.acquire().await.map_err(|_| None)?;
        *lock(&own.last_use) = Instant::now();
        let got = own.in_own(url, &load).await;
        *lock(&own.last_use) = Instant::now();
        let page = got.map_err(|e| {
            // Chrome's name for it, not the message, which may hold the address asked.
            let e = format!("{e:#}");
            let code = e.split_whitespace().find(|w| w.starts_with("net::ERR_"));
            Some(match code {
                Some(code) => format!("ssoxy's own browser couldn't load it ({code})"),
                None => "ssoxy's own browser couldn't load it".to_owned(),
            })
        })?;
        answered(page, &load.marks)
    }

    /// Loads `url` through the ssoxy extension, in a background tab of the user's browser that
    /// it keeps only for a page at one of the marks' stop paths.
    async fn through_extension(&self, url: &Url, load: &Load, tab: &Arc<Slot>) -> Result<Page> {
        let mut extra = json!({ "keep": load.hold });
        if load.anonymous {
            // A page that may load with no session is tried first, and nobody waits for the
            // click on it: the popup opens when the call has to wait (ADR 0066), and doesn't list
            // a site read that way (ADR 0094; an older extension lists it).
            extra["prompt"] = json!(false);
            extra["listed"] = json!(false);
        }
        if load.front {
            extra["front"] = json!(true);
        }
        let extra = &extra;
        // A tab on a file puts it in the user's downloads, so where a caller's address leads is
        // asked first, with no session (ADR 0096).
        let looked = match load.vetted {
            true => None,
            false => {
                let seen = self.landing(url, load, crate::quiet::LOOK).await;
                if seen == Some(Landing::Pdf) {
                    return self.pdf(url, load).await;
                }
                let asked = load.lookup && self.quiet_version().is_some();
                if let Some(f) = a_file(url, seen.as_ref(), asked) {
                    return Err(f.into());
                }
                seen
            }
        };
        let v = extension(url, read_args(load, extra.clone()), Arc::clone(tab)).await?;
        // The extension closed the tab at an address it wouldn't give: a request with no session
        // says where the address goes.
        if v["escaped"] == true && v["url"].is_null() {
            return match self.hidden_landing(url, load, looked).await {
                // A file the look had not found, such as after a slow look.
                Some(Landing::Pdf) => self.pdf(url, load).await,
                landing => Err(hidden_hop(url, load, landing)),
            };
        }
        let mut page = page_from(&v, url);
        let kept = v["tab"].as_i64().map(|tab| Held {
            tab,
            url: url.clone(),
            run: None,
        });
        if v["escaped"] == true || outside(&load.scope, &page.url) {
            if let Some(held) = kept {
                drop_held(held);
            }
            // The extension read nothing there: its rule on the tab blocked the request, or it
            // closed the tab on a scope host the user didn't allow. What remains loads without
            // the user's cookies.
            return Err(Escaped { to: page.url }.into());
        }
        if let Some(held) = kept {
            match load.marks.needs_user(&page) {
                true => page.held = Some(self.keep_held(held)),
                false => drop_held(held),
            }
        }
        Ok(page)
    }
}

/// A tab's slot and, for a paced page, its host's turn over every ssoxy process (ADR 0109). The
/// extension's read keeps both until it ends, however long ssoxy waits for it.
struct Slot {
    // Declared first, so it ends before the tab is free.
    turn: Option<crate::pace::Turn>,
    _tab: OwnedSemaphorePermit,
}

impl Slot {
    /// A look the extension refused loaded nothing, so it adds no gap: the call looks again every
    /// few seconds while the user allows the site. An [`Unread`] one did load: the page was asked
    /// for with no session.
    fn done<T>(&self, got: &Result<T>) {
        let looked_only = |e: &anyhow::Error| {
            e.downcast_ref::<Unread>().is_none() && Failure::of(e).code == Code::SiteNotAllowed
        };
        if let Some(turn) = &self.turn
            && got.as_ref().is_err_and(looked_only)
        {
            turn.unused();
        }
    }
}

/// The failure of a load that gave up behind another's bot check of `host` (ADR 0111).
fn check_waits(host: &str) -> Failure {
    let message = format!(
        "another ssoxy call brought up a bot check on {host} that has no answer yet, so this one \
         opened no tab of its own"
    );
    Failure::needs_user(Reason::Captcha, message)
        .host(host)
        .agent("Ask the user (see `user`), then call again.")
        .user(format!(
            "answer the bot check on {host} in your browser if its tab is still open, then ask \
             again."
        ))
}

/// The extension's refusal (`e`) of a site the user hasn't allowed in it, as `site_not_allowed`,
/// with the extension's own text, which names the click, as what to ask the user. Any other
/// failure as it is.
fn not_allowed(url: &Url, e: anyhow::Error, unread: Option<String>) -> anyhow::Error {
    let Some(refused) = refusal(&e) else {
        return e;
    };
    let host = url.host_str().unwrap_or_default();
    let message = format!("the user hasn't allowed {host} in the ssoxy extension");
    let f = Failure::new(Code::SiteNotAllowed, message)
        .host(host)
        .agent("Ask the user (see `user`) to allow it, then call again, or use another source.")
        .user(refused.0.clone());
    match unread {
        Some(why) => Unread(f, why).into(),
        None => f.into(),
    }
}

/// The extension's refusal inside `e`, when it is one.
fn refusal(e: &anyhow::Error) -> Option<&ssoxy_extension::NotAllowed> {
    e.chain()
        .find_map(|e| e.downcast_ref::<ssoxy_extension::NotAllowed>())
}

/// Whether `e` is a read the extension gave no answer to at all: its browser closed during it, or
/// it hung past the host's wait, which `background.js` ends a read well within. Not a tab that
/// stalled, which the extension answers for.
pub(crate) fn unanswered(e: &anyhow::Error) -> bool {
    e.chain()
        .find_map(|e| e.downcast_ref::<ssoxy_extension::ExtensionFailed>())
        .is_some_and(|f| f.code == ssoxy_extension::code::NO_ANSWER)
}

/// Why a page read with no session is no answer: a mark takes it for a check, a sign-in, a consent
/// page or a block, it asks for a password, it shows no text, or the site refused it or failed to
/// serve it. Each could differ with the user's session, and is theirs to allow (ADR 0066). A 404
/// or 410 is an answer: most such pages are just not there, and asking for the site to learn that
/// is a click for nothing. A private page answers so too, which the failure says (ADR 0094).
/// `None` for an answer.
fn questioned(page: &Page, marks: &Marks) -> Option<String> {
    if let Err(refused) = marks.check(page, false) {
        return Some(refused.what().to_owned());
    }
    // The browser's own error page (`chrome-error://`) says no status either, and is no page of
    // the site's.
    if !matches!(page.url.scheme(), "http" | "https") {
        return Some("the browser's error page".to_owned());
    }
    if matches!(page.status, 404 | 410) {
        return None;
    }
    // A browser that did not say the status (0) read the page all the same.
    let served =
        (200..300).contains(&page.status) || (page.status == 0 && page.tier == Tier::Browser);
    if !served {
        return Some(format!("the site answered HTTP {}", page.status));
    }
    if crate::page::asks_for_password(page) {
        return Some("a sign-in form".to_owned());
    }
    crate::page::blank(page).then(|| "a page with no text".to_owned())
}

/// `page`, read with no session, as [`Browser::anonymous`] answers with it.
fn answered(page: Page, marks: &Marks) -> Result<Page, Option<String>> {
    match questioned(&page, marks) {
        Some(why) => Err(Some(why)),
        None => Ok(Page {
            anonymous: true,
            ..page
        }),
    }
}

/// Fails unless ssoxy's browser `mux` goes through `guard`: a policy can give it another proxy, and
/// the guard only guards what reaches it.
async fn prove(mux: &Arc<Mux>, disguise: &Arc<Value>, guard: &crate::guard::Guard) -> Result<()> {
    guard.forget(CANARY);
    let tab = Tab::open(mux.clone(), true, Some(disguise.clone())).await?;
    // The load fails either way: what counts is that the guard was asked.
    let url = format!("https://{CANARY}/");
    let _ = tab.call("Page.navigate", json!({ "url": url })).await;
    tab.close().await;
    if !guard.asked_for(CANARY) {
        bail!(
            "ssoxy's browser doesn't use the proxy that keeps it off private addresses: a policy \
             may set another one"
        );
    }
    Ok(())
}

/// [`hop_not_allowed`]'s failure, marked: the call doesn't wait for the user to allow a site, since
/// ssoxy knows it only from a look with no session, if at all, and loading the page again would
/// only repeat the redirect.
#[derive(Debug)]
pub(crate) struct Hop(pub(crate) Failure);

impl std::fmt::Display for Hop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Hop {}

/// [`not_allowed`]'s failure of a page that couldn't be read with no session either, and why
/// (ADR 0094). Not a field of [`Failure`]: that is returned everywhere, and has no room.
#[derive(Debug)]
pub(crate) struct Unread(pub(crate) Failure, pub(crate) String);

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Unread {}

/// A page whose tab went on to a site the browser hides from ssoxy, because the user hasn't
/// allowed it in the extension: the extension closed the tab unread and could not say which site.
/// The browser gives an extension a tab's address only for a site it may read (`tabs` or a host
/// permission: https://developer.chrome.com/docs/extensions/reference/api/tabs#type-Tab), so no
/// extension of this one's permissions can name it (ADR 0049). `to` is where the address goes
/// with no session, when the quiet client could tell.
fn hop_not_allowed(url: &Url, to: Option<&Url>) -> Failure {
    let host = url.host_str().unwrap_or_default();
    let asked = crate::page::short(url.as_str());
    let (went, agent, user) = match to {
        Some(to) => (
            format!(
                ". With no session, it redirects to {}",
                to.host_str().unwrap_or_default()
            ),
            "Ask the user (see `user`) to allow it, then call again, or use another source.",
            format!(
                "open {} in your browser, click the ssoxy extension icon and click \"Allow\" for \
                 it. If the call still fails, open {asked} and see which site it ends on",
                to.origin().ascii_serialization()
            ),
        ),
        // With no site to name, it may be no redirect at all: a tab also shows no address while a
        // slow page loads, to an extension before 0.18.0, and for some pages that fail (#394).
        None => (
            ", which the browser doesn't name".to_owned(),
            "Call again once first: a page that is slow or fails to load can look like this. If \
             it is refused again, `screenshot` of the address needs no permission and its `url` \
             says where it ends: ask the user (see `user`) to allow that site, or use another \
             source.",
            format!(
                "open {asked} in your browser, see which site it ends on, open that site, click \
                 the ssoxy extension icon and click \"Allow\" for it"
            ),
        ),
    };
    Failure::new(
        Code::SiteNotAllowed,
        format!(
            "{host} sent the browser on to a site the user hasn't allowed in the ssoxy extension, \
             so the tab closed unread{went}"
        ),
    )
    .host(host)
    .hop()
    .agent(agent)
    .user(user)
}

/// A page whose tab showed no address because there was no page to show: a download, or a 204.
fn no_page(url: &Url) -> Failure {
    Failure::new(
        Code::Unsupported,
        format!(
            "{} answers with a file to download or with nothing, which a browser tab shows no \
             page of",
            crate::page::short(url.as_str())
        ),
    )
    .host(url.host_str().unwrap_or_default())
    .agent("Save the file with `download`, or use another source.")
}

/// A PDF whose bytes ssoxy does not hold, so there is no text of it to give (ADR 0098).
pub(crate) fn a_pdf(url: &Url) -> Failure {
    Failure::new(
        Code::Unsupported,
        format!(
            "{} is a PDF ssoxy could not fetch itself",
            crate::page::short(url.as_str())
        ),
    )
    .host(url.host_str().unwrap_or_default())
    .agent(
        "ssoxy reads a PDF its quiet client fetched: not with `web.quiet` off or behind a proxy, \
         and not one a browser loaded. Save it with `download` and read it with another tool, or use another source.",
    )
}

/// Why no tab of the user's browser opens `url`, by what a look with no session found there
/// (`seen`): a file would land in their downloads (ADR 0096). `None` to open it. `asked` is
/// whether there was anyone to ask.
fn a_file(url: &Url, seen: Option<&Landing>, asked: bool) -> Option<Failure> {
    match seen {
        Some(Landing::NoPage) => Some(no_page(url)),
        // A PDF was fetched by now (`Browser::pdf`).
        Some(Landing::Pdf | Landing::Here | Landing::Moved(_)) => None,
        // A sign-in may stand in front of the file, or there was no look to tell.
        _ if crate::quiet::pdf_path(url) => {
            let found = match asked {
                true => "ssoxy got no web page there without the user's session",
                false => {
                    "ssoxy could not ask what is there without the user's session (`web.quiet` \
                     is off, a proxy is set, or the site opens only in their browser)"
                }
            };
            Some(
                Failure::new(
                    Code::Unsupported,
                    format!(
                        "{} ends in .pdf and {found}, so it opened no tab: the browser could \
                         download the file",
                        crate::page::short(url.as_str())
                    ),
                )
                .host(url.host_str().unwrap_or_default())
                .agent("Save it with `download` and read it with a tool that reads PDFs, or use another source."),
            )
        }
        _ => None,
    }
}

/// What a look at the extension finds: whether a host listens, and what ssoxy sees of it.
fn look() -> Reach {
    let up = ssoxy_extension::connected();
    let failed = ssoxy_extension::reachable().err();
    let closed = failed.as_ref().is_some_and(ssoxy_extension::not_running);
    let why = failed.map(|e| {
        let said = format!("{e:#}");
        format!(
            "{}. {}",
            said.trim_end_matches('.'),
            ssoxy_extension::sees(&up)
        )
    });
    let browser = ssoxy_extension::chosen()
        .or(match up.as_slice() {
            [only] => only.browser,
            _ => None,
        })
        .map(|b| b.kind().id().to_owned());
    Reach {
        why,
        closed,
        browser,
    }
}

impl Browse for Browser {
    fn via(&self) -> Via {
        self.via
    }

    async fn open(&self, url: &Url, load: Load) -> Result<Page> {
        let e = match self.open_once(url, &load).await {
            Err(e) => e,
            page => return page,
        };
        let Escaped { to } = match e.downcast::<Escaped>() {
            Ok(escaped) => escaped,
            Err(e) => return Err(e),
        };
        match self.via {
            // The target is the caller's to load, and the extension asks for its own permission.
            Via::User => Err(Escaped { to }.into()),
            // The rest of the way as a page of its own, in a context without the session.
            Via::Own => {
                let load = Load {
                    isolated: true,
                    hold: false,
                    // The first host's, not the target's.
                    pace: None,
                    ..load
                };
                self.open_once(&to, &load).await
            }
        }
    }

    async fn unreachable(&self) -> Option<String> {
        match self.via {
            Via::Own => None,
            Via::User => self.reach().await.why,
        }
    }

    async fn closed(&self) -> bool {
        self.via == Via::User && self.reach().await.closed
    }

    async fn browser(&self) -> Option<String> {
        match self.via {
            Via::Own => Some(self.kind.id().to_owned()),
            Via::User => self.reach().await.browser,
        }
    }

    async fn seed(&self, host: &str, cookies: Vec<Cookie>) -> Result<()> {
        if let Some(quiet) = self.quiet() {
            quiet.seed(host, &cookies);
            // Not running: it takes them when it starts, as it takes the session cookies it kept.
            let running = (self.own.lock().await.as_ref()).is_some_and(|(m, _)| !m.is_closed());
            if !running {
                let ours = cookies.into_iter().filter(|c| belongs(c, host));
                lock(&self.kept).extend(ours.filter(|c| c.partition_key.is_none()));
                return Ok(());
            }
        }
        // Partitioned (CHIPS) cookies belong to another top-level site's embeds: left out.
        let params: Vec<Value> = cookies
            .iter()
            .filter(|c| c.partition_key.is_none())
            .filter_map(|c| cookie_param(c, host))
            .collect();
        if params.is_empty() {
            return Ok(());
        }
        let (mux, _) = self.own().await?;
        mux.call(
            "Storage.setCookies",
            json!({ "cookies": params }),
            None,
            COMMAND,
        )
        .await
        .map_err(|e| self.verdict(e))?;
        Ok(())
    }

    async fn forget(&self, host: &str) -> Result<()> {
        if let Some(quiet) = self.quiet() {
            quiet.forget(host);
        }
        // Held while it deletes, so an idle quit can't keep the host's session cookies meanwhile.
        let own = self.own.lock().await;
        let deleted = match own.as_ref().filter(|(m, _)| !m.is_closed()) {
            Some((mux, _)) => Self::expire(mux, host).await,
            // Quit since, idle: the cookies wait in its profile for its next start.
            None => Err(anyhow!("ssoxy's browser had quit")),
        };
        if deleted.is_ok() {
            lock(&self.kept).retain(|c| cookie_param(c, host).is_none());
            return Ok(());
        }
        drop(own);
        // Else the whole profile goes, and the host's cookies with it.
        if self.drop_profile().await {
            return Ok(());
        }
        deleted.context("and its profile could not be deleted either")
    }

    async fn front(&self, id: u64) -> Result<()> {
        let held = self.held(id).map_err(|_| Gone)?;
        let got = extension(&held.url, json!({ "tab": held.tab, "op": "front" }), ()).await;
        match got {
            Err(e) => Err(gone_or(e)),
            Ok(_) => Ok(()),
        }
    }

    async fn peek(&self, id: u64, how: Peek) -> Result<Page> {
        let held = self.held(id).map_err(|_| Gone)?;
        let mut args = match how {
            Peek::Check(marks) => json!({ "op": "check", "marks": marks.html() }),
            Peek::Read(to, load) => read_args(
                &load,
                json!({ "op": "read", "settle": true, "goto": to.as_str() }),
            ),
            Peek::Snapshot => json!({ "op": "read" }),
        };
        args["tab"] = json!(held.tab);
        let got = match extension(&held.url, args, ()).await {
            Ok(v) if v["escaped"] == true => Err(anyhow!(
                "the page went on to a host outside the user's session"
            )),
            Ok(v) => Ok(page_from(&v, &held.url)),
            Err(e) => Err(gone_or(e)),
        };
        if got.as_ref().is_err_and(|e| e.is::<Gone>()) {
            self.release(id);
        }
        let mut page = got?;
        page.held = Some(id);
        Ok(page)
    }

    fn release(&self, id: u64) {
        if let Some(held) = lock(&self.held).remove(&id) {
            drop_held(held);
        }
    }
}

/// Why ssoxy's own browser quit at once, by its exit `code`. Code 21 is Chrome's
/// `RESULT_CODE_PROFILE_IN_USE`: another browser holds the profile `dir`.
fn exited_at_once(name: &str, code: Option<i32>, dir: &Path) -> String {
    const PROFILE_IN_USE: i32 = 21;
    match code {
        Some(PROFILE_IN_USE) => format!(
            "{name} could not start on {}: another browser process holds that profile (exit code \
             {PROFILE_IN_USE}), either one ssoxy started earlier that has not quit, or another \
             program's.",
            dir.display()
        ),
        _ => format!(
            "{name} exited at once{} when started on {}.",
            code.map(|c| format!(" (code {c})")).unwrap_or_default(),
            dir.display()
        ),
    }
}

/// Runs `check` (the policy check) until it first passes, as `passed` records, then never again
/// in this process, which starts one browser. It starts a headless browser, which every start would otherwise pay
/// again, and a policy that turns DevTools off mid-run fails the start itself anyway.
fn check_policies_once(passed: &AtomicBool, check: impl FnOnce() -> Result<()>) -> Result<()> {
    if !passed.load(Ordering::Relaxed) {
        check()?;
        passed.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// `e`, a call on a held tab that failed, as [`Gone`] when the extension let the tab go: closed
/// by the user, or a read that failed.
fn gone_or(e: anyhow::Error) -> anyhow::Error {
    let code = (e.chain())
        .find_map(|e| e.downcast_ref::<ssoxy_extension::ExtensionFailed>())
        .map(|f| f.code.as_str());
    match code == Some(ssoxy_extension::code::TAB_GONE) {
        true => Gone.into(),
        false => e,
    }
}

/// Closes a tab ssoxy held, in the background.
fn drop_held(held: Held) {
    tokio::spawn(close_held(held));
}

async fn close_held(held: Held) {
    let _ = extension(&held.url, json!({ "tab": held.tab, "op": "close" }), ()).await;
}

/// The `read` the ssoxy extension gets for `load`, plus `extra`'s keys.
fn read_args(load: &Load, extra: Value) -> Value {
    let mut read = json!({
        "ready": load.ready,
        "scroll": load.scroll,
        "linked": load.linked,
        "request": load.page_request,
        "capture": load.capture,
        "probe": load.probe,
        "probe_request": load.probe_request,
        "body": load.body,
        "stop": load.marks.stops(),
        // Where the tab may be when it is read; the extension reads nothing elsewhere.
        "scope": load.scope.patterns(),
    });
    if let (Some(read), Value::Object(extra)) = (read.as_object_mut(), extra) {
        read.extend(extra);
    }
    read
}

/// Asks the ssoxy extension in the user's browser about `url`'s page: to read it in a
/// background tab, or something about a tab it keeps (`read.tab`, `read.op`). `hold` is kept
/// until it answers, even when the caller has stopped waiting.
async fn extension(url: &Url, read: Value, hold: impl Send + 'static) -> Result<Value> {
    let target = url.clone();
    holding(hold, move || ssoxy_extension::read_page(&target, &read)).await?
}

/// `work` on a blocking thread, which `hold` is dropped on once it ends: dropping this future
/// stops neither.
async fn holding<T: Send + 'static>(
    hold: impl Send + 'static,
    work: impl FnOnce() -> T + Send + 'static,
) -> std::result::Result<T, tokio::task::JoinError> {
    let work = move || {
        let _hold = hold;
        work()
    };
    tokio::task::spawn_blocking(work).await
}

/// The failure of a tab the extension closed at an address it wouldn't give, so `url`'s own, from
/// where the address goes with no session (`landing`): most often a redirect to a site the user
/// hasn't allowed, and sometimes an address a tab shows no page of.
fn hidden_hop(url: &Url, load: &Load, landing: Option<Landing>) -> anyhow::Error {
    let own = |to: &Url| load.scope.allows(to.host_str().unwrap_or_default());
    match landing {
        // A page the session is no part of goes on there as a page of its own, as after a
        // redirect the browser does show: the extension then asks for that site. So does any page
        // whose target is one of its tab's sites, such as `www` for the bare domain, which the
        // user may well have allowed already.
        Some(Landing::At(to) | Landing::Moved(to)) if load.isolated || own(&to) => {
            Escaped { to }.into()
        }
        Some(Landing::At(to) | Landing::Moved(to)) => Hop(hop_not_allowed(url, Some(&to))).into(),
        Some(Landing::Pdf) => a_pdf(url).into(),
        Some(Landing::NoPage) => no_page(url).into(),
        Some(Landing::Here) | None => Hop(hop_not_allowed(url, None)).into(),
    }
}

/// The text of the browser's own view of a response that is no web page: one `pre`, with nothing
/// showing beside it (Chrome adds an empty `div`; a `style` or `script` shows nothing). `None` when
/// something redrew it: a JSON viewer extension, or Chrome's XML tree. `snapshot` in
/// `background.js` asks for the response again only then.
fn plain_view(html: &str) -> Option<String> {
    let doc = dom_query::Document::from(html);
    let children = doc.select("body").nodes().first()?.element_children();
    let mut shown = (children.iter()).filter(|n| !n.has_name("style") && !n.has_name("script"));
    let pre = shown.next()?;
    (pre.has_name("pre") && shown.all(|n| n.text().trim().is_empty()))
        .then(|| pre.text().to_string())
}

/// The [`Page`] a tab read, as `{url, title, html, status, type, body, linked, data, data_error,
/// probe}`.
fn page_from(v: &Value, asked: &Url) -> Page {
    let content_type = v["type"].as_str().unwrap_or("text/html").to_owned();
    let html = v["html"].as_str().unwrap_or_default().to_owned();
    let body = (crate::page::is_text(&content_type))
        .then(|| (v["body"].as_str().map(str::to_owned)).or_else(|| plain_view(&html)))
        .flatten();
    Page {
        body,
        linked: v["linked"].as_str().map(str::to_owned),
        request: match (v["data"].as_str(), v["data_error"].as_str()) {
            (Some(body), _) => Some(Ok(body.to_owned())),
            (None, Some(why)) => Some(Err(why.to_owned())),
            (None, None) => None,
        },
        probe: v["probe"].is_object().then(|| v["probe"].clone()),
        url: v["url"]
            .as_str()
            .and_then(|u| Url::parse(u).ok())
            .unwrap_or_else(|| asked.clone()),
        status: v["status"].as_u64().unwrap_or_default() as u16,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        content_type,
        html,
        held: None,
        state: v["state"].as_str().unwrap_or_default().to_owned(),
        tier: Tier::Browser,
        headers: String::new(),
        shot: None,
        pdf: None,
        anonymous: false,
    }
}

/// A cookie as `Storage.getCookies` gives it, without its expiry and partition.
fn stored(c: &Value) -> Cookie {
    let text = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
    Cookie {
        name: text("name"),
        value: text("value"),
        domain: text("domain"),
        path: text("path"),
        secure: c["secure"] == true,
        http_only: c["httpOnly"] == true,
        expires: None,
        partition_key: None,
    }
}

/// Whether the cookie `c` is one of `host`'s: a domain cookie (`.example.com`) of its domain or a
/// subdomain, a host-only one of its host. A domain cookie on a single label would reach every such
/// host, so it is no one's; a host-only one is set by URL (`localhost`, `wiki`, `127.0.0.1`,
/// `[::1]`, as Chrome stores them) and can't widen.
pub(crate) fn belongs(c: &Cookie, host: &str) -> bool {
    sent_to(&c.domain, host)
}

/// Whether a browser sends a cookie of `cookie_domain` to `host`.
pub(crate) fn sent_to(cookie_domain: &str, host: &str) -> bool {
    let domain = cookie_domain.trim_start_matches('.');
    let applies = match cookie_domain.starts_with('.') {
        true => host == domain || host.ends_with(&format!(".{domain}")),
        false => host == domain,
    };
    applies && !(cookie_domain.starts_with('.') && !domain.contains('.'))
}

/// Whether the quiet tier can load a page as `load` says: not one the site says needs a rendered
/// page, that is read with scripts running (scrolled, a file its scripts fetch, the page's own
/// request or its probe).
fn quiet_fits(load: &Load) -> bool {
    !load.render
        && load.scroll == 0
        && load.linked.is_none()
        && !load.probe
        && load.probe_request.is_none()
        && load.shoot.is_none()
}

/// A cookie of `host`'s as CDP's `Network.CookieParam`: a domain cookie (`.example.com`) by its
/// domain, a host-only one by a URL on its host, as a `domain` would widen it to the
/// subdomains. Nothing for a cookie that doesn't belong to `host`.
fn cookie_param(c: &Cookie, host: &str) -> Option<Value> {
    if !belongs(c, host) {
        return None;
    }
    let mut p = json!({
        "name": c.name,
        "value": c.value,
        "path": c.path,
        "secure": c.secure,
        "httpOnly": c.http_only,
    });
    if c.domain.starts_with('.') {
        p["domain"] = json!(c.domain);
    } else {
        let scheme = if c.secure { "https" } else { "http" };
        p["url"] = json!(format!("{scheme}://{}{}", c.domain, c.path));
    }
    if let Some(e) = c.expires {
        p["expires"] = json!(e);
    }
    Some(p)
}

/// Quits ssoxy's own browser once nothing has used it for [`IDLE`].
async fn close_when_idle(b: std::sync::Weak<Browser>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let Some(b) = b.upgrade() else { return };
        let idle = lock(&b.last_use).elapsed() > IDLE;
        if idle && b.tabs.available_permits() == TABS {
            b.close_own(Duration::from_secs(5)).await;
        }
    }
}

/// A tab ssoxy opened. It closes when the last copy of it goes, unless closed already, so a
/// tool call cancelled mid-load leaves no tab behind.
#[derive(Clone)]
pub(crate) struct Tab {
    pub(crate) mux: Arc<Mux>,
    pub(crate) target: String,
    pub(crate) session: String,
    open: Arc<Open>,
}

/// What closing a tab takes: its target, its sessions' events, and the browser context it has
/// to itself, if any.
struct Open {
    mux: Arc<Mux>,
    target: String,
    session: String,
    /// What [`disguise_frames`] watches.
    frames: Arc<Frames>,
    context: Option<String>,
    closed: std::sync::atomic::AtomicBool,
    /// ssoxy's own world in the tab's page ([`Tab::eval`]): made on first use, and again after a
    /// navigation took it away.
    world: Mutex<Option<i64>>,
}

impl Open {
    fn unlisten(&self) {
        self.mux.unlisten(&self.session);
        for s in lock(&self.frames.watched).take().into_iter().flatten() {
            self.mux.unlisten(&s);
        }
    }

    async fn close(&self) {
        self.unlisten();
        if !self.closed.swap(true, Ordering::Relaxed) {
            close_target(&self.mux, &self.target, self.context.as_deref()).await;
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.unlisten();
        if !*self.closed.get_mut()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let (mux, target, context) = (
                self.mux.clone(),
                std::mem::take(&mut self.target),
                self.context.take(),
            );
            rt.spawn(async move { close_target(&mux, &target, context.as_deref()).await });
        }
    }
}

async fn close_target(mux: &Mux, target: &str, context: Option<&str>) {
    if !target.is_empty() {
        let params = json!({ "targetId": target });
        let _ = mux.call("Target.closeTarget", params, None, COMMAND).await;
    }
    if let Some(id) = context {
        let params = json!({ "browserContextId": id });
        let _ = mux
            .call("Target.disposeBrowserContext", params, None, COMMAND)
            .await;
    }
}

impl Tab {
    /// A handle on the tab `target`, attached as `session`, that never closes it: for a window a
    /// page opened, which its owner closes. [`disguise_windows`] set it up, and what it learned
    /// is [`Tab::setup_failure`].
    pub(crate) fn borrowed(mux: Arc<Mux>, target: String, session: String) -> Tab {
        let frames = lock(&WINDOWS)
            .remove(&target)
            .map_or_else(|| Arc::new(Frames::new()), |w| w.frames);
        let open = Arc::new(Open {
            mux: mux.clone(),
            target: target.clone(),
            session: session.clone(),
            frames,
            context: None,
            closed: true.into(),
            world: Mutex::default(),
        });
        Tab {
            mux,
            target,
            session,
            open,
        }
    }

    /// Leaves the tab open when its last copy goes.
    pub(crate) fn keep(&self) {
        self.open.closed.store(true, Ordering::Relaxed);
    }

    /// A new tab. `isolated` puts it in a new browser context, like a private window: no
    /// cookies, storage or cache from the profile, and disposed with the tab. `disguise`, the
    /// user agent and client hints it and its frames show sites, as [`disguise`] makes them.
    pub(crate) async fn open(
        mux: Arc<Mux>,
        isolated: bool,
        disguise: Option<Arc<Value>>,
    ) -> Result<Tab> {
        let context = match isolated {
            true => {
                let params = json!({ "disposeOnDetach": true });
                let made = mux
                    .call("Target.createBrowserContext", params, None, COMMAND)
                    .await?;
                let id = made["browserContextId"].as_str().map(str::to_owned);
                // A context takes none of the browser's ([`Browser::launch`]).
                let deny = json!({ "behavior": "deny", "browserContextId": &id });
                mux.call("Browser.setDownloadBehavior", deny, None, COMMAND)
                    .await?;
                id
            }
            false => None,
        };
        let mut params = json!({ "url": "about:blank" });
        if let Some(id) = &context {
            params["browserContextId"] = json!(id);
        }
        let target = match mux.call("Target.createTarget", params, None, COMMAND).await {
            Ok(v) => v["targetId"].as_str().unwrap_or_default().to_owned(),
            Err(e) => {
                close_target(&mux, "", context.as_deref()).await;
                return Err(e);
            }
        };
        let params = json!({ "targetId": &target, "flatten": true });
        let session = match mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await
        {
            Ok(v) => v["sessionId"].as_str().unwrap_or_default().to_owned(),
            Err(e) => {
                close_target(&mux, &target, context.as_deref()).await;
                return Err(e);
            }
        };
        let open = Arc::new(Open {
            mux: mux.clone(),
            target: target.clone(),
            session: session.clone(),
            frames: Arc::new(Frames::new()),
            context,
            closed: Default::default(),
            world: Mutex::default(),
        });
        let tab = Tab {
            mux,
            target,
            session,
            open,
        };
        // So the connection hears of the page's dialogs, and dismisses them.
        tab.call("Page.enable", json!({})).await?;
        if let Some(d) = disguise {
            tab.disguise(d).await?;
        }
        Ok(tab)
    }

    /// Shows sites `disguise` in the tab and its frames, as [`disguise`] makes it.
    pub(crate) async fn disguise(&self, d: Arc<Value>) -> Result<()> {
        self.call("Emulation.setUserAgentOverride", (*d).clone())
            .await?;
        // A session of its own, as the tab's events are [`Tab::guard`]'s.
        let params = json!({ "targetId": &self.target, "flatten": true });
        let v = (self.mux)
            .call("Target.attachToTarget", params, None, COMMAND)
            .await?;
        let watch = v["sessionId"].as_str().unwrap_or_default().to_owned();
        disguise_frames(self.mux.clone(), watch, d, self.open.frames.clone()).await
    }

    /// Stops requests for documents before they go out: `Fetch` pauses each one, each redirect
    /// hop included. With `kept`, the tab's own page stays on its hosts. With `public`, a document
    /// of a host outside it loads only from the public internet ([`crate::guard::private`]). What
    /// stopped the tab's own page first, once something has.
    pub(crate) async fn guard(
        &self,
        kept: Option<&Scope>,
        public: Option<&Scope>,
    ) -> Result<Arc<Mutex<Option<Stopped>>>> {
        let stopped: Arc<Mutex<Option<Stopped>>> = Arc::default();
        let mut events = self.mux.events(&self.session);
        let (mux, session, main) = (self.mux.clone(), self.session.clone(), self.target.clone());
        if let Some(public) = public {
            let _ = self.open.frames.public.set(public.clone());
        }
        let (kept, public, out) = (kept.cloned(), public.cloned(), stopped.clone());
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if ev["method"] != "Fetch.requestPaused" {
                    continue;
                }
                let p = &ev["params"];
                let to = p["request"]["url"]
                    .as_str()
                    .and_then(|u| Url::parse(u).ok());
                let own = p["frameId"].as_str() == Some(main.as_str());
                let private = match (&to, &public) {
                    (Some(to), Some(public)) => off_limits(to, public).await,
                    _ => false,
                };
                let why = match to {
                    Some(to) if private => Some(Stopped::Private(to)),
                    // The tab's own page only: frames keep loading as the page asks.
                    Some(to) if own && kept.as_ref().is_some_and(|s| outside(s, &to)) => {
                        Some(Stopped::Left(to))
                    }
                    _ => None,
                };
                let id = p["requestId"].clone();
                let (method, params) = match why {
                    Some(why) => {
                        if own {
                            lock(&out).get_or_insert(why);
                        }
                        let reason = "BlockedByClient";
                        (
                            "Fetch.failRequest",
                            json!({ "requestId": id, "errorReason": reason }),
                        )
                    }
                    None => ("Fetch.continueRequest", json!({ "requestId": id })),
                };
                let _ = mux.call(method, params, Some(&session), COMMAND).await;
            }
        });
        self.call("Fetch.enable", documents()).await?;
        Ok(stopped)
    }

    /// Lets the tab go anywhere again.
    pub(crate) async fn unguard(&self) {
        self.mux.unlisten(&self.session);
        let _ = self.call("Fetch.disable", json!({})).await;
    }

    pub(crate) async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.mux
            .call(method, params, Some(&self.session), COMMAND)
            .await
    }

    /// Runs `expression` in ssoxy's own world in the page (an isolated one, as a browser
    /// extension's content script has): it reads the same document, but the page's scripts can't
    /// see a call from here. In the page's own world, a page that hooked `document.querySelector`
    /// or `document.documentElement` would catch a caller with no script of the page's behind
    /// it (ADR 0056).
    pub(crate) async fn eval(&self, expression: &str) -> Result<Value> {
        self.run(expression, false).await
    }

    /// [`Tab::eval`] for an expression that only reads, and is sent again when the browser says
    /// the world it named was gone. "Cannot find context" is also what an expression gets that
    /// navigated and so destroyed its own context: it may have run, so only a read is safe.
    pub(crate) async fn eval_again(&self, expression: &str) -> Result<Value> {
        self.run(expression, true).await
    }

    async fn run(&self, expression: &str, mut again: bool) -> Result<Value> {
        loop {
            let world = self.world().await?;
            let params = json!({
                "expression": expression, "contextId": world,
                "returnByValue": true, "awaitPromise": true,
            });
            let v = match self.call("Runtime.evaluate", params).await {
                Ok(v) => v,
                // The document the world belonged to is gone: make another, once, for a read. A
                // timeout or a closed browser is not that, and is not asked twice.
                Err(e) if lost_context(&e) && std::mem::take(&mut again) => {
                    *lock(&self.open.world) = None;
                    continue;
                }
                // Any other failure may be a navigation that took the world: make a new one next.
                Err(e) => {
                    *lock(&self.open.world) = None;
                    return Err(e);
                }
            };
            if let Some(ex) = v.get("exceptionDetails") {
                bail!("{}", ex["text"].as_str().unwrap_or("script failed"));
            }
            return Ok(v["result"]["value"].clone());
        }
    }

    /// Why the tab, a window a page opened, couldn't get the disguise, if it couldn't: it stays
    /// paused, and nothing it would load runs.
    pub(crate) fn setup_failure(&self) -> Option<String> {
        lock(&self.open.frames.failed).clone()
    }

    /// ssoxy's world in the page's main frame, made if there is none.
    async fn world(&self) -> Result<i64> {
        if let Some(w) = *lock(&self.open.world) {
            return Ok(w);
        }
        // The main frame's id is its target's.
        let params = json!({ "frameId": self.target, "worldName": "ssoxy" });
        let made = self.call("Page.createIsolatedWorld", params).await?;
        let id = made["executionContextId"].as_i64();
        let id = id.context("the page gave no world to run in")?;
        *lock(&self.open.world) = Some(id);
        Ok(id)
    }

    /// [`Tab::load`], once the page is quiet, and the picture `load.shoot` asks for, taken of the
    /// page as it was read.
    async fn load_and_shoot(&self, url: &Url, load: &Load) -> Result<Page> {
        let Some(shoot) = &load.shoot else {
            return self.load(url, load).await;
        };
        self.size(shoot.width, shoot.height).await?;
        if let Some(theme) = shoot.theme {
            // Before the page loads, and kept for every page this tab goes to.
            let scheme = json!([{ "name": "prefers-color-scheme", "value": theme }]);
            let params = json!({ "features": scheme });
            self.call("Emulation.setEmulatedMedia", params).await?;
        }
        if let Some(selector) = &shoot.selector {
            self.parses(selector).await?;
        }
        self.go(url, load).await?;
        let left_out = match shoot.full_page {
            true => self.unroll(shoot, &load.marks).await?,
            false => None,
        };
        let mut page = self.read(url, load).await?;
        if !load.isolated && outside(&load.scope, &page.url) {
            return Err(Escaped { to: page.url }.into());
        }
        self.hide(&load.private.on(&page.url)).await?;
        let shot = self.shoot(shoot).await?;
        page.shot = shot.map(|mut p| {
            p.left_out.extend(left_out.map(str::to_owned));
            Box::new(p)
        });
        Ok(page)
    }

    /// Makes what a `full_page` picture is of all there ([`UNROLL_JS`]): the window grows by what
    /// the pane hides, once, so a list that loads more when seen stops there, and goes back if the
    /// pane didn't grow with it. Gives what to say of a part that the picture still doesn't hold.
    async fn unroll(&self, shoot: &Shoot, marks: &Marks) -> Result<Option<&'static str>> {
        let selector = json!(shoot.selector);
        let call = format!("({UNROLL_JS})({selector}, {SHOT_SIDE})");
        let got = self.eval_again(&call).await?;
        let room = u64::from(SHOT_SIDE.saturating_sub(shoot.height));
        let grow = got[0].as_u64().unwrap_or_default().min(room);
        if grow > 0 {
            self.size(shoot.width, shoot.height + grow as u32).await?;
        }
        if got[1] == true {
            self.quiet_down(marks, shoot.selector.as_deref()).await;
        }
        if got[2] == true {
            return Ok(Some(
                "part of the page scrolls on its own, so the picture may not hold all of it: name \
                 the element that scrolls in `selector`, with `full_page`, to picture more of it.",
            ));
        }
        let now = "globalThis.ssoxyPane ? [ssoxyPane.clientHeight, \
                   ssoxyPane.scrollHeight - ssoxyPane.clientHeight > 1] : null";
        let pane = self.eval_again(now).await?;
        // A pane of a fixed or capped height doesn't follow the window, and the picture would be
        // blank where it doesn't reach.
        let gained = pane[0].as_u64().zip(got[3].as_u64());
        if gained.map_or(0, |(now, was)| now.saturating_sub(was)) * 2 < grow {
            self.size(shoot.width, shoot.height).await?;
        }
        Ok((pane[1] == true)
            .then_some("an element of the page scrolls on past what the picture holds."))
    }

    /// Makes what `selectors` match invisible in the page and its open shadow trees, with nothing
    /// else moving, so that a picture doesn't show it. Fails for a selector the browser can't
    /// read, rather than take a picture that shows what it names.
    async fn hide(&self, selectors: &[&str]) -> Result<()> {
        if selectors.is_empty() {
            return Ok(());
        }
        let call = format!("({HIDE_JS})({})", json!(selectors));
        match self.eval_again(&call).await?.as_str() {
            None => Ok(()),
            Some(wrong) => bail!(
                "no picture: `{}`, a site file's `private` selector, is not a CSS selector the \
                 browser reads",
                crate::page::line(wrong, 100)
            ),
        }
    }

    /// Fails as `invalid_input` for a selector the browser can't parse, before the page waits for
    /// a match that can never come.
    async fn parses(&self, selector: &str) -> Result<()> {
        let probe = format!(
            "(() => {{ try {{ document.createDocumentFragment().querySelector({selector:?}); \
             return '' }} catch (e) {{ return e.message }} }})()"
        );
        match self.eval_again(&probe).await?.as_str().unwrap_or_default() {
            "" => Ok(()),
            why => Err(Failure::new(
                Code::InvalidInput,
                format!("`selector` is not a CSS selector: {why}"),
            )
            .into()),
        }
    }

    /// Makes the window the page lays out in `width` by `height` pixels, one per CSS pixel. Its
    /// `screen` stays the desktop's that the browser starts with ([`Browser::launch`]): the
    /// override would otherwise make it the window's, which no real window's is (ADR 0026).
    async fn size(&self, width: u32, height: u32) -> Result<()> {
        let params = json!({
            "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false,
            "screenWidth": SCREEN.0, "screenHeight": SCREEN.1,
        });
        self.call("Emulation.setDeviceMetricsOverride", params)
            .await?;
        // A scrollbar in the picture says nothing, and takes 15 pixels of the page's width.
        self.call("Emulation.setScrollbarsHidden", json!({ "hidden": true }))
            .await?;
        Ok(())
    }

    /// Waits for the page to stop changing, and for the element of `selector` to show: `settle`
    /// reads a page once its text stands still, which a page that draws itself from requests
    /// (a dashboard's spinner) does long before it is done. A picture is of what a person would
    /// see once the page is quiet: no request finished, no element added and no change of height
    /// for [`QUIET`], or [`SHOT_SETTLE`] at most.
    async fn quiet_down(&self, marks: &Marks, selector: Option<&str>) {
        // An element is brought into view each time, as a person would scroll to it: a page that
        // scrolls in a box of its own (a dashboard) draws nothing of it outside that box, and one
        // that draws what is in view (a chart) draws it.
        let found = selector.map_or("true".to_owned(), |s| {
            format!(
                "(() => {{ try {{ const e = document.querySelector({s:?}); \
                 if (!e) return false; e.scrollIntoViewIfNeeded?.(true); \
                 const r = e.getBoundingClientRect(); return r.width >= 1 && r.height >= 1 }} \
                 catch {{ return true }} }})()"
            )
        });
        // A page at a path the marks name (a captcha, a sign-in) is refused as it stands: no wait.
        let stops = serde_json::to_string(&marks.stops()).expect("strings serialize");
        let at = crate::page::AT_PATH_JS;
        let probe = format!(
            "[globalThis.performance?.getEntriesByType?.('resource')?.length ?? 0, \
             document.getElementsByTagName('*').length, document.documentElement.scrollHeight, {found}, \
             {at}({stops}, location.pathname)]"
        );
        let deadline = Instant::now() + SHOT_SETTLE;
        let (mut last, mut still) = (None, Duration::ZERO);
        let tick = Duration::from_millis(400);
        while Instant::now() < deadline {
            tokio::time::sleep(tick).await;
            let Ok(v) = self.eval_again(&probe).await else {
                continue;
            };
            let state = (v[0].as_u64(), v[1].as_u64(), v[2].as_u64());
            still = if last == Some(state) {
                still + tick
            } else {
                Duration::ZERO
            };
            last = Some(state);
            if v[4] == true || (v[3] == true && still >= QUIET) {
                return;
            }
        }
    }

    /// A picture of the page as it is now, as `shoot` says. `None` when its element is not there.
    async fn shoot(&self, shoot: &Shoot) -> Result<Option<Picture>> {
        // Fonts and the images the page loads at once are in, and a frame is drawn: a chart that a
        // script paints has had its turn. None of it holds the picture for long: a page that
        // never finishes (a hidden tab draws no frame) is taken as it is.
        let ready = "(async () => { \
            const wait = (p, ms) => Promise.race([p, new Promise((r) => setTimeout(r, ms))]); \
            await wait(document.fonts?.ready, 5000); \
            const images = [...document.images].filter((i) => !i.complete && i.loading !== 'lazy'); \
            await wait(Promise.all(images.map((i) => new Promise((r) => { for (const e of ['load', 'error']) i.addEventListener(e, r, { once: true }); }))), 5000); \
            await wait(new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))), 500); \
        })()";
        self.eval_again(ready).await?;
        if shoot.format == ShotFormat::Svg {
            let room = if shoot.file { SVG_FILE } else { 0 };
            let selector = json!(shoot.selector);
            let call = format!("({SVG_JS})({selector}, {SVG_ELEMENTS}, {room})");
            let got = self.eval_again(&call).await?;
            return Ok((!got.is_null()).then(|| svg_picture(&got)));
        }
        let jpeg = shoot.format == ShotFormat::Jpeg;
        let side = f64::from(SHOT_SIDE);
        // The region in the page's own coordinates, and its size before the cut.
        let (x, y, w, h, beyond) = match (&shoot.selector, shoot.full_page) {
            (Some(sel), _) => {
                let find = format!(
                    "(() => {{ const e = document.querySelector({sel:?}); if (!e) return null; \
                     const r = e.getBoundingClientRect(); \
                     return [r.left, r.top, r.width, r.height, scrollX, scrollY]; }})()"
                );
                let Some(r) = self.eval_again(&find).await?.as_array().cloned() else {
                    return Ok(None);
                };
                let n = |i: usize| r.get(i).and_then(Value::as_f64).unwrap_or_default();
                let (left, top, w, h) = (n(0), n(1), n(2), n(3));
                if w < 1.0 || h < 1.0 {
                    return Ok(None);
                }
                // In the window, it is a part of what the window shows. Past it, the browser draws
                // the rest, which a page that scrolls in a box of its own leaves out.
                let inside = left >= 0.0
                    && top >= 0.0
                    && left + w <= f64::from(shoot.width)
                    && top + h <= f64::from(shoot.height);
                (left + n(4), top + n(5), w, h, !inside)
            }
            (None, true) => {
                let m = self.call("Page.getLayoutMetrics", json!({})).await?;
                let size = &m["cssContentSize"];
                let n = |k: &str| size[k].as_f64().unwrap_or_default();
                (0.0, 0.0, n("width"), n("height"), true)
            }
            // What the window shows: the page's top, unless the address scrolled it (`#section`).
            (None, false) => {
                let at = self.eval_again("[scrollX, scrollY]").await?;
                let n = |i: usize| at[i].as_f64().unwrap_or_default();
                (
                    n(0),
                    n(1),
                    f64::from(shoot.width),
                    f64::from(shoot.height),
                    false,
                )
            }
        };
        if w < 1.0 || h < 1.0 {
            bail!("the page has no size, so it has nothing to show");
        }
        // The pixels the region touches, so that an edge that falls between two is not cut.
        let (x0, y0) = (x.floor(), y.floor());
        let (cw, ch) = (
            ((x + w.min(side)).ceil() - x0).min(side),
            ((y + h.min(side)).ceil() - y0).min(side),
        );
        let mut params = json!({
            "format": if jpeg { "jpeg" } else { "png" },
            "clip": { "x": x0, "y": y0, "width": cw, "height": ch, "scale": 1 },
            "captureBeyondViewport": beyond,
            "fromSurface": true,
        });
        if jpeg {
            params["quality"] = json!(JPEG_QUALITY);
        }
        let got = self.call("Page.captureScreenshot", params).await?;
        let data = got["data"]
            .as_str()
            .context("the browser sent no picture")?;
        let data = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
            .context("the browser's picture was not base64")?;
        Ok(Some(Picture {
            data,
            mime: if jpeg { "image/jpeg" } else { "image/png" },
            width: cw as u32,
            height: ch as u32,
            cut: w > side || h > side,
            left_out: Vec::new(),
            no_svg: None,
        }))
    }

    async fn load(&self, url: &Url, load: &Load) -> Result<Page> {
        self.go(url, load).await?;
        let page = self.read(url, load).await?;
        // A page can change its address without a request (`history.pushState`).
        if !load.isolated && outside(&load.scope, &page.url) {
            return Err(Escaped { to: page.url }.into());
        }
        Ok(page)
    }

    /// Loads `url` as [`Tab::load`] does, kept within `load.scope` when it isn't isolated, and
    /// waits for its content without reading it.
    pub(crate) async fn go(&self, url: &Url, load: &Load) -> Result<()> {
        let kept = (!load.isolated).then_some(&load.scope);
        let public = load.public_outside_scope.then_some(&load.scope);
        let stopped = match kept.is_some() || public.is_some() {
            true => Some(self.guard(kept, public).await?),
            false => None,
        };
        let stopped = || {
            let to = stopped.as_ref().and_then(|s| lock(s).clone());
            to.map(|stopped| match stopped {
                Stopped::Left(to) => anyhow::Error::from(Escaped { to }),
                Stopped::Private(to) => crate::guard::not_allowed_here(&to),
            })
        };
        let nav = self
            .call("Page.navigate", json!({ "url": url.as_str() }))
            .await;
        if let Some(e) = stopped() {
            return Err(e);
        }
        if let Some(err) = nav?["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("{} did not load: {err}", crate::page::short(url.as_str()));
        }
        self.settle(load).await?;
        // For a picture, the page is quiet before it is checked and read: what the checks see is
        // what the picture shows, and a late redirect out of the scope is stopped as any other.
        if let Some(shoot) = &load.shoot {
            self.quiet_down(&load.marks, shoot.selector.as_deref())
                .await;
        }
        if let Some(e) = stopped() {
            return Err(e);
        }
        if let Some(why) = lock(&self.open.frames.failed).clone() {
            bail!(
                "ssoxy stopped loading {}: {why}",
                crate::page::short(url.as_str())
            );
        }
        Ok(())
    }

    /// The page as it is now, after scrolling as `load` says, with the linked file it asks for.
    async fn read(&self, url: &Url, load: &Load) -> Result<Page> {
        for _ in 0..load.scroll.min(SCROLLS) {
            // "instant": a smooth scroll returns a promise that a tab behind never keeps.
            self.eval_again("window.scrollBy({top: innerHeight * 2, behavior: 'instant'})")
                .await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        let mut v = self
            .eval_again(&format!(
                "({{url: location.href, title: document.title, html: ({COMPOSED})(), \
                  status: globalThis.performance?.getEntriesByType?.('navigation')?.[0]?.responseStatus ?? 0, \
                  type: document.contentType}})"
            ))
            .await?;
        if let Some(sel) = &load.linked {
            let read = format!(
                "(async () => {{ try {{ const l = document.querySelector({sel:?}); \
                 if (!l?.href) return null; const r = await fetch(l.href); \
                 return r.ok ? await r.text() : null }} catch {{ return null }} }})()"
            );
            v["linked"] = self.eval_again(&read).await?;
        }
        Ok(page_from(&v, url))
    }

    /// Waits until the page has its content: `load.ready` matches once the page is parsed, or,
    /// without one, the page's text stops growing once it has loaded, or for 3 s while it still
    /// loads but all its HTML is in. A loaded page whose text has not changed for 3 s is read
    /// even when `load.ready` never matched (a redirect, an empty result): what it waits for is
    /// not coming. A page that never leaves loading (a script that never loads holds its parser)
    /// is read after 3 s of still text, or at [`LOAD`] if its text keeps changing; one whose HTML
    /// is still arriving waits for the rest, up to [`LOAD`]. A page at a path the marks name (a
    /// captcha, a sign-in) is read at once. Gives up after [`LOAD`] and reads what is there; the
    /// extractor then says what is missing.
    async fn settle(&self, load: &Load) -> Result<()> {
        let ready = load.ready.as_ref().map_or("false".to_owned(), |s| {
            format!("!!document.querySelector({s:?})")
        });
        let stops = serde_json::to_string(&load.marks.stops()).expect("strings serialize");
        let at = crate::page::AT_PATH_JS;
        let probe = format!(
            "[document.readyState, document.body?.innerText.length ?? 0, {ready}, \
             {at}({stops}, location.pathname), document.contentType, \
             (globalThis.performance?.getEntriesByType?.('navigation')?.[0]?.responseEnd ?? 0) > 0]"
        );
        let enough = if load.ready.is_some() { 8 } else { 1 };
        let deadline = Instant::now() + LOAD;
        let (mut last_len, mut stable) = (None, 0);
        while Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(400)).await;
            // A frame or worker that couldn't take the disguise stays paused: the load fails.
            if lock(&self.open.frames.failed).is_some() {
                return Ok(());
            }
            // A navigation in flight destroys the context the probe runs in; try again.
            let v = match self.eval_again(&probe).await {
                Ok(v) => v,
                // The browser is gone (a policy ended it): no probe will ever answer.
                Err(e) if self.mux.is_closed() => return Err(e),
                Err(_) => continue,
            };
            let len = v[1].as_u64().filter(|&l| l > 0);
            // A PDF, an image, JSON or text has no DOM to wait for, only its bytes: all in once
            // the document is parsed.
            let html = v[4].as_str().is_none_or(|t| t.contains("html"));
            // The probe runs between parser tasks: on a page that still streams in, `ready` can
            // match its first result, and a read then would get half the page.
            let ready = v[2] == true && v[0] != "loading";
            if ready || v[3] == true || (!html && v[0] != "loading") {
                return Ok(());
            }
            // Text stands still while the server holds the rest of the HTML back (a shell flushed
            // before its results): it counts once all of it is in.
            let arrived = v[0] != "loading" || v[5] == true;
            stable = if arrived && len.is_some() && len == last_len {
                stable + 1
            } else {
                0
            };
            // A page still loading a slow third-party script never reaches `complete`: its text
            // standing still for 3 s is as good.
            let needed = if v[0] == "complete" { enough } else { 8 };
            if stable >= needed {
                return Ok(());
            }
            last_len = len;
        }
        Ok(())
    }

    pub(crate) async fn close(&self) {
        self.open.close().await;
    }
}

/// Waits until `host` has had `gap` since the last time booked in `paced`, and books the next.
pub(crate) async fn pace(paced: &Mutex<HashMap<String, Instant>>, host: &str, gap: Duration) {
    let wait = {
        let mut paced = lock(paced);
        let now = Instant::now();
        let next = paced.get(host).map_or(now, |t| (*t + gap).max(now));
        paced.insert(host.to_owned(), next);
        next - now
    };
    tokio::time::sleep(wait).await;
}

/// What [`SVG_JS`] gave: the SVG with what it leaves out, or why there is none. Tag and font names
/// are the page's own words, so they are cut.
fn svg_picture(got: &Value) -> Picture {
    let count = |key: &str| got[key].as_u64().unwrap_or_default();
    let side = |key: &str| got[key].as_f64().unwrap_or_default().ceil() as u32;
    let name = |v: &Value| crate::page::line(v.as_str().unwrap_or_default(), 60);
    let no_svg = if got["not_svg"].is_string() {
        let tag = name(&got["not_svg"]);
        Some(match count("inside") {
            _ if got["within"] == true => {
                format!("its element is <{tag}>, inside an <svg>: name the <svg>")
            }
            _ if tag == "canvas" => "it is a <canvas>, which holds only pixels".to_owned(),
            0 => format!("its element is <{tag}>"),
            n => format!("its element is <{tag}>, with {n} <svg> inside it: name one"),
        })
    } else {
        (count("too_many") > 0).then(|| format!("it has more than {SVG_ELEMENTS} elements"))
    };
    let mut left_out = Vec::new();
    if count("elements") > 0 {
        left_out.push(format!(
            "{} parts of the SVG that can't be copied safely (a frame, a form, an image in HTML) \
             were left out.",
            count("elements")
        ));
    }
    if count("outside") > 0 {
        left_out.push(format!(
            "{} references to files outside the SVG, or style values that could load one, were \
             left out.",
            count("outside")
        ));
    }
    if count("links") > 0 {
        left_out.push("its links were taken off.".to_owned());
    }
    let fonts: Vec<String> = (got["fonts_missing"].as_array().into_iter().flatten())
        .take(5)
        .map(name)
        .collect();
    if !fonts.is_empty() {
        left_out.push(format!(
            "its text is set in fonts the page loads, which are not in the SVG: {}. Without them \
             a viewer shows another font at the same width.",
            fonts.join(", ")
        ));
    }
    Picture {
        data: got["svg"].as_str().unwrap_or_default().as_bytes().to_vec(),
        mime: "image/svg+xml",
        width: side("width"),
        height: side("height"),
        cut: false,
        left_out,
        no_svg,
    }
}

/// The pattern that has `Fetch` pause each document request.
fn documents() -> Value {
    json!({ "patterns": [{ "resourceType": "Document", "requestStage": "Request" }] })
}

/// Whether `to` is on this machine or its network and `public` doesn't name its host (ADR 0094).
async fn off_limits(to: &Url, public: &Scope) -> bool {
    !public.allows(to.host_str().unwrap_or_default()) && crate::guard::private(to).await
}

/// Lets the request `ev` paused at `session` go on, or fails it when it is [`off_limits`].
async fn answer_frame(mux: Arc<Mux>, session: String, ev: Value, public: Scope) {
    let p = &ev["params"];
    let to = p["request"]["url"]
        .as_str()
        .and_then(|u| Url::parse(u).ok());
    let id = p["requestId"].clone();
    let (method, params) = match to {
        Some(to) if off_limits(&to, &public).await => (
            "Fetch.failRequest",
            json!({ "requestId": id, "errorReason": "BlockedByClient" }),
        ),
        _ => ("Fetch.continueRequest", json!({ "requestId": id })),
    };
    let _ = mux.call(method, params, Some(&session), COMMAND).await;
}

/// The frames and workers a tab started, as [`disguise_frames`] watches them.
#[derive(Default)]
struct Frames {
    /// The sessions it listens to; `None` once the tab closed, when it listens to no more.
    watched: Mutex<Option<Vec<String>>>,
    /// Why one of them runs without the disguise, once one does: the tab's load fails with it.
    failed: Mutex<Option<String>>,
    /// [`Tab::guard`]'s `public`, for a frame in a process of its own: what it asks for isn't the
    /// tab's to pause.
    public: std::sync::OnceLock<Scope>,
}

impl Frames {
    fn new() -> Frames {
        Frames {
            watched: Mutex::new(Some(Vec::new())),
            failed: Mutex::default(),
            public: std::sync::OnceLock::new(),
        }
    }
}

/// How a target of `kind` (`Target.TargetInfo.type`) takes its tab's disguise, and whether it
/// answers before it runs (ADR 0026); an error for a kind ssoxy doesn't know.
fn override_for(kind: &str) -> Result<(&'static str, bool)> {
    match kind {
        "page" | "iframe" => Ok(("Emulation.setUserAgentOverride", true)),
        "worker" => Ok(("Network.setUserAgentOverride", true)),
        // Measured: a service worker answers no command until it runs, and the override then
        // reaches its requests but not its `navigator.userAgent`.
        "service_worker" => Ok(("Network.setUserAgentOverride", false)),
        _ => bail!("ssoxy can't disguise a target of type {kind}"),
    }
}

/// Whether `e` only says the target went away (`Target detached`), as a frame that navigates
/// away does: nothing of it runs undisguised.
fn gone(e: &anyhow::Error) -> bool {
    (e.chain())
        .filter_map(|e| e.downcast_ref::<cdp::mux::ProtocolError>())
        .any(|p| p.code == -32001)
}

/// Whether `e` says the execution context a command named is gone, as the browser's own reply
/// (a navigation took the world). The browser says it also of a script that navigated and so
/// destroyed its own context, so only a command that reads is sent again ([`Tab::eval_again`]).
fn lost_context(e: &anyhow::Error) -> bool {
    (e.chain())
        .filter_map(|e| e.downcast_ref::<cdp::mux::ProtocolError>())
        .any(|p| {
            p.message
                .to_ascii_lowercase()
                .contains("cannot find context")
        })
}

/// Gives the frames and workers that `session`'s target starts, and theirs in turn, its tab's
/// `disguise`. Another site's frame runs in a process of its own, which the tab's override
/// doesn't reach: its `navigator.userAgent` would still say `HeadlessChrome`. Each waits, paused,
/// until it has the disguise; one that can't get it stays paused, and `frames` says why.
async fn disguise_frames(
    mux: Arc<Mux>,
    session: String,
    disguise: Arc<Value>,
    frames: Arc<Frames>,
) -> Result<()> {
    if !listen(&mux, &session, disguise, frames) {
        bail!("its tab closed");
    }
    let params = json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true });
    (mux.call("Target.setAutoAttach", params, Some(&session), COMMAND)).await?;
    Ok(())
}

/// The windows [`disguise_windows`] is setting up, by target: what a tab opened by a click takes
/// over ([`Tab::borrowed`]). Target ids are unique to the browser's run.
static WINDOWS: std::sync::LazyLock<Mutex<HashMap<String, Window>>> =
    std::sync::LazyLock::new(Mutex::default);

/// Why the window `target` couldn't take the disguise, if it couldn't.
pub(crate) fn window_failure(target: &str) -> Option<String> {
    let windows = lock(&WINDOWS);
    let frames = &windows.get(target)?.frames;
    lock(&frames.failed).clone()
}

struct Window {
    /// The session [`disguise_windows`] attached to it as.
    session: String,
    frames: Arc<Frames>,
}

/// Gives each window a page opens the disguise before it loads anything. A window doesn't take
/// its opener's override (measured: its first request and its `navigator.userAgent` said
/// `HeadlessChrome`), so the browser pauses each new page, ssoxy's own tabs too, until ssoxy
/// has dealt with it (ADR 0056). A page opens a window with an `openerId`, one it can't reach
/// (`noopener`, a `target=_blank` link) too: measured, with its own process, which answers no
/// command until it runs. A tab ssoxy opens has none and sets its own disguise ([`Tab::open`]):
/// it is only resumed. A window that can't take the disguise stays paused, and its
/// [`Frames::failed`] says why.
async fn disguise_windows(mux: &Arc<Mux>, disguise: Arc<Value>) -> Result<()> {
    let mut events = mux.browser_events();
    let pages = json!([{ "type": "page" }, { "exclude": true }]);
    let params = json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": pages });
    (mux.call("Target.setAutoAttach", params, None, COMMAND)).await?;
    let mux = mux.clone();
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let p = &ev["params"];
            let session = p["sessionId"].as_str().unwrap_or_default().to_owned();
            if ev["method"] == "Target.detachedFromTarget" {
                mux.unlisten(&session);
                lock(&WINDOWS).retain(|_, w| w.session != session);
            }
            if ev["method"] != "Target.attachedToTarget" {
                continue;
            }
            // Only a target the browser paused for ssoxy. A session ssoxy attached itself (a tab
            // it opened, or `follow` to a window) is announced the same way, with the target's
            // `openerId` but nothing paused: taken for a new window, it would replace what the
            // first session learned of this one, including why it couldn't take the disguise.
            if p["waitingForDebugger"] != true {
                continue;
            }
            let info = &p["targetInfo"];
            let target = info["targetId"].as_str().unwrap_or_default().to_owned();
            let opened = info["openerId"].as_str().is_some_and(|o| !o.is_empty());
            let frames = Arc::new(Frames::new());
            if opened {
                let window = Window {
                    session: session.clone(),
                    frames: frames.clone(),
                };
                lock(&WINDOWS).insert(target, window);
            }
            let (mux, disguise) = (mux.clone(), disguise.clone());
            tokio::spawn(async move {
                let call = |method: &'static str, params: Value| {
                    mux.call(method, params, Some(&session), COMMAND)
                };
                let resume = call("Runtime.runIfWaitingForDebugger", json!({}));
                if !opened {
                    let _ = resume.await;
                    return;
                }
                // Dismisses its dialogs as a tab's are. Sent with the rest: a page in a process
                // of its own answers only once it runs.
                let dialogs = call("Page.enable", json!({}));
                let set = call("Emulation.setUserAgentOverride", (*disguise).clone());
                // Its frames and workers too, as a tab's: the session stays attached, which
                // keeps what it set.
                let framed =
                    disguise_frames(mux.clone(), session.clone(), disguise, frames.clone());
                let both = async {
                    let (_, set, framed) = tokio::join!(dialogs, set, framed);
                    (set, framed)
                };
                tokio::pin!(both);
                // A page in its opener's process answers at once, and is resumed once it has the
                // disguise; one in a process of its own answers only after it runs, so it is
                // resumed with the commands in flight.
                let done = match tokio::time::timeout(WINDOW_ANSWERS, &mut both).await {
                    // Not resumed on a failure: it stays paused.
                    Ok(done @ (Ok(_), Ok(()))) => {
                        let _ = resume.await;
                        done
                    }
                    Ok(done) => done,
                    Err(_) => tokio::join!(resume, &mut both).1,
                };
                match done {
                    (Ok(_), Ok(())) => {}
                    (Err(e), _) | (_, Err(e)) if gone(&e) => {}
                    (Err(e), _) | (_, Err(e)) => {
                        let why = format!("its page target couldn't take ssoxy's disguise: {e:#}");
                        lock(&frames.failed).get_or_insert(why);
                    }
                }
            });
        }
    });
    Ok(())
}

/// Handles the targets `session` attaches to, for [`disguise_frames`]: `false`, and nothing,
/// once the tab closed. A plain function, so the futures it spawns don't contain themselves.
fn listen(mux: &Arc<Mux>, session: &str, disguise: Arc<Value>, frames: Arc<Frames>) -> bool {
    let mut events = {
        let mut watched = lock(&frames.watched);
        // The tab closed: its targets go with it.
        let Some(watched) = watched.as_mut() else {
            return false;
        };
        watched.push(session.to_owned());
        mux.events(session)
    };
    let (mux, session) = (mux.clone(), session.to_owned());
    tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let p = &ev["params"];
            let started = p["sessionId"].as_str().unwrap_or_default().to_owned();
            match ev["method"].as_str() {
                Some("Target.attachedToTarget") => {
                    let kind = p["targetInfo"]["type"].as_str().unwrap_or_default();
                    let (mux, disguise, frames) = (mux.clone(), disguise.clone(), frames.clone());
                    tokio::spawn(disguise_target(
                        mux,
                        started,
                        kind.to_owned(),
                        disguise,
                        frames,
                    ));
                }
                Some("Fetch.requestPaused") => {
                    if let Some(public) = frames.public.get() {
                        let session = session.clone();
                        tokio::spawn(answer_frame(mux.clone(), session, ev, public.clone()));
                    }
                }
                Some("Target.detachedFromTarget") => {
                    mux.unlisten(&started);
                    if let Some(w) = lock(&frames.watched).as_mut() {
                        w.retain(|s| *s != started);
                    }
                }
                _ => {}
            }
        }
    });
    true
}

/// [`disguise_frames`] for one target the tab started, of `kind`, paused at `session`.
async fn disguise_target(
    mux: Arc<Mux>,
    session: String,
    kind: String,
    disguise: Arc<Value>,
    frames: Arc<Frames>,
) {
    let call =
        |method: &'static str, params: Value| mux.call(method, params, Some(&session), COMMAND);
    let disguised = async {
        let (set, answers) = override_for(&kind)?;
        let resume = call("Runtime.runIfWaitingForDebugger", json!({}));
        if answers {
            call(set, (*disguise).clone()).await?;
            disguise_frames(
                mux.clone(),
                session.clone(),
                disguise.clone(),
                frames.clone(),
            )
            .await?;
            if kind != "worker" && frames.public.get().is_some() {
                call("Fetch.enable", documents()).await?;
            }
            let _ = resume.await;
        } else {
            // Sent ahead of the resume, and answered once it runs.
            tokio::join!(call(set, (*disguise).clone()), resume).0?;
        }
        anyhow::Ok(())
    };
    match disguised.await {
        Ok(()) => {}
        Err(e) if gone(&e) => {}
        Err(e) => {
            let why = format!("its {kind} target couldn't take ssoxy's disguise: {e:#}");
            lock(&frames.failed).get_or_insert(why);
        }
    }
}

/// What ssoxy's own browser behind `mux` tells sites it is: its own user agent and client hints,
/// read from it, without headless mode's name ([`disguised`]). An error says why it can't.
pub(crate) async fn disguise(mux: &Arc<Mux>) -> Result<Value> {
    let read = async {
        let version = mux
            .call("Browser.getVersion", json!({}), None, COMMAND)
            .await?;
        let ua = (version["userAgent"].as_str()).context("the browser named no user agent")?;
        // Client hints are for secure contexts only, which a new tab's `about:blank` isn't.
        let tab = Tab::open(mux.clone(), false, None).await?;
        let hints = async {
            let nav = (tab.call("Page.navigate", json!({ "url": "chrome://version/" }))).await?;
            if let Some(err) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
                bail!("chrome://version did not load: {err}");
            }
            let read = "navigator.userAgentData.getHighEntropyValues(['architecture', 'bitness', \
                        'formFactors', 'fullVersionList', 'model', 'platformVersion', 'wow64'])";
            tab.eval(read).await
        }
        .await;
        tab.close().await;
        disguised(ua, &hints?)
    };
    (read.await).context("ssoxy's own browser can't hide that it is headless, so it loads nothing")
}

/// `Emulation.setUserAgentOverride`'s parameters for the user agent `ua` and the client hints
/// `hints` (`navigator.userAgentData`'s high-entropy values) of a headless browser: as it shows
/// them with a window. Headless mode names itself `HeadlessChrome` in the user agent. An error
/// when `hints` has no brands, as an override without them turns client hints off.
fn disguised(ua: &str, hints: &Value) -> Result<Value> {
    if hints["brands"].as_array().is_none_or(Vec::is_empty) {
        bail!("the browser gave no client hints: {hints}");
    }
    let mut meta = json!({});
    // The ones CDP takes.
    for key in [
        "brands",
        "fullVersionList",
        "platform",
        "platformVersion",
        "architecture",
        "model",
        "mobile",
        "bitness",
        "wow64",
        "formFactors",
    ] {
        if !hints[key].is_null() {
            meta[key] = hints[key].clone();
        }
    }
    Ok(json!({
        "userAgent": ua.replace("HeadlessChrome/", "Chrome/"),
        "userAgentMetadata": meta,
    }))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    /// A load of a page whose site sets a `pace` of `gap`, shared through `dir`.
    fn paced(dir: &Path, gap: Duration) -> Load {
        let pace = Pace {
            dir: dir.to_owned(),
            gap,
        };
        Load {
            pace: Some(Box::new(pace)),
            ..Load::default()
        }
    }

    /// ADR 0109: a process waits for its tab and for its turn at a paced host one at a time, both
    /// stay taken until the read ends, and a check met meanwhile sends a search elsewhere.
    #[tokio::test]
    async fn a_turn_and_a_tab_are_not_waited_for_while_the_other_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let gap = Duration::from_secs(1);
        let load = paced(dir.path(), gap);
        // As another process of the user would take it.
        let theirs = || crate::pace::turn(dir.path(), "a.example", gap);
        let soon = Duration::from_millis(100);

        // No free tab: this process holds no turn.
        let busy = b.tabs.clone().acquire_many_owned(TABS as u32).await;
        let mut ours = Box::pin(b.slot("a.example", &load));
        assert!(tokio::time::timeout(soon, &mut ours).await.is_err());
        let turn = theirs().unwrap().unwrap();
        drop(busy);
        // Their load is on: this one holds no tab while it waits.
        assert!(tokio::time::timeout(soon, &mut ours).await.is_err());
        assert_eq!(b.tabs.available_permits(), TABS);
        turn.unused();
        drop(turn);
        let slot = Arc::new(ours.await.unwrap());
        assert!(theirs().is_err(), "the turn is this load's");

        // A read no longer waited for keeps both, as the extension's tab still loads.
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let read = holding(slot, move || wait.recv());
        assert!(tokio::time::timeout(soon, read).await.is_err());
        assert_eq!(b.tabs.available_permits(), TABS - 1);
        assert!(theirs().is_err(), "the tab still loads");
        done.send(()).unwrap();
        let all = b.tabs.acquire_many(TABS as u32).await.unwrap();
        assert!(
            theirs().is_err_and(|left| left > gap / 2),
            "it left its gap"
        );
        drop(all);

        crate::pace::checked(dir.path(), "a.example");
        let gives_way = Load {
            give_way: true,
            ..load.clone()
        };
        let got = b.slot("a.example", &gives_way).await;
        assert!(got.err().is_some_and(|e| e.is::<crate::pace::Rested>()));
        assert!(theirs().unwrap().is_some(), "it loaded nothing");
    }

    /// ADR 0111: while a bot check of a host waits for the user, a paced load of it waits too,
    /// with no tab, and gives up with it when they give no answer.
    #[tokio::test]
    async fn a_load_waits_behind_a_check_instead_of_opening_a_tab_of_its_own() {
        use crate::pace::Asking;
        let dir = tempfile::tempdir().unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let load = paced(dir.path(), Duration::ZERO);
        let soon = Duration::from_millis(500);
        // As another process of the user would: the check reached them, and waits.
        crate::pace::checked(dir.path(), "a.example");
        let theirs = || Asking::start(dir.path(), "a.example").unwrap();

        let asking = theirs();
        let said = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&said);
        let progress: crate::tools::Progress =
            Arc::new(move |what: &str| into.lock().unwrap().push(what.to_owned()));
        let mut ours = Box::pin(PROGRESS.scope(progress, b.slot("a.example", &load)));
        assert!(tokio::time::timeout(soon, &mut ours).await.is_err());
        assert_eq!(b.tabs.available_permits(), TABS, "it holds no tab");
        // Which makes a call that can be a task one.
        assert_eq!(said.lock().unwrap().len(), 1);
        // A search with somewhere else to go goes there at once.
        let gives_way = Load {
            give_way: true,
            ..load.clone()
        };
        let got = b.slot("a.example", &gives_way).await;
        assert!(got.err().is_some_and(|e| e.is::<crate::pace::Rested>()));
        asking.unanswered();
        let got = ours.await.err().unwrap();
        assert_eq!(Failure::of(&got).code, Code::NeedsUser, "{got:#}");

        // A later load tries again, and one behind a check that was answered goes on.
        drop(b.slot("a.example", &load).await.unwrap());
        let asking = theirs();
        let mut ours = Box::pin(b.slot("a.example", &load));
        assert!(tokio::time::timeout(soon, &mut ours).await.is_err());
        drop(asking);
        drop(ours.await.unwrap());

        // A call that must answer first does.
        let _asking = theirs();
        let call = crate::tools::Call::answering_within(Some(soon));
        let got = crate::tools::CALL
            .scope(call, b.slot("a.example", &load))
            .await;
        assert_eq!(Failure::of(&got.err().unwrap()).code, Code::NeedsUser);
    }

    #[tokio::test]
    async fn only_a_look_that_loaded_nothing_adds_no_gap() {
        let dir = tempfile::tempdir().unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let gap = Duration::from_secs(60);
        let load = paced(dir.path(), gap);
        let refused = || Failure::new(Code::SiteNotAllowed, "not allowed");
        let unread = Unread(refused(), "a bot check".to_owned());
        let cases: [(&str, Result<()>, bool); 3] = [
            ("a.example", Err(refused().into()), false),
            ("b.example", Err(unread.into()), true),
            ("c.example", Ok(()), true),
        ];
        for (host, got, gap_kept) in cases {
            let slot = b.slot(host, &load).await.unwrap();
            slot.done(&got);
            drop(slot);
            let next = crate::pace::turn(dir.path(), host, gap);
            assert_eq!(next.is_err(), gap_kept, "{host}");
        }
    }

    #[test]
    fn the_extension_is_asked_for_the_pages_own_request() {
        let load = Load {
            page_request: Some("/api/v4/search".into()),
            ..Load::default()
        };
        assert_eq!(read_args(&load, json!({}))["request"], "/api/v4/search");
        assert!(read_args(&Load::default(), json!({}))["request"].is_null());
    }

    #[test]
    fn the_extension_is_asked_to_probe_and_its_answer_is_the_pages_probe() {
        let load = Load {
            probe: true,
            probe_request: Some("/api/v4/search".into()),
            ..Load::default()
        };
        let args = read_args(&load, json!({}));
        assert_eq!(args["probe"], true);
        assert_eq!(args["probe_request"], "/api/v4/search");
        // Not asked unless the load says so.
        let args = read_args(&Load::default(), json!({}));
        assert_eq!(args["probe"], false);
        assert!(args["probe_request"].is_null());
        // Nor is a redrawn response asked for again.
        assert_eq!(args["body"], false);
        let wanted = Load {
            body: true,
            ..Load::default()
        };
        assert_eq!(read_args(&wanted, json!({}))["body"], true);
        // What it answered is kept as it came: an object. Anything else is no answer.
        let asked = Url::parse("https://shop.test/search").unwrap();
        let probe = |v: Value| page_from(&v, &asked).probe;
        assert_eq!(
            probe(json!({"html": "", "probe": {"resources": []}})),
            Some(json!({"resources": []}))
        );
        assert_eq!(probe(json!({"html": ""})), None);
        assert_eq!(probe(json!({"html": "", "probe": "text"})), None);
    }

    #[test]
    fn the_extensions_answer_to_it_is_the_pages_request() {
        let asked = Url::parse("https://shop.test/search").unwrap();
        let page = |v: Value| page_from(&v, &asked).request;
        assert_eq!(
            page(json!({"html": "", "data": "{\"items\": []}"})),
            Some(Ok("{\"items\": []}".to_owned()))
        );
        assert_eq!(
            page(json!({"html": "", "data_error": "the page made no request"})),
            Some(Err("the page made no request".to_owned()))
        );
        // An extension that doesn't know the step answers neither.
        assert_eq!(page(json!({"html": ""})), None);
    }

    use super::*;

    /// A plain HTTP server on the loopback that answers each request with `status` and the HTML
    /// `body`, and counts them.
    async fn serve_html(status: u16, body: String) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        serve(format!(
            "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Type: text/html\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        ))
        .await
    }

    /// A server on the loopback that answers every request with `out`, and counts them.
    async fn serve(out: String) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::Relaxed);
                let _ = tcp.read(&mut [0u8; 4096]).await;
                let _ = tcp.write_all(out.as_bytes()).await;
            }
        });
        (port, hits)
    }

    #[tokio::test]
    async fn under_the_extension_the_quiet_client_loads_a_page_only_when_the_load_says_so() {
        let text = "<main>".to_owned() + &"words of the page ".repeat(20) + "</main>";
        let (port, hits) = serve_html(200, text.clone()).await;
        let (gone, _) = serve_html(404, text).await;
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        // ssoxy's own browser doesn't start, whatever asks, and the session client is out of reach.
        assert!(b.own().await.is_err());
        assert!(b.profile_dir().is_none());
        b.enable_quiet().unwrap();
        assert!(b.quiet_version().is_some());
        assert!(b.quiet().is_none());
        // The client of the extension's path reaches the test's server on the loopback.
        let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]);
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        b.quiet.set(quiet.unwrap()).ok();
        let at = |port: u16| Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let may = Load {
            anonymous: true,
            ..Load::default()
        };
        let page = b.anonymous(&at(port), &may).await.unwrap();
        assert_eq!(page.tier, Tier::Quiet);
        assert!(page.anonymous);
        assert!(page.html.contains("words of the page"));
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        // A load that doesn't say it may never sends a request, and neither does one that needs a
        // browser for a page that isn't https: ssoxy's own reads only https without a session.
        let render = Load {
            render: true,
            ..may.clone()
        };
        let scroll = Load {
            scroll: 3,
            ..may.clone()
        };
        assert!(matches!(
            b.anonymous(&at(port), &Load::default()).await,
            Err(None)
        ));
        for load in [&render, &scroll] {
            let why = b.anonymous(&at(port), load).await.unwrap_err().unwrap();
            assert!(why.contains("needs a browser"), "{why}");
        }
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        // A page that isn't there is an answer: nobody is asked for a session to learn it (#470).
        let page = b.anonymous(&at(gone), &may).await.unwrap();
        assert_eq!((page.status, page.anonymous), (404, true));
    }

    /// ADR 0106: with no extension to ask, the load is the one with no session, or nothing.
    #[tokio::test]
    async fn with_no_extension_to_ask_only_a_load_with_no_session_is_made() {
        let text = "<main>".to_owned() + &"words of the page ".repeat(20) + "</main>";
        let (port, hits) = serve_html(200, text).await;
        let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]);
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        b.quiet.set(quiet.unwrap()).ok();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let may = Load {
            anonymous: true,
            no_extension: true,
            ..Load::default()
        };
        assert!(b.open(&url, may).await.unwrap().anonymous);
        let may_not = Load {
            no_extension: true,
            ..Load::default()
        };
        let e = b.open(&url, may_not).await.unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::ExtensionNotConnected, "{e:#}");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    /// ADR 0094: a redirect of a read with no session is followed, and never to this machine or
    /// its network.
    #[tokio::test]
    async fn a_read_with_no_session_follows_a_redirect_but_not_to_a_private_address() {
        let text = "<main>".to_owned() + &"words of the page ".repeat(20) + "</main>";
        let (there, hits) = serve_html(200, text).await;
        let redirect = |to: String| {
            serve(format!(
                "HTTP/1.1 302 X\r\nConnection: close\r\nLocation: {to}\r\n\
                 Content-Length: 0\r\n\r\n"
            ))
        };
        // `127.0.0.1` is the test's server, `localhost` stands for any private address.
        let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]);
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        b.quiet.set(quiet.unwrap()).ok();
        let may = Load {
            anonymous: true,
            ..Load::default()
        };
        let at = |port: u16| Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let (open, _) = redirect(format!("{}there", at(there))).await;
        let page = b.anonymous(&at(open), &may).await.unwrap();
        assert_eq!(page.url.path(), "/there");
        assert!(page.anonymous);
        let (shut, _) = redirect(format!("http://localhost:{there}/there")).await;
        let why = b.anonymous(&at(shut), &may).await.unwrap_err();
        assert_eq!(
            why.as_deref(),
            Some("it is on this machine or your network")
        );
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn only_the_extensions_refusal_sends_a_load_to_the_quiet_client() {
        let refused = anyhow::Error::new(ssoxy_extension::NotAllowed("click".into()))
            .context("loading the page");
        assert!(refusal(&refused).is_some());
        assert!(refusal(&anyhow!("the user's browser crashed")).is_none());
    }

    #[test]
    fn a_response_that_is_no_web_page_has_the_body_its_dom_or_the_extension_gives() {
        let url = Url::parse("https://api.test/a").unwrap();
        let body = |kind: &str, html: &str, sent: Option<&str>| {
            page_from(&json!({ "type": kind, "html": html, "body": sent }), &url).body
        };
        // Chrome's own view of a JSON or text response, with its empty `div`.
        let plain = "<html><head></head><body><pre>{\"a\":\"&lt;b&gt; &amp;\"}\n</pre>\
            <div class=\"json-formatter-container\"></div></body></html>";
        let text = "{\"a\":\"<b> &\"}\n";
        assert_eq!(body("application/json", plain, None).as_deref(), Some(text));
        // Styles and scripts beside it, or before it, show nothing.
        let styled =
            "<body><style>a{}</style><pre>y</pre><script>1</script><style>b{}</style></body>";
        assert_eq!(body("text/plain", styled, None).as_deref(), Some("y"));
        // A viewer extension redrew it: what was sent, when the extension gives it.
        let tree = "<html><body><pre hidden>x</pre><div>a : \"b\"</div></body></html>";
        assert_eq!(
            body("application/json", tree, Some("x")).as_deref(),
            Some("x")
        );
        assert_eq!(body("application/ld+json", tree, None), None);
        // A web page with one `pre` is still a web page.
        assert_eq!(body("text/html", plain, Some("x")), None);
        assert_eq!(body("application/xhtml+xml", plain, None), None);
    }

    #[test]
    fn a_page_read_with_no_session_is_an_answer_only_when_nothing_questions_it() {
        let page = |status: u16, html: &str| Page {
            status,
            ..Page::from_html("https://docs.test/a", html)
        };
        let text = "<main>".to_owned() + &"words of the page ".repeat(20) + "</main>";
        let marks = Marks::default();
        // 0 is a browser that didn't say.
        for status in [0, 200] {
            assert_eq!(questioned(&page(status, &text), &marks), None, "{status}");
        }
        // The browser's own error page says 0 too.
        let error = Page {
            url: Url::parse("chrome-error://chromewebdata/").unwrap(),
            ..page(0, &text)
        };
        assert!(questioned(&error, &marks).is_some());
        // Not there is not there: an answer, with a page that says nothing as much as with one.
        for status in [404, 410] {
            assert_eq!(questioned(&page(status, &text), &marks), None, "{status}");
            assert_eq!(questioned(&page(status, ""), &marks), None, "{status}");
        }
        // Another error status is what the site said to nobody: it may say another to the user.
        for status in [301, 401, 403, 429, 500] {
            assert!(
                questioned(&page(status, &text), &marks).is_some(),
                "{status}"
            );
        }
        // A blank page may be a check no mark names.
        let blank = page(200, "<html><body></body></html>");
        assert_eq!(questioned(&blank, &marks).unwrap(), "a page with no text");
        // A sign-in form no mark names is the user's browser's.
        let login = format!("{text}<form><input type=\"password\" name=\"p\"></form>");
        assert_eq!(
            questioned(&page(200, &login), &marks).unwrap(),
            "a sign-in form"
        );
        // A mark that names a sign-in or a check.
        let marks = Marks {
            sign_in: crate::page::Mark {
                hosts: vec!["docs.test".into()],
                ..Default::default()
            },
            ..Marks::default()
        };
        for status in [200, 404] {
            assert_eq!(
                questioned(&page(status, &text), &marks).unwrap(),
                "a sign-in page",
                "{status}"
            );
        }
    }

    #[test]
    fn the_quiet_tier_loads_only_what_needs_no_scripts() {
        assert!(quiet_fits(&Load::default()));
        let load = |f: fn(&mut Load)| {
            let mut l = Load::default();
            f(&mut l);
            quiet_fits(&l)
        };
        assert!(!load(|l| l.render = true));
        assert!(!load(|l| l.scroll = 3));
        assert!(!load(|l| l.linked = Some("link".into())));
        assert!(!load(|l| l.probe = true));
        // A site's `ready` is for the page to settle: the response either has it or is loaded again.
        assert!(load(|l| l.ready = Some("main".into())));
    }

    #[test]
    fn a_page_outside_the_catalog_roams_only_its_own_site() {
        let site = |url: &str| Scope::site(&Url::parse(url).unwrap());
        let kde = site("https://bugs.kde.org/show_bug.cgi?id=1");
        assert_eq!(kde.patterns(), ["*.kde.org"]);
        assert!(kde.allows("api.kde.org") && kde.allows("kde.org"));
        assert!(!kde.allows("kde.org.example") && !kde.allows("example.org"));
        // A registrable domain under a public suffix of two labels.
        let shop = site("https://www.shop.example.co.uk/x");
        assert_eq!(shop.patterns(), ["*.example.co.uk"]);
        assert!(!shop.allows("other.co.uk"));
        // A name with no domain and an address stay on their host.
        assert_eq!(site("http://intranet/x").patterns(), ["intranet"]);
        assert_eq!(site("http://127.0.0.1:8080/").patterns(), ["127.0.0.1"]);
        assert_eq!(site("http://[::1]:8080/").patterns(), ["[::1]"]);
    }

    /// #392: a load no longer waited for keeps its tab's slot while the tab still loads.
    #[tokio::test]
    async fn a_read_no_longer_waited_for_keeps_its_tab_slot() {
        let tabs = Arc::new(Semaphore::new(1));
        let tab = Arc::clone(&tabs).acquire_owned().await.unwrap();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let read = holding(tab, move || wait.recv());
        let cut = tokio::time::timeout(Duration::from_millis(10), read).await;
        assert!(cut.is_err());
        assert_eq!(tabs.available_permits(), 0);
        done.send(()).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), tabs.acquire()).await;
        assert!(next.is_ok(), "the slot is free once the read ends");
    }

    #[test]
    fn a_hop_the_browser_hides_asks_for_the_site_it_ends_on() {
        let f = hop_not_allowed(&Url::parse("https://bugs.kde.org/x").unwrap(), None);
        assert_eq!(f.code, Code::SiteNotAllowed);
        assert_eq!(f.host.as_deref(), Some("bugs.kde.org"));
        assert!(f.hop);
        // With no site to name, the refusal may be wrong: another call comes before the user (#394).
        assert!(
            (f.agent.as_deref()).is_some_and(|a| a.starts_with("Call again once")),
            "{f}"
        );
        // And the agent can find the site itself, in a browser that needs no permission.
        assert!(
            (f.agent.as_deref()).is_some_and(|a| a.contains("`screenshot`")),
            "{f}"
        );
        assert!(f.agent.is_some_and(|a| a.contains("`user`")));
        assert!(f.user.is_some_and(|u| u.contains("click \"Allow\"")));
        let to = Url::parse("https://b.example/").unwrap();
        let named = hop_not_allowed(&Url::parse("https://a.example/").unwrap(), Some(&to));
        assert!((named.agent).is_some_and(|a| a.starts_with("Ask the user")));
    }

    /// #394: a tab closed at a hidden address says where it went, from a look with no session,
    /// without requesting what it was sent to.
    #[tokio::test]
    async fn a_hidden_redirect_is_looked_up_with_no_session() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = tcp.read(&mut buf).await.unwrap_or(0);
                let path = String::from_utf8_lossy(&buf[..n])
                    .split(' ')
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                lock(&log).push(path.clone());
                let (status, extra) = match path.as_str() {
                    "/short" => (
                        "301 Moved",
                        format!("Location: http://localhost:{port}/landing\r\n"),
                    ),
                    "/inside" => ("301 Moved", "Location: /short\r\n".to_owned()),
                    "/private" => ("302 Found", "Location: http://10.1.2.3/\r\n".to_owned()),
                    "/file" => (
                        "200 OK",
                        "Content-Disposition: Attachment; filename=a\r\n".to_owned(),
                    ),
                    "/empty" => ("204 No Content", String::new()),
                    "/blocked" => ("403 Forbidden", "Content-Type: text/html\r\n".to_owned()),
                    "/refresh" => (
                        "200 OK",
                        "Content-Type: text/html\r\nRefresh: 0; url=/page\r\n".to_owned(),
                    ),
                    "/zip" => ("200 OK", "Content-Type: application/zip\r\n".to_owned()),
                    _ => ("200 OK", "Content-Type: text/html\r\n".to_owned()),
                };
                let out = format!(
                    "HTTP/1.1 {status}\r\n{extra}Connection: close\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = tcp.write_all(out.as_bytes()).await;
            }
        });
        // A browser for each look, so none waits on the pace of the one before. `localhost` is a
        // test's public name.
        let with = |reachable: &[&str]| {
            let b = Browser::new(BrowserKind::Chrome, None, Via::User);
            let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, reachable);
            b.quiet.set(quiet.unwrap()).ok();
            b
        };
        let fresh = || with(&["127.0.0.1", "localhost"]);
        let at = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        use crate::quiet::LOOK;
        let asking = |url: &Url, isolated: bool| Load {
            scope: Scope::site(url),
            isolated,
            lookup: true,
            ..Load::default()
        };
        let hop = async |b: &Browser, path: &str, isolated: bool| {
            let url = at(path);
            let load = asking(&url, isolated);
            hidden_hop(&url, &load, b.landing(&url, &load, LOOK).await)
        };
        // A page the session is no part of goes on to the target, which it never requested.
        for path in ["/short", "/inside"] {
            let e = hop(&fresh(), path, true).await;
            let to = &e.downcast_ref::<Escaped>().expect("the target").to;
            assert_eq!(to.as_str(), format!("http://localhost:{port}/landing"));
        }
        assert!(!lock(&asked).contains(&"/landing".to_owned()));
        // One that has the session only names it.
        let f = Failure::of(&hop(&fresh(), "/short", false).await);
        assert_eq!((f.code, f.hop), (Code::SiteNotAllowed, true));
        assert!(f.message.contains("redirects to localhost"), "{f:?}");
        let user = f.user.unwrap_or_default();
        assert!(
            user.contains(&format!("http://localhost:{port} ")),
            "{user}"
        );
        // Nothing but a page shows no address: a download or an empty answer.
        for path in ["/file", "/empty"] {
            let f = Failure::of(&hop(&fresh(), path, true).await);
            assert_eq!((f.code, f.hop), (Code::Unsupported, false), "{path}: {f:?}");
        }
        // Nothing found, an address or a name of this machine or its network, or no quiet client:
        // as before.
        for path in ["/page", "/private"] {
            let f = Failure::of(&hop(&fresh(), path, true).await);
            assert!(f.hop && f.message.contains("doesn't name"), "{path}: {f:?}");
        }
        let f = Failure::of(&hop(&with(&["127.0.0.1"]), "/short", true).await);
        assert!(f.hop && f.message.contains("doesn't name"), "{f:?}");
        let without = Browser::new(BrowserKind::Chrome, None, Via::User);
        let before = lock(&asked).len();
        let f = Failure::of(&hop(&without, "/short", true).await);
        assert!(f.hop && f.message.contains("doesn't name"), "{f:?}");
        // Nor for a load that may not ask: a site of the user's browser only, an action's page.
        let url = at("/short");
        let load = Load {
            scope: Scope::site(&url),
            ..Load::default()
        };
        assert_eq!(fresh().landing(&url, &load, LOOK).await, None);
        assert_eq!(lock(&asked).len(), before);
        // Only a web page at the address makes it worth reading again: no error, and nothing that
        // moves on by itself. A file the tab would save is no page at all.
        for (path, want) in [
            ("/page", Some(Landing::Here)),
            ("/blocked", None),
            ("/refresh", None),
            ("/zip", Some(Landing::NoPage)),
        ] {
            let url = at(path);
            let got = fresh().landing(&url, &asking(&url, false), LOOK).await;
            assert_eq!(got, want, "{path}");
        }
        // A page with the session goes on to a target among its tab's sites, unless that one is
        // only the user's browser's to open, which isn't requested either.
        let both = |walled: &[&str]| Load {
            scope: Scope::new(["127.0.0.1".to_owned(), "localhost".to_owned()]),
            lookup: true,
            marks: Arc::new(Marks {
                user_only: Scope::new(walled.iter().map(|h| (*h).to_owned())),
                ..Marks::default()
            }),
            ..Load::default()
        };
        let load = both(&[]);
        let e = hidden_hop(&url, &load, fresh().landing(&url, &load, LOOK).await);
        let to = &e.downcast_ref::<Escaped>().expect("the target").to;
        assert_eq!(to.host_str(), Some("localhost"));
        let before = lock(&asked).len();
        assert_eq!(
            fresh().landing(&url, &both(&["localhost"]), LOOK).await,
            None
        );
        assert_eq!(lock(&asked)[before..], ["/short".to_owned()]);
    }

    /// ADR 0096: a tab on a file puts it in the user's downloads, so an address a caller gave is
    /// asked about with no session first, and a file opens no tab.
    #[tokio::test]
    async fn no_tab_opens_on_an_address_that_answers_with_a_file() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        no_extension_host();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = tcp.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default();
                let kind = |k: &str| ("200 OK", format!("Content-Type: {k}\r\n"));
                let to = |at: &str| ("302 Found", format!("Location: {at}\r\n"));
                let (status, extra) = match path {
                    "/doc.pdf" | "/pdf" => kind("application/pdf"),
                    "/lit" => to("/doc.pdf"),
                    "/sheet" => kind("text/csv; charset=utf-8"),
                    "/clip" => kind("video/mp4"),
                    "/scan" => kind("image/tiff"),
                    "/blob" => kind("application/octet-stream"),
                    "/save" => (
                        "200 OK",
                        "Content-Type: text/html\r\nContent-Disposition: attachment\r\n".to_owned(),
                    ),
                    "/gated.pdf" => to("/signin"),
                    "/bare.pdf" => ("200 OK", String::new()),
                    "/denied.pdf" => ("403 Forbidden", "Content-Type: text/html\r\n".to_owned()),
                    "/photo" => kind("image/png"),
                    "/data" => kind("application/ld+json"),
                    "/denied" => ("403 Forbidden", "Content-Type: text/html\r\n".to_owned()),
                    "/moved.pdf" => to("/wiki/File:Moved.pdf"),
                    "/host.pdf" => to(&format!("http://localhost:{port}/wiki/File:Moved.pdf")),
                    "/text" => kind("text"),
                    "/html" => kind("html; charset=utf-8"),
                    "/any" => kind("*/*"),
                    // `/page`, `/signin` and `/wiki/File:…pdf`: pages.
                    _ => kind("text/html; charset=utf-8"),
                };
                let body = match extra.contains("application/pdf") {
                    true => "%PDF-1.7",
                    false => "",
                };
                let out = format!(
                    "HTTP/1.1 {status}\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = tcp.write_all(out.as_bytes()).await;
            }
        });
        let at = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        let fresh = || {
            let b = Browser::new(BrowserKind::Chrome, None, Via::User);
            let hosts = &["127.0.0.1", "localhost"];
            let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, hosts);
            b.quiet.set(quiet.unwrap()).ok();
            b
        };
        // A browser for each, so none waits on the pace of the one before.
        let open = async |path: &str, vetted: bool, lookup: bool| {
            let b = fresh();
            let url = at(path);
            let load = Load {
                scope: Scope::new(["127.0.0.1".to_owned(), "localhost".to_owned()]),
                isolated: true,
                lookup,
                vetted,
                ..Load::default()
            };
            Failure::of(&b.open_once(&url, &load).await.unwrap_err())
        };
        // With no host listening, what would have opened a tab fails as `Other`.
        let opened = |f: &Failure| f.code == Code::Other;
        // A PDF is fetched by ssoxy itself, with no tab (ADR 0098).
        for path in ["/doc.pdf", "/pdf", "/lit"] {
            let url = at(path);
            let load = Load {
                scope: Scope::new(["127.0.0.1".to_owned()]),
                isolated: true,
                lookup: true,
                ..Load::default()
            };
            let page = fresh().open_once(&url, &load).await.unwrap();
            let pdf = page.pdf.expect(path);
            assert_eq!(pdf.0.as_slice(), b"%PDF-1.7", "{path}");
        }
        for path in ["/sheet", "/clip", "/scan", "/blob", "/save"] {
            let f = open(path, false, true).await;
            assert_eq!(f.code, Code::Unsupported, "{path}: {f:?}");
            assert!(f.message.contains("a file to download"), "{path}: {f:?}");
        }
        // A `.pdf` address with no page of its own: a sign-in in front of the file, no type, or an
        // error.
        for path in ["/gated.pdf", "/bare.pdf", "/denied.pdf"] {
            let f = open(path, false, true).await;
            assert_eq!(f.code, Code::Unsupported, "{path}: {f:?}");
            assert!(f.message.contains("got no web page"), "{path}: {f:?}");
        }
        // Pages open: a `.pdf` path too when it holds or redirects to HTML at a `.pdf` path. So does
        // any other address's error or sign-in, which the session may answer otherwise.
        for path in [
            "/page",
            "/wiki/File:A.pdf",
            "/moved.pdf",
            "/host.pdf",
            "/text",
            "/html",
            "/any",
            "/photo",
            "/data",
            "/denied",
        ] {
            let f = open(path, false, true).await;
            assert!(opened(&f), "{path}: {f:?}");
        }
        // A site definition's address is not asked about.
        let f = open("/doc.pdf", true, true).await;
        assert!(opened(&f), "{f:?}");
        // Where nothing may be asked (a site of the user's browser only), a `.pdf` address opens
        // no tab and any other does.
        let f = open("/doc.pdf", false, false).await;
        assert!(f.message.contains("could not ask"), "{f:?}");
        let f = open("/pdf", false, false).await;
        assert!(opened(&f), "{f:?}");
        // The same with no quiet client (`web.quiet`, a proxy).
        let without = Browser::new(BrowserKind::Chrome, None, Via::User);
        let url = at("/doc.pdf");
        let load = Load {
            scope: Scope::site(&url),
            lookup: true,
            ..Load::default()
        };
        let f = Failure::of(&without.open_once(&url, &load).await.unwrap_err());
        assert!(f.message.contains("could not ask"), "{f:?}");
        // The look waits no pace of its own: the load has paced the host for both.
        let b = fresh();
        b.pace("127.0.0.1").await;
        let url = at("/page");
        let load = Load {
            scope: Scope::site(&url),
            lookup: true,
            ..Load::default()
        };
        let began = Instant::now();
        let got = b.landing(&url, &load, crate::quiet::LOOK).await;
        assert_eq!(got, Some(Landing::Here));
        assert!(began.elapsed() < PACE, "{:?}", began.elapsed());
    }

    /// A slow address is worth waiting for once its tab is gone: only the look before a tab is
    /// short (ADR 0096).
    #[tokio::test]
    async fn a_closed_tabs_address_has_a_pages_whole_time_to_answer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = tcp.read(&mut [0u8; 4096]).await;
                    tokio::time::sleep(crate::quiet::LOOK + Duration::from_secs(1)).await;
                    let out = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
                               Content-Length: 0\r\n\r\n";
                    let _ = tcp.write_all(out.as_bytes()).await;
                });
            }
        });
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let quiet = crate::quiet::Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]);
        b.quiet.set(quiet.unwrap()).ok();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/slow")).unwrap();
        let load = Load {
            scope: Scope::site(&url),
            lookup: true,
            ..Load::default()
        };
        assert_eq!(
            b.hidden_landing(&url, &load, None).await,
            Some(Landing::Here)
        );
    }

    #[tokio::test]
    async fn forgetting_after_the_browser_quit_deletes_its_whole_profile() {
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        // It quit, idle, and the copied cookies wait in its profile for its next start.
        let p = Profile::new().unwrap();
        let dir = p.dir.path().to_owned();
        std::fs::write(dir.join("Cookies"), "copied").unwrap();
        *lock(&b.profile) = Some(p);
        b.forget("intranet.example").await.unwrap();
        assert!(!dir.exists());
        assert!(b.profile_dir().is_none());
    }

    #[tokio::test]
    async fn the_extensions_of_the_config_are_for_ssoxys_own_browser_alone() {
        let listed = || {
            vec![ExtensionFolder {
                written: "/ext".into(),
                path: Some(PathBuf::from("/ext")),
            }]
        };
        let own = Browser::new(BrowserKind::Chrome, None, Via::Own);
        own.use_extensions(listed());
        assert_eq!(own.extensions.get(), Some(&listed()));
        // The user's own browser keeps the extensions it has: nothing is loaded into it.
        let theirs = Browser::new(BrowserKind::Chrome, None, Via::User);
        theirs.use_extensions(listed());
        assert!(theirs.extensions.get().is_none());
    }

    #[tokio::test]
    async fn a_call_still_running_after_shutdown_starts_no_browser() {
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        b.shutdown().await;
        let e = b.own().await.err().unwrap();
        assert_eq!(e.to_string(), "ssoxy web is stopping");
        assert!(b.profile_dir().is_none());
    }

    /// ADR 0094: ssoxy's browser for pages read with no session reaches nothing on this machine,
    /// by address or by name. It starts only once it was seen to use the guard (`prove`).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_browser_for_pages_read_with_no_session_reaches_nothing_on_this_machine() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let (port, hits) = serve_html(200, "<main>the router's page</main>".into()).await;
        let load = Load {
            isolated: true,
            ..Load::default()
        };
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let own = b.sessionless();
        own.own().await.expect("a browser that uses the guard");
        for address in [
            "http://127.0.0.1",
            "http://localhost",
            "https://127.0.0.1",
            "https://localhost",
        ] {
            let url = Url::parse(&format!("{address}:{port}/")).unwrap();
            let got = own.in_own(&url, &load).await;
            let read = got.map(|p| p.html).unwrap_or_default();
            assert!(!read.contains("router"), "{url}: {read}");
        }
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        b.shutdown().await;
        // Told that the address is a test's, the same browser connects: the tunnel carries it.
        // (The server speaks no TLS, so the load itself still fails.)
        let own = Browser::new(BrowserKind::Chrome, None, Via::Own);
        own.public_only.set(vec!["127.0.0.1".to_owned()]).unwrap();
        let url = Url::parse(&format!("https://127.0.0.1:{port}/")).unwrap();
        let _ = own.in_own(&url, &load).await;
        assert!(hits.load(Ordering::Relaxed) > 0);
        own.shutdown().await;
    }

    /// A read's scrolls are made before it looks, on a page whose CSS scrolls smoothly too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reads_scrolls_move_a_page_that_scrolls_smoothly() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let body =
            "<style>html { scroll-behavior: smooth }</style><div style='height:8000px'></div>";
        let (port, _) = serve_html(200, body.into()).await;
        let profile = tempfile::tempdir().unwrap();
        let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
        // Forced on: a machine with its animations off scrolls at once whatever the page says.
        let flags = ["--headless", "--enable-smooth-scrolling"];
        let mux = Arc::new(Mux::launch(&exe, profile.path(), &flags).unwrap());
        let tab = Tab::open(mux.clone(), false, None).await.unwrap();
        // In front of it, as another load's tab is: a tab behind never makes a smooth scroll.
        let _front = Tab::open(mux, false, None).await.unwrap();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let load = Load {
            scroll: 2,
            scope: Scope::new(["127.0.0.1".to_owned()]),
            ..Load::default()
        };
        tab.go(&url, &load).await.unwrap();
        tab.read(&url, &load).await.unwrap();
        let moved = tab.eval("[scrollY, 4 * innerHeight]").await.unwrap();
        assert!(
            moved[0].as_f64().unwrap() >= moved[1].as_f64().unwrap() - 1.0,
            "{moved}"
        );
    }

    /// ADR 0094: WebRTC is UDP, which no proxy carries, so the guarded browser sends none. One
    /// with no guard does, which shows that the listener would hear it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_browser_for_pages_read_with_no_session_sends_no_udp() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = udp.local_addr().unwrap().port();
        let call = format!(
            "(async () => {{ const pc = new RTCPeerConnection(\
             {{ iceServers: [{{ urls: 'stun:127.0.0.1:{port}' }}] }}); \
             pc.createDataChannel('x'); \
             await pc.setLocalDescription(await pc.createOffer()); \
             await new Promise(r => setTimeout(r, 3000)); pc.close(); }})()"
        );
        for guarded in [true, false] {
            let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
            if guarded {
                b.public_only.set(Vec::new()).unwrap();
            }
            let (mux, disguise) = b.own().await.unwrap();
            let tab = Tab::open(mux, true, Some(disguise)).await.unwrap();
            tab.eval(&call).await.unwrap();
            let mut datagram = [0u8; 1500];
            let heard = udp.recv_from(&mut datagram);
            let heard = tokio::time::timeout(Duration::from_secs(1), heard).await;
            assert_eq!(heard.is_ok(), !guarded, "guarded: {guarded}");
            tab.close().await;
            b.shutdown().await;
        }
    }

    #[test]
    fn the_extension_composes_as_composed_does() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../extension/extension/background.js"
        );
        let js = std::fs::read_to_string(path).unwrap();
        let (_, rest) = js.split_once("const composed = ").unwrap();
        let (body, _) = rest.split_once("\n  };").unwrap();
        let trimmed = |s: &str| s.lines().map(str::trim).collect::<Vec<_>>().join("\n");
        assert_eq!(trimmed(&format!("{body}\n}}")), trimmed(COMPOSED));
    }

    /// What [`COMPOSED`] reads: the page as it was, and what its shadow trees show.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_holds_what_shadow_trees_show() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        // `x-date` draws a relative date over its own, with no slot, on the page and in a shadow tree.
        let html = "<x-price></x-price><x-date>May 1</x-date><noscript><img src=/n.png></noscript>\
                    <form><input name=childNodes></form><script>\
                    const shadow = (e, html) => \
                    (e.attachShadow({mode:'open'}).innerHTML = html, e.shadowRoot);\
                    const price = shadow(document.querySelector('x-price'), \
                    '<style>.d{display:none}</style><span>11' + '49</span><span class=d>7</span>\
                    <x-date>May 2</x-date>');\
                    shadow(price.querySelector('x-date'), 'a while' + ' ago');\
                    shadow(document.querySelector('x-date'), 'long' + ' ago')\
                    </script>";
        let (port, _) = serve_html(200, html.into()).await;
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let load = Load {
            isolated: true,
            ..Load::default()
        };
        let page = b.in_own(&url, &load).await.unwrap();
        assert!(
            page.html.contains(
                "<x-price><span>1149</span><x-date>May 2</x-date></x-price><x-date>May 1</x-date>"
            ),
            "{}",
            page.html
        );
        // As `outerHTML` has it: the copy runs no scripts, and would escape it.
        assert!(
            page.html.contains("<noscript><img src=/n.png></noscript>"),
            "{}",
            page.html
        );
        b.shutdown().await;
    }

    /// The guard remembers what it was asked, so a browser started later has to ask again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_browser_that_skips_the_guard_is_found_out_after_an_earlier_one_used_it() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let guarded = Browser::new(BrowserKind::Chrome, None, Via::Own);
        guarded.public_only.set(Vec::new()).unwrap();
        guarded.own().await.expect("a browser that uses the guard");
        // One that doesn't go through it, as one a policy gives another proxy.
        let plain = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let (mux, disguise) = plain.own().await.unwrap();
        let guard = guarded.guard.get().unwrap();
        let e = prove(&mux, &disguise, guard).await.unwrap_err();
        assert!(e.to_string().contains("doesn't use the proxy"), "{e}");
        guarded.shutdown().await;
        plain.shutdown().await;
    }

    /// A page must not leave a file on the user's disk (ADR 0094), in the profile's own context
    /// or in a private one.
    #[tokio::test(flavor = "multi_thread")]
    async fn ssoxys_browser_saves_no_download() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::Relaxed);
                let _ = tcp.read(&mut [0u8; 4096]).await;
                let out = "HTTP/1.1 200 OK\r\nConnection: close\r\n\
                           Content-Type: application/octet-stream\r\n\
                           Content-Length: 4\r\n\r\nfile";
                let _ = tcp.write_all(out.as_bytes()).await;
            }
        });
        // Should a download be saved after all, it lands here and not in the user's folder.
        let saved = tempfile::tempdir().unwrap();
        let profile = Profile::new().unwrap();
        let settings = profile.dir.path().join("Default");
        std::fs::create_dir(&settings).unwrap();
        let prefs = json!({ "download": {
            "default_directory": saved.path(),
            "prompt_for_download": false,
        } });
        std::fs::write(settings.join("Preferences"), prefs.to_string()).unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let mux = Arc::new(b.launch(profile.dir.path()).await.unwrap());
        for isolated in [false, true] {
            let tab = Tab::open(mux.clone(), isolated, None).await.unwrap();
            let url = format!("http://127.0.0.1:{port}/file.bin");
            let _ = tab.call("Page.navigate", json!({ "url": url })).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            tab.close().await;
        }
        assert!(asked.load(Ordering::Relaxed) >= 2);
        let files: Vec<_> = std::fs::read_dir(saved.path()).unwrap().collect();
        assert!(files.is_empty(), "{files:?}");
        mux.kill();
    }

    /// A JSON or text response that comes in parts is read once all of it is in, not as far as it
    /// got by the first look.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_response_that_is_no_web_page_is_read_whole() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = tcp.read(&mut [0u8; 4096]).await;
                    let (first, rest) = (r#"{"first":1,"#, r#""last":2}"#);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\n\
                         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                        first.len() + rest.len()
                    );
                    let _ = tcp.write_all(format!("{head}{first}").as_bytes()).await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ = tcp.write_all(rest.as_bytes()).await;
                });
            }
        });
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/data.json")).unwrap();
        let load = Load {
            scope: Scope::new(["127.0.0.1".to_owned()]),
            ..Load::default()
        };
        let page = b.open(&url, load).await.unwrap();
        assert!(page.html.contains(r#""last":2"#), "{}", page.html);
        b.shutdown().await;
    }

    /// A page's `alert` or `confirm` as it loads is dismissed, in a tab and in a private one, so
    /// the load goes on instead of the browser not answering in time.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dialog_does_not_stall_ssoxys_browser() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let body = "<script>alert('hi'); document.title = String(confirm('sure?'))</script>";
        let (port, _) = serve_html(200, body.to_owned()).await;
        let profile = Profile::new().unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let mux = Arc::new(b.launch(profile.dir.path()).await.unwrap());
        for isolated in [false, true] {
            let tab = Tab::open(mux.clone(), isolated, None).await.unwrap();
            let url = format!("http://127.0.0.1:{port}/");
            tab.call("Page.navigate", json!({ "url": url }))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(tab.eval("document.title").await.unwrap(), "false");
            tab.close().await;
        }
        mux.kill();
    }

    /// ADR 0094: in ssoxy's own browser a host outside `allow` reaches nothing on this machine,
    /// by address, by name, by a redirect or in a frame.
    #[tokio::test(flavor = "multi_thread")]
    async fn ssoxys_browser_reaches_this_machine_only_for_a_host_in_allow() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = tcp.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                    // A connection Chrome opens ahead and sends nothing on is no request.
                    let Some(path) = head.split(' ').nth(1).map(str::to_owned) else {
                        return;
                    };
                    let inside = format!("http://127.0.0.1:{port}/secret");
                    let deep = format!("http://app.localhost:{port}/deep");
                    // A page on another site, so in a process of its own.
                    let across = |path: &str| {
                        format!(
                            "<main>outer<iframe src='http://127.0.0.1:{port}{path}'></iframe></main>"
                        )
                    };
                    let (status, body) = match path.as_str() {
                        "/nests" => ("200 OK", across("/middle")),
                        "/middle" => ("200 OK", format!("<iframe src='{deep}'></iframe>")),
                        "/moves" => ("200 OK", across("/leaves")),
                        "/leaves" => ("200 OK", format!("<script>location = '{deep}'</script>")),
                        "/go" => ("302 Found", String::new()),
                        "/frame" => (
                            "200 OK",
                            format!("<main>start<iframe src='{inside}'></iframe></main>"),
                        ),
                        _ => ("200 OK", "<main>the router's page</main>".to_owned()),
                    };
                    lock(&seen).push(path);
                    let out = format!(
                        "HTTP/1.1 {status}\r\nLocation: {inside}\r\nContent-Type: text/html\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tcp.write_all(out.as_bytes()).await;
                });
            }
        });
        let at =
            |host: &str, path: &str| Url::parse(&format!("http://{host}:{port}{path}")).unwrap();
        let load = |allow: &[&str]| Load {
            isolated: true,
            public_outside_scope: true,
            scope: Scope::new(allow.iter().map(|h| (*h).to_owned())),
            ..Load::default()
        };
        let secrets = || lock(&asked).iter().filter(|p| *p == "/secret").count();
        let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
        for host in ["127.0.0.1", "localhost"] {
            let e = b.open(&at(host, "/secret"), load(&[])).await.unwrap_err();
            assert_eq!(Failure::of(&e).code, Code::SiteNotAllowed, "{e:#}");
        }
        assert!(lock(&asked).is_empty(), "{:?}", lock(&asked));
        // `localhost` allowed and `127.0.0.1` not: neither a redirect nor a frame gets there.
        let only = load(&["localhost"]);
        let e = b.open(&at("localhost", "/go"), only.clone()).await;
        let e = e.unwrap_err();
        assert!(e.to_string().starts_with("127.0.0.1 is an address"), "{e}");
        let page = b.open(&at("localhost", "/frame"), only).await.unwrap();
        assert!(page.html.contains("start"), "{}", page.html);
        assert_eq!(secrets(), 0);
        // Allowed, it loads.
        let page = b
            .open(&at("127.0.0.1", "/secret"), load(&["127.0.0.1"]))
            .await;
        assert!(page.unwrap().html.contains("router"));
        assert_eq!(secrets(), 1);
        // Inside another site's frame too: a frame of its own, and where it goes next.
        let deeps = || lock(&asked).iter().filter(|p| *p == "/deep").count();
        for (allow, expected) in [
            (&["localhost", "127.0.0.1"][..], 0),
            (&["localhost", "127.0.0.1", "app.localhost"][..], 2),
        ] {
            for path in ["/nests", "/moves"] {
                b.open(&at("localhost", path), load(allow)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            assert_eq!(deeps(), expected, "{allow:?}: {:?}", lock(&asked));
        }
        b.shutdown().await;
    }

    /// ssoxy's own browser quits when idle and starts again on the same profile (ADR 0078). Each
    /// start loads the list again, with what a start answers: the extension that loads is there
    /// once, enabled, and the one that doesn't is a warning again, and only that one.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_start_of_the_browser_on_its_profile_loads_the_list_again_and_says_what_failed() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (working, missing) = (dir.path().join("working"), dir.path().join("missing"));
        std::fs::create_dir(&working).unwrap();
        std::fs::write(
            working.join("manifest.json"),
            r#"{"manifest_version": 3, "name": "ssoxy test fixture", "version": "1.0",
                "content_scripts": [{"matches": ["http://127.0.0.1/*"], "js": ["fixture.js"],
                                     "run_at": "document_start"}]}"#,
        )
        .unwrap();
        std::fs::write(
            working.join("fixture.js"),
            "document.documentElement.setAttribute('data-fixture', 'ran');",
        )
        .unwrap();
        let (port, _) = serve_html(200, "<main>a page</main>".into()).await;
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let load = Load {
            scope: Scope::new(["127.0.0.1".to_owned()]),
            ..Load::default()
        };
        let listed = |p: &Path| ExtensionFolder {
            written: p.display().to_string(),
            path: Some(p.to_owned()),
        };
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        browser.use_extensions(vec![listed(&working), listed(&missing)]);
        for start in ["first", "second"] {
            // The first page starts the browser: what the start says is what the call notes.
            let (page, notes) = crate::tools::noted(browser.open(&url, load.clone())).await;
            let page = page.unwrap();
            assert!(
                page.html.contains("data-fixture=\"ran\""),
                "{start}: {}",
                page.html
            );
            assert_eq!(notes.len(), 1, "{start}: {notes:#?}");
            assert!(
                notes[0].contains(&missing.display().to_string()),
                "{notes:#?}"
            );
            let (mux, _) = browser.own().await.unwrap();
            let listed = mux
                .call("Extensions.getExtensions", json!({}), None, COMMAND)
                .await
                .unwrap();
            let found = listed["extensions"].as_array().unwrap();
            assert_eq!(found.len(), 1, "{start}: {listed}");
            assert_eq!(found[0]["enabled"], true, "{start}: {listed}");
            browser.close_own(CLOSE).await;
        }
        browser.shutdown().await;
    }

    #[test]
    fn each_target_takes_the_disguise_its_own_way() {
        let set = |kind: &str| override_for(kind).unwrap();
        assert_eq!(set("iframe"), ("Emulation.setUserAgentOverride", true));
        assert_eq!(set("worker"), ("Network.setUserAgentOverride", true));
        assert_eq!(
            set("service_worker"),
            ("Network.setUserAgentOverride", false)
        );
        assert!(override_for("shared_worker").is_err());
        // A kind ssoxy doesn't know stays paused, and the load fails naming it.
        let e = override_for("auction_worklet").unwrap_err();
        assert!(format!("{e:#}").contains("auction_worklet"), "{e:#}");
        // A target that went away ran nothing; any other failure counts.
        let protocol = |code| {
            let message = "Session with given id not found.".into();
            anyhow::Error::from(cdp::mux::ProtocolError { code, message }).context("call failed")
        };
        assert!(gone(&protocol(-32001)));
        assert!(!gone(&protocol(-32000)));
        assert!(!gone(&anyhow!("timed out")));
    }

    /// A read is sent again only when the browser says its world is gone: not for a timeout.
    #[test]
    fn a_world_that_was_gone_before_the_call_is_asked_again_and_nothing_else() {
        let reply = |message: &str| {
            let message = message.into();
            anyhow::Error::from(cdp::mux::ProtocolError {
                code: -32000,
                message,
            })
        };
        assert!(lost_context(&reply(
            "Cannot find context with specified id"
        )));
        // Destroyed while it ran: the script may have run, and a navigation is how it ended.
        assert!(!lost_context(&reply("Execution context was destroyed.")));
        assert!(!lost_context(&reply(
            "Inspected target navigated or closed"
        )));
        assert!(!lost_context(&reply("Invalid parameters")));
        assert!(!lost_context(&anyhow!(
            "timed out waiting for Runtime.evaluate"
        )));
    }

    /// The way out when a frame can't take the disguise, on a real browser: a cross-site frame
    /// whose override Chrome refuses stays paused, and the load fails saying so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_frame_that_cant_take_the_disguise_fails_the_load() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // A thread per connection: Chrome may open one it sends nothing on, which would hold up
        // the frame's request. The page has no text of its own, so it can't settle before the
        // frame is attached; the frame's has some, in case it ran.
        let answer = move |mut conn: std::net::TcpStream| {
            let mut got = [0; 4096];
            let n = conn.read(&mut got).unwrap_or(0);
            let body = match got[..n].starts_with(b"GET /frame") {
                true => "the frame ran".to_owned(),
                false => format!("<iframe src='http://localhost:{port}/frame'></iframe>"),
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        };
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || answer(conn));
            }
        });
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let (mux, _) = browser.own().await.unwrap();
        let tab = Tab::open(mux.clone(), false, None).await.unwrap();
        let params = json!({ "targetId": &tab.target, "flatten": true });
        let v = mux.call("Target.attachToTarget", params, None, COMMAND);
        let watch = v.await.unwrap()["sessionId"].as_str().unwrap().to_owned();
        // A user agent that isn't a string: Chrome refuses it (-32602).
        let refused = Arc::new(json!({ "userAgent": 1 }));
        (disguise_frames(mux, watch, refused, tab.open.frames.clone()).await).unwrap();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let load = Load {
            isolated: true,
            ..Load::default()
        };
        let got = tab.load(&url, &load).await;
        tab.close().await;
        browser.shutdown().await;
        let Err(e) = got else {
            panic!("the load succeeded")
        };
        assert!(
            format!("{e:#}").contains("its iframe target couldn't take ssoxy's disguise"),
            "{e:#}"
        );
    }

    /// A window a page opens takes no override of its opener's: on a real browser, its first
    /// request and its page show the disguise all the same.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_window_a_page_opens_shows_the_disguise_from_its_first_request() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // The window's page says the user agent its own request carried.
        let answer = |mut conn: std::net::TcpStream| {
            let mut got = [0; 4096];
            let n = conn.read(&mut got).unwrap_or(0);
            let got = String::from_utf8_lossy(&got[..n]).into_owned();
            let ua = (got.lines())
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .starts_with("user-agent:")
                        .then(|| l[11..].trim().to_owned())
                })
                .unwrap_or_default();
            let body = match got.starts_with("GET /opened-") {
                true => format!("<p id=header>{ua}</p>"),
                false => "<p>the opener</p>".to_owned(),
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        };
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || answer(conn));
            }
        });
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let (mux, disguise) = browser.own().await.unwrap();
        let tab = Tab::open(mux.clone(), false, Some(disguise)).await.unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/")).unwrap();
        let load = Load {
            isolated: true,
            ..Load::default()
        };
        tab.go(&url, &load).await.unwrap();
        // As a click does: `window.open` is allowed only with a user gesture. A window opened
        // without an opener (`noopener`, as a `target=_blank` link opens one) has to show it too.
        let ways = [
            ("opener", "window.open('/opened-opener'), 1"),
            (
                "noopener",
                "window.open('/opened-noopener', '_blank', 'noopener'), 1",
            ),
            (
                "link",
                "(() => { const a = document.createElement('a'); a.href = '/opened-link'; \
                 a.target = '_blank'; document.body.append(a); a.click(); return 1 })()",
            ),
        ];
        let mut seen = Vec::new();
        for (way, expression) in ways {
            let open =
                json!({ "expression": expression, "userGesture": true, "returnByValue": true });
            tab.call("Runtime.evaluate", open).await.unwrap();
            let path = format!("/opened-{way}");
            // [navigator.userAgent, the header its first request carried], once it loaded.
            let mut shown = None;
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let all = mux
                    .call("Target.getTargets", json!({}), None, COMMAND)
                    .await
                    .unwrap();
                let window = (all["targetInfos"].as_array().unwrap().iter())
                    .find(|t| t["url"].as_str().is_some_and(|u| u.ends_with(&path)))
                    .and_then(|t| t["targetId"].as_str().map(str::to_owned));
                let Some(id) = window else { continue };
                let params = json!({ "targetId": id, "flatten": true });
                let a = mux
                    .call("Target.attachToTarget", params, None, COMMAND)
                    .await
                    .unwrap();
                let session = a["sessionId"].as_str().unwrap().to_owned();
                let read = "JSON.stringify([navigator.userAgent, document.querySelector('#header')?.textContent ?? null])";
                let params = json!({ "expression": read, "returnByValue": true });
                let v = mux
                    .call("Runtime.evaluate", params, Some(&session), COMMAND)
                    .await
                    .unwrap();
                let pair: Vec<Option<String>> = (v["result"]["value"].as_str())
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                // The header is there once the page has loaded.
                if pair.get(1).is_some_and(Option::is_some) {
                    shown = Some(pair);
                    break;
                }
            }
            seen.push((way, shown));
        }
        tab.close().await;
        browser.shutdown().await;
        for (way, shown) in seen {
            let shown = shown.unwrap_or_else(|| panic!("the {way} window didn't load"));
            for ua in shown.iter().flatten() {
                assert!(!ua.contains("Headless"), "{way}: {shown:?}");
                assert!(ua.contains("Chrome/"), "{way}: {shown:?}");
            }
        }
    }

    /// A window that can't take the disguise stays paused, and says why to whoever follows it,
    /// on a real browser: a disguise Chrome refuses.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_window_that_cannot_take_the_disguise_stays_paused_and_says_why() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = conn.read(&mut [0; 4096]);
                    let body = "<p>the page</p>";
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
                         Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = conn.write_all(reply.as_bytes());
                });
            }
        });
        // Not `Browser::own`, which sets up windows with the real disguise.
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let profile = Profile::new().unwrap();
        let mux = Arc::new(browser.launch(profile.dir.path()).await.unwrap());
        // A user agent that isn't a string: Chrome refuses it (-32602).
        disguise_windows(&mux, Arc::new(json!({ "userAgent": 1 })))
            .await
            .unwrap();
        let tab = Tab::open(mux.clone(), false, None).await.unwrap();
        let url = Url::parse(&format!("http://localhost:{port}/")).unwrap();
        let load = Load {
            isolated: true,
            ..Load::default()
        };
        tab.go(&url, &load).await.unwrap();
        let open = json!({ "expression": "window.open('/opened'), 1", "userGesture": true });
        // The opener waits for the window, which stays paused: its call doesn't come back.
        let opener = tab.clone();
        tokio::spawn(async move { opener.call("Runtime.evaluate", open).await });
        let (mut window, mut why) = (None::<String>, None);
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let all = (mux.call("Target.getTargets", json!({}), None, COMMAND))
                .await
                .unwrap();
            window = (all["targetInfos"].as_array().unwrap().iter())
                .find(|t| t["openerId"] == tab.target.as_str())
                .and_then(|t| t["targetId"].as_str().map(str::to_owned));
            why = window.as_deref().and_then(window_failure);
            if why.is_some() {
                break;
            }
        }
        let window = window.expect("the page opened no window");
        // What `follow` does: attach, and ask the tab.
        let params = json!({ "targetId": &window, "flatten": true });
        let a = (mux.call("Target.attachToTarget", params, None, COMMAND))
            .await
            .unwrap();
        let session = a["sessionId"].as_str().unwrap().to_owned();
        let followed = Tab::borrowed(mux.clone(), window.clone(), session);
        let all = (mux.call("Target.getTargets", json!({}), None, COMMAND))
            .await
            .unwrap();
        let loaded = (all["targetInfos"].as_array().unwrap().iter()).any(|t| {
            t["targetId"] == window.as_str() && t["url"].as_str().unwrap().ends_with("/opened")
        });
        tab.close().await;
        browser.shutdown().await;
        let why = why.expect("the window's failure was not recorded");
        assert!(
            why.contains("its page target couldn't take ssoxy's disguise"),
            "{why}"
        );
        assert_eq!(followed.setup_failure().as_deref(), Some(why.as_str()));
        assert!(!loaded, "the window loaded without the disguise");
    }

    /// Session cookies, which the profile doesn't keep, come back after an idle quit, except
    /// those of a host forgotten meanwhile.
    #[tokio::test(flavor = "multi_thread")]
    async fn session_cookies_outlive_an_idle_quit() {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return;
        }
        let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
        let cookie = |name: &str, domain: &str| Cookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires: None,
            partition_key: None,
        };
        let seeded = [("kept", "a.example"), ("forgotten", "b.example")];
        for (name, host) in seeded {
            browser.seed(host, vec![cookie(name, host)]).await.unwrap();
        }
        // The names of the cookies it has after an idle quit and a new start.
        let restarted = async || {
            browser.close_own(CLOSE).await;
            let (mux, _) = browser.own().await.unwrap();
            let got = mux.call("Storage.getCookies", json!({}), None, COMMAND);
            let got = got.await.unwrap();
            let mut names: Vec<String> = (got["cookies"].as_array().unwrap().iter())
                .map(|c| c["name"].as_str().unwrap().to_owned())
                .collect();
            names.sort();
            names
        };
        assert_eq!(restarted().await, ["forgotten", "kept"]);
        browser.forget("b.example").await.unwrap();
        assert_eq!(restarted().await, ["kept"]);
        // Kept by an idle quit's snapshot that raced the forget: it doesn't come back either.
        let late = cookie("forgotten", "b.example");
        browser.seed("b.example", vec![late.clone()]).await.unwrap();
        lock(&browser.kept).push(late);
        browser.forget("b.example").await.unwrap();
        assert!(lock(&browser.kept).is_empty());
        assert_eq!(restarted().await, ["kept"]);
        // Forgotten while it had quit: the whole profile goes, the kept cookies with it.
        browser.close_own(CLOSE).await;
        browser.forget("a.example").await.unwrap();
        assert!(restarted().await.is_empty());
        browser.shutdown().await;
    }

    #[test]
    fn the_own_browser_names_itself_as_with_a_window() {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
                  HeadlessChrome/158.0.0.0 Safari/537.36";
        let brands = json!([{ "brand": "Google Chrome", "version": "158" }]);
        let hints = json!({
            "brands": brands,
            "platform": "Windows",
            "mobile": false,
            "uaFullVersion": "158.0.8127.108",
        });
        let d = disguised(ua, &hints).unwrap();
        assert_eq!(
            d["userAgent"],
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/158.0.0.0 Safari/537.36"
        );
        let meta = &d["userAgentMetadata"];
        assert_eq!(
            (&meta["brands"], &meta["platform"]),
            (&brands, &json!("Windows"))
        );
        // Nothing CDP doesn't take.
        assert!(meta.get("uaFullVersion").is_none());
        // No hints, no disguise: an override without them would turn them off.
        for hints in [json!(null), json!({ "brands": [] })] {
            let e = disguised(ua, &hints).unwrap_err();
            assert!(format!("{e:#}").contains("no client hints"), "{e:#}");
        }
    }

    /// Only what a sweep sees once it is made. That it never saw the file unlocked, while it was
    /// made, no test can catch in the moment between the two.
    #[test]
    fn a_new_profile_holds_only_its_locked_lock_file() {
        let p = Profile::new().unwrap();
        let names: Vec<_> = std::fs::read_dir(p.dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [IN_USE]);
        let other = std::fs::File::open(p.dir.path().join(IN_USE)).unwrap();
        assert!(other.try_lock().is_err());
    }

    #[test]
    fn the_sweep_takes_only_profiles_no_run_holds() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = |name: &str| {
            let dir = tmp.path().join(name);
            std::fs::create_dir_all(dir.join("Default")).unwrap();
            std::fs::write(dir.join("Default").join("Cookies"), "session").unwrap();
            dir
        };
        let left = profile("ssoxy-webtools-left");
        std::fs::File::create(left.join(IN_USE)).unwrap();
        let live = profile("ssoxy-webtools-live");
        let held = std::fs::File::create(live.join(IN_USE)).unwrap();
        held.try_lock().unwrap();
        // Still being made: no cookies in it yet.
        let new = profile("ssoxy-webtools-new");
        let other = profile("someone-else");
        std::fs::File::create(other.join(IN_USE)).unwrap();

        sweep(tmp.path());

        assert!(!left.exists());
        assert!(live.join("Default").join("Cookies").exists());
        assert!(new.exists() && other.exists());
        drop(held);
        // On Unix the lock goes only when every copy of its descriptor closes, and a process
        // another test starts holds one from its fork until its exec. Measured: 81 of 5000
        // sweeps right after the drop kept the profile, with four threads starting processes.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            sweep(tmp.path());
            if !live.exists() {
                break;
            }
            assert!(Instant::now() < deadline, "the profile stayed locked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_tab_the_extension_let_go_is_gone_by_its_code_and_never_by_its_words() {
        let failed = |code: &str, message: &str| {
            anyhow::Error::from(ssoxy_extension::ExtensionFailed {
                code: code.into(),
                message: message.into(),
                what: "read the page".into(),
                computer: None,
            })
        };
        // Any wording: the code decides.
        let gone = gone_or(failed(
            ssoxy_extension::code::TAB_GONE,
            "that tab went away",
        ));
        assert!(gone.is::<Gone>(), "{gone:#}");
        // The old words under another code are not the tab going.
        let other = gone_or(failed(
            "failed",
            "the ssoxy extension does not keep that tab",
        ));
        assert!(!other.is::<Gone>(), "{other:#}");
        let plain = gone_or(anyhow!("the ssoxy extension does not keep that tab"));
        assert!(!plain.is::<Gone>(), "{plain:#}");
    }

    #[test]
    fn only_a_site_not_allowed_in_the_extension_asks_the_user_to_allow_it() {
        let text = "the ssoxy extension is not allowed to read pages for html.duckduckgo.com. \
                    Open https://html.duckduckgo.com in the browser, click the ssoxy extension \
                    icon and click \"Allow *.duckduckgo.com\".";
        let refused = anyhow::Error::from(ssoxy_extension::NotAllowed(text.into()));
        let url = Url::parse("https://html.duckduckgo.com/html/?q=x").unwrap();
        let f = Failure::of(&not_allowed(&url, refused, None));
        assert_eq!(f.code, Code::SiteNotAllowed);
        assert_eq!(f.user.as_deref(), Some(text));
        assert!(!f.message.contains("Open https"), "{f:?}");
        assert!(!f.to_string().contains("  "), "{f}");
    }

    /// Points the extension's connect where no host listens, so that a test which reaches it
    /// fails there and never asks the extension of whoever runs the tests.
    fn no_extension_host() {
        static SET: std::sync::Once = std::sync::Once::new();
        SET.call_once(|| {
            #[cfg(not(windows))]
            let none = std::env::temp_dir().join("ssoxy-webtools-no-host");
            #[cfg(windows)]
            let none = format!(r"\\.\pipe\ssoxy-webtools-no-host-{}", std::process::id());
            // SAFETY: the variable's only reader in this binary is the extension's connect, and
            // the tests that reach it come through here first.
            unsafe { std::env::set_var("SSOXY_ENDPOINT", none) };
        });
    }

    #[tokio::test]
    async fn any_other_extension_failure_keeps_its_own_text() {
        no_extension_host();
        let b = Browser::new(BrowserKind::Chrome, None, Via::User);
        let url = Url::parse("http://127.0.0.1:9/").unwrap();
        let e = b.open_once(&url, &Load::default()).await.unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::Other, "{f:?}");
        assert!(!format!("{e:#}").contains("Allow"), "{e:#}");
    }

    #[test]
    fn a_browser_that_finds_its_profile_in_use_says_so() {
        let dir = Path::new("/tmp/ssoxy-webtools-x");
        let in_use = exited_at_once("Chrome", Some(21), dir);
        assert!(in_use.contains("holds that profile"), "{in_use}");
        assert!(!in_use.contains("exited at once"), "{in_use}");
        let other = exited_at_once("Chrome", Some(1), dir);
        assert!(other.starts_with("Chrome exited at once (code 1) when started on"));
    }

    #[test]
    fn the_policy_check_runs_until_it_passes_once() {
        let runs = std::cell::Cell::new(0);
        let failing = || {
            runs.set(runs.get() + 1);
            Err(anyhow::anyhow!("blocked"))
        };
        // A flag of its own: the other tests' browsers pass the real one.
        let passed = AtomicBool::new(false);
        assert!(check_policies_once(&passed, failing).is_err());
        let passing = || {
            runs.set(runs.get() + 1);
            Ok(())
        };
        check_policies_once(&passed, passing).unwrap();
        check_policies_once(&passed, passing).unwrap();
        assert_eq!(
            runs.get(),
            2,
            "a passed check must not start a browser again"
        );
    }

    fn cookie(domain: &str) -> Cookie {
        Cookie {
            name: "sid".into(),
            value: "not-a-real-session".into(),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            expires: None,
            partition_key: None,
        }
    }

    /// Holds no control character and no format character (Cf: bidi overrides, zero-width
    /// joiners and the like), which a terminal would act on or reorder.
    pub(crate) fn shown_safely(text: &str) -> bool {
        !text.chars().any(crate::sites::hidden)
    }

    #[test]
    fn a_long_pattern_answers_at_once() {
        // Colons and leading dots once made the check call itself per colon.
        let start = std::time::Instant::now();
        for p in [
            format!("a{}", ":1".repeat(6000)),
            format!(".a{}", ":1".repeat(3000)),
            format!("a{}", ":1".repeat(120)),
            format!(".a{}", ":1".repeat(120)),
            format!("*.{}", "a.".repeat(200)),
        ] {
            let e = format!("{:#}", check_pattern(&p).unwrap_err());
            assert!(shown_safely(&e), "{e}");
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        // A host as long as DNS allows still passes.
        let long = format!("{}.example.com", vec!["a".repeat(63); 3].join("."));
        check_pattern(&long).unwrap();
        check_pattern(&format!("*.{long}")).unwrap();
    }

    #[test]
    fn every_accepted_pattern_matches_its_hosts() {
        // As `Url::host_str` and the extension's `URL.hostname` write hosts, alike.
        for (pattern, url, yes) in [
            ("[::1]", "http://[::1]:8080/x", true),
            ("wiki", "http://wiki/", true),
            ("localhost", "http://localhost:3000/", true),
            ("127.0.0.1", "http://0x7f.0.0.1/", true),
            ("xn--caf-dma.com.br", "http://café.com.br/", true),
            ("*.example.com", "https://Www.Example.com/", true),
            ("*.example.com", "https://example.com/", true),
            ("*.example.com", "https://badexample.com/", false),
            ("wiki", "http://wiki.example.com/", false),
        ] {
            check_pattern(pattern).unwrap();
            let host = Url::parse(url).unwrap().host_str().unwrap().to_owned();
            let scope = Scope::new([pattern.to_owned()]);
            assert_eq!(scope.allows(&host), yes, "{pattern} {url}");
        }
    }

    #[test]
    fn host_patterns_are_lowercase_hosts_or_domains() {
        for ok in [
            "intranet.example.org",
            "*.example.com",
            "www.google.com",
            "build_srv.corp.example.com",
            "127.0.0.1",
            "localhost",
            "wiki",
            "[::1]",
            "xn--caf-dma.com.br",
            "example.co.uk",
        ] {
            check_pattern(ok).unwrap();
        }
        // `allow` and `session` alike, with what the error says.
        for (bad, says) in [
            ("::1", "is not a host"),
            ("example.com:8080", "drop it, as in `example.com`"),
            ("Example.com", "write `example.com`"),
            ("café.com.br", "write `xn--caf-dma.com.br`"),
            ("0x7f.0.0.1", "write `127.0.0.1`"),
            ("10.1", "write `10.0.0.1`"),
            ("999.999.999.999", "is not a host"),
            ("*.com", "is a public suffix"),
            ("*.COM", "is a public suffix"),
            ("*.Com.Br", "is a public suffix"),
            ("*.com.br", "is a public suffix"),
            ("*.0.0.1", "wildcard on an IP address"),
            ("*.Example.com", "write `*.example.com`"),
            (".corp.example.com", "write `*.corp.example.com`"),
            ("*.example.com:443", "drop it, as in `*.example.com`"),
            ("[::1]:8080", "drop it, as in `[::1]`"),
            ("a..b.com:80", "is not a host (`"),
            ("x.com.:80", "is not a host (`"),
            (".example.com:443", "is not a host (`"),
            ("*:80", "is not a host (`"),
            ("www.t\u{202e}x.example", "is not a host (`"),
            // The parser drops a soft hyphen: the entry shows only escaped.
            ("ex\u{ad}ample.com", "write `example.com`"),
            (".com.br", "is not a host (`"),
            (".", "is not a host (`"),
            ("*", "is not a host (`"),
            ("a.*.example", "is not a host (`"),
            ("*.com.br.", "is not a host (`"),
            ("www.t.example.", "is not a host (`"),
            ("*..example.com", "is not a host (`"),
            ("a..example.com", "is not a host (`"),
            ("a b.example.com", "is not a host (`"),
            ("t.example/x", "is not a host (`"),
            // Terminal escapes, C0 and C1, never come back raw.
            ("www.t\u{1b}[0m.example", "is not a host (`"),
            ("www.t\u{9b}2K.example", "is not a host (`"),
            (
                ".t.example\u{1b}[1A\u{1b}[2K\r  www.zzz.example",
                "is not a host (`",
            ),
        ] {
            let e = format!("{:#}", check_pattern(bad).unwrap_err());
            assert!(e.contains(says), "{bad:?}: {e}");
            assert!(shown_safely(&e), "{bad:?}: {e}");
            // What it suggests passes.
            if let Some((_, rest)) = e.split_once("write `").or(e.split_once("as in `")) {
                let suggested = rest.split('`').next().unwrap();
                check_pattern(suggested).unwrap();
            }
        }
    }

    #[test]
    fn the_configs_allow_list_is_checked() {
        let allow =
            |list: &[&str]| check_allow(&list.iter().map(|p| p.to_string()).collect::<Vec<_>>());
        allow(&["*", "intranet.example.org", "*.example.com"]).unwrap();
        let e = allow(&["intranet.example.org", "*.com.br"]).unwrap_err();
        assert_eq!(
            format!("{e:#}"),
            "allow: \"*.com.br\" is a public suffix, or has some under it: it covers sites of many \
             owners, not one. Name the site's own domain, as in `*.example.com.br`"
        );
    }

    #[test]
    fn a_cookie_keeps_its_scope() {
        // A host-only cookie is set by URL, so it stays host-only: no `domain`.
        let p = cookie_param(&cookie("www.shop.test"), "www.shop.test").unwrap();
        assert_eq!(p["url"], "https://www.shop.test/");
        assert!(p.get("domain").is_none(), "{p}");
        // A domain cookie keeps its domain, for the host and its subdomains.
        let p = cookie_param(&cookie(".shop.test"), "www.shop.test").unwrap();
        assert_eq!(p["domain"], ".shop.test");
        assert!(p.get("url").is_none(), "{p}");
        // Nothing wider than the site: another site's cookie, a parent of a host-only cookie's
        // host, or a whole top-level domain.
        assert!(cookie_param(&cookie(".other.test"), "www.shop.test").is_none());
        assert!(cookie_param(&cookie("shop.test"), "www.shop.test").is_none());
        assert!(cookie_param(&cookie(".test"), "www.shop.test").is_none());
        // Single-label and IP hosts: host-only cookies, never a domain cookie on one label.
        for host in ["localhost", "wiki", "127.0.0.1", "[::1]"] {
            let p = cookie_param(&cookie(host), host).unwrap();
            assert_eq!(p["url"], format!("https://{host}/"));
        }
        assert!(cookie_param(&cookie(".localhost"), "localhost").is_none());
    }
}
