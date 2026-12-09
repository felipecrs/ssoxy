//! The native messaging host. The browser starts it when the extension connects and stops it when
//! the extension disconnects. The extension first says which browser it runs in, `{browser}`, its
//! `protocol` (docs/adr/0029-cheap-to-maintain.md) and its `version`, and the host listens on that
//! browser's endpoint. It sends the extension `{ready, browser}` once it listens, or `{error}` when
//! it cannot, then relays each `ssoxy run` request as `{id, url}` and the extension's answer back.
//! A request `{hello}` it answers itself, with the `{browser, version}` the extension said it is:
//! what `ssoxy web` lists when it can't reach a browser.
//! A request from `ssoxy web` adds `read`, and the extension answers with the page it read in a
//! background tab. One that is `{act}` instead is a step of an action, relayed as `{id, act}`.
use crate::{HostBrowser, encode, frame_len};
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
/// The messages from the extension, as they come.
type Frames = mpsc::Receiver<io::Result<Vec<u8>>>;

/// How long a request waits for the extension before the host answers with an error.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// The same for a page read in a background tab: the extension waits up to 25 s for it to load.
const PAGE_TIMEOUT: Duration = Duration::from_secs(45);

/// How long the host waits for the extension to say its browser. It says it as it connects; an
/// extension that never does (0.4.0 and before) gets the endpoint all browsers shared.
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);

/// Why the host can't serve `browser`: the endpoint is taken.
fn already_served(browser: Option<HostBrowser>) -> String {
    match browser {
        Some(b) => format!(
            "another {0} profile or copy of the ssoxy extension in {0} is already serving ssoxy \
             (or another program holds its endpoint). Only one per browser can at a time: close \
             the other profile, or turn the other copy off on the extensions page, then click \
             the ssoxy extension icon here to reconnect",
            b.kind().name()
        ),
        None => "another copy of the ssoxy extension that doesn't say which browser it runs in \
                 is already serving ssoxy (or another program holds its endpoint). Update the \
                 extension, or close the other copy, then click the ssoxy extension icon here to \
                 reconnect"
            .to_owned(),
    }
}

/// Entry point when the browser starts `ssoxy chrome-extension://<id>/`. Stdout carries
/// the protocol, so diagnostics go to stderr, which the browser writes to its own log.
pub fn main() -> ! {
    let result = ssoxy_core::run::runtime().and_then(|rt| {
        let r = rt.block_on(serve());
        // Not a plain drop, which would wait for the stdin reader, blocked in a read until the
        // browser closes stdin: a host that can't serve would never exit.
        rt.shutdown_background();
        r
    });
    if let Err(e) = &result {
        ssoxy_core::eprintln!("ssoxy native host: {e:#}");
    }
    // Exit without waiting for the runtime: its stdin reader can still be blocked in a read.
    std::process::exit(i32::from(result.is_err()))
}

async fn serve() -> Result<()> {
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
    // Read on a task of its own, so waiting for the first message never cuts one in half.
    let (incoming, mut frames) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut stdin = tokio::io::stdin();
        while let Some(frame) = read_frame(&mut stdin).await.transpose() {
            let failed = frame.is_err();
            if incoming.send(frame).await.is_err() || failed {
                break;
            }
        }
    });
    let (browser, version) = match timeout(HELLO_TIMEOUT, frames.recv()).await {
        Ok(None) => return Ok(()), // the extension is gone already
        Ok(Some(frame)) => {
            let frame = frame?;
            (said(&frame), version(&frame))
        }
        Err(_) => (None, None),
    };
    let listener = match Listener::bind(browser) {
        Ok(l) => l,
        Err(e) => {
            // Tell the extension before exiting, so its popup can show why.
            let _ = out.send(json!({ "error": format!("{e:#}") })).await;
            drop(out);
            let _ = writer.await;
            return Err(e);
        }
    };
    let served = browser.map(HostBrowser::name);
    out.send(json!({ "ready": true, "browser": served }))
        .await?;
    let pending = Pending::default();
    let hello = Arc::new(json!({ "browser": served, "version": version }));
    tokio::select! {
        r = read_answers(frames, pending.clone()) => r,
        r = accept(listener, pending, out, hello) => r,
    }
}

/// The browser the extension says it runs in, in its first message: `{"browser": "brave"}`.
/// `None` when it doesn't say, or names one ssoxy doesn't know.
fn said(first: &[u8]) -> Option<HostBrowser> {
    use clap::ValueEnum;
    let msg = serde_json::from_slice::<Value>(first).ok()?;
    HostBrowser::from_str(msg.get("browser")?.as_str()?, false).ok()
}

/// The version of the extension, in its first message: `{"version": "0.5.1"}`. `None` from one
/// that doesn't say (0.4.x and before).
fn version(first: &[u8]) -> Option<String> {
    let msg = serde_json::from_slice::<Value>(first).ok()?;
    let version = msg.get("version")?.as_str()?;
    // What a person reads in a list of what ssoxy sees: short, and nothing a page could shape.
    let short = !version.is_empty() && version.len() <= 32;
    (short && version.chars().all(|c| c.is_ascii_digit() || c == '.')).then(|| version.to_owned())
}

/// Hands each answer from the extension to the request waiting for it. Returns when the browser
/// closes stdin, which it does when the extension disconnects.
async fn read_answers(mut frames: Frames, pending: Pending) -> Result<()> {
    while let Some(frame) = frames.recv().await {
        let body = frame?;
        let Ok(mut msg) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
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
    out: mpsc::Sender<Value>,
    hello: Arc<Value>,
) -> Result<()> {
    let mut id = 0;
    loop {
        let conn = listener.accept().await.context("accepting a connection")?;
        tokio::spawn(relay(conn, id, pending.clone(), out.clone(), hello.clone()));
        id += 1;
    }
}

/// Serves one connection: one request in, one answer out.
async fn relay(
    mut conn: impl AsyncRead + AsyncWrite + Unpin,
    id: u64,
    pending: Pending,
    out: mpsc::Sender<Value>,
    hello: Arc<Value>,
) {
    let answer = match timeout(Duration::from_secs(5), read_frame(&mut conn)).await {
        Ok(Ok(Some(body))) if is_hello(&body) => (*hello).clone(),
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

/// A request that asks the host who it serves, not the extension for a page.
fn is_hello(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|r| r.get("hello") == Some(&json!(true)))
}

async fn ask(body: &[u8], id: u64, pending: &Pending, out: &mpsc::Sender<Value>) -> Value {
    let request = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let (message, wait) = if let Some(act) = request.get("act").filter(|a| a.is_object()) {
        // An action's step: as long as a page load, at most.
        (json!({ "id": id, "act": act }), PAGE_TIMEOUT)
    } else {
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            return json!({ "error": "the request has no url" });
        };
        let mut message = json!({ "id": id, "url": url });
        // `ssoxy web` asks for the page itself, which takes as long as a page takes to load.
        let wait = match request.get("read").filter(|r| r.is_object()) {
            Some(read) => {
                message["read"] = read.clone();
                PAGE_TIMEOUT
            }
            None => ANSWER_TIMEOUT,
        };
        (message, wait)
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

async fn read_frame(r: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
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
    fn bind(browser: Option<HostBrowser>) -> Result<Self> {
        Self::bind_at(&crate::endpoints(browser)?, browser)
    }

    /// Listens on the first of `paths`, unless a host already serves one of them.
    fn bind_at(paths: &[std::path::PathBuf], browser: Option<HostBrowser>) -> Result<Self> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let path = &paths[0];
        let dir = path.parent().context("the socket path has no directory")?;
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        // Only this user may reach the socket, whatever mode the directory had before.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} private", dir.display()))?;
        // Two hosts that start together, as when the browser restores two profiles, would
        // otherwise remove each other's socket.
        let mut lock_path = path.clone().into_os_string();
        lock_path.push(".lock");
        let lock_path = std::path::PathBuf::from(lock_path);
        let lock = fs::File::create(&lock_path)
            .with_context(|| format!("creating {}", lock_path.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => anyhow::bail!(already_served(browser)),
            Err(fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", lock_path.display()));
            }
        }
        // Also where a host that started before /run/user/<uid> existed listens.
        if paths
            .iter()
            .any(|p| std::os::unix::net::UnixStream::connect(p).is_ok())
        {
            anyhow::bail!(already_served(browser));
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
    fn bind(browser: Option<HostBrowser>) -> Result<Self> {
        let name = crate::endpoint(browser)?.into_os_string();
        let security = crate::win::PipeSecurity::current_user_only()?;
        let next = Self::create(&name, &security, true).map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                anyhow::anyhow!(already_served(browser))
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
            dir.path().join("run/chrome.sock"),
            dir.path().join("chrome.sock"),
        ];
        let chrome = Some(HostBrowser::Chrome);
        let taken = |r: Result<Listener>| {
            r.err()
                .is_some_and(|e| e.to_string() == already_served(chrome))
        };
        let old = std::os::unix::net::UnixListener::bind(&paths[1]).unwrap();
        assert!(
            taken(Listener::bind_at(&paths, chrome)),
            "a host on the second path"
        );
        drop(old);
        let first = Listener::bind_at(&paths, chrome).unwrap();
        // The lock keeps a second host out even where the socket file is gone.
        std::fs::remove_file(&paths[0]).unwrap();
        assert!(taken(Listener::bind_at(&paths, chrome)), "the lock");
        // Another browser's host has its own socket and lock beside it.
        let brave = [dir.path().join("run/brave.sock")];
        Listener::bind_at(&brave, Some(HostBrowser::Brave)).unwrap();
        drop(first);
        Listener::bind_at(&paths, chrome).unwrap();
    }
}

#[cfg(test)]
mod ask_tests {
    use super::*;

    #[test]
    fn takes_the_version_the_extension_names() {
        assert_eq!(version(br#"{"version":"0.5.1"}"#).as_deref(), Some("0.5.1"));
        // One that says nothing (0.4.x), or something a person couldn't read in a list.
        assert_eq!(version(br#"{"browser":"brave"}"#), None);
        assert_eq!(version(br#"{"version":"0.5.1 (evil)"}"#), None);
        assert_eq!(version(br#"{"version":""}"#), None);
        assert_eq!(version(br#"{"version":5}"#), None);
        let long = format!(r#"{{"version":"{}"}}"#, "1.".repeat(17));
        assert_eq!(version(long.as_bytes()), None);
    }

    #[test]
    fn only_a_hello_asks_the_host_who_it_serves() {
        assert!(is_hello(br#"{"hello":true}"#));
        assert!(!is_hello(br#"{"hello":"yes"}"#));
        assert!(!is_hello(br#"{"url":"https://a.test/"}"#));
        assert!(!is_hello(b"not json"));
    }

    #[test]
    fn takes_the_browser_the_extension_names() {
        assert_eq!(said(br#"{"browser":"brave"}"#), Some(HostBrowser::Brave));
        assert_eq!(said(br#"{"browser":"edge"}"#), Some(HostBrowser::Edge));
        assert_eq!(said(br#"{"browser":null}"#), None);
        assert_eq!(said(br#"{"browser":"opera"}"#), None);
        assert_eq!(said(br#"{"id":1}"#), None);
    }

    #[tokio::test]
    async fn an_action_step_goes_to_the_extension_as_it_came() {
        let (out, mut sent) = mpsc::channel(1);
        let pending = Pending::default();
        let waiting = pending.clone();
        tokio::spawn(async move {
            let msg = sent.recv().await.unwrap();
            assert_eq!(
                msg,
                json!({ "id": 7, "act": { "op": "read", "run": 3, "tab": 3 } })
            );
            let answer = waiting.lock().unwrap().remove(&7).unwrap();
            answer.send(json!({ "page": {} })).unwrap();
        });
        let body = br#"{"act": {"op": "read", "run": 3, "tab": 3}}"#;
        assert_eq!(ask(body, 7, &pending, &out).await, json!({ "page": {} }));
        let none = ask(br#"{"act": 1}"#, 8, &pending, &out).await;
        assert_eq!(none, json!({ "error": "the request has no url" }));
    }
}
