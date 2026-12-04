//! The browser side of actions (ADR 0019): a tab that stays open across an action's steps, in the
//! browser its site runs in, and does only what a recipe may do. It loads pages and reads them as
//! [`browser`](crate::browser) does, and clicks and types with DevTools input events, the way a
//! person's mouse and keyboard would, at the element's centre.
use crate::actions::guard::Snapshot;
use crate::browser::{Browse, Browser, Load, Tab, Via};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp::mux::Mux;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;
use url::Url;

/// How long a DevTools command may take.
const COMMAND: Duration = Duration::from_secs(30);
/// How long after a click a tab it opened may take to show up.
const NEW_TAB: Duration = Duration::from_millis(900);

/// A browser that can run an action: [`Browser`] in use, a fake in tests.
pub trait Acts: Browse {
    type Tab: crate::actions::run::Tab + 'static;
    /// Opens a tab in `via` for one action's steps.
    fn tab(&self, via: Via) -> impl Future<Output = Result<Self::Tab>> + Send;
    /// Closes `tab` and every tab it followed.
    fn close_tab(&self, tab: Self::Tab) -> impl Future<Output = ()> + Send;
    /// Leaves the page `tab` shows open for the user, as a held tab for [`Browse::front`] and
    /// [`Browse::peek`]; `None` when it isn't in the user's browser.
    fn hold(&self, tab: &Self::Tab) -> Option<u64>;
}

impl Acts for Browser {
    type Tab = CdpTab;

    async fn tab(&self, via: Via) -> Result<CdpTab> {
        // Held until the action ends, so the idle close leaves ssoxy's own profile running.
        let permit = self.tabs.clone().acquire_owned().await?;
        CdpTab::open(self.mux(via).await?, via, permit).await
    }

    async fn close_tab(&self, tab: CdpTab) {
        for target in &tab.opened {
            let params = json!({ "targetId": target });
            let _ = tab
                .mux
                .call("Target.closeTarget", params, None, COMMAND)
                .await;
        }
    }

    fn hold(&self, tab: &CdpTab) -> Option<u64> {
        (tab.via == Via::User).then(|| self.hold_tab(tab.page()))
    }
}

/// A tab an action runs in.
pub struct CdpTab {
    mux: Arc<Mux>,
    via: Via,
    /// The page read and clicked now. A tab that a click opened takes over.
    target: String,
    session: String,
    /// Every tab opened or followed, to close at the end.
    opened: Vec<String>,
    /// The iframe being read, after a `frame` step.
    frame: Option<Frame>,
    _permit: OwnedSemaphorePermit,
}

struct Frame {
    /// The `iframe` element in the page, to place clicks inside it.
    css: String,
    at: FrameAt,
}

enum FrameAt {
    /// A frame from another site runs in a process of its own: a target with its own session.
    Session(String),
    /// A frame from the same site: an isolated world in the page's session.
    Context(i64),
}

impl CdpTab {
    async fn open(mux: Arc<Mux>, via: Via, permit: OwnedSemaphorePermit) -> Result<CdpTab> {
        // Never isolated: an action acts in the user's session, on its catalog origins.
        let Tab {
            target, session, ..
        } = Tab::open(mux.clone(), via, false).await?;
        Ok(CdpTab {
            mux,
            via,
            opened: vec![target.clone()],
            target,
            session,
            frame: None,
            _permit: permit,
        })
    }

    /// The page's own tab, for [`Tab`]'s calls.
    fn page(&self) -> Tab {
        Tab {
            mux: self.mux.clone(),
            target: self.target.clone(),
            session: self.session.clone(),
            context: None,
        }
    }

    /// Evaluates `expression` in the document being read: the page, or the frame entered.
    async fn eval(&self, expression: &str) -> Result<Value> {
        let mut params =
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true });
        let session = match &self.frame {
            Some(Frame {
                at: FrameAt::Session(s),
                ..
            }) => s.as_str(),
            Some(Frame {
                at: FrameAt::Context(id),
                ..
            }) => {
                params["contextId"] = json!(id);
                self.session.as_str()
            }
            None => self.session.as_str(),
        };
        let v = self
            .mux
            .call("Runtime.evaluate", params, Some(session), COMMAND)
            .await?;
        if let Some(ex) = v.get("exceptionDetails") {
            bail!("{}", ex["text"].as_str().unwrap_or("script failed"));
        }
        Ok(v["result"]["value"].clone())
    }

    /// The tabs this page opened.
    async fn children(&self) -> Result<HashSet<String>> {
        let v = self
            .mux
            .call("Target.getTargets", json!({}), None, COMMAND)
            .await?;
        Ok(v["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page" && t["openerId"] == self.target.as_str())
            .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
            .collect())
    }

    /// Moves to a tab the last click opened, if it opened one: a store a cashback site sends the
    /// user to opens in a new tab.
    async fn follow(&mut self, before: &HashSet<String>) -> Result<()> {
        let end = tokio::time::Instant::now() + NEW_TAB;
        while tokio::time::Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let Some(new) = self.children().await?.difference(before).next().cloned() else {
                continue;
            };
            let params = json!({ "targetId": new, "flatten": true });
            let attached = self
                .mux
                .call("Target.attachToTarget", params, None, COMMAND)
                .await?;
            self.opened.push(new.clone());
            self.target = new;
            self.session = attached["sessionId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            self.frame = None;
            return Ok(());
        }
        Ok(())
    }
}

/// A JavaScript expression for the `index`th element `css` matches.
fn element(css: &str, index: usize) -> String {
    format!("document.querySelectorAll({css:?})[{index}]")
}

impl crate::actions::run::Tab for CdpTab {
    async fn goto(&mut self, url: &Url) -> Result<()> {
        self.frame = None;
        let load = Load {
            via: self.via,
            ..Load::default()
        };
        self.page().load(url, &load).await.map(|_| ())
    }

    async fn enter_frame(&mut self, css: &str) -> Result<()> {
        if self.frame.is_some() {
            bail!("a frame inside a frame is not supported");
        }
        let params = json!({ "expression": element(css, 0), "returnByValue": false });
        let v = self.page().call("Runtime.evaluate", params).await?;
        let object = v["result"]["objectId"]
            .as_str()
            .with_context(|| format!("no frame matches `{css}`"))?;
        let node = self
            .page()
            .call("DOM.describeNode", json!({ "objectId": object }))
            .await?;
        let frame = node["node"]["frameId"]
            .as_str()
            .with_context(|| format!("`{css}` is not a frame"))?
            .to_owned();
        // A frame in a process of its own is a target whose id is the frame's.
        let params = json!({ "targetId": frame, "flatten": true });
        let at = match self
            .mux
            .call("Target.attachToTarget", params, None, COMMAND)
            .await
        {
            Ok(v) => FrameAt::Session(v["sessionId"].as_str().unwrap_or_default().to_owned()),
            Err(_) => {
                let params = json!({ "frameId": frame, "worldName": "ssoxy" });
                let w = self.page().call("Page.createIsolatedWorld", params).await?;
                FrameAt::Context(w["executionContextId"].as_i64().unwrap_or_default())
            }
        };
        self.frame = Some(Frame {
            css: css.to_owned(),
            at,
        });
        Ok(())
    }

    async fn read(&mut self) -> Result<Snapshot> {
        let v = self
            .eval("({url: location.href, html: document.documentElement.outerHTML})")
            .await?;
        Ok(Snapshot {
            url: v["url"]
                .as_str()
                .and_then(|u| Url::parse(u).ok())
                .context("the page has no URL")?,
            html: v["html"].as_str().unwrap_or_default().to_owned(),
        })
    }

    async fn click(&mut self, css: &str, index: usize) -> Result<()> {
        let centre = format!(
            "(() => {{ const e = {}; if (!e) return null; \
             e.scrollIntoView({{block: 'center', inline: 'center'}}); \
             const r = e.getBoundingClientRect(); \
             return [r.left + r.width / 2, r.top + r.height / 2, r.width * r.height]; }})()",
            element(css, index)
        );
        // Inside a frame, the frame's place in the page comes first.
        let offset = match &self.frame {
            Some(f) => {
                let at = format!(
                    "(() => {{ const f = {}; f.scrollIntoView({{block: 'center'}}); \
                     const r = f.getBoundingClientRect(); \
                     return [r.left + f.clientLeft, r.top + f.clientTop]; }})()",
                    element(&f.css, 0)
                );
                let v = self.page().eval(&at).await?;
                (v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0))
            }
            None => (0.0, 0.0),
        };
        let v = self.eval(&centre).await?;
        let (Some(x), Some(y), Some(area)) = (v[0].as_f64(), v[1].as_f64(), v[2].as_f64()) else {
            bail!("`{css}` is gone from the page");
        };
        if area <= 0.0 {
            bail!("`{css}` is on the page but not shown, so nothing was clicked");
        }
        let (x, y) = (x + offset.0, y + offset.1);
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
        self.follow(&before).await
    }

    async fn fill(&mut self, css: &str, index: usize, value: &str) -> Result<()> {
        let focus = format!(
            "(() => {{ const e = {}; if (!e) return false; \
             e.scrollIntoView({{block: 'center'}}); e.focus(); \
             if (typeof e.select === 'function') e.select(); \
             else getSelection().selectAllChildren(e); \
             return document.activeElement === e; }})()",
            element(css, index)
        );
        if self.eval(&focus).await? != true {
            bail!("`{css}` can't take text, so nothing was typed");
        }
        // Replaces the selection, as typing would.
        self.page()
            .call("Input.insertText", json!({ "text": value }))
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
                <iframe id="far" src="{OTHER}/frame" style="margin: 40px; border: 7px solid"></iframe>
                <iframe id="near" src="/frame"></iframe>
                <a id="open" href="/next" target="_blank">Open</a>"#
            ),
            "/frame" => {
                r#"<button id="c" onclick="this.textContent='Placed'">Place</button>"#.into()
            }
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
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = c.write_all(head.as_bytes()).await;
                    let _ = c.write_all(body.as_bytes()).await;
                });
            }
        });
    }

    /// Clicks, typing, both kinds of frame and a tab a click opens, in a real headless Chrome on
    /// a throwaway profile. Runs only with `SSOXY_REQUIRE_BROWSER` set, as the other real-browser
    /// tests do, so a routine check never starts a browser.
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
        let mut tab = CdpTab::open(mux.clone(), Via::Dedicated, permit)
            .await
            .unwrap();
        let home = Url::parse(&format!("{MAIN}/")).unwrap();

        tab.goto(&home).await.unwrap();
        tab.click("button", 0).await.unwrap();
        assert!(tab.read().await.unwrap().html.contains("Clicked"));

        tab.fill("#q", 0, "ssd nvme").await.unwrap();
        let typed = tab
            .eval("document.querySelector('#q').value")
            .await
            .unwrap();
        assert_eq!(typed, "ssd nvme");

        // Another site's frame: its own process, placed by the frame's position and border.
        tab.enter_frame("#far").await.unwrap();
        assert!(matches!(
            tab.frame,
            Some(Frame {
                at: FrameAt::Session(_),
                ..
            })
        ));
        assert_eq!(tab.read().await.unwrap().url.host_str(), Some("localhost"));
        tab.click("#c", 0).await.unwrap();
        assert!(tab.read().await.unwrap().html.contains("Placed"));

        // The same site's frame: a world in the page's own process.
        tab.goto(&home).await.unwrap();
        tab.enter_frame("#near").await.unwrap();
        assert!(matches!(
            tab.frame,
            Some(Frame {
                at: FrameAt::Context(_),
                ..
            })
        ));
        tab.click("#c", 0).await.unwrap();
        assert!(tab.read().await.unwrap().html.contains("Placed"));

        // A link to a new tab: the tab follows it.
        tab.goto(&home).await.unwrap();
        tab.click("#open", 0).await.unwrap();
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
}
