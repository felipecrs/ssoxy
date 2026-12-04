//! Loads pages in a real browser tab and reads back the DOM, over the DevTools protocol.
//!
//! Two ways to reach the browser, as `ssoxy-devtools` has (docs/adr/0003-devtools-cookie-sources.md):
//!
//! - `dedicated` (the default): ssoxy's own profile of the browser, started without a window on
//!   the first request and closed after a few idle minutes. Nothing shows on screen, and nobody
//!   clicks anything. `ssoxy-web login <url>` opens it in a window to sign in to a site once.
//! - `running`: the user's running browser and everyday profile, through its "Allow remote
//!   debugging?" dialog, answered once per run. Pages open in background tabs there.
//!
//! See docs/adr/0016-web-tools.md for why pages are rendered and not fetched.
use crate::page::Page;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp::{self as cdp, mux::Mux};
use ssoxy_core::config::{BrowserKind, DevtoolsMode};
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
/// `ssoxy-web login` and `ssoxy-devtools --devtools dedicated`.
const IDLE: Duration = Duration::from_secs(300);
/// The least time between two page loads on one site: a person's pace, not a crawler's.
const PACE: Duration = Duration::from_millis(1500);

/// How to tell that a page has its content.
#[derive(Clone, Copy, Debug, Default)]
pub struct Load {
    /// A CSS selector that matches once the content is in. Without one, the page is read once
    /// its text stops growing.
    pub ready: Option<&'static str>,
    /// Scroll down this many screens before reading, for pages that load more as you scroll.
    pub scroll: u8,
}

/// Something that loads pages. [`Browser`] in use; a fake in tests.
pub trait Browse: Send + Sync {
    fn open(&self, url: &Url, load: Load) -> impl Future<Output = Result<Page>> + Send;
}

pub struct Browser {
    kind: BrowserKind,
    mode: DevtoolsMode,
    conn: tokio::sync::Mutex<Option<Conn>>,
    tabs: Semaphore,
    /// When each site's last page load started.
    paced: Mutex<HashMap<String, Instant>>,
    last_use: Mutex<Instant>,
}

struct Conn {
    mux: Arc<Mux>,
    /// The browser's own user agent without "Headless": see [`Browser::connect`].
    user_agent: Option<String>,
}

impl Browser {
    pub fn new(kind: BrowserKind, mode: DevtoolsMode) -> Arc<Browser> {
        let b = Arc::new(Browser {
            kind,
            mode,
            conn: Default::default(),
            tabs: Semaphore::new(TABS),
            paced: Default::default(),
            last_use: Mutex::new(Instant::now()),
        });
        if mode == DevtoolsMode::Dedicated {
            tokio::spawn(close_when_idle(Arc::downgrade(&b)));
        }
        b
    }

    pub fn kind(&self) -> BrowserKind {
        self.kind
    }

    /// The connection, made on first use and again after the browser went away.
    async fn mux(&self) -> Result<(Arc<Mux>, Option<String>)> {
        let mut conn = self.conn.lock().await;
        if let Some(c) = conn.as_ref().filter(|c| !c.mux.is_closed()) {
            return Ok((c.mux.clone(), c.user_agent.clone()));
        }
        let c = self.connect().await?;
        let out = (c.mux.clone(), c.user_agent.clone());
        *conn = Some(c);
        Ok(out)
    }

    async fn connect(&self) -> Result<Conn> {
        let kind = self.kind;
        tokio::task::spawn_blocking(move || cdp::check_policies(kind))
            .await
            .context("policy check panicked")??;
        match self.mode {
            DevtoolsMode::Running => {
                let (port, path) = cdp::endpoint(kind)?;
                ssoxy_core::notify::tell(
                    "needs you to click Allow",
                    &format!(
                        "click Allow in {}'s \"Allow remote debugging?\" dialog so ssoxy can load \
                         pages for your agent; it asks once while ssoxy-web runs",
                        kind.name()
                    ),
                );
                let mux = Mux::connect(port, &path, cdp::APPROVAL)
                    .await
                    .map_err(|e| cdp::connect_error(kind, e))?;
                Ok(Conn {
                    mux: Arc::new(mux),
                    user_agent: None,
                })
            }
            DevtoolsMode::Dedicated => {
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
                let version = mux
                    .call("Browser.getVersion", json!({}), None, cdp::ANSWER)
                    .await
                    .map_err(|e| match e.downcast_ref::<cdp::Stop>() {
                        Some(cdp::Stop::Closed) => anyhow::anyhow!(
                            "{} exited at once. If a window of the ssoxy {} profile is open \
                             (`ssoxy-web login`), close it: one browser at a time can use it.",
                            kind.name(),
                            kind.name()
                        ),
                        _ => e,
                    })?;
                // Without a window the browser calls itself "HeadlessChrome" in its user agent,
                // and Google answers that with a captcha on every search (ADR 0016). It is the
                // same browser and version, so ssoxy sends its usual name.
                let user_agent = version["userAgent"]
                    .as_str()
                    .map(|ua| ua.replace("HeadlessChrome", "Chrome"));
                Ok(Conn {
                    mux: Arc::new(mux),
                    user_agent,
                })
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

    async fn close(&self) {
        if let Some(c) = self.conn.lock().await.take() {
            c.mux.close().await;
        }
    }
}

impl Browse for Browser {
    async fn open(&self, url: &Url, load: Load) -> Result<Page> {
        self.pace(url.host_str().unwrap_or_default()).await;
        let _tab = self.tabs.acquire().await?;
        *lock(&self.last_use) = Instant::now();
        let (mux, user_agent) = self.mux().await?;
        let tab = Tab::open(&mux, self.mode).await?;
        let page = tab.load(url, load, user_agent.as_deref()).await;
        tab.close().await;
        *lock(&self.last_use) = Instant::now();
        page
    }
}

/// Quits a started browser once nothing has used it for [`IDLE`].
async fn close_when_idle(b: std::sync::Weak<Browser>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let Some(b) = b.upgrade() else { return };
        let idle = lock(&b.last_use).elapsed() > IDLE;
        if idle && b.tabs.available_permits() == TABS {
            b.close().await;
        }
    }
}

/// A tab ssoxy opened, and closes when done.
struct Tab<'a> {
    mux: &'a Mux,
    target: String,
    session: String,
}

impl<'a> Tab<'a> {
    async fn open(mux: &'a Mux, mode: DevtoolsMode) -> Result<Tab<'a>> {
        // In the user's browser, a background tab, so their window keeps its focus.
        let params = json!({ "url": "about:blank", "background": mode == DevtoolsMode::Running });
        let made = mux.call("Target.createTarget", params, None, COMMAND).await?;
        let target = made["targetId"].as_str().unwrap_or_default().to_owned();
        let params = json!({ "targetId": target, "flatten": true });
        let attached = mux.call("Target.attachToTarget", params, None, COMMAND).await;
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

    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.mux
            .call(method, params, Some(&self.session), COMMAND)
            .await
    }

    async fn eval(&self, expression: &str) -> Result<Value> {
        let params = json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        let v = self.call("Runtime.evaluate", params).await?;
        if let Some(ex) = v.get("exceptionDetails") {
            bail!("{}", ex["text"].as_str().unwrap_or("script failed"));
        }
        Ok(v["result"]["value"].clone())
    }

    async fn load(&self, url: &Url, load: Load, user_agent: Option<&str>) -> Result<Page> {
        if let Some(ua) = user_agent {
            self.call("Network.setUserAgentOverride", json!({ "userAgent": ua }))
                .await?;
        }
        let nav = self
            .call("Page.navigate", json!({ "url": url.as_str() }))
            .await?;
        if let Some(err) = nav["errorText"].as_str().filter(|e| !e.is_empty()) {
            bail!("{url} did not load: {err}");
        }
        self.settle(load).await?;
        for _ in 0..load.scroll {
            self.eval("window.scrollBy(0, innerHeight * 2)").await?;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        let v = self
            .eval(
                "({url: location.href, title: document.title, html: document.documentElement.outerHTML, \
                  status: performance.getEntriesByType('navigation')[0]?.responseStatus ?? 0})",
            )
            .await?;
        Ok(Page {
            url: v["url"]
                .as_str()
                .and_then(|u| Url::parse(u).ok())
                .unwrap_or_else(|| url.clone()),
            status: v["status"].as_u64().unwrap_or_default() as u16,
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            html: v["html"].as_str().unwrap_or_default().to_owned(),
        })
    }

    /// Waits until the page has its content: `load.ready` matches, or, without one, the page's
    /// text stops growing once it has loaded. Gives up after [`LOAD`] and reads what is there;
    /// the extractor then says what is missing.
    async fn settle(&self, load: Load) -> Result<()> {
        let ready = load
            .ready
            .map_or("false".to_owned(), |s| format!("!!document.querySelector({s:?})"));
        let probe = format!(
            "[document.readyState, document.body?.innerText.length ?? 0, {ready}, location.pathname]"
        );
        let deadline = Instant::now() + LOAD;
        let mut last_len = None;
        loop {
            tokio::time::sleep(Duration::from_millis(400)).await;
            // A navigation in flight destroys the context the probe runs in; try again.
            let Ok(v) = self.eval(&probe).await else {
                continue;
            };
            let complete = v[0] == "complete";
            let len = v[1].as_u64();
            // A bot check never shows the content: read it at once and say so.
            let blocked = v[3]
                .as_str()
                .is_some_and(|p| p.contains("/sorry/") || p.contains("account-verification"));
            if v[2] == true || blocked {
                return Ok(());
            }
            if complete && load.ready.is_none() && len.is_some_and(|l| l > 0) && len == last_len {
                return Ok(());
            }
            last_len = len;
            if Instant::now() > deadline {
                return Ok(());
            }
        }
    }

    async fn close(self) {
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
