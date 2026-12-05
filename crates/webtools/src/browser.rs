//! Loads pages in a real browser tab and reads back the DOM, over the DevTools protocol.
//!
//! Two browsers can load a page, reached as `ssoxy-devtools` reaches them
//! (docs/adr/0003-devtools-cookie-sources.md):
//!
//! - [`Via::Dedicated`]: ssoxy's own profile of the browser, started without a window on the
//!   first request and closed after a few idle minutes. Nothing shows on screen, and nobody
//!   clicks anything. `ssoxy-webtools login <url>` opens it in a window to sign in to a site once.
//!   It shows sites what the same browser shows with a window: no `navigator.webdriver`, no
//!   `HeadlessChrome`, a desktop's screen (docs/adr/0023-own-browser-looks-regular.md). It never
//!   solves a captcha.
//! - [`Via::User`]: the user's running browser and everyday profile, in a background tab that
//!   closes once read. Through the ssoxy browser extension when it runs there, for the sites the
//!   user allowed in it (no dialog, no remote debugging); else over DevTools, through the browser's
//!   "Allow remote debugging?" dialog, answered once per run. A tab whose page needs the user (a
//!   captcha, a sign-in) can stay open for them: see [`Load::hold`].
//!
//! [`Mode`] says which of them ssoxy-webtools may use; `tools` picks one per site.
//! See docs/adr/0017-web-tools.md for why pages are rendered and not fetched.
use crate::failure::{Code, Failure};
use crate::page::{Marks, Page};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use ssoxy_cdp::ConnectError;
use ssoxy_cdp::{self as cdp, mux::Mux};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use url::Url;

/// How long a CDP command other than a page load may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long a page has to load and show its content.
const LOAD: Duration = Duration::from_secs(25);
/// Tabs open at once. A search across four stores loads them side by side.
const TABS: usize = 4;
/// A started browser quits after this long without a request, which frees the profile for
/// `ssoxy-webtools login` and `ssoxy-devtools --devtools dedicated`.
const IDLE: Duration = Duration::from_secs(300);
/// The least time between two page loads on one site: a person's pace, not a crawler's.
const PACE: Duration = Duration::from_millis(1500);
/// After the user denied the "Allow remote debugging?" dialog, or let it time out, how long ssoxy
/// leaves their browser alone rather than ask again.
const DENIED_FOR: Duration = Duration::from_secs(600);
/// How long ssoxy's own browser has to quit and save its profile when ssoxy-webtools exits.
const CLOSE: Duration = Duration::from_secs(2);
/// The most screens a page scrolls before it is read.
pub const SCROLLS: u8 = 10;
/// How long a look at whether the extension and DevTools can be reached holds.
const REACH_FOR: Duration = Duration::from_secs(5);
/// How long ssoxy's sign-in window stays open for the user before ssoxy closes it.
pub const SIGN_IN_WITHIN: Duration = Duration::from_secs(600);
/// How often ssoxy looks at its sign-in window.
const SIGN_IN_POLL: Duration = Duration::from_secs(1);

/// Which browsers ssoxy-webtools may load pages in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    /// ssoxy's own profile, and the user's browser for sites that turn it away, when the user's
    /// browser has remote debugging on.
    #[default]
    Auto,
    /// Only ssoxy's own profile: nothing ever opens in the user's browser.
    Dedicated,
    /// Only the user's running browser.
    Running,
}

/// The browser that loads one page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// ssoxy's own profile, without a window.
    #[default]
    Dedicated,
    /// The user's running browser, in a background tab.
    User,
}

/// The hosts whose pages may load with the user's session, in their browser or with their
/// cookies copied into ssoxy's profile: the catalog's sites and the config's `webtools.allow`.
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
}

/// Whether `host` is the host `pattern` names: itself, `*.domain` for the domain and its
/// subdomains, or `*`.
pub fn matches(pattern: &str, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    pattern == "*"
        || pattern == host
        || pattern
            .strip_prefix("*.")
            .is_some_and(|d| host == d || host.ends_with(&format!(".{d}")))
}

/// The longest host pattern: a DNS name is at most 253 characters, plus `*.`.
const PATTERN_MAX: usize = 255;

/// Refuses a host pattern that never matches or matches too much. An exact host is written as a
/// URL writes it (`www.example.com`, `localhost`, `127.0.0.1`, `[::1]`); `*.example.com` is a
/// domain and its subdomains, never an IP address or a public suffix (`*.com.br`). An error
/// shows the entry only escaped, and suggests only what passes.
pub fn check_pattern(p: &str) -> Result<()> {
    // Before any parsing: an entry no host can be as long as.
    if p.len() > PATTERN_MAX {
        bail!(
            "a host pattern of {} bytes is longer than any host (at most {PATTERN_MAX})",
            p.len()
        );
    }
    if let Some((host, port)) = p.rsplit_once(':')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && pattern(host).is_ok()
    {
        bail!("{p:?} has a port: drop it, as in `{host}`");
    }
    // As cookie domains are written: never matches a host.
    if let Some(rest) = p.strip_prefix('.') {
        let wildcard = format!("*.{rest}");
        if pattern(&wildcard).is_ok() {
            bail!("{p:?} is not a host: write `{wildcard}` for the domain and its subdomains");
        }
    }
    pattern(p)
}

/// [`check_pattern`] without the hints for a port or a leading dot, so it never calls itself.
fn pattern(p: &str) -> Result<()> {
    let not_host = || {
        anyhow!(
            "{p:?} is not a host (`www.example.com`) or a domain and its subdomains \
             (`*.example.com`)"
        )
    };
    // `*` belongs only at the start, and every label holds something.
    let labels_ok = |d: &str| !d.contains('*') && !d.split('.').any(str::is_empty);
    if let Some(rest) = p.strip_prefix("*.") {
        let Ok(host) = url::Host::parse(rest) else {
            return Err(not_host());
        };
        let url::Host::Domain(domain) = host else {
            bail!("{p:?} puts a wildcard on an IP address: name the address itself");
        };
        if !labels_ok(&domain) {
            return Err(not_host());
        }
        // A public suffix is everyone's sites, not one; checked before the spelling, so the
        // spelling's suggestion passes.
        if psl::suffix_str(&domain) == Some(&domain) {
            bail!("{p:?} is a public suffix: name the site's own domain");
        }
        if domain != rest {
            bail!("{p:?} is not written as a URL writes it: write `*.{domain}`");
        }
        return Ok(());
    }
    let Ok(host) = url::Host::parse(p) else {
        return Err(not_host());
    };
    if let url::Host::Domain(domain) = &host
        && !labels_ok(domain)
    {
        return Err(not_host());
    }
    let written = host.to_string();
    if written != p {
        bail!("{p:?} is not written as a URL writes it: write `{written}`");
    }
    Ok(())
}

/// Refuses a config's `webtools.allow` with a pattern [`check_pattern`] refuses; `*` is every
/// host.
pub fn check_allow(allow: &[String]) -> Result<()> {
    for p in allow.iter().filter(|p| *p != "*") {
        check_pattern(p).context("webtools.allow")?;
    }
    Ok(())
}

/// How to load a page and tell that it has its content.
#[derive(Clone, Debug, Default)]
pub struct Load {
    pub via: Via,
    /// A CSS selector that matches once the content is in. Without one, the page is read once
    /// its text stops growing.
    pub ready: Option<String>,
    /// Scroll down this many screens before reading, for pages that load more as you scroll.
    pub scroll: u8,
    /// A CSS selector for a `<link>` or `<a>` whose target the page fetches, as its own scripts
    /// would, for a file the browser would download rather than show (an OpenSearch description).
    pub linked: Option<String>,
    /// In the user's browser, leave the tab open when the page needs them (as `marks` tell): the
    /// page comes back with [`Page::held`] set, for [`Browse::front`] and [`Browse::peek`].
    pub hold: bool,
    /// The marks of pages that need the user. Their paths also end the wait for content.
    pub marks: Arc<Marks>,
    /// Load it in a browser context of its own, with no cookies or storage, closed with the
    /// tab: for a page whose host may not see the user's session. Never through the extension,
    /// whose tabs share the user's profile, and never held.
    pub isolated: bool,
    /// Where a tab that isn't isolated may go with the session. A redirect or navigation
    /// anywhere else is stopped before it is sent, and its target loads isolated instead.
    pub scope: Scope,
    /// The same page was just asked for over [plain HTTP](Browse::plain), which took its host's
    /// turn at the pace: this load is the same page load, so it doesn't wait for another.
    pub paced: bool,
}

/// Something that loads pages. [`Browser`] in use; a fake in tests.
pub trait Browse: Send + Sync {
    /// Loads `url` as `load` says. A tab that isn't isolated never takes the session to a host
    /// outside `load.scope`: a redirect or navigation there is stopped before it goes out, and
    /// its target loads in an isolated tab instead.
    fn open(&self, url: &Url, load: Load) -> impl Future<Output = Result<Page>> + Send;
    /// Why the user's browser cannot be reached, if it cannot: not running, remote debugging
    /// off, or the user denied it lately. Asks nothing of the user. A `private` tab (an
    /// [isolated](Load::isolated) load) opens over DevTools only, never through the extension.
    fn unreachable(&self, private: bool) -> impl Future<Output = Option<String>> + Send;
    /// Adds `cookies`, the user's session on `host`, to ssoxy's own profile. Cookies that don't
    /// belong to `host` are left out.
    fn seed(&self, host: &str, cookies: Vec<Cookie>) -> impl Future<Output = Result<()>> + Send;
    /// Brings the held tab `tab` to the front of the user's browser, for them to answer.
    /// [`Gone`] when the tab is no longer there.
    fn front(&self, tab: u64) -> impl Future<Output = Result<()>> + Send;
    /// Looks at the held tab `tab` again, as [`Peek`] says, without reloading it. [`Gone`] when
    /// the tab is no longer there.
    fn peek(&self, tab: u64, how: Peek) -> impl Future<Output = Result<Page>> + Send;
    /// Closes the held tab `tab`, in the background.
    fn release(&self, tab: u64);
    /// Shows ssoxy's own profile in a window at `url`, for the user to sign in or answer the
    /// page `marks` name, and waits until they are done, close it, or [`SIGN_IN_WITHIN`] passes.
    /// Pages for ssoxy's profile wait meanwhile; the next one loads without a window again.
    fn sign_in(
        &self,
        url: &Url,
        marks: Arc<Marks>,
    ) -> impl Future<Output = Result<SignedIn>> + Send;
    /// What the agent should hear once in this run, such as a fallback profile in use: kept
    /// until an answer carries it, then taken.
    fn notice(&self) -> Option<String>;
    /// `url` over plain HTTP, without the user's cookies or a browser, as its server sends it
    /// after redirects, paced as a page load is: `None` when it isn't an HTML page. The same
    /// page loading in a browser next takes no turn of its own ([`Load::paced`]).
    fn plain(&self, _url: &Url) -> impl Future<Output = Result<Option<Page>>> + Send {
        std::future::ready(Ok(None))
    }
}

/// What to read of a held tab.
pub enum Peek {
    /// Whether it still needs the user: its address, title and status, and the HTML markers of
    /// these marks it holds in place of its HTML.
    Check(Arc<Marks>),
    /// The page at the URL, once it has its content as the [`Load`] says. A tab that is
    /// elsewhere (a sign-in that ended on the home page) goes there first.
    Read(Url, Load),
    /// The page as it is now, wherever it is: no waiting, scrolling or going back.
    Snapshot,
}

/// How a sign-in window ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignedIn {
    /// The page needed the user, then showed the site's own page: the site let ssoxy in.
    Done,
    /// The user closed the window, or its browser quit.
    Closed,
    /// [`SIGN_IN_WITHIN`] passed; ssoxy closed it.
    TimedOut,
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
/// navigation: stopped before the request went out. `to` loads isolated, in `via`.
#[derive(Debug)]
struct Escaped {
    to: Url,
    via: Via,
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

/// The user refused the "Allow remote debugging?" dialog, or left it unanswered.
#[derive(Debug)]
struct Denied(String);

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Denied {}

/// Whether a tab with the session at `url` has left `scope`. Only web pages count: an error
/// page or `about:blank` sends nothing.
fn outside(scope: &Scope, url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && !scope.allows(url.host_str().unwrap_or_default())
}

/// What [`Browser::reach`] found: whether the extension's host listens, and why DevTools can't
/// be reached, if it can't.
#[derive(Clone)]
struct Reach {
    /// Why the extension's host doesn't listen, if it doesn't.
    extension: Option<String>,
    devtools: Option<String>,
}

pub struct Browser {
    kind: BrowserKind,
    /// The config's method is the extension: what keeps it away is what the user needs to hear,
    /// not how to turn on remote debugging.
    extension_method: bool,
    /// `--lang` for ssoxy's own browser; the browser's own default without.
    lang: Option<String>,
    dedicated: tokio::sync::Mutex<Option<Arc<Mux>>>,
    user: tokio::sync::Mutex<Option<Arc<Mux>>>,
    tabs: Semaphore,
    /// When each site's last page load started.
    paced: Mutex<HashMap<String, Instant>>,
    last_use: Mutex<Instant>,
    /// Tabs left open in the user's browser for them to answer, by id.
    held: Mutex<HashMap<u64, Held>>,
    next_held: AtomicU64,
    /// When the user last denied DevTools access, or let the dialog time out, and the error.
    denied: Mutex<Option<(Instant, String)>>,
    /// A throwaway profile, used while another process holds ssoxy's own; deleted on exit.
    temp: Mutex<Option<tempfile::TempDir>>,
    /// See [`Browse::notice`].
    notice: Mutex<Option<String>>,
    /// ssoxy's own profile: shared by its page loads, taken whole by a sign-in window, which
    /// runs on the same profile in a browser with a window.
    profile: tokio::sync::RwLock<()>,
    /// The last look at what can be reached, and when.
    reach: Mutex<Option<(Instant, Reach)>>,
    /// What ssoxy's own browser tells sites it is, as `Emulation.setUserAgentOverride` takes
    /// it: see [`disguise`]. Set when it starts.
    disguise: Mutex<Option<Arc<Value>>>,
    /// Plain HTTP requests, for [`Browse::plain`]: set up on the first, or why they can't be.
    plain: std::sync::OnceLock<Result<crate::plain::Plain, String>>,
}

/// A tab ssoxy left open in the user's browser.
#[derive(Clone)]
enum Held {
    Cdp(Tab),
    Extension { tab: i64, url: Url },
}

impl Browser {
    pub fn new(kind: BrowserKind, lang: Option<String>, extension_method: bool) -> Arc<Browser> {
        let b = Arc::new(Browser {
            kind,
            extension_method,
            lang,
            dedicated: Default::default(),
            user: Default::default(),
            tabs: Semaphore::new(TABS),
            paced: Default::default(),
            last_use: Mutex::new(Instant::now()),
            held: Default::default(),
            next_held: AtomicU64::new(0),
            denied: Default::default(),
            temp: Default::default(),
            notice: Default::default(),
            reach: Default::default(),
            disguise: Default::default(),
            plain: Default::default(),
            profile: Default::default(),
        });
        tokio::spawn(close_when_idle(Arc::downgrade(&b)));
        b
    }

    pub fn kind(&self) -> BrowserKind {
        self.kind
    }

    /// Ends the run: the tabs held for the user close, ssoxy's own browser quits, so it saves
    /// its profile, and a temporary profile goes. The user's browser stays.
    pub async fn shutdown(&self) {
        let held: Vec<Held> = lock(&self.held).drain().map(|(_, h)| h).collect();
        for h in held {
            close_held(h).await;
        }
        self.close_dedicated(CLOSE).await;
        let temp = lock(&self.temp).take();
        if let Some(dir) = temp {
            let dir = dir.keep();
            // The browser may take a moment to let go of its files.
            for _ in 0..20 {
                if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }

    /// Whether this run fell back to a temporary profile, because another process held ssoxy's.
    pub fn on_temporary_profile(&self) -> bool {
        lock(&self.temp).is_some()
    }

    /// Whether the extension's host listens and DevTools answers, looked at off the async
    /// threads (both touch the file system or a socket) and kept for [`REACH_FOR`].
    async fn reach(&self) -> Reach {
        if let Some((at, r)) = lock(&self.reach).clone()
            && at.elapsed() < REACH_FOR
        {
            return r;
        }
        let kind = self.kind;
        let r = tokio::task::spawn_blocking(move || Reach {
            extension: ssoxy_extension::reachable().err().map(|e| format!("{e:#}")),
            devtools: cdp::endpoint(kind).err().map(|e| e.to_string()),
        })
        .await
        .unwrap_or(Reach {
            extension: Some("ssoxy could not look for the extension".into()),
            devtools: Some("ssoxy could not look for the user's browser".into()),
        });
        *lock(&self.reach) = Some((Instant::now(), r.clone()));
        r
    }

    /// The connection to `via`, made on first use and again after the browser went away. The
    /// user's browser stays connected while ssoxy-webtools runs: each new connection would ask
    /// them to click Allow again. One attempt at a time: callers wait for it and share its
    /// outcome, and a denial stands for [`DENIED_FOR`].
    async fn mux(&self, via: Via) -> Result<Arc<Mux>> {
        match via {
            // A wait past a second is the user's Allow dialog, here or in another call.
            Via::User => {
                let what = format!(
                    "Waiting for the user to click Allow in {}'s remote debugging dialog",
                    self.kind.name()
                );
                let connected = self.connected(via);
                crate::tools::reporting(&what, Duration::from_secs(1), connected).await
            }
            Via::Dedicated => self.connected(via).await,
        }
    }

    async fn connected(&self, via: Via) -> Result<Arc<Mux>> {
        let slot = match via {
            Via::Dedicated => &self.dedicated,
            Via::User => &self.user,
        };
        let mut mux = slot.lock().await;
        if let Some(m) = mux.as_ref().filter(|m| !m.is_closed()) {
            return Ok(m.clone());
        }
        if via == Via::User
            && let Some(why) = self.denied()
        {
            bail!("{why}");
        }
        match self.connect(via).await {
            Ok(m) => {
                let m = Arc::new(m);
                if via == Via::Dedicated {
                    *lock(&self.disguise) = Some(Arc::new(disguise(&m, self.kind).await?));
                }
                *mux = Some(m.clone());
                Ok(m)
            }
            // Only the user's answer to the dialog stands: a stale `DevToolsActivePort` or a
            // policy says nothing about what they want.
            Err(e) if e.is::<Denied>() => {
                let why = format!(
                    "{e:#} ssoxy won't ask again for {} minutes.",
                    DENIED_FOR.as_secs() / 60
                );
                *lock(&self.denied) = Some((Instant::now(), why.clone()));
                Err(anyhow!(why))
            }
            Err(e) => Err(e),
        }
    }

    /// Why the user's browser is off limits for now: their recent denial.
    fn denied(&self) -> Option<String> {
        lock(&self.denied)
            .as_ref()
            .filter(|(at, _)| at.elapsed() < DENIED_FOR)
            .map(|(_, why)| why.clone())
    }

    async fn connect(&self, via: Via) -> Result<Mux> {
        let kind = self.kind;
        tokio::task::spawn_blocking(move || {
            ssoxy_devtools::check_policies_once(|| cdp::check_policies(kind))
        })
        .await
        .context("policy check panicked")??;
        match via {
            Via::User => {
                let (port, path) = cdp::endpoint(kind)?;
                ssoxy_core::notify::tell(
                    "needs you to click Allow",
                    &format!(
                        "click Allow in {}'s \"Allow remote debugging?\" dialog so ssoxy can load \
                         pages for your agent; it asks once while ssoxy-webtools runs",
                        kind.name()
                    ),
                );
                Mux::connect(port, &path, cdp::APPROVAL).await.map_err(|e| {
                    let refused = matches!(e, ConnectError::Refused(_));
                    let e = cdp::connect_error(kind, e);
                    match refused {
                        true => Denied(format!("{e:#}")).into(),
                        false => e,
                    }
                })
            }
            Via::Dedicated => {
                let dir = profile_dir(kind)?;
                match self.launch(&dir, true).await {
                    Ok(mux) => {
                        hold_profile(&dir);
                        Ok(mux)
                    }
                    Err(e) if e.is::<InUse>() => {
                        // A fresh private folder (0700 on Unix), not a name another user could
                        // guess and create first.
                        let temp = tempfile::Builder::new()
                            .prefix("ssoxy-webtools-")
                            .tempdir()
                            .context("creating a temporary profile")?;
                        let mux = self.launch(temp.path(), true).await?;
                        *lock(&self.temp) = Some(temp);
                        *lock(&self.notice) = Some(format!(
                            "Another program holds ssoxy's own {} profile (another ssoxy-webtools, \
                             or a `ssoxy-webtools login` window), so this run uses a temporary \
                             profile, without that profile's sign-ins, deleted on exit.",
                            kind.name()
                        ));
                        Ok(mux)
                    }
                    got => got,
                }
            }
        }
    }

    /// Starts the browser on the profile `dir`, without a window when `headless`, and checks
    /// that it answers.
    async fn launch(&self, dir: &Path, headless: bool) -> Result<Mux> {
        let name = self.kind.name();
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let exe = cdp::executable(self.kind)?;
        let lang = self.lang.as_ref().map(|l| format!("--lang={l}"));
        // As in `ssoxy-devtools`: restore session cookies. And no `navigator.webdriver`, which
        // `--headless` and the pipe turn on (ADR 0023).
        let mut flags = vec![
            "--restore-last-session",
            "--disable-blink-features=AutomationControlled",
        ];
        if headless {
            // No window, on a desktop's screen rather than headless mode's 800x600.
            flags.extend([
                "--headless",
                "--screen-info={1920x1080}",
                "--window-size=1920,1040",
            ]);
        }
        flags.extend(lang.as_deref());
        let mux = Mux::launch(&exe, dir, &flags)?;
        let Err(e) = mux
            .call("Browser.getVersion", json!({}), None, cdp::ANSWER)
            .await
        else {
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
        if code == Some(cdp::PROFILE_IN_USE) {
            return Err(InUse.into());
        }
        Err(anyhow!(
            "{name} exited at once{} when started on {}.",
            code.map(|c| format!(" (code {c})")).unwrap_or_default(),
            dir.display()
        ))
    }

    /// Waits until `host` has had [`PACE`] since its last page load, and books the next one.
    async fn pace(&self, host: &str) {
        let wait = {
            let mut paced = lock(&self.paced);
            let now = Instant::now();
            let next = paced.get(host).map_or(now, |t| (*t + PACE).max(now));
            paced.insert(host.to_owned(), next);
            next - now
        };
        tokio::time::sleep(wait).await;
    }

    /// Quits ssoxy's own profile; the user's browser is theirs and stays as it is.
    async fn close_dedicated(&self, within: Duration) {
        if let Some(m) = self.dedicated.lock().await.take() {
            m.close(within).await;
            if lock(&self.temp).is_none() {
                let _ = profile_dir(self.kind).map(|dir| let_go(&dir));
            }
        }
    }

    /// ssoxy's own profile, for a page load in it: shared with other loads, never with a
    /// sign-in window. A wait for one says what it waits for.
    async fn profile(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        let what = format!(
            "Waiting for the user to finish in ssoxy's {} window",
            self.kind.name()
        );
        crate::tools::reporting(&what, Duration::from_secs(1), self.profile.read()).await
    }

    /// The window of [`Browse::sign_in`], on a browser of its own that ends with it.
    async fn signing_in(&self, mux: &Arc<Mux>, url: &Url, marks: &Marks) -> Result<SignedIn> {
        let tab = Tab::open(mux.clone(), Via::Dedicated, false, None).await?;
        // The window's start page, and tabs the profile restored, go: only the site is left.
        if let Ok(v) = mux
            .call("Target.getTargets", json!({}), None, COMMAND)
            .await
        {
            for t in v["targetInfos"].as_array().into_iter().flatten() {
                if t["type"] == "page" && t["targetId"] != tab.target.as_str() {
                    let params = json!({ "targetId": t["targetId"] });
                    let _ = mux.call("Target.closeTarget", params, None, COMMAND).await;
                }
            }
        }
        tab.call("Page.navigate", json!({ "url": url.as_str() }))
            .await?;
        let _ = tab.front().await;
        let deadline = Instant::now() + SIGN_IN_WITHIN;
        let mut needed = false;
        while Instant::now() < deadline {
            tokio::time::sleep(SIGN_IN_POLL).await;
            if mux.is_closed() || !tab.exists().await {
                return Ok(SignedIn::Closed);
            }
            // A navigation in flight, as the user signs in: look again.
            let Ok(look) = tab.check(marks).await else {
                continue;
            };
            if marks.needs_user(&look) {
                needed = true;
            } else if needed
                && look.url.host_str() == url.host_str()
                && look.state.starts_with("complete")
            {
                return Ok(SignedIn::Done);
            }
        }
        Ok(SignedIn::TimedOut)
    }

    /// Keeps `tab` for the user, as [`Page::held`].
    fn hold(&self, tab: Held) -> u64 {
        let id = self.next_held.fetch_add(1, Ordering::Relaxed) + 1;
        lock(&self.held).insert(id, tab);
        id
    }

    fn held(&self, id: u64) -> Result<Held> {
        lock(&self.held)
            .get(&id)
            .cloned()
            .context("ssoxy no longer holds that tab")
    }
}

/// ssoxy-webtools' own profile of `kind`, next to ssoxy-devtools' and apart from it
/// (`<browser>-webtools`): neither locks the other out, and the sessions a user keeps for
/// ssoxy-devtools stay out of a profile an agent drives. `SSOXY_USER_DATA_DIR` replaces it.
pub fn profile_dir(kind: BrowserKind) -> Result<PathBuf> {
    let dir = ssoxy_devtools::dedicated_dir(kind)?;
    if std::env::var_os(cdp::USER_DATA_DIR_ENV).is_some() {
        return Ok(dir);
    }
    Ok(dir.with_file_name(format!("{}-webtools", kind.id())))
}

/// The file naming the ssoxy-webtools process whose browser has ssoxy's profile at `dir` open,
/// so `ssoxy-webtools login` can say which: Chrome's own lock names no process on Windows.
pub fn pid_file(dir: &Path) -> PathBuf {
    dir.with_extension("pid")
}

/// Notes that this process's browser has the profile at `dir` open.
fn hold_profile(dir: &Path) {
    let _ = std::fs::write(pid_file(dir), std::process::id().to_string());
}

/// Notes that this process's browser no longer has the profile at `dir` open.
fn let_go(dir: &Path) {
    let file = pid_file(dir);
    if holder(dir) == Some(std::process::id()) {
        let _ = std::fs::remove_file(file);
    }
}

/// The running ssoxy-webtools process whose browser has the profile at `dir` open, if one does:
/// a server killed before it let the profile go is no holder.
pub fn holder(dir: &Path) -> Option<u32> {
    let pid = std::fs::read_to_string(pid_file(dir))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    ssoxy_core::browser::running_as_us(pid).then_some(pid)
}

/// ssoxy's own profile is in use by another process.
#[derive(Debug)]
struct InUse;

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another process holds the profile")
    }
}

impl std::error::Error for InUse {}

impl Browser {
    /// [`Browse::open`] once: an [`Escaped`] error when the page left the session's hosts.
    async fn open_once(&self, url: &Url, load: &Load) -> Result<Page> {
        if !load.paced {
            self.pace(url.host_str().unwrap_or_default()).await;
        }
        // The profile before a tab: loads waiting out a sign-in window must not hold the tabs
        // that loads in the user's browser need.
        let _profile = match load.via {
            Via::Dedicated => Some(self.profile().await),
            Via::User => None,
        };
        let _tab = self.tabs.acquire().await?;
        *lock(&self.last_use) = Instant::now();
        let hold = load.hold && load.via == Via::User && !load.isolated;
        // Why the extension didn't read the page, when it was asked to.
        let mut by_extension = None;
        if load.via == Via::User && !load.isolated {
            let reach = self.reach().await;
            if reach.extension.is_none() {
                match self.through_extension(url, load, hold, &reach).await {
                    Ok(page) => return Ok(page),
                    Err(e) if e.is::<Escaped>() => return Err(e),
                    // A site not allowed in the extension: DevTools, when the browser takes it.
                    Err(e) => match reach.devtools.or_else(|| self.denied()) {
                        Some(_) => return Err(self.not_allowed(url, &e).unwrap_or(e)),
                        None => by_extension = Some(e),
                    },
                }
            }
        }
        let mux = match (self.mux(load.via).await, by_extension) {
            // The extension's own failure is the answer under its method.
            (Err(e), Some(first)) => {
                return Err(match self.extension_method {
                    true => self.not_allowed(url, &first).unwrap_or(first),
                    false => e,
                });
            }
            (mux, _) => mux?,
        };
        let disguise = match load.via {
            Via::Dedicated => lock(&self.disguise).clone(),
            Via::User => None,
        };
        let tab = Tab::open(mux, load.via, load.isolated, disguise.as_deref()).await?;
        let page = tab.load(url, load).await;
        *lock(&self.last_use) = Instant::now();
        match page {
            Ok(mut page) if hold && load.marks.needs_user(&page) => {
                // The user drives the tab from here: their sign-in may take them anywhere.
                tab.unguard().await;
                page.held = Some(self.hold(Held::Cdp(tab)));
                Ok(page)
            }
            page => {
                tab.close().await;
                page
            }
        }
    }

    /// The extension's refusal (`extension`) of a site the user hasn't allowed in it, under the
    /// extension method: `browser_unreachable`, with the extension's own text as what to ask
    /// the user. `None` for any other failure.
    fn not_allowed(&self, url: &Url, extension: &anyhow::Error) -> Option<anyhow::Error> {
        let refused = (extension.chain())
            .find_map(|e| e.downcast_ref::<ssoxy_extension::NotAllowed>())
            .filter(|_| self.extension_method)?;
        let host = url.host_str().unwrap_or_default();
        let message = format!("the user hasn't allowed {host} in the ssoxy extension");
        let f = Failure::new(Code::BrowserUnreachable, message)
            .agent("Ask the user (see `user`), or use another source.")
            .user(refused.to_string());
        Some(f.into())
    }

    /// Loads `url` through the ssoxy extension, in a background tab of the user's browser that
    /// it keeps only for a page at one of the marks' stop paths.
    async fn through_extension(
        &self,
        url: &Url,
        load: &Load,
        hold: bool,
        reach: &Reach,
    ) -> Result<Page> {
        let v = extension(url, read_args(load, json!({ "keep": hold }))).await?;
        let mut page = page_from(&v, url);
        let kept = v["tab"].as_i64().map(|tab| Held::Extension {
            tab,
            url: url.clone(),
        });
        if v["escaped"] == true || outside(&load.scope, &page.url) {
            if let Some(held) = kept {
                drop_held(held);
            }
            // The extension read nothing there, but the request already went out with the
            // user's cookies: the browser follows a redirect before the extension sees it.
            // What remains loads without them, over DevTools when the user lets ssoxy in,
            // else in ssoxy's profile.
            let via = match reach.devtools.is_none() && self.denied().is_none() {
                true => Via::User,
                false => Via::Dedicated,
            };
            return Err(Escaped { to: page.url, via }.into());
        }
        if let Some(held) = kept {
            match load.marks.needs_user(&page) {
                true => page.held = Some(self.hold(held)),
                false => drop_held(held),
            }
        }
        Ok(page)
    }
}

impl Browse for Browser {
    async fn plain(&self, url: &Url) -> Result<Option<Page>> {
        // Paced first, so a page that then loads in a browser has had its turn either way.
        self.pace(url.host_str().unwrap_or_default()).await;
        let plain = (self.plain).get_or_init(|| {
            crate::plain::Plain::new(self.lang.as_deref()).map_err(|e| format!("{e:#}"))
        });
        let plain = plain.as_ref().map_err(|e| anyhow!("{e}"))?;
        plain.get(url).await
    }

    async fn open(&self, url: &Url, load: Load) -> Result<Page> {
        match self.open_once(url, &load).await {
            Err(e) => match e.downcast::<Escaped>() {
                // The rest of the way in a context of its own, without the session.
                Ok(Escaped { to, via }) => {
                    let load = Load {
                        via,
                        isolated: true,
                        hold: false,
                        paced: false,
                        ..load
                    };
                    self.open_once(&to, &load).await
                }
                Err(e) => Err(e),
            },
            page => page,
        }
    }

    async fn unreachable(&self, private: bool) -> Option<String> {
        let reach = self.reach().await;
        if reach.extension.is_none() && !private {
            return None;
        }
        if let Some(why) = self.denied() {
            return Some(why);
        }
        let devtools = reach.devtools?;
        Some(match (private, reach.extension) {
            (false, Some(extension)) if self.extension_method => extension,
            (false, _) => format!(
                "{devtools} Or install the ssoxy browser extension there (`ssoxy-extension \
                 install`) and allow the site in it."
            ),
            // How to turn remote debugging on would point the extension's user the wrong way.
            (true, _) if self.extension_method => "the page loads there in a private tab, \
                without the user's session, which only DevTools opens, and DevTools is off: the \
                ssoxy extension can't open one."
                .into(),
            (true, _) => devtools,
        })
    }

    async fn seed(&self, host: &str, cookies: Vec<Cookie>) -> Result<()> {
        // Partitioned (CHIPS) cookies belong to another top-level site's embeds: left out.
        let params: Vec<Value> = cookies
            .iter()
            .filter(|c| c.partition_key.is_none())
            .filter_map(|c| cookie_param(c, host))
            .collect();
        if params.is_empty() {
            return Ok(());
        }
        let _profile = self.profile().await;
        let mux = self.mux(Via::Dedicated).await?;
        mux.call(
            "Storage.setCookies",
            json!({ "cookies": params }),
            None,
            COMMAND,
        )
        .await?;
        Ok(())
    }

    async fn front(&self, id: u64) -> Result<()> {
        let held = self.held(id).map_err(|_| Gone)?;
        let got = match &held {
            Held::Cdp(tab) => tab.front().await,
            Held::Extension { tab, url } => extension(url, json!({ "tab": tab, "op": "front" }))
                .await
                .map(drop),
        };
        match got {
            Err(e) => Err(gone_or(&held, e).await),
            ok => ok,
        }
    }

    async fn peek(&self, id: u64, how: Peek) -> Result<Page> {
        let held = self.held(id).map_err(|_| Gone)?;
        let got = match (&held, how) {
            (Held::Cdp(tab), how) => match how {
                Peek::Check(marks) => tab.check(&marks).await,
                Peek::Read(url, load) => tab.revisit(&url, &load).await,
                Peek::Snapshot => tab.read(&blank(), &Load::default()).await,
            },
            (Held::Extension { tab, url }, how) => {
                let mut args = match how {
                    Peek::Check(marks) => json!({ "op": "check", "marks": marks.html() }),
                    Peek::Read(to, load) => read_args(
                        &load,
                        json!({ "op": "read", "settle": true, "goto": to.as_str() }),
                    ),
                    Peek::Snapshot => json!({ "op": "read" }),
                };
                args["tab"] = json!(tab);
                match extension(url, args).await {
                    Ok(v) if v["escaped"] == true => Err(anyhow!(
                        "the page went on to a host outside the user's session"
                    )),
                    Ok(v) => Ok(page_from(&v, url)),
                    Err(e) => Err(e),
                }
            }
        };
        let got = match got {
            Err(e) => Err(gone_or(&held, e).await),
            page => page,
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

    fn notice(&self) -> Option<String> {
        lock(&self.notice).take()
    }

    async fn sign_in(&self, url: &Url, marks: Arc<Marks>) -> Result<SignedIn> {
        let _own = self.profile.write().await;
        self.close_dedicated(CLOSE).await;
        let temp = lock(&self.temp).as_ref().map(|t| t.path().to_owned());
        let dir = match temp.clone() {
            Some(dir) => dir,
            None => profile_dir(self.kind)?,
        };
        // Tests and CI open nothing on screen: the same browser, without its window.
        let mux = Arc::new(self.launch(&dir, ssoxy_core::browser::no_open()).await?);
        if temp.is_none() {
            hold_profile(&dir);
        }
        let got = self.signing_in(&mux, url, &marks).await;
        // It quits as the headless one does, so the profile keeps what the user did.
        mux.close(CLOSE).await;
        if temp.is_none() {
            let_go(&dir);
        }
        *lock(&self.last_use) = Instant::now();
        got
    }
}

/// `e`, a call on `held` that failed, as [`Gone`] when the tab is no longer there.
async fn gone_or(held: &Held, e: anyhow::Error) -> anyhow::Error {
    let gone = match held {
        // A closed tab's session answers like any failed call (-32001): ask the browser.
        Held::Cdp(tab) => tab.mux.is_closed() || !tab.exists().await,
        // The extension let the tab go: closed by the user, or a read that failed.
        Held::Extension { .. } => format!("{e:#}").contains("does not keep that tab"),
    };
    match gone {
        true => Gone.into(),
        false => e,
    }
}

/// Closes a tab ssoxy held, in the background.
fn drop_held(held: Held) {
    tokio::spawn(close_held(held));
}

async fn close_held(held: Held) {
    match held {
        Held::Cdp(tab) => tab.close().await,
        Held::Extension { tab, url } => {
            let _ = extension(&url, json!({ "tab": tab, "op": "close" })).await;
        }
    }
}

/// The `read` the ssoxy extension gets for `load`, plus `extra`'s keys.
fn read_args(load: &Load, extra: Value) -> Value {
    let mut read = json!({
        "ready": load.ready,
        "scroll": load.scroll,
        "linked": load.linked,
        "stop": load.marks.stops(),
        // Where the tab may be when it is read; the extension reads nothing elsewhere.
        "scope": (!load.isolated).then(|| load.scope.patterns()),
    });
    if let (Some(read), Value::Object(extra)) = (read.as_object_mut(), extra) {
        read.extend(extra);
    }
    read
}

/// Asks the ssoxy extension in the user's browser about `url`'s page: to read it in a
/// background tab, or something about a tab it keeps (`read.tab`, `read.op`).
async fn extension(url: &Url, read: Value) -> Result<Value> {
    let target = url.clone();
    tokio::task::spawn_blocking(move || ssoxy_extension::read_page(&target, &read)).await?
}

/// The [`Page`] a tab read, as `{url, title, html, status, type, linked, pdf}`, `pdf` in base64.
fn page_from(v: &Value, asked: &Url) -> Page {
    use base64::Engine as _;
    let pdf = v["pdf"].as_str();
    Page {
        linked: v["linked"].as_str().map(str::to_owned),
        pdf: pdf.and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()),
        url: v["url"]
            .as_str()
            .and_then(|u| Url::parse(u).ok())
            .unwrap_or_else(|| asked.clone()),
        status: v["status"].as_u64().unwrap_or_default() as u16,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        content_type: v["type"].as_str().unwrap_or("text/html").to_owned(),
        html: v["html"].as_str().unwrap_or_default().to_owned(),
        held: None,
        state: v["state"].as_str().unwrap_or_default().to_owned(),
    }
}

/// A cookie of `host`'s as CDP's `Network.CookieParam`: a domain cookie (`.example.com`) by its
/// domain, a host-only one by a URL on its host, as a `domain` would widen it to the
/// subdomains. Nothing for a cookie that doesn't belong to `host`.
fn cookie_param(c: &Cookie, host: &str) -> Option<Value> {
    let domain = c.domain.trim_start_matches('.');
    let applies = match c.domain.starts_with('.') {
        true => host == domain || host.ends_with(&format!(".{domain}")),
        false => host == domain,
    };
    // A domain cookie on a single label would reach every such host; a host-only one is set by
    // URL (`localhost`, `wiki`, `127.0.0.1`, `[::1]`, as Chrome stores them) and can't widen.
    if !applies || (c.domain.starts_with('.') && !domain.contains('.')) {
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

/// Quits ssoxy's own profile once nothing has used it for [`IDLE`].
async fn close_when_idle(b: std::sync::Weak<Browser>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let Some(b) = b.upgrade() else { return };
        let idle = lock(&b.last_use).elapsed() > IDLE;
        if idle && b.tabs.available_permits() == TABS {
            b.close_dedicated(Duration::from_secs(5)).await;
        }
    }
}

/// A tab ssoxy opened. It closes when the last copy of it goes, unless closed already, so a
/// tool call cancelled mid-load leaves no tab behind.
#[derive(Clone)]
struct Tab {
    mux: Arc<Mux>,
    target: String,
    session: String,
    open: Arc<Open>,
}

/// What closing a tab takes: its target, its session's events, and the browser context it has
/// to itself, if any.
struct Open {
    mux: Arc<Mux>,
    target: String,
    session: String,
    context: Option<String>,
    closed: std::sync::atomic::AtomicBool,
}

impl Open {
    async fn close(&self) {
        self.mux.unlisten(&self.session);
        if !self.closed.swap(true, Ordering::Relaxed) {
            close_target(&self.mux, &self.target, self.context.as_deref()).await;
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.mux.unlisten(&self.session);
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
    /// A new tab. `isolated` puts it in a new browser context, like a private window: no
    /// cookies, storage or cache from the profile, and disposed with the tab. `disguise`, the
    /// user agent and client hints it shows sites, as [`disguise`] makes them.
    async fn open(
        mux: Arc<Mux>,
        via: Via,
        isolated: bool,
        disguise: Option<&Value>,
    ) -> Result<Tab> {
        let context = match isolated {
            true => {
                let params = json!({ "disposeOnDetach": true });
                let made = mux
                    .call("Target.createBrowserContext", params, None, COMMAND)
                    .await?;
                made["browserContextId"].as_str().map(str::to_owned)
            }
            false => None,
        };
        // In the user's browser, a background tab, so their window keeps its focus; an isolated
        // one also stays out of their tab strip.
        let mut params = json!({ "url": "about:blank", "background": via == Via::User });
        if let Some(id) = &context {
            params["browserContextId"] = json!(id);
            params["hidden"] = json!(via == Via::User);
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
            context,
            closed: Default::default(),
        });
        let tab = Tab {
            mux,
            target,
            session,
            open,
        };
        if let Some(d) = disguise {
            tab.call("Emulation.setUserAgentOverride", d.clone())
                .await?;
        }
        Ok(tab)
    }

    /// Stops the tab's top-level requests to hosts outside `scope` before they go out:
    /// `Fetch` pauses each one, each redirect hop included, and one outside is failed and kept.
    /// The first host it stopped, once it has.
    async fn guard(&self, scope: &Scope) -> Result<Arc<Mutex<Option<Url>>>> {
        let left: Arc<Mutex<Option<Url>>> = Arc::default();
        let mut events = self.mux.events(&self.session);
        let (mux, session, main) = (self.mux.clone(), self.session.clone(), self.target.clone());
        let (scope, out) = (scope.clone(), left.clone());
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if ev["method"] != "Fetch.requestPaused" {
                    continue;
                }
                let p = &ev["params"];
                let to = p["request"]["url"]
                    .as_str()
                    .and_then(|u| Url::parse(u).ok());
                // The tab's own page only: frames keep loading as the page asks.
                let stop = p["frameId"].as_str() == Some(main.as_str())
                    && to.as_ref().is_some_and(|u| outside(&scope, u));
                let id = p["requestId"].clone();
                let (method, params) = match (stop, to) {
                    (true, Some(to)) => {
                        lock(&out).get_or_insert(to);
                        let reason = "BlockedByClient";
                        (
                            "Fetch.failRequest",
                            json!({ "requestId": id, "errorReason": reason }),
                        )
                    }
                    _ => ("Fetch.continueRequest", json!({ "requestId": id })),
                };
                let _ = mux.call(method, params, Some(&session), COMMAND).await;
            }
        });
        let patterns = json!([{ "resourceType": "Document", "requestStage": "Request" }]);
        self.call("Fetch.enable", json!({ "patterns": patterns }))
            .await?;
        Ok(left)
    }

    /// Lets the tab go anywhere again, for the user to drive.
    async fn unguard(&self) {
        self.mux.unlisten(&self.session);
        let _ = self.call("Fetch.disable", json!({})).await;
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.mux
            .call(method, params, Some(&self.session), COMMAND)
            .await
    }

    async fn eval(&self, expression: &str) -> Result<Value> {
        let params =
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        let v = self.call("Runtime.evaluate", params).await?;
        if let Some(ex) = v.get("exceptionDetails") {
            bail!("{}", ex["text"].as_str().unwrap_or("script failed"));
        }
        Ok(v["result"]["value"].clone())
    }

    async fn load(&self, url: &Url, load: &Load) -> Result<Page> {
        let left = match load.isolated {
            true => None,
            false => Some(self.guard(&load.scope).await?),
        };
        let left = || left.as_ref().and_then(|l| lock(l).clone());
        let escaped = |to: Url| -> anyhow::Error { Escaped { to, via: load.via }.into() };
        let nav = self
            .call("Page.navigate", json!({ "url": url.as_str() }))
            .await;
        if let Some(to) = left() {
            return Err(escaped(to));
        }
        if let Some(err) = nav?["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("{} did not load: {err}", crate::page::short(url.as_str()));
        }
        self.settle(load).await?;
        if let Some(to) = left() {
            return Err(escaped(to));
        }
        let page = self.read(url, load).await?;
        // A page can change its address without a request (`history.pushState`).
        if !load.isolated && outside(&load.scope, &page.url) {
            return Err(escaped(page.url));
        }
        Ok(page)
    }

    /// The held tab's page at `url` once it has its content: where the user left it, or `url`
    /// loaded again in the same tab when they ended up elsewhere.
    async fn revisit(&self, url: &Url, load: &Load) -> Result<Page> {
        let here = self.eval("location.href").await?;
        if here.as_str() == Some(url.as_str()) {
            self.settle(load).await?;
            return self.read(url, load).await;
        }
        let page = self.load(url, load).await;
        // Let the user's tab go anywhere again.
        self.unguard().await;
        page
    }

    /// The tab's address, title and status, and which of `marks`' HTML markers it holds, in
    /// place of its HTML: enough to tell whether it still needs the user. Its ready state and
    /// text length tell whether it changed since.
    async fn check(&self, marks: &Marks) -> Result<Page> {
        let html = serde_json::to_string(&marks.html()).expect("strings serialize");
        let v = self
            .eval(&format!(
                "(() => {{ const h = document.documentElement.outerHTML; return {{ \
                 url: location.href, title: document.title, type: document.contentType, \
                 status: globalThis.performance?.getEntriesByType?.('navigation')?.[0]?.responseStatus ?? 0, \
                 state: `${{document.readyState}} ${{document.body?.innerText.length ?? 0}}`, \
                 html: {html}.filter(m => h.includes(m)).join('\\n') }} }})()"
            ))
            .await?;
        Ok(page_from(&v, &blank()))
    }

    /// The page as it is now, after scrolling as `load` says, with the linked file it asks for.
    async fn read(&self, url: &Url, load: &Load) -> Result<Page> {
        for _ in 0..load.scroll.min(SCROLLS) {
            self.eval("window.scrollBy(0, innerHeight * 2)").await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        let mut v = self
            .eval(
                "({url: location.href, title: document.title, html: document.documentElement.outerHTML, \
                  status: globalThis.performance?.getEntriesByType?.('navigation')?.[0]?.responseStatus ?? 0, \
                  type: document.contentType})",
            )
            .await?;
        if let Some(sel) = &load.linked {
            let read = format!(
                "(async () => {{ try {{ const l = document.querySelector({sel:?}); \
                 if (!l?.href) return null; const r = await fetch(l.href); \
                 return r.ok ? await r.text() : null }} catch {{ return null }} }})()"
            );
            v["linked"] = self.eval(&read).await?;
        }
        // A PDF's bytes, as the page's own request for them gets them: with the tab's cookies.
        if v["type"] == "application/pdf" {
            let read = format!(
                "(async () => {{ try {{ const r = await fetch(location.href); if (!r.ok) return null; \
                 const b = await r.blob(); if (b.size > {}) return null; \
                 return await new Promise(ok => {{ const f = new FileReader(); \
                 f.onload = () => ok(f.result.split(',')[1] ?? ''); f.onerror = () => ok(null); \
                 f.readAsDataURL(b) }}) }} catch {{ return null }} }})()",
                crate::pdf::MAX_BYTES
            );
            v["pdf"] = self.eval(&read).await?;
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
            // A navigation in flight destroys the context the probe runs in; try again.
            let Ok(v) = self.eval(&probe).await else {
                continue;
            };
            let len = v[1].as_u64().filter(|&l| l > 0);
            // A PDF or an image has no DOM to wait for.
            let html = v[4].as_str().is_none_or(|t| t.contains("html"));
            // The probe runs between parser tasks: on a page that still streams in, `ready` can
            // match its first result, and a read then would get half the page.
            let ready = v[2] == true && v[0] != "loading";
            if ready || v[3] == true || !html {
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

    /// Whether the browser still has the tab: the user may have closed it.
    async fn exists(&self) -> bool {
        let params = json!({ "targetId": self.target });
        let info = self.mux.call("Target.getTargetInfo", params, None, COMMAND);
        info.await.is_ok()
    }

    /// Brings the tab to the front of its window, and the window to the front.
    async fn front(&self) -> Result<()> {
        let params = json!({ "targetId": self.target });
        self.mux
            .call("Target.activateTarget", params, None, COMMAND)
            .await
            .map(drop)
    }

    async fn close(&self) {
        self.open.close().await;
    }
}

/// What ssoxy's own browser behind `mux` tells sites it is: its own user agent and client hints,
/// read from it, less the marks of headless mode ([`disguised`]).
async fn disguise(mux: &Arc<Mux>, kind: BrowserKind) -> Result<Value> {
    let version = mux
        .call("Browser.getVersion", json!({}), None, COMMAND)
        .await?;
    let ua = (version["userAgent"].as_str()).context("the browser named no user agent")?;
    // Client hints are for secure contexts only, which a new tab's `about:blank` isn't.
    let tab = Tab::open(mux.clone(), Via::Dedicated, false, None).await?;
    let hints = async {
        tab.call("Page.navigate", json!({ "url": "chrome://version/" }))
            .await?;
        let read = "navigator.userAgentData.getHighEntropyValues(['architecture', 'bitness',                     'formFactors', 'fullVersionList', 'model', 'platformVersion', 'wow64'])";
        // Until the page commits, the tab is still on `about:blank`.
        let mut tries = 0;
        loop {
            match tab.eval(read).await {
                Err(_) if tries < 20 => tries += 1,
                got => break got,
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    .await;
    tab.close().await;
    Ok(disguised(ua, &hints?, kind))
}

/// `Emulation.setUserAgentOverride`'s parameters for the user agent `ua` and the client hints
/// `hints` (`navigator.userAgentData`'s high-entropy values) of headless `kind`: as the same
/// browser shows them with a window. Headless mode names itself `HeadlessChrome` in both.
fn disguised(ua: &str, hints: &Value, kind: BrowserKind) -> Value {
    let name = match kind {
        BrowserKind::Chrome => Some("Google Chrome"),
        BrowserKind::Edge => Some("Microsoft Edge"),
        BrowserKind::Brave => Some("Brave"),
        // They brand themselves as Chromium alone.
        BrowserKind::Chromium | BrowserKind::Vivaldi => None,
    };
    let brands = |list: &Value| -> Vec<Value> {
        (list.as_array().into_iter().flatten())
            .filter_map(|b| match b["brand"].as_str() {
                Some(brand) if brand.starts_with("Headless") => {
                    name.map(|n| json!({ "brand": n, "version": b["version"] }))
                }
                _ => Some(b.clone()),
            })
            .collect()
    };
    let mut meta = json!({
        "brands": brands(&hints["brands"]),
        "fullVersionList": brands(&hints["fullVersionList"]),
    });
    for key in [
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
    json!({
        "userAgent": ua.replace("HeadlessChrome/", "Chrome/"),
        "userAgentMetadata": meta,
    })
}

fn blank() -> Url {
    Url::parse("about:blank").expect("a valid URL")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_site_not_allowed_in_the_extension_asks_the_user_to_allow_it() {
        let text = "the ssoxy extension is not allowed to read pages for html.duckduckgo.com. \
                    Open https://html.duckduckgo.com in the browser, click the ssoxy extension \
                    icon and click \"Allow *.duckduckgo.com\".";
        let refused = anyhow::Error::from(ssoxy_extension::NotAllowed(text.into()));
        let url = Url::parse("https://html.duckduckgo.com/html/?q=x").unwrap();
        let b = Browser::new(BrowserKind::Chrome, None, true);
        let f = Failure::of(&b.not_allowed(&url, &refused).unwrap());
        assert_eq!(f.code, Code::BrowserUnreachable);
        assert_eq!(f.user.as_deref(), Some(text));
        assert!(!f.message.contains("Open https"), "{f:?}");
        assert!(!f.message.contains("DevTools"), "{f:?}");
        assert!(!f.to_string().contains("  "), "{f}");
        // DevTools is the user's method: what it says stands.
        let b = Browser::new(BrowserKind::Chrome, None, false);
        assert!(b.not_allowed(&url, &refused).is_none());
    }

    #[tokio::test]
    async fn any_other_extension_failure_keeps_its_own_text() {
        // No host listens there, so the extension fails without being asked anything.
        static NO_HOST: std::sync::Once = std::sync::Once::new();
        NO_HOST.call_once(|| {
            #[cfg(not(windows))]
            let none = std::env::temp_dir().join("ssoxy-webtools-no-host");
            #[cfg(windows)]
            let none = format!(r"\\.\pipe\ssoxy-webtools-no-host-{}", std::process::id());
            // SAFETY: no other test in this binary reads or writes the variable; its only
            // reader is the extension's connect, which this test alone reaches.
            unsafe { std::env::set_var("SSOXY_ENDPOINT", none) };
        });
        let b = Browser::new(BrowserKind::Chrome, None, true);
        let reach = Reach {
            extension: None,
            devtools: Some("remote debugging is off".into()),
        };
        *lock(&b.reach) = Some((Instant::now(), reach));
        let url = Url::parse("http://127.0.0.1:9/").unwrap();
        let load = Load {
            via: Via::User,
            ..Load::default()
        };
        let e = b.open_once(&url, &load).await.unwrap_err();
        let f = Failure::of(&e);
        assert_eq!(f.code, Code::Other, "{f:?}");
        assert!(!format!("{e:#}").contains("Allow"), "{e:#}");
    }

    #[tokio::test]
    async fn loads_waiting_for_a_sign_in_window_leave_the_tabs_free() {
        let b = Browser::new(BrowserKind::Chrome, None, false);
        let window = b.profile.write().await;
        // A host each, so pacing holds none of them back.
        let waiting: Vec<_> = (1..=TABS + 1)
            .map(|i| {
                let (b, url) = (b.clone(), format!("http://127.0.0.{i}:9/"));
                let url = Url::parse(&url).unwrap();
                tokio::spawn(async move { b.open_once(&url, &Load::default()).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Every load in ssoxy's profile waits for the window, and none holds a tab meanwhile,
        // so a load in the user's browser still gets one.
        assert!(waiting.iter().all(|w| !w.is_finished()));
        assert_eq!(b.tabs.available_permits(), TABS);
        waiting.iter().for_each(|w| w.abort());
        drop(window);
    }

    #[tokio::test]
    async fn why_the_users_browser_is_out_of_reach_follows_the_method() {
        let devtools = "remote debugging is off: open chrome://inspect/#remote-debugging";
        let browser = |extension_method: bool| {
            let b = Browser::new(BrowserKind::Chrome, None, extension_method);
            let reach = Reach {
                extension: Some("the browser is closed".into()),
                devtools: Some(devtools.into()),
            };
            *lock(&b.reach) = Some((Instant::now(), reach));
            b
        };
        let unreachable = async |extension_method: bool, private: bool| {
            browser(extension_method)
                .unreachable(private)
                .await
                .unwrap()
        };
        // The extension method: what keeps the extension away.
        assert_eq!(unreachable(true, false).await, "the browser is closed");
        // A private tab opens over DevTools only: with the extension, never how to turn it on.
        let private = unreachable(true, true).await;
        assert!(private.contains("only DevTools opens") && !private.contains("inspect"));
        assert_eq!(unreachable(false, true).await, devtools);
        let other = unreachable(false, false).await;
        assert!(other.starts_with(devtools) && other.contains("ssoxy-extension install"));
        // The user's recent Deny stands over both.
        let b = browser(true);
        *lock(&b.denied) = Some((Instant::now(), "Deny was clicked".into()));
        assert_eq!(b.unreachable(true).await.unwrap(), "Deny was clicked");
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
            "co.uk",
        ] {
            check_pattern(ok).unwrap();
        }
        // `webtools.allow` and `session` alike, with what the error says.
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
            "webtools.allow: \"*.com.br\" is a public suffix: name the site's own domain"
        );
    }

    #[test]
    fn webtools_has_a_profile_of_its_own() {
        let kind = BrowserKind::Chrome;
        let dir = profile_dir(kind).unwrap();
        match std::env::var_os(cdp::USER_DATA_DIR_ENV) {
            // Set, it is the one folder both tools use.
            Some(set) => assert_eq!(dir, PathBuf::from(set)),
            None => {
                let devtools = ssoxy_devtools::dedicated_dir(kind).unwrap();
                assert_eq!(dir, devtools.with_file_name("chrome-webtools"));
                assert_ne!(dir, devtools);
            }
        }
    }

    #[test]
    fn the_own_browser_names_itself_as_with_a_window() {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko)                   HeadlessChrome/158.0.8127.108 Safari/537.36";
        let list = |v: &str| {
            json!([
                { "brand": "Chromium", "version": v },
                { "brand": "Not/A)Brand", "version": "24" },
                { "brand": "HeadlessChrome", "version": v },
            ])
        };
        let hints = json!({
            "brands": list("158"),
            "fullVersionList": list("158.0.8127.108"),
            "platform": "Windows",
            "mobile": false,
            "uaFullVersion": "158.0.8127.108",
        });
        let d = disguised(ua, &hints, BrowserKind::Chrome);
        assert_eq!(
            d["userAgent"],
            ua.replace("HeadlessChrome/", "Chrome/").as_str()
        );
        let meta = &d["userAgentMetadata"];
        // The brand in its place, with its version; nothing CDP doesn't take.
        assert_eq!(
            meta["brands"][2],
            json!({ "brand": "Google Chrome", "version": "158" })
        );
        assert_eq!(meta["fullVersionList"][2]["brand"], "Google Chrome");
        assert_eq!(meta["platform"], "Windows");
        assert!(meta.get("uaFullVersion").is_none());
        // A browser with no brand of its own drops the headless one.
        let d = disguised(ua, &hints, BrowserKind::Chromium);
        assert_eq!(
            d["userAgentMetadata"]["brands"].as_array().unwrap().len(),
            2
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
