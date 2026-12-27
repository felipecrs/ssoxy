//! Actions in the user's own browser through the ssoxy extension, without DevTools: the
//! extension's "act" protocol (ADR 0022). The extension holds each run's tabs and guards them
//! with `declarativeNetRequest` rules, reads and aims with the same scripts as
//! [`CdpTab`](super::CdpTab) in its isolated world, and clicks with `chrome.scripting`.
//!
//! What this side still does, as for DevTools: pacing, the guards over every snapshot, and the
//! veto over the text a click would activate, which the extension checks again as it clicks.
//! A hand-off click gives its page to the user as it lands: the run reads it no more.
use super::{args, refused};
use crate::actions::guard::{self, Halt, Snapshot};
use crate::actions::run::{Aimed, Locate, Unconfirmed, Veto};
use crate::browser::Scope;
use anyhow::{Context, Result, anyhow, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// The extension's native host, which carries one act op to the extension and its answer back:
/// [`NativeHost`] in use, a scripted fake or the headless lab in tests.
pub trait ActHost: Send + Sync {
    /// Sends `op` (a [`wire::Op`]) and gives the extension's answer: the op's object, or the
    /// error it answered, as [`ssoxy_extension::ExtensionFailed`].
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>>;
    /// Whether the host of a browser with the extension is listening, asking it nothing.
    fn reachable(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>;
}

/// The ssoxy extension in the user's running browser, through its native host.
pub struct NativeHost;

impl ActHost for NativeHost {
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        Box::pin(
            async move { tokio::task::spawn_blocking(move || ssoxy_extension::act(&op)).await? },
        )
    }

    fn reachable(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async { tokio::task::spawn_blocking(ssoxy_extension::reachable).await? })
    }
}

/// The act protocol as the extension speaks it, in one place: every op sent and every answer
/// read. A field renamed in the extension is renamed here only.
pub mod wire {
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    /// One op of a run. `tab` is a tab of the run; `frame` a frame from [`Op::Frame`], absent
    /// for the top page.
    #[derive(Serialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    pub enum Op<'a> {
        /// Starts a run in a blank, guarded tab: [`Opened`]. `run` is the id ssoxy chose for it,
        /// so that a [`Op::Close`] can end it even when the answer never came (ADR 0043); an
        /// extension that doesn't take it names the run itself.
        Open { run: u64, scope: &'a [String] },
        /// Frees `tab`'s rule for the user to answer a page in it, and keeps it for
        /// [`ssoxy_extension::read_page`]'s `front` and `check`: [`Held`]. The next `goto`,
        /// `frame`, `aim` or `click` in it guards it again. An extension that doesn't know the
        /// op answers `unsupported`.
        Hold { run: u64, tab: u64 },
        /// Loads `url` in `tab` and reads it: [`Paged`].
        Goto {
            run: u64,
            tab: u64,
            url: &'a str,
            challenge: &'a str,
        },
        /// Reads `tab`, or the frame in it: [`Paged`].
        Read {
            run: u64,
            tab: u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            frame: Option<u64>,
            challenge: &'a str,
        },
        /// The tab's address: [`Address`].
        Url { run: u64, tab: u64 },
        /// The frame the iframe `css` shows: [`Framed`].
        Frame { run: u64, tab: u64, css: &'a str },
        /// Where a click on `target` would land and what it would activate, or why it can't.
        Aim {
            run: u64,
            tab: u64,
            #[serde(flatten)]
            at: In<'a>,
            target: &'a Value,
        },
        /// Aims again and clicks, unless what it would activate no longer reads `text`:
        /// [`Clicked`], or a refusal as for `aim`.
        Click {
            run: u64,
            tab: u64,
            #[serde(flatten)]
            at: In<'a>,
            target: &'a Value,
            text: &'a str,
            leaves: bool,
        },
        /// Ends the run: its rules go, its tabs close but `keep`, left to the user.
        Close {
            run: u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            keep: Option<u64>,
        },
    }

    /// The frame an aim or a click is in, and the iframe that shows it in the top page.
    #[derive(Serialize, Default)]
    pub struct In<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub frame: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub frame_css: Option<&'a str>,
    }

    #[derive(Deserialize)]
    pub struct Opened {
        pub run: u64,
        pub tab: u64,
    }

    #[derive(Deserialize)]
    pub struct Held {
        #[serde(default)]
        pub held: bool,
    }

    #[derive(Deserialize)]
    pub struct Paged {
        pub page: Page,
    }

    /// A page or frame as the extension reads it (act.rs `READ`): `blocked` when the guard
    /// stopped its load, with the address it stopped at when the extension may see it.
    #[derive(Deserialize)]
    pub struct Page {
        pub url: Option<String>,
        #[serde(default)]
        pub html: String,
        pub challenges: Option<Vec<String>>,
        #[serde(default)]
        pub blocked: bool,
        pub top: Option<Box<Page>>,
    }

    #[derive(Deserialize)]
    pub struct Address {
        pub url: Option<String>,
    }

    #[derive(Deserialize)]
    pub struct Framed {
        pub frame: u64,
    }

    /// `blocked`: the page tried to open `url`, off the run's sites, and nothing opened.
    /// `stayed`: a hand-off's tab is still on the run's sites, and the user's all the same.
    #[derive(Deserialize)]
    pub struct Clicked {
        pub opened: Option<u64>,
        #[serde(default)]
        pub blocked: bool,
        pub url: Option<String>,
        #[serde(default)]
        pub stayed: bool,
    }

    /// How long a run lives without an op, when `open` doesn't say: act.js `IDLE_MS`.
    pub const IDLE_MIN: u64 = 6;
}

/// A run's tab in the user's browser, driven through the extension.
pub struct ExtTab {
    host: Arc<dyn ActHost>,
    run: u64,
    /// The page read and clicked now: the run's first tab, or one a click opened.
    tab: u64,
    /// The frame being read after a `frame` step, and the iframe that shows it.
    frame: Option<(u64, String)>,
    /// What counts as a captcha while it shows: [`guard::CHALLENGE`] and the site's own.
    challenge: String,
    paced: Arc<Mutex<HashMap<String, Instant>>>,
    /// A hand-off click landed: the page is the user's, and the run reads it no more.
    handed: bool,
    /// [`ExtTab::close`] ended the run.
    closed: bool,
}

/// Ends `run`, its tabs and its rules, unless it already ended.
async fn end(host: &dyn ActHost, run: u64) {
    let _ = send::<Value>(host, &wire::Op::Close { run, keep: None }).await;
}

impl Drop for ExtTab {
    /// A cancelled call drops its tab mid-run: the run ends now, so its rules last only while
    /// the action runs (ADR 0022), not until the extension's idle timeout.
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let (host, run) = (self.host.clone(), self.run);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { end(&*host, run).await });
        }
    }
}

/// An id for a run, which the extension keeps its run under. Random, in the range a JavaScript
/// number holds exactly: a run only ever ends by the id its own `open` named.
fn fresh_run() -> u64 {
    let mut raw = [0; 8];
    getrandom::fill(&mut raw).expect("the OS random source");
    (u64::from_le_bytes(raw) & ((1 << 53) - 1)).max(1)
}

/// Sends `op` and reads its answer as `T`; an error answer is the error, as the extension says
/// it, but for a run that ended under it, which says why that can happen.
async fn send<T: DeserializeOwned>(host: &dyn ActHost, op: &wire::Op<'_>) -> Result<T> {
    let v = host.act(serde_json::to_value(op)?).await.map_err(ended)?;
    serde_json::from_value(v).context("the ssoxy extension sent a malformed answer")
}

/// Whether the `click` op's error `e` leaves it open that the click was made. The extension
/// raises errors with a click behind them too (an answer past `RUN_MS`, a tab the page opened by
/// itself, a `mailto:` popup), so of its errors only the refusal before any click, `tab_handed`,
/// says none was made. A request that never reached the host is no `ExtensionFailed`.
fn may_have_clicked(e: &anyhow::Error) -> bool {
    (e.chain())
        .find_map(|e| e.downcast_ref::<ssoxy_extension::ExtensionFailed>())
        .is_some_and(|f| f.code != ssoxy_extension::code::TAB_HANDED)
}

/// `e`, or what to tell the user when its code says the run ended.
fn ended(e: anyhow::Error) -> anyhow::Error {
    let code = (e.chain())
        .find_map(|e| e.downcast_ref::<ssoxy_extension::ExtensionFailed>())
        .map(|f| f.code.as_str());
    match code {
        Some(ssoxy_extension::code::TAB_GONE) => anyhow::anyhow!(
            "the action's tab in your browser is gone: it was closed, or the action sat idle for \
             {} minutes. Nothing more was done",
            wire::IDLE_MIN
        ),
        Some(ssoxy_extension::code::TAB_HANDED) => anyhow::anyhow!(
            "the action's page was handed to you in your browser, so ssoxy no longer drives it"
        ),
        _ => e,
    }
}

/// The page's address; [`guard::UNSEEN`] when the extension can't see it.
fn address(url: Option<&str>) -> Result<Url> {
    match url {
        None => Ok(Url::parse(guard::UNSEEN)?),
        Some(u) => Url::parse(u).with_context(|| format!("the page has no URL ({u})")),
    }
}

fn snapshot(p: wire::Page) -> Result<Snapshot> {
    let url = address(p.url.as_deref())?;
    if p.blocked {
        return Ok(Snapshot::new(url, ""));
    }
    Ok(Snapshot {
        url,
        html: p.html,
        challenges: p.challenges,
        top: p.top.map(|t| snapshot(*t).map(Box::new)).transpose()?,
    })
}

impl ExtTab {
    pub async fn open(
        host: Arc<dyn ActHost>,
        scope: &Scope,
        challenge: Vec<String>,
        paced: Arc<Mutex<HashMap<String, Instant>>>,
    ) -> Result<ExtTab> {
        // In a task of its own, which makes the tab: a call cancelled while the extension opens
        // the run, or before it takes the tab, drops it, and that ends the run.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let scope = scope.patterns().to_vec();
        let challenge = [guard::CHALLENGE.to_owned()].into_iter().chain(challenge);
        let challenge = challenge.collect::<Vec<_>>().join(", ");
        let run = fresh_run();
        tokio::spawn(async move {
            let op = wire::Op::Open { run, scope: &scope };
            let opened = send::<wire::Opened>(&*host, &op).await;
            let (failed, closer) = (opened.is_err(), host.clone());
            let _ = tx.send(opened.map(|o| ExtTab {
                host,
                run: o.run,
                tab: o.tab,
                frame: None,
                challenge,
                paced,
                handed: false,
                closed: false,
            }));
            // The answer may have been lost after the extension opened the run: end it by the id
            // ssoxy chose, after the error has gone to the caller. An extension that never opened
            // one has nothing to end.
            if failed {
                end(&*closer, run).await;
            }
        });
        rx.await.context("the ssoxy extension's answer was lost")?
    }

    /// Ends the run; with `hand_over`, the page it shows stays open for the user.
    pub async fn close(mut self, hand_over: bool) {
        let keep = hand_over.then_some(self.tab);
        let op = wire::Op::Close {
            run: self.run,
            keep,
        };
        // Before the wait: a close cancelled midway isn't sent again on drop.
        self.closed = true;
        let _ = send::<Value>(&*self.host, &op).await;
    }

    /// Frees the tab's rule for the user to answer the page in it, and says where it is, for the
    /// kept-tab ops that bring it to the front and look at it. `None` when the extension can't:
    /// it is older than the op, or the tab is gone.
    pub async fn hold(&self) -> Option<(u64, u64, Url)> {
        let op = wire::Op::Hold {
            run: self.run,
            tab: self.tab,
        };
        let held: wire::Held = send(&*self.host, &op).await.ok()?;
        let at = send::<wire::Address>(
            &*self.host,
            &wire::Op::Url {
                run: self.run,
                tab: self.tab,
            },
        )
        .await
        .ok()?;
        (held.held).then_some((self.run, self.tab, address(at.url.as_deref()).ok()?))
    }

    async fn read_in(&self, frame: Option<u64>) -> Result<Snapshot> {
        let op = wire::Op::Read {
            run: self.run,
            tab: self.tab,
            frame,
            challenge: &self.challenge,
        };
        snapshot(send::<wire::Paged>(&*self.host, &op).await?.page)
    }

    fn at(&self) -> wire::In<'_> {
        wire::In {
            frame: self.frame.as_ref().map(|f| f.0),
            frame_css: self.frame.as_ref().map(|f| f.1.as_str()),
        }
    }
}

impl crate::actions::run::Tab for ExtTab {
    async fn pace(&mut self, host: &str, gap: Duration) {
        crate::browser::pace(&self.paced, host, gap).await;
    }

    async fn goto(&mut self, url: &Url) -> Result<Snapshot> {
        self.frame = None;
        let op = wire::Op::Goto {
            run: self.run,
            tab: self.tab,
            url: url.as_str(),
            challenge: &self.challenge,
        };
        snapshot(send::<wire::Paged>(&*self.host, &op).await?.page)
    }

    async fn enter_frame(&mut self, css: &str) -> Result<()> {
        if self.frame.is_some() {
            bail!("a frame inside a frame is not supported");
        }
        let op = wire::Op::Frame {
            run: self.run,
            tab: self.tab,
            css,
        };
        let framed: wire::Framed = send(&*self.host, &op).await?;
        self.frame = Some((framed.frame, css.to_owned()));
        Ok(())
    }

    async fn read(&mut self) -> Result<Snapshot> {
        let Some((frame, css)) = self.frame.clone() else {
            return self.read_in(None).await;
        };
        let e = match self.read_in(Some(frame)).await {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        // A frame that went away, as a checkout does once the order is placed, leaves the
        // page: read that from then on.
        let top = self.read_in(None).await?;
        if dom_query::Document::from(top.html.as_str())
            .select(&css)
            .exists()
        {
            return Err(e);
        }
        self.frame = None;
        Ok(top)
    }

    async fn url(&mut self) -> Result<Url> {
        let op = wire::Op::Url {
            run: self.run,
            tab: self.tab,
        };
        address(
            send::<wire::Address>(&*self.host, &op)
                .await?
                .url
                .as_deref(),
        )
    }

    fn handed(&self) -> bool {
        self.handed
    }

    async fn click(
        &mut self,
        at: &Locate<'_>,
        veto: Veto<'_>,
        leaves: bool,
    ) -> Result<Option<Halt>> {
        let target = args(at);
        let op = wire::Op::Aim {
            run: self.run,
            tab: self.tab,
            at: self.at(),
            target: &target,
        };
        let v: Value = send(&*self.host, &op).await?;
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
        let op = wire::Op::Click {
            run: self.run,
            tab: self.tab,
            at: self.at(),
            target: &target,
            text: &aimed.text,
            leaves,
        };
        let v = match self.host.act(serde_json::to_value(&op)?).await {
            Ok(v) => v,
            Err(e) if may_have_clicked(&e) => {
                // A hand-off may have given the user the page: leave its tab open.
                self.handed = leaves;
                return Err(ended(e).context(Unconfirmed));
            }
            Err(e) => return Err(ended(e)),
        };
        if v["why"] == "changed" {
            let now = guard::quote(v["text"].as_str().unwrap_or_default(), 120);
            bail!("what the click would activate changed to \"{now}\", so nothing was clicked");
        }
        if let Some(h) = refused(&v, at)? {
            return Ok(Some(h));
        }
        // The click was made: whatever goes wrong from here may follow from it.
        let made = |e: anyhow::Error| e.context(Unconfirmed);
        let clicked: wire::Clicked = serde_json::from_value(v)
            .context("the ssoxy extension sent a malformed answer")
            .map_err(made)?;
        if clicked.blocked {
            let to = (clicked.url.as_deref())
                .and_then(|u| Url::parse(u).ok())
                .map_or("another site".into(), |u| guard::short(&u));
            return Err(made(anyhow!(
                "the page tried to open {to}, off this action's sites, so ssoxy opened nothing"
            )));
        }
        // A tab the click opened is the run's page from then on, as with DevTools.
        if let Some(tab) = clicked.opened {
            self.tab = tab;
            self.frame = None;
        }
        // A hand-off's page, the tab it opened or this one, is the user's from here.
        self.handed = leaves;
        if leaves && clicked.stayed {
            return Err(made(anyhow!(
                "the click didn't take the page on to the next site; it is open in a tab of your \
                 browser for you to check, and ssoxy no longer drives it"
            )));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
