//! The native messaging host. The browser starts it when the extension connects and stops it when
//! the extension disconnects. It sends the extension `{ready}` once it listens, or `{error}` when it
//! cannot, then relays each `ssoxy run` request as `{id, url}` and the extension's answer back.
//! A request from ssoxy-webtools adds `read`, and the extension answers with the page it read in a
//! background tab.
//!
//! A connection that opens with `{"cdp":"open"}` is a DevTools stream instead
//! (docs/adr/0022-extension-debugger.md): the host tells the extension `{cdp, open}`, answers
//! `{"opened":true}` or `{"closed": why}`, then relays each frame as `{cdp, msg}` to the extension
//! and each of the extension's `{cdp, msg}` back as the bare message, until either side ends it.
use crate::{encode, frame_len};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot},
    time::timeout,
};

/// Requests sent to the extension, by id, waiting for its answer.
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;
/// DevTools streams, by connection id: where the extension's messages for each go.
type Streams = Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Value>>>>;
/// The largest message Chrome takes from a native host: a larger one ends the extension's port.
const TO_EXTENSION_MAX: usize = 1024 * 1024;

/// How long a request waits for the extension before the host answers with an error.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// The same for a page read in a background tab: the extension waits up to 25 s for it to load.
const PAGE_TIMEOUT: Duration = Duration::from_secs(45);

/// What a DevTools stream gets from a host the ssoxy extension started, which can't drive the
/// browser.
const NO_RELAY: &str = "this ssoxy extension can't drive the browser: install ssoxy actions";

const ALREADY_SERVED: &str = "another browser, browser profile or copy of the ssoxy extension is \
    already serving ssoxy (or another program holds its endpoint). Only one can at a time: close \
    the other one, or turn the other copy off on the extensions page, then click the ssoxy \
    extension icon here to reconnect";

/// Entry point when the browser starts `ssoxy-extension chrome-extension://<id>/`. Stdout carries
/// the protocol, so diagnostics go to stderr, which the browser writes to its own log.
pub fn main() -> ! {
    // Only "ssoxy actions" has the DevTools relay; the browser names the caller's origin.
    let actions = std::env::args().nth(1).as_deref()
        == Some(&format!(
            "chrome-extension://{}/",
            crate::ACTIONS_EXTENSION_ID
        ));
    let result = ssoxy_core::run::runtime().and_then(|rt| rt.block_on(serve(actions)));
    if let Err(e) = &result {
        ssoxy_core::eprintln!("ssoxy native host: {e:#}");
    }
    // Exit without waiting for the runtime: its stdin reader can still be blocked in a read.
    std::process::exit(i32::from(result.is_err()))
}

async fn serve(actions: bool) -> Result<()> {
    let (out, mut outgoing) = mpsc::channel::<Value>(16);
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = outgoing.recv().await {
            stdout
                .write_all(&encode(msg.to_string().as_bytes()))
                .await?;
            stdout.flush().await?;
        }
        io::Result::Ok(())
    });
    let listener = match Listener::bind() {
        Ok(l) => l,
        Err(e) => {
            // Tell the extension before exiting, so its popup can show why.
            let _ = out.send(json!({ "error": format!("{e:#}") })).await;
            drop(out);
            let _ = writer.await;
            return Err(e);
        }
    };
    out.send(json!({ "ready": true })).await?;
    let (pending, streams) = (Pending::default(), Streams::default());
    tokio::select! {
        r = read_answers(pending.clone(), streams.clone()) => r,
        r = accept(listener, pending, streams, out, actions) => r,
    }
}

/// Hands each answer from the extension to the request waiting for it. Returns when the browser
/// closes stdin, which it does when the extension disconnects.
async fn read_answers(pending: Pending, streams: Streams) -> Result<()> {
    let mut stdin = tokio::io::stdin();
    while let Some(body) = read_frame(&mut stdin).await? {
        let Ok(mut msg) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if let Some(c) = msg.get("cdp").and_then(Value::as_u64) {
            if let Some(stream) = streams.lock().unwrap().get(&c) {
                let _ = stream.send(msg);
            }
            continue;
        }
        let id = msg.get("id").and_then(Value::as_u64);
        if let (Some(id), Some(fields)) = (id, msg.as_object_mut()) {
            fields.remove("id");
            if let Some(waiting) = pending.lock().unwrap().remove(&id) {
                let _ = waiting.send(msg);
            }
        }
    }
    Ok(())
}

async fn accept(
    mut listener: Listener,
    pending: Pending,
    streams: Streams,
    out: mpsc::Sender<Value>,
    actions: bool,
) -> Result<()> {
    let mut id = 0;
    loop {
        let conn = listener.accept().await.context("accepting a connection")?;
        tokio::spawn(relay(
            conn,
            id,
            pending.clone(),
            streams.clone(),
            out.clone(),
            actions,
        ));
        id += 1;
    }
}

/// Serves one connection: one request in, one answer out, or a DevTools stream.
async fn relay(
    mut conn: impl AsyncRead + AsyncWrite + Unpin,
    id: u64,
    pending: Pending,
    streams: Streams,
    out: mpsc::Sender<Value>,
    actions: bool,
) {
    let answer = match timeout(Duration::from_secs(5), read_frame(&mut conn)).await {
        Ok(Ok(Some(body))) if body.as_slice() == br#"{"cdp":"open"}"# && !actions => {
            json!({ "closed": NO_RELAY })
        }
        Ok(Ok(Some(body))) if body.as_slice() == br#"{"cdp":"open"}"# => {
            return devtools(conn, id, streams, out).await;
        }
        Ok(Ok(Some(body))) => ask(&body, id, &pending, &out).await,
        _ => return,
    };
    if conn
        .write_all(&encode(answer.to_string().as_bytes()))
        .await
        .is_ok()
    {
        // Close only after the client has read the answer and hung up: closing a pipe's server
        // end first can discard what the client has not read yet.
        let _ = timeout(Duration::from_secs(5), conn.read(&mut [0; 1])).await;
    }
}

/// Relays DevTools connection `c` between its client and the extension until either ends it.
async fn devtools(
    conn: impl AsyncRead + AsyncWrite + Unpin,
    c: u64,
    streams: Streams,
    out: mpsc::Sender<Value>,
) {
    let (mut from_client, mut to_client) = tokio::io::split(conn);
    let (tx, mut from_extension) = mpsc::unbounded_channel();
    streams.lock().unwrap().insert(c, tx);
    let opened = match out.send(json!({ "cdp": c, "open": true })).await {
        Ok(()) => timeout(Duration::from_secs(5), from_extension.recv()).await,
        Err(_) => Ok(None),
    };
    let first = match opened {
        Ok(Some(m)) if m["opened"] == true => json!({ "opened": true }),
        Ok(Some(m)) => json!({ "closed": m["closed"] }),
        _ => json!({ "closed": "the browser extension did not answer" }),
    };
    let go = first["opened"] == true;
    if write(&mut to_client, first).await.is_ok() && go {
        let to_client = async {
            while let Some(mut m) = from_extension.recv().await {
                let closed = m.get("closed").is_some();
                let m = match closed {
                    true => json!({ "closed": m["closed"] }),
                    false => m["msg"].take(),
                };
                if write(&mut to_client, m).await.is_err() || closed {
                    return;
                }
            }
        };
        let from_client = async {
            while let Ok(Some(body)) = read_frame(&mut from_client).await {
                let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                if body.len() > TO_EXTENSION_MAX - 64 {
                    // Answered here, so the extension's port stays up.
                    let error = json!({ "code": -32000, "message": "the command is too large" });
                    let reply = json!({ "cdp": c, "msg": { "id": msg["id"], "error": error } });
                    if let Some(s) = streams.lock().unwrap().get(&c) {
                        let _ = s.send(reply);
                    }
                    continue;
                }
                if out.send(json!({ "cdp": c, "msg": msg })).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = to_client => {}
            () = from_client => {}
        }
    }
    streams.lock().unwrap().remove(&c);
    // However it ended, the extension lets go of the connection's tabs: ending one twice does
    // nothing.
    let _ = out.send(json!({ "cdp": c, "close": true })).await;
}

async fn write(w: &mut (impl AsyncWrite + Unpin), v: Value) -> io::Result<()> {
    w.write_all(&encode(v.to_string().as_bytes())).await
}

async fn ask(body: &[u8], id: u64, pending: &Pending, out: &mpsc::Sender<Value>) -> Value {
    let request = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let Some(url) = request.get("url").and_then(Value::as_str) else {
        return json!({ "error": "the request has no url" });
    };
    let mut message = json!({ "id": id, "url": url });
    // ssoxy-webtools asks for the page itself, which takes as long as a page takes to load.
    let wait = match request.get("read").filter(|r| r.is_object()) {
        Some(read) => {
            message["read"] = read.clone();
            PAGE_TIMEOUT
        }
        None => ANSWER_TIMEOUT,
    };
    let (answer, answered) = oneshot::channel();
    pending.lock().unwrap().insert(id, answer);
    if out.send(message).await.is_ok()
        && let Ok(Ok(answer)) = timeout(wait, answered).await
    {
        return answer;
    }
    pending.lock().unwrap().remove(&id);
    json!({ "error": "the browser extension did not answer in time" })
}

pub(crate) async fn read_frame(r: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 4];
    match r.read_exact(&mut prefix).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut body = vec![0; frame_len(prefix)?];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

#[cfg(unix)]
struct Listener {
    listener: tokio::net::UnixListener,
    /// Held while the host runs, so that only one host replaces the socket file and listens.
    _lock: std::fs::File,
}

#[cfg(unix)]
impl Listener {
    fn bind() -> Result<Self> {
        Self::bind_at(&crate::endpoints()?)
    }

    /// Listens on the first of `paths`, unless a host already serves one of them.
    fn bind_at(paths: &[std::path::PathBuf]) -> Result<Self> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let path = &paths[0];
        let dir = path.parent().context("the socket path has no directory")?;
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        // Only this user may reach the socket, whatever mode the directory had before.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} private", dir.display()))?;
        // Two hosts that start together, as when the browser restores two profiles, would
        // otherwise remove each other's socket.
        let lock_path = dir.join("host.lock");
        let lock = fs::File::create(&lock_path)
            .with_context(|| format!("creating {}", lock_path.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => anyhow::bail!(ALREADY_SERVED),
            Err(fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", lock_path.display()));
            }
        }
        // Also where a host that started before /run/user/<uid> existed listens.
        if paths
            .iter()
            .any(|p| std::os::unix::net::UnixStream::connect(p).is_ok())
        {
            anyhow::bail!(ALREADY_SERVED);
        }
        // A socket file left by a host that was killed.
        let _ = fs::remove_file(path);
        let listener = tokio::net::UnixListener::bind(path)
            .with_context(|| format!("listening on {}", path.display()))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            _lock: lock,
        })
    }

    async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        Ok(self.listener.accept().await?.0)
    }
}

#[cfg(windows)]
struct Listener {
    name: std::ffi::OsString,
    security: crate::win::PipeSecurity,
    /// The pipe instance the next client connects to.
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

#[cfg(windows)]
impl Listener {
    fn bind() -> Result<Self> {
        let name = crate::endpoint()?.into_os_string();
        let security = crate::win::PipeSecurity::current_user_only()?;
        let next = Self::create(&name, &security, true).map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                anyhow::anyhow!(ALREADY_SERVED)
            } else {
                anyhow::Error::new(e).context("creating the ssoxy pipe")
            }
        })?;
        Ok(Self {
            name,
            security,
            next,
        })
    }

    fn create(
        name: &std::ffi::OsStr,
        security: &crate::win::PipeSecurity,
        first: bool,
    ) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        // SAFETY: the security attributes outlive the call; Windows copies them into the pipe.
        unsafe {
            tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, security.as_ptr())
        }
    }

    async fn accept(&mut self) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        self.next.connect().await?;
        let fresh = Self::create(&self.name, &self.security, false)?;
        Ok(std::mem::replace(&mut self.next, fresh))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_host_stays_out_while_another_serves_either_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            dir.path().join("run/host.sock"),
            dir.path().join("host.sock"),
        ];
        let taken = |r: Result<Listener>| r.err().is_some_and(|e| e.to_string() == ALREADY_SERVED);
        let old = std::os::unix::net::UnixListener::bind(&paths[1]).unwrap();
        assert!(
            taken(Listener::bind_at(&paths)),
            "a host on the second path"
        );
        drop(old);
        let first = Listener::bind_at(&paths).unwrap();
        // The lock keeps a second host out even where the socket file is gone.
        std::fs::remove_file(&paths[0]).unwrap();
        assert!(taken(Listener::bind_at(&paths)), "the lock");
        drop(first);
        Listener::bind_at(&paths).unwrap();
    }
}

#[cfg(test)]
mod relay_tests {
    use super::*;

    /// The ssoxy extension has no relay: its host answers a DevTools stream itself, and the
    /// extension hears nothing of it.
    #[tokio::test]
    async fn the_ssoxy_extensions_host_turns_devtools_away() {
        let (mut client, server) = tokio::io::duplex(1024);
        let (out, mut to_extension) = mpsc::channel(4);
        let served = tokio::spawn(relay(
            server,
            0,
            Pending::default(),
            Streams::default(),
            out,
            false,
        ));
        client
            .write_all(&encode(br#"{"cdp":"open"}"#))
            .await
            .unwrap();
        let answer = read_frame(&mut client).await.unwrap().unwrap();
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer, json!({ "closed": NO_RELAY }));
        drop(client);
        served.await.unwrap();
        assert!(to_extension.try_recv().is_err(), "the extension was asked");
    }
}
