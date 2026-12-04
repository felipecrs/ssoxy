//! Loads pages in a real browser tab and reads back the DOM, over the DevTools protocol.
//!
//! Two browsers can load a page, reached as `ssoxy-devtools` reaches them
//! (docs/adr/0003-devtools-cookie-sources.md):
//!
//! - [`Via::Dedicated`]: ssoxy's own profile of the browser, started without a window on the
//!   first request and closed after a few idle minutes. Nothing shows on screen, and nobody
//!   clicks anything. `ssoxy-webtools login <url>` opens it in a window to sign in to a site once.
//!   It is an automated browser and says so (`navigator.webdriver`): ssoxy does not hide that, so
//!   sites that turn automated browsers away, Google among them, refuse it.
//! - [`Via::User`]: the user's running browser and everyday profile, in a background tab that
//!   closes once read. Through the ssoxy browser extension when it runs there, for the sites the
//!   user allowed in it (no dialog, no remote debugging); else over DevTools, through the browser's
//!   "Allow remote debugging?" dialog, answered once per run.
//!
//! [`Mode`] says which of them ssoxy-webtools may use; `tools` picks one per site.
//! See docs/adr/0017-web-tools.md for why pages are rendered and not fetched.
use crate::page::Page;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp::{self as cdp, mux::Mux};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use std::collections::HashMap;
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

/// How to load a page and tell that it has its content.
#[derive(Clone, Debug, Default)]
pub struct Load {
    pub via: Via,
    /// A CSS selector that matches once the content is in. Without one, the page is read once
    /// its text stops growing.
    pub ready: Option<String>,
    /// Scroll down this many screens before reading, for pages that load more as you scroll.
    pub scroll: u8,
    /// A global's path, such as `window.__NEXT_DATA__.props`, to read as JSON: the page's own
    /// app state. Checked by `sites` to be a path, never code.
    pub state: Option<String>,
    /// A CSS selector for a `<link>` or `<a>` whose target the page fetches, as its own scripts
    /// would, for a file the browser would download rather than show (an OpenSearch description).
    pub linked: Option<String>,
}

/// Something that loads pages. [`Browser`] in use; a fake in tests.
pub trait Browse: Send + Sync {
    fn open(&self, url: &Url, load: Load) -> impl Future<Output = Result<Page>> + Send;
    /// Why the user's browser cannot be reached, if it cannot: not running, or remote debugging
    /// off. Asks nothing of the user.
    fn unreachable(&self) -> Option<String>;
    /// Adds `cookies`, the user's session on a site, to ssoxy's own profile.
    fn seed(&self, cookies: Vec<Cookie>) -> impl Future<Output = Result<()>> + Send;
    /// Opens `url` in a tab of the user's browser, in front, for them to answer, and leaves it.
    fn show(&self, url: &Url) -> impl Future<Output = Result<()>> + Send;
}

pub struct Browser {
    kind: BrowserKind,
    dedicated: tokio::sync::Mutex<Option<Arc<Mux>>>,
    user: tokio::sync::Mutex<Option<Arc<Mux>>>,
    /// Tabs open now. An action's tab holds a permit too, so the idle close waits for it.
    pub(crate) tabs: Arc<Semaphore>,
    /// When each site's last page load started.
    paced: Mutex<HashMap<String, Instant>>,
    last_use: Mutex<Instant>,
}

impl Browser {
    pub fn new(kind: BrowserKind) -> Arc<Browser> {
        let b = Arc::new(Browser {
            kind,
            dedicated: Default::default(),
            user: Default::default(),
            tabs: Arc::new(Semaphore::new(TABS)),
            paced: Default::default(),
            last_use: Mutex::new(Instant::now()),
        });
        tokio::spawn(close_when_idle(Arc::downgrade(&b)));
        b
    }

    pub fn kind(&self) -> BrowserKind {
        self.kind
    }

    /// The connection to `via`, made on first use and again after the browser went away. The
    /// user's browser stays connected while ssoxy-webtools runs: each new connection would ask
    /// them to click Allow again.
    pub(crate) async fn mux(&self, via: Via) -> Result<Arc<Mux>> {
        let slot = match via {
            Via::Dedicated => &self.dedicated,
            Via::User => &self.user,
        };
        let mut mux = slot.lock().await;
        if let Some(m) = mux.as_ref().filter(|m| !m.is_closed()) {
            return Ok(m.clone());
        }
        let m = Arc::new(self.connect(via).await?);
        *mux = Some(m.clone());
        Ok(m)
    }

    async fn connect(&self, via: Via) -> Result<Mux> {
        let kind = self.kind;
        tokio::task::spawn_blocking(move || cdp::check_policies(kind))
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
                Mux::connect(port, &path, cdp::APPROVAL)
                    .await
                    .map_err(|e| cdp::connect_error(kind, e))
            }
            Via::Dedicated => {
                let dir = ssoxy_devtools::dedicated_dir(kind)?;
                std::fs::create_dir_all(&dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
                let exe = cdp::executable(kind)?;
                // As in `ssoxy-devtools`: restore session cookies, open no window.
                let mux = Mux::launch(
                    &exe,
                    &dir,
                    &["--headless", "--restore-last-session", "--lang=pt-BR,en"],
                )?;
                // Asked once, so a browser that quit at once says why.
                mux.call("Browser.getVersion", json!({}), None, cdp::ANSWER)
                    .await
                    .map_err(|e| match e.downcast_ref::<cdp::Stop>() {
                        Some(cdp::Stop::Closed) => anyhow::anyhow!(
                            "{} exited at once. If a window of the ssoxy {} profile is open \
                             (`ssoxy-webtools login`), close it: one browser at a time can use it.",
                            kind.name(),
                            kind.name()
                        ),
                        _ => e,
                    })?;
                Ok(mux)
            }
        }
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
    async fn close_dedicated(&self) {
        if let Some(m) = self.dedicated.lock().await.take() {
            m.close().await;
        }
    }
}

impl Browse for Browser {
    async fn open(&self, url: &Url, load: Load) -> Result<Page> {
        self.pace(url.host_str().unwrap_or_default()).await;
        let _tab = self.tabs.acquire().await?;
        *lock(&self.last_use) = Instant::now();
        if load.via == Via::User && extension_reachable() {
            match from_extension(url, &load).await {
                Ok(page) => return Ok(page),
                // A site not allowed in the extension: DevTools, when the browser takes it.
                Err(e) if cdp::endpoint(self.kind).is_err() => return Err(e),
                Err(_) => {}
            }
        }
        let mux = self.mux(load.via).await?;
        let tab = Tab::open(&mux, load.via).await?;
        let page = tab.load(url, load).await;
        tab.close().await;
        *lock(&self.last_use) = Instant::now();
        page
    }

    fn unreachable(&self) -> Option<String> {
        if extension_reachable() {
            return None;
        }
        cdp::endpoint(self.kind).err().map(|e| {
            format!(
                "{e} Or install the ssoxy browser extension there (`ssoxy-extension install`) and \
                 allow the site in it."
            )
        })
    }

    async fn seed(&self, cookies: Vec<Cookie>) -> Result<()> {
        // Partitioned (CHIPS) cookies belong to another top-level site's embeds: left out.
        let params: Vec<Value> = cookies
            .iter()
            .filter(|c| c.partition_key.is_none())
            .map(cookie_param)
            .collect();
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

    async fn show(&self, url: &Url) -> Result<()> {
        let mux = self.mux(Via::User).await?;
        let params = json!({ "url": url.as_str(), "background": false });
        mux.call("Target.createTarget", params, None, COMMAND)
            .await?;
        Ok(())
    }
}

/// Whether the ssoxy extension's host listens, in a browser the user runs.
fn extension_reachable() -> bool {
    ssoxy_extension::reachable().is_ok()
}

/// `url` read by the ssoxy extension in a background tab of the user's browser.
async fn from_extension(url: &Url, load: &Load) -> Result<Page> {
    let read = json!({
        "ready": load.ready,
        "scroll": load.scroll,
        "state": load.state,
        "linked": load.linked,
    });
    let target = url.clone();
    let v =
        tokio::task::spawn_blocking(move || ssoxy_extension::read_page(&target, &read)).await??;
    Ok(page_from(&v, url, v["state"].clone(), v["linked"].clone()))
}

/// The [`Page`] a tab read, as `{url, title, html, status, type}`.
fn page_from(v: &Value, asked: &Url, state: Value, linked: Value) -> Page {
    Page {
        state: (!state.is_null()).then_some(state),
        linked: linked.as_str().map(str::to_owned),
        url: v["url"]
            .as_str()
            .and_then(|u| Url::parse(u).ok())
            .unwrap_or_else(|| asked.clone()),
        status: v["status"].as_u64().unwrap_or_default() as u16,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        content_type: v["type"].as_str().unwrap_or("text/html").to_owned(),
        html: v["html"].as_str().unwrap_or_default().to_owned(),
    }
}

/// A cookie as CDP's `Network.CookieParam`: a domain cookie (`.example.com`) by its domain, a
/// host-only one by a URL on its host, as a `domain` would widen it to the subdomains.
fn cookie_param(c: &Cookie) -> Value {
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
    p
}

/// Quits ssoxy's own profile once nothing has used it for [`IDLE`].
async fn close_when_idle(b: std::sync::Weak<Browser>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let Some(b) = b.upgrade() else { return };
        let idle = lock(&b.last_use).elapsed() > IDLE;
        if idle && b.tabs.available_permits() == TABS {
            b.close_dedicated().await;
        }
    }
}

/// A tab ssoxy opened, and closes when done.
pub(crate) struct Tab<'a> {
    pub(crate) mux: &'a Mux,
    pub(crate) target: String,
    pub(crate) session: String,
}

impl<'a> Tab<'a> {
    pub(crate) async fn open(mux: &'a Mux, via: Via) -> Result<Tab<'a>> {
        // In the user's browser, a background tab, so their window keeps its focus.
        let params = json!({ "url": "about:blank", "background": via == Via::User });
        let made = mux
            .call("Target.createTarget", params, None, COMMAND)
            .await?;
        let target = made["targetId"].as_str().unwrap_or_default().to_owned();
        let params = json!({ "targetId": target, "flatten": true });
        let attached = mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await;
        let session = match attached {
            Ok(v) => v["sessionId"].as_str().unwrap_or_default().to_owned(),
            Err(e) => {
                let params = json!({ "targetId": target });
                let _ = mux.call("Target.closeTarget", params, None, COMMAND).await;
                return Err(e);
            }
        };
        Ok(Tab {
            mux,
            target,
            session,
        })
    }

    pub(crate) async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.mux
            .call(method, params, Some(&self.session), COMMAND)
            .await
    }

    pub(crate) async fn eval(&self, expression: &str) -> Result<Value> {
        let params =
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        let v = self.call("Runtime.evaluate", params).await?;
        if let Some(ex) = v.get("exceptionDetails") {
            bail!("{}", ex["text"].as_str().unwrap_or("script failed"));
        }
        Ok(v["result"]["value"].clone())
    }

    pub(crate) async fn load(&self, url: &Url, load: Load) -> Result<Page> {
        let nav = self
            .call("Page.navigate", json!({ "url": url.as_str() }))
            .await?;
        if let Some(err) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("{url} did not load: {err}");
        }
        self.settle(&load).await?;
        for _ in 0..load.scroll {
            self.eval("window.scrollBy(0, innerHeight * 2)").await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        let v = self
            .eval(
                "({url: location.href, title: document.title, html: document.documentElement.outerHTML, \
                  status: performance.getEntriesByType('navigation')[0]?.responseStatus ?? 0, \
                  type: document.contentType})",
            )
            .await?;
        let state = match &load.state {
            Some(path) => {
                let read = format!(
                    "(() => {{ try {{ return {path} ?? null }} catch {{ return null }} }})()"
                );
                self.eval(&read).await?
            }
            None => Value::Null,
        };
        let linked = match &load.linked {
            Some(sel) => {
                let read = format!(
                    "(async () => {{ try {{ const l = document.querySelector({sel:?}); \
                     if (!l?.href) return null; const r = await fetch(l.href); \
                     return r.ok ? await r.text() : null }} catch {{ return null }} }})()"
                );
                self.eval(&read).await?
            }
            None => Value::Null,
        };
        Ok(page_from(&v, url, state, linked))
    }

    /// Waits until the page has its content: `load.ready` matches, or, without one, the page's
    /// text stops growing once it has loaded, or for 3 s while it still loads. A loaded page whose text has not changed for 3 s is
    /// read even when `load.ready` never matched (a redirect, an empty result): what it waits for
    /// is not coming. Gives up after [`LOAD`] and reads what is there; the extractor then says
    /// what is missing.
    async fn settle(&self, load: &Load) -> Result<()> {
        let ready = load.ready.as_ref().map_or("false".to_owned(), |s| {
            format!("!!document.querySelector({s:?})")
        });
        let probe = format!(
            "[document.readyState, document.body?.innerText.length ?? 0, {ready}, location.pathname, document.contentType]"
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
            // A bot check never shows the content: read it at once and say so.
            let blocked = v[3]
                .as_str()
                .is_some_and(|p| p.contains("/sorry/") || p.contains("account-verification"));
            // A PDF or an image has no DOM to wait for.
            let html = v[4].as_str().is_none_or(|t| t.contains("html"));
            if v[2] == true || blocked || !html {
                return Ok(());
            }
            stable = if len.is_some() && len == last_len {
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

    pub(crate) async fn close(self) {
        let params = json!({ "targetId": self.target });
        let _ = self
            .mux
            .call("Target.closeTarget", params, None, COMMAND)
            .await;
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
