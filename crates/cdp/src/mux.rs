//! An async DevTools client that carries many commands at once: each reply goes to whoever sent
//! its id, so concurrent callers (one per tab) share one connection. Over a running browser's
//! WebSocket, where every connection costs the user an "Allow remote debugging?" click, or over
//! the private pipe of a browser ssoxy starts. Events go to whoever listens through
//! [`Mux::events`], and are dropped when no one does.
use crate::{ConnectError, Stop, start};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};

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

pub struct Mux {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    /// Set once the connection ends, so later calls fail at once.
    closed: Arc<AtomicBool>,
    /// Set when the browser said a policy disallows remote debugging.
    blocked: Arc<AtomicBool>,
    events: broadcast::Sender<Value>,
    /// The browser ssoxy started, killed on drop if [`Mux::close`] did not end it.
    child: Option<Mutex<Child>>,
}

impl Mux {
    /// Connects to a running browser's endpoint. In approval mode the browser holds the handshake
    /// until the user answers its dialog, so `approval` bounds it.
    pub async fn connect(port: u16, path: &str, approval: Duration) -> Result<Mux, ConnectError> {
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|_| ConnectError::NotListening)?;
        // Pages travel in one message.
        let config = WebSocketConfig::default()
            .max_message_size(Some(512 << 20))
            .max_frame_size(None);
        let url = format!("ws://127.0.0.1:{port}{path}");
        let handshake = tokio_tungstenite::client_async_with_config(url, stream, Some(config));
        let (ws, _) = tokio::time::timeout(approval, handshake)
            .await
            .map_err(|_| ConnectError::Refused("no answer".into()))?
            .map_err(|e| ConnectError::Refused(e.to_string()))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut queue) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(m) = queue.recv().await {
                if sink.send(Message::text(m)).await.is_err() {
                    return;
                }
            }
            let _ = sink.close().await;
        });
        let mux = Mux::new(out, None);
        let (pending, closed) = (mux.pending.clone(), mux.closed.clone());
        let events = mux.events.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                if let Message::Text(text) = msg {
                    dispatch(&pending, &events, &text);
                }
            }
            end(&pending, &closed);
        });
        Ok(mux)
    }

    /// Starts `exe` on the profile `dir` with the DevTools pipe as its only debugging channel: no
    /// port, so no other local process can reach a browser that holds the user's sessions.
    pub fn launch(exe: &Path, dir: &Path, extra: &[&str]) -> Result<Mux> {
        let blocked = Arc::new(AtomicBool::new(false));
        let pending: Pending = Arc::default();
        let closed: Arc<AtomicBool> = Arc::default();
        let (p, c, b) = (pending.clone(), closed.clone(), blocked.clone());
        let started = start(exe, dir, extra, move || {
            b.store(true, Ordering::Relaxed);
            end(&p, &c);
        })?;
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
        let mut mux = Mux::new(out, Some(Mutex::new(started.child)));
        (mux.pending, mux.closed, mux.blocked) = (pending, closed, blocked);
        let (pending, closed) = (mux.pending.clone(), mux.closed.clone());
        let events = mux.events.clone();
        let from = started.from;
        std::thread::spawn(move || {
            let mut r = BufReader::new(from);
            let mut msg = Vec::new();
            while r.read_until(0, &mut msg).is_ok_and(|n| n > 0) && msg.pop() == Some(0) {
                dispatch(&pending, &events, &String::from_utf8_lossy(&msg));
                msg.clear();
            }
            end(&pending, &closed);
        });
        Ok(mux)
    }

    fn new(out: mpsc::UnboundedSender<String>, child: Option<Mutex<Child>>) -> Mux {
        Mux {
            out,
            pending: Arc::default(),
            next_id: AtomicU64::new(0),
            closed: Arc::default(),
            blocked: Arc::default(),
            events: broadcast::channel(256).0,
            child,
        }
    }

    /// The events the browser sends from now on, for every session. A listener that falls more
    /// than 256 behind loses the oldest, and hears so.
    pub fn events(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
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
        lock(self.child.as_ref()?).try_wait().ok().flatten()?.code()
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

    /// Asks a browser ssoxy started to quit, so it saves its profile (cookies included), and
    /// waits up to `within` for it; a browser ssoxy only connected to stays open. Dropping the
    /// `Mux` kills one still running.
    pub async fn close(&self, within: Duration) {
        let Some(child) = &self.child else { return };
        let _ = self.call("Browser.close", json!({}), None, within).await;
        for _ in 0..within.as_millis() / 100 {
            if !matches!(lock(child).try_wait(), Ok(None)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        if let Some(child) = &self.child {
            let mut child = lock(child);
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

/// Hands a reply to the caller waiting for its id, and an event (it has no id) to the listeners.
fn dispatch(pending: &Pending, events: &broadcast::Sender<Value>, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return;
    };
    match v["id"].as_u64() {
        Some(id) => {
            if let Some(tx) = lock(pending).remove(&id) {
                let _ = tx.send(v);
            }
        }
        // No listener: dropped.
        None => drop(events.send(v)),
    }
}

/// The connection ended: every caller still waiting gets `Closed`, and later ones fail at once.
fn end(pending: &Pending, closed: &AtomicBool) {
    let mut p = lock(pending);
    closed.store(true, Ordering::Relaxed);
    p.clear();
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
        let mux = Arc::new(Mux::new(out, None));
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
        // Answered out of order, with an event in between, which goes to the listener.
        let mut heard = mux.events();
        dispatch(
            &mux.pending,
            &mux.events,
            &json!({"id": ids["B"], "result": {"v": "b"}}).to_string(),
        );
        dispatch(
            &mux.pending,
            &mux.events,
            r#"{"method":"Page.loadEventFired"}"#,
        );
        let err = json!({"id": ids["A"], "error": {"code": -32001, "message": "gone"}});
        dispatch(&mux.pending, &mux.events, &err.to_string());
        assert_eq!(second.await.unwrap().unwrap()["v"], "b");
        assert_eq!(heard.try_recv().unwrap()["method"], "Page.loadEventFired");
        let e = first.await.unwrap().unwrap_err();
        assert_eq!(e.downcast_ref::<ProtocolError>().unwrap().code, -32001);

        end(&mux.pending, &mux.closed);
        let e = mux
            .call("C", json!({}), None, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(e.downcast_ref(), Some(&Stop::Closed));
    }
}
