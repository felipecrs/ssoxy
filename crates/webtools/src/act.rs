//! The browser side of actions (ADR 0019): a tab that stays open across an action's steps, in the
//! browser its site runs in, and does only what a recipe may do. It loads pages as
//! [`browser`](crate::browser) does, and clicks and types with DevTools input events, the way a
//! person's mouse and keyboard would.
//!
//! Every read and every lookup runs in an isolated world: the page's DOM, seen through
//! ssoxy's own copy of the DOM functions, so the page's scripts can't change what ssoxy reads or
//! where it clicks. A click finds its element again as it acts, on the action's origins and with
//! the recipe's text, and lands only where that element is the one on top.
use crate::actions::guard::{self, Halt, Snapshot};
use crate::actions::run::{Locate, Veto};
use crate::browser::{Browse, Browser, Load, Scope, Tab, Via};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp::mux::Mux;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OwnedSemaphorePermit;
use url::Url;

/// How long a DevTools command may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long after a click a tab it opened may take to show up.
const NEW_TAB: Duration = Duration::from_millis(900);
/// How long a tab a click opened may take to start loading a web page.
const COMMIT: Duration = Duration::from_secs(10);

/// A browser that can run an action: [`Browser`] in use, a fake in tests.
pub trait Acts: Browse {
    type Tab: crate::actions::run::Tab + 'static;
    /// Opens a tab in `via` for one action's steps, whose pages keep to `scope`'s hosts: a
    /// redirect or a click that would take the tab elsewhere is stopped before it goes out.
    fn tab(&self, via: Via, scope: Scope) -> impl Future<Output = Result<Self::Tab>> + Send;
    /// Closes `tab` and every tab it followed.
    fn close_tab(&self, tab: Self::Tab) -> impl Future<Output = ()> + Send;
    /// Leaves the page `tab` shows open for the user, as a held tab for [`Browse::front`] and
    /// [`Browse::peek`], free to go anywhere the user takes it; `None` when it isn't in the
    /// user's browser.
    fn hold(&self, tab: &Self::Tab) -> impl Future<Output = Option<u64>> + Send;
    /// Lets go of a held tab and leaves it open: the user's now.
    fn unhold(&self, id: u64);
    /// Connects to `via`, asking the user's leave to drive their browser when it is theirs.
    fn ready(&self, via: Via) -> impl Future<Output = Result<()>> + Send;
    /// Why ssoxy can't drive the user's browser over DevTools now, if it can't.
    fn no_devtools(&self) -> Option<String>;
}

impl Acts for Browser {
    type Tab = CdpTab;

    async fn tab(&self, via: Via, scope: Scope) -> Result<CdpTab> {
        // Held until the action ends, so the idle close leaves ssoxy's own profile running.
        let permit = self.tabs.clone().acquire_owned().await?;
        let mux = self.mux(via).await?;
        CdpTab::open(mux, via, scope, self.paced.clone(), permit).await
    }

    async fn close_tab(&self, tab: CdpTab) {
        for target in &tab.opened[1..] {
            let params = json!({ "targetId": target });
            let _ = tab
                .mux
                .call("Target.closeTarget", params, None, COMMAND)
                .await;
        }
        tab.own.close().await;
    }

    async fn hold(&self, tab: &CdpTab) -> Option<u64> {
        if tab.via != Via::User {
            return None;
        }
        // The user drives it now, wherever their answer takes them.
        tab.own.unguard().await;
        Some(self.hold_tab(tab.page()))
    }

    fn unhold(&self, id: u64) {
        Browser::unhold(self, id);
    }

    async fn ready(&self, via: Via) -> Result<()> {
        self.mux(via).await.map(drop)
    }

    fn no_devtools(&self) -> Option<String> {
        Browser::no_devtools(self)
    }
}

/// A tab an action runs in.
pub struct CdpTab {
    mux: Arc<Mux>,
    via: Via,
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
        via: Via,
        scope: Scope,
        paced: Arc<Mutex<HashMap<String, Instant>>>,
        permit: OwnedSemaphorePermit,
    ) -> Result<CdpTab> {
        // Never isolated: an action acts in the user's session, on its own origins.
        let own = Tab::open(mux.clone(), via, false).await?;
        Ok(CdpTab {
            mux,
            via,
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
            _permit: permit,
        })
    }

    /// The page's own tab, for [`Tab`]'s calls.
    fn page(&self) -> Tab {
        self.page.clone()
    }

    /// The pages the page opened, by target id.
    async fn children(&self) -> Result<HashSet<String>> {
        let v = self
            .mux
            .call("Target.getTargets", json!({}), None, COMMAND)
            .await?;
        let all = v["targetInfos"].as_array().into_iter().flatten();
        Ok(all
            .filter(|t| t["type"] == "page" && t["openerId"] == self.target.as_str())
            .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
            .collect())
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

    /// Runs the function `js` with `args` in the top page.
    async fn on_top(&mut self, js: &str, args: &Value) -> Result<Value> {
        call(&self.mux, &mut self.top, js, args).await
    }

    async fn read_top(&mut self) -> Result<Snapshot> {
        snapshot(&self.on_top(READ, &Value::Null).await?)
    }

    /// Moves to the tab the last click opened, if it opened one, once it loads a web page: a store
    /// a cashback site sends the user to opens in a new tab.
    /// `before`: the pages it had opened before the click.
    async fn follow(&mut self, before: &HashSet<String>) -> Result<()> {
        let end = tokio::time::Instant::now() + NEW_TAB;
        let new = loop {
            if let Some(id) = self
                .children()
                .await?
                .into_iter()
                .find(|t| !before.contains(t))
            {
                break id;
            }
            if tokio::time::Instant::now() >= end {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        self.opened.push(new.clone());
        let params = json!({ "targetId": new, "flatten": true });
        let attached = self
            .mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await?;
        // A new tab starts at about:blank: wait for it to commit the page it opens.
        let end = tokio::time::Instant::now() + COMMIT;
        while tokio::time::Instant::now() < end {
            let params = json!({ "targetId": new });
            let info = self
                .mux
                .call("Target.getTargetInfo", params, None, COMMAND)
                .await?;
            let url = info["targetInfo"]["url"].as_str().unwrap_or_default();
            if url.starts_with("http://") || url.starts_with("https://") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let session = attached["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        self.page = Tab::borrowed(self.mux.clone(), new.clone(), session.clone());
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
    Ok(Snapshot::new(url, v["html"].as_str().unwrap_or_default()))
}

/// `at` as the scripts below take it.
fn args(at: &Locate<'_>) -> Value {
    let origins: Vec<String> = at
        .origins
        .iter()
        .map(|o| o.origin().ascii_serialization())
        .collect();
    json!({
        "origins": origins,
        "css": at.target.css,
        "text": at.target.text.as_ref().map(|t| t.to_lowercase()),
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

/// The page or frame as it is: `{url, html}`.
const READ: &str = "() => ({url: location.href, html: document.documentElement.outerHTML})";

/// The start of every script that acts on an element `a` locates: on one of `a.origins`, the
/// only element matching `a.css` whose text contains `a.text`, as `e`.
macro_rules! find {
    () => {
        r#"(a) => {
        const squash = s => (s ?? '').split(/[\s ]+/).filter(Boolean).join(' ');
        const name = n => n.tagName.toLowerCase() + (n.id ? '#' + n.id : '')
            + [...n.classList].slice(0, 2).map(c => '.' + c).join('');
        if (!a.origins.includes(location.origin)) return {why: 'origin', url: location.href};
        const all = [...document.querySelectorAll(a.css)].filter(e =>
            a.text === null || squash(e.textContent).toLowerCase().includes(a.text));
        if (all.length !== 1) return {why: 'count', n: all.length};
        const e = all[0];
        "#
    };
}

/// Scrolls the element into view and gives its centre and its text, when it is what a click
/// there would hit.
const AIM: &str = concat!(
    find!(),
    r#"
        e.scrollIntoView({block: 'center', inline: 'center'});
        const r = e.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) return {why: 'hidden'};
        const x = r.left + r.width / 2, y = r.top + r.height / 2;
        const hit = document.elementFromPoint(x, y);
        if (!hit || (hit !== e && !e.contains(hit))) return {why: 'covered', by: hit && name(hit)};
        const said = [e.textContent, e.value, e.getAttribute('aria-label'), e.getAttribute('title')];
        return {x, y, text: squash(said.filter(s => typeof s === 'string').join(' '))};
    }"#
);

/// The frame `a.css` locates, scrolled into view.
const FRAME_INTO_VIEW: &str = concat!(
    find!(),
    r#"
        e.scrollIntoView({block: 'center', inline: 'center'});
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

/// Focuses the element and selects what it holds, so typing replaces it.
const FOCUS: &str = concat!(
    find!(),
    r#"
        e.scrollIntoView({block: 'center'});
        e.focus();
        if (typeof e.select === 'function') e.select();
        else getSelection().selectAllChildren(e);
        globalThis.ssoxyTarget = e;
        return {};
    }"#
);

/// Whether the focus is still on the element [`FOCUS`] focused, with the focused field's
/// attributes for [`guard::secret`].
const FOCUSED: &str = r#"() => {
    const e = globalThis.ssoxyTarget, f = document.activeElement;
    const keys = ['type', 'autocomplete', 'name', 'id', 'aria-label', 'placeholder'];
    return {same: !!e && f === e, attrs: f ? Object.fromEntries(keys.map(k => [k, f.getAttribute(k)])) : {}};
}"#;

/// Whether `a.value` is now in the element [`FOCUS`] focused.
const TYPED: &str = r#"(a) => {
    const e = globalThis.ssoxyTarget;
    if (!e) return false;
    return 'value' in e ? e.value === a.value : e.textContent.includes(a.value);
}"#;

impl crate::actions::run::Tab for CdpTab {
    async fn pace(&mut self, host: &str, gap: Duration) {
        crate::browser::pace(&self.paced, host, gap).await;
    }

    async fn goto(&mut self, url: &Url) -> Result<Snapshot> {
        self.frame = None;
        let load = Load {
            via: self.via,
            scope: self.scope.clone(),
            ..Load::default()
        };
        self.page().go(url, &load).await?;
        self.top.world = None;
        self.read().await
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
        let Some(f) = &mut self.frame else {
            return self.read_top().await;
        };
        let css = f.css.clone();
        let inside = call(&self.mux, &mut f.doc, READ, &Value::Null).await;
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

    async fn click(&mut self, at: &Locate<'_>, veto: Veto<'_>) -> Result<Option<Halt>> {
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
        if let Some(h) = veto(v["text"].as_str().unwrap_or_default()) {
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
        let before = self.children().await?;
        let page = self.page();
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let mut e = json!({ "type": kind, "x": x, "y": y });
            if kind != "mouseMoved" {
                e["button"] = json!("left");
                e["clickCount"] = json!(1);
            }
            page.call("Input.dispatchMouseEvent", e).await?;
        }
        self.follow(&before).await?;
        Ok(None)
    }

    async fn fill(&mut self, at: &Locate<'_>, value: &str) -> Result<Option<Halt>> {
        let v = self.here(FOCUS, &args(at)).await?;
        if let Some(h) = refused(&v, at)? {
            return Ok(Some(h));
        }
        // Right before typing: the focus is still on the field, and it is no secret one.
        let v = self.here(FOCUSED, &Value::Null).await?;
        if v["same"] != true {
            bail!(
                "`{}` didn't keep the focus, so nothing was typed",
                at.target.css
            );
        }
        if guard::secret(&|k| v["attrs"][k].as_str().map(str::to_owned)) {
            return Ok(Some(Halt::Secret));
        }
        // Replaces the selection, as typing would, in the process the field runs in.
        let session = self
            .frame
            .as_ref()
            .map_or(&self.top.session, |f| &f.doc.session)
            .clone();
        let params = json!({ "text": value });
        self.mux
            .call("Input.insertText", params, Some(&session), COMMAND)
            .await?;
        if self.here(TYPED, &json!({ "value": value })).await? != true {
            bail!(
                "the text didn't land in `{}`: check the page in your browser",
                at.target.css
            );
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::recipe::Target;
    use crate::actions::run::Tab as _;
    use ssoxy_core::config::BrowserKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Two lab origins on two sites, so a frame from the second runs in a process of its own.
    const MAIN: &str = "http://127.0.0.1:18851";
    const OTHER: &str = "http://localhost:18852";

    fn page(path: &str) -> String {
        let body = match path {
            "/" => format!(
                r#"<button id="b" onclick="this.textContent='Clicked'">Add</button>
                <input id="q" value="old">
                <iframe id="far" src="{OTHER}/frame" style="margin: 40px; border: 7px solid; padding: 5px"></iframe>
                <iframe id="near" src="/frame"></iframe>
                <a id="open" href="/next" target="_blank">Open</a>
                <button id="under">Under</button>
                <div style="position: fixed; inset: 0; background: transparent" id="veil" hidden></div>"#
            ),
            "/frame" => r#"<button id="c" onclick="this.textContent='Placed'">Place</button>
                <input id="f" value="">
                <input id="pin" name="pin" value="">"#
                .into(),
            "/trap" => r#"<input id="q" value="">
                <input id="pw" type="password">
                <script>document.querySelector('#q').addEventListener('focus',
                    () => document.querySelector('#pw').focus())</script>"#
                .into(),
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
                    let body = if path == "/away" { String::new() } else { body };
                    let _ = c.write_all(head.as_bytes()).await;
                    let _ = c.write_all(body.as_bytes()).await;
                });
            }
        });
    }

    fn locate<'a>(target: &'a Target, origins: &'a [Url]) -> Locate<'a> {
        Locate { target, origins }
    }

    fn target(css: &str) -> Target {
        Target {
            css: css.into(),
            text: None,
        }
    }

    /// Clicks, typing, both kinds of frame, a tab a click opens, and the refusals, in a real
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
        let profile = tempfile::tempdir().unwrap();
        let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
        let mux = Arc::new(Mux::launch(&exe, profile.path(), &["--headless"]).unwrap());
        let permit = Arc::new(tokio::sync::Semaphore::new(1))
            .acquire_owned()
            .await
            .unwrap();
        // The main origin's host only: `localhost` is the other site's.
        let scope = Scope::new(["127.0.0.1".to_owned()]);
        let mut tab = CdpTab::open(
            mux.clone(),
            Via::Dedicated,
            scope,
            Default::default(),
            permit,
        )
        .await
        .unwrap();
        let home = Url::parse(&format!("{MAIN}/")).unwrap();
        let origins = [home.clone(), Url::parse(&format!("{OTHER}/")).unwrap()];
        let (t_c, t_f, t_pin, t_open) =
            (target("#c"), target("#f"), target("#pin"), target("#open"));
        let at = |t| locate(t, &origins);
        let pass: Veto = &|_| None;

        tab.goto(&home).await.unwrap();
        let b = target("#b");
        assert_eq!(tab.click(&at(&b), pass).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Clicked"));

        // The veto sees the button's text and stops the click.
        let under = target("#under");
        let no: Veto = &|t| (t == "Under").then(|| Halt::Payment(t.into()));
        assert!(matches!(
            tab.click(&at(&under), no).await,
            Ok(Some(Halt::Payment(_)))
        ));

        // Something on top of the button: no click.
        tab.top_eval("document.querySelector('#veil').hidden = false")
            .await;
        let covered = tab.click(&at(&under), pass).await.unwrap();
        assert!(
            matches!(covered, Some(Halt::Covered(ref by)) if by.contains("#veil")),
            "{covered:?}"
        );
        tab.top_eval("document.querySelector('#veil').hidden = true")
            .await;

        // Off the action's origins: no click.
        let elsewhere = [Url::parse("https://example.com/").unwrap()];
        let away = Locate {
            target: &b,
            origins: &elsewhere,
        };
        let err = tab.click(&away, pass).await.unwrap_err().to_string();
        assert!(err.contains("off this action's sites"), "{err}");

        let q = target("#q");
        assert_eq!(tab.fill(&at(&q), "ssd nvme").await.unwrap(), None);
        assert_eq!(
            tab.top_eval("document.querySelector('#q').value").await,
            "ssd nvme"
        );

        // Another site's frame: its own process, placed by the frame's position, border and
        // padding; typing goes to the frame's process.
        tab.enter_frame("#far").await.unwrap();
        let far = tab.frame.as_ref().unwrap();
        assert_ne!(far.doc.session, tab.top.session, "a session of its own");
        let read = tab.read().await.unwrap();
        assert_eq!(read.url.host_str(), Some("localhost"));
        assert!(read.top.as_ref().unwrap().html.contains("id=\"far\""));
        assert_eq!(tab.click(&at(&t_c), pass).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Placed"));
        assert_eq!(tab.fill(&at(&t_f), "in frame").await.unwrap(), None);
        assert_eq!(
            tab.here("() => document.querySelector('#f').value", &Value::Null)
                .await
                .unwrap(),
            "in frame"
        );
        assert_eq!(
            tab.fill(&at(&t_pin), "1234").await.unwrap(),
            Some(Halt::Secret)
        );

        // The same site's frame: a world in the page's own process.
        tab.goto(&home).await.unwrap();
        tab.enter_frame("#near").await.unwrap();
        assert_eq!(tab.frame.as_ref().unwrap().doc.session, tab.top.session);
        assert_eq!(tab.click(&at(&t_c), pass).await.unwrap(), None);
        assert!(tab.read().await.unwrap().html.contains("Placed"));

        // A page that moves the focus to a password field as soon as a field gets it.
        tab.goto(&Url::parse(&format!("{MAIN}/trap")).unwrap())
            .await
            .unwrap();
        let typed = tab.fill(&at(&q), "x").await;
        assert!(
            typed.is_err() || typed.as_ref().unwrap() == &Some(Halt::Secret),
            "{typed:?}"
        );
        assert_eq!(
            tab.top_eval("document.querySelector('#pw').value").await,
            ""
        );

        // A page that fakes its DOM functions: ssoxy's world reads the real page.
        let fake = tab
            .goto(&Url::parse(&format!("{MAIN}/fake")).unwrap())
            .await
            .unwrap();
        assert!(fake.html.contains("<p>real</p>"), "{}", fake.html);

        // A redirect off the action's hosts: stopped before it goes out.
        let err = tab
            .goto(&Url::parse(&format!("{MAIN}/away")).unwrap())
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("localhost"), "{err:#}");

        // A link to a new tab: the tab follows it, once it has loaded a page.
        tab.goto(&home).await.unwrap();
        assert_eq!(tab.click(&at(&t_open), pass).await.unwrap(), None);
        let now = tab.read().await.unwrap();
        assert_eq!(now.url.path(), "/next", "{}", now.url);
        assert_eq!(tab.opened.len(), 2);

        for t in &tab.opened {
            let _ = mux
                .call(
                    "Target.closeTarget",
                    json!({ "targetId": t }),
                    None,
                    COMMAND,
                )
                .await;
        }
        mux.close(Duration::from_secs(5)).await;
    }

    impl CdpTab {
        /// Evaluates `js` in the page's own world, as the page's scripts would.
        async fn top_eval(&self, js: &str) -> Value {
            self.page().eval(js).await.unwrap()
        }
    }
}
