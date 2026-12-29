//! An async DevTools client that carries many commands at once: each reply goes to whoever sent
//! its id, so concurrent callers (one per tab) share one connection: the private pipe of a browser
//! ssoxy starts. A tab's events go to whoever listens to its session ([`Mux::events`]), and the
//! browser's own (no session) to every [`Mux::browser_events`] listener.
//!
//! A page's `alert`, `confirm` or `prompt` holds it until someone answers, so the connection
//! dismisses each one, in a session that asked for them (`Page.enable`). This browser has no
//! window and nobody to answer: it is never the person's.
use crate::{Stop, start};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// A CDP error reply, kept typed so callers can tell a closed tab (-32001) from other failures.
#[derive(Debug)]
pub struct ProtocolError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for ProtocolError {}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;
/// Who listens to the events of each tab session, and to the browser's own.
type Listeners = Arc<Mutex<Routes>>;

#[derive(Default)]
struct Routes {
    sessions: HashMap<String, mpsc::UnboundedSender<Value>>,
    browser: Vec<mpsc::UnboundedSender<Value>>,
}

pub struct Mux {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    listeners: Listeners,
    next_id: AtomicU64,
    /// Set once the connection ends, so later calls fail at once.
    closed: Arc<AtomicBool>,
    /// Set when the browser said a policy disallows remote debugging.
    blocked: Arc<AtomicBool>,
    /// The browser ssoxy started, killed on drop if [`Mux::close`] did not end it. Empty in a
    /// `Mux` that started none, and until `launch` has the browser's handle.
    child: Proc,
}

/// A browser process, shared with the watcher of its stderr, which kills it when a policy turns
/// remote debugging off.
type Proc = Arc<Mutex<Option<Child>>>;

/// Kills the browser unless it has exited, and reaps it, so it holds no profile and leaves no
/// zombie. Safe to repeat.
fn kill(child: &Mutex<Option<Child>>) {
    if let Some(c) = lock(child).as_mut()
        && matches!(c.try_wait(), Ok(None))
    {
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Mux {
    /// Starts `exe` on the profile `dir` with the DevTools pipe as its only debugging channel: no
    /// port, so no other local process can reach a browser that holds the user's sessions.
    pub fn launch(exe: &Path, dir: &Path, extra: &[&str]) -> Result<Mux> {
        let blocked = Arc::new(AtomicBool::new(false));
        let pending: Pending = Arc::default();
        let listeners: Listeners = Arc::default();
        let closed: Arc<AtomicBool> = Arc::default();
        let child = Proc::default();
        let (p, l, c, b, k) = (
            pending.clone(),
            listeners.clone(),
            closed.clone(),
            blocked.clone(),
            child.clone(),
        );
        let started = start(exe, dir, extra, move || {
            b.store(true, Ordering::Relaxed);
            end(&p, &l, &c);
            // The browser prints this and stops serving the pipe, but stays alive on its profile
            // (a policy can reach a new profile seconds after the start): kill it, so a start on
            // the same profile does not find it in use.
            kill(&k);
        })?;
        *lock(&child) = Some(started.child);
        // The line may have come before the handle was here.
        if blocked.load(Ordering::Relaxed) {
            kill(&child);
        }
        let mut to = started.to;
        let (out, mut queue) = mpsc::unbounded_channel::<String>();
        std::thread::spawn(move || {
            while let Some(m) = queue.blocking_recv() {
                if to
                    .write_all(m.as_bytes())
                    .and_then(|_| to.write_all(b"\0"))
                    .is_err()
                {
                    return;
                }
            }
        });
        let mut mux = Mux::new(out, child);
        (mux.pending, mux.listeners, mux.closed, mux.blocked) =
            (pending, listeners, closed, blocked);
        let (pending, listeners, closed) = (
            mux.pending.clone(),
            mux.listeners.clone(),
            mux.closed.clone(),
        );
        let from = started.from;
        let out = mux.out.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(from);
            let mut msg = Vec::new();
            while r.read_until(0, &mut msg).is_ok_and(|n| n > 0) && msg.pop() == Some(0) {
                dispatch(&pending, &listeners, &out, &String::from_utf8_lossy(&msg));
                msg.clear();
            }
            end(&pending, &listeners, &closed);
        });
        Ok(mux)
    }

    fn new(out: mpsc::UnboundedSender<String>, child: Proc) -> Mux {
        Mux {
            out,
            pending: Arc::default(),
            listeners: Arc::default(),
            next_id: AtomicU64::new(0),
            closed: Arc::default(),
            blocked: Arc::default(),
            child,
        }
    }

    /// Why calls fail once the connection ended.
    fn stop(&self) -> Stop {
        match self.blocked.load(Ordering::Relaxed) {
            true => Stop::PolicyBlocked,
            false => Stop::Closed,
        }
    }

    /// The exit code of a browser ssoxy started, once it has exited.
    pub fn exit_code(&self) -> Option<i32> {
        lock(&self.child)
            .as_mut()?
            .try_wait()
            .ok()
            .flatten()?
            .code()
    }

    /// Whether the browser ssoxy started is still running.
    pub fn is_running(&self) -> bool {
        lock(&self.child)
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Whether the browser said a policy disallows remote debugging. Its process is killed.
    pub fn is_blocked(&self) -> bool {
        self.blocked.load(Ordering::Relaxed)
    }

    /// Kills the browser, if it still runs, and reaps it: it no longer holds its profile. For a
    /// connection that ended with the process alive, which a start on the same profile would
    /// find in use.
    pub fn kill(&self) {
        kill(&self.child);
    }

    /// Whether the connection has ended: the browser quit or closed it.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Sends one command, to the browser or to the tab `session`, and waits for its reply.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        {
            // Checked under the lock the reader clears the map with, so no caller registers after
            // the clear and waits out its whole timeout.
            let mut pending = lock(&self.pending);
            if self.is_closed() {
                return Err(self.stop().into());
            }
            pending.insert(id, tx);
        }
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        if self.out.send(msg.to_string()).is_err() {
            lock(&self.pending).remove(&id);
            return Err(self.stop().into());
        }
        let mut reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => return Err(self.stop().into()),
            Err(_) => {
                lock(&self.pending).remove(&id);
                return Err(Stop::TimedOut.into());
            }
        };
        if let Some(err) = reply.get("error") {
            return Err(ProtocolError {
                code: err["code"].as_i64().unwrap_or_default(),
                message: err["message"].as_str().unwrap_or("unknown error").into(),
            })
            .with_context(|| format!("{method} failed"));
        }
        Ok(reply["result"].take())
    }

    /// The events of the tab `session` from now on, until [`Mux::unlisten`] or the connection
    /// ends. One listener per session: a second replaces the first.
    pub fn events(&self, session: &str) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut listeners = lock(&self.listeners);
        // A connection that already ended sends nothing: the channel closes at once.
        if !self.is_closed() {
            listeners.sessions.insert(session.to_owned(), tx);
        }
        rx
    }

    /// The browser's own events (those of no tab session, such as `Target.targetCreated`) from
    /// now on, until the receiver is dropped or the connection ends. Any number may listen.
    pub fn browser_events(&self) -> mpsc::UnboundedReceiver<Value> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut listeners = lock(&self.listeners);
        if !self.is_closed() {
            listeners.browser.push(tx);
        }
        rx
    }

    /// Stops sending the tab `session`'s events: its receiver sees the end.
    pub fn unlisten(&self, session: &str) {
        lock(&self.listeners).sessions.remove(session);
    }

    /// Asks the browser to quit and waits up to `within` for it. Dropping the `Mux` kills one
    /// still running.
    pub async fn close(&self, within: Duration) {
        if lock(&self.child).is_none() {
            return;
        }
        let _ = self.call("Browser.close", json!({}), None, within).await;
        for _ in 0..within.as_millis() / 100 {
            if !self.is_running() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        kill(&self.child);
    }
}

/// Hands a reply to the caller waiting for its id, an event (no id) to its session's listener,
/// if any, and a browser event to every browser listener still there.
fn dispatch(
    pending: &Pending,
    listeners: &Listeners,
    out: &mpsc::UnboundedSender<String>,
    text: &str,
) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(id) = v["id"].as_u64() {
        if let Some(tx) = lock(pending).remove(&id) {
            let _ = tx.send(v);
        }
    } else if let Some(session) = v["sessionId"].as_str() {
        if v["method"] == "Page.javascriptDialogOpening" {
            // Leaving a page is what ssoxy asked for; anything else is answered "no". Id 0 is
            // no caller's, so the reply is dropped.
            let accept = v["params"]["type"] == "beforeunload";
            let answer = json!({ "id": 0, "method": "Page.handleJavaScriptDialog",
                                 "params": { "accept": accept }, "sessionId": session });
            let _ = out.send(answer.to_string());
        }
        let mut listeners = lock(listeners);
        if let Some(tx) = listeners.sessions.get(session)
            && tx.send(v.clone()).is_err()
        {
            listeners.sessions.remove(session);
        }
    } else {
        lock(listeners)
            .browser
            .retain(|tx| tx.send(v.clone()).is_ok());
    }
}

/// The connection ended: every caller still waiting gets `Closed`, later ones fail at once, and
/// every listener sees the end of its events.
fn end(pending: &Pending, listeners: &Listeners, closed: &AtomicBool) {
    let mut p = lock(pending);
    closed.store(true, Ordering::Relaxed);
    p.clear();
    *lock(listeners) = Routes::default();
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replies_reach_their_callers_and_a_closed_connection_fails_fast() {
        let (out, mut sent) = mpsc::unbounded_channel();
        let mux = Arc::new(Mux::new(out, Proc::default()));
        let (a, b) = (mux.clone(), mux.clone());
        let first =
            tokio::spawn(async move { a.call("A", json!({}), None, Duration::from_secs(5)).await });
        let second = tokio::spawn(async move {
            b.call("B", json!({}), Some("s"), Duration::from_secs(5))
                .await
        });
        let mut ids = HashMap::new();
        for _ in 0..2 {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            ids.insert(
                m["method"].as_str().unwrap().to_owned(),
                m["id"].as_u64().unwrap(),
            );
        }
        // Answered out of order, with an event in between.
        let d = |text: &str| dispatch(&mux.pending, &mux.listeners, &mux.out, text);
        let mut events = mux.events("s");
        let mut browser = mux.browser_events();
        d(&json!({"id": ids["B"], "result": {"v": "b"}}).to_string());
        d(r#"{"method":"Page.loadEventFired"}"#);
        d(r#"{"method":"Fetch.requestPaused","sessionId":"s","params":{"requestId":"1"}}"#);
        d(r#"{"method":"Fetch.requestPaused","sessionId":"other","params":{}}"#);
        let err = json!({"id": ids["A"], "error": {"code": -32001, "message": "gone"}});
        d(&err.to_string());
        assert_eq!(second.await.unwrap().unwrap()["v"], "b");
        let e = first.await.unwrap().unwrap_err();
        assert_eq!(e.downcast_ref::<ProtocolError>().unwrap().code, -32001);

        // Only the session's own events reach its listener, and the browser's own the others.
        let ev = events.recv().await.unwrap();
        assert_eq!(ev["params"]["requestId"], "1");
        assert!(events.try_recv().is_err());
        assert_eq!(
            browser.recv().await.unwrap()["method"],
            "Page.loadEventFired"
        );
        assert!(browser.try_recv().is_err());

        // A dialog is answered at once, in its own session: "no", and leaving a page "yes".
        for (kind, accept) in [("alert", false), ("confirm", false), ("beforeunload", true)] {
            let ev = json!({"method": "Page.javascriptDialogOpening", "sessionId": "d",
                            "params": {"type": kind}});
            d(&ev.to_string());
            let m: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            assert_eq!(m["method"], "Page.handleJavaScriptDialog");
            assert_eq!(
                (&m["sessionId"], &m["params"]["accept"]),
                (&json!("d"), &json!(accept))
            );
        }

        end(&mux.pending, &mux.listeners, &mux.closed);
        assert!(events.recv().await.is_none());
        let e = mux
            .call("C", json!({}), None, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(e.downcast_ref(), Some(&Stop::Closed));
    }
}
