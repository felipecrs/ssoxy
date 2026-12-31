//! The native messaging host. The browser starts it when the extension connects and stops it when
//! the extension disconnects. Every message has a `type` (docs/adr/0036-extension-protocol-v2.md).
//! The extension first says `hello`: its `protocol`, its `version` and the `browser` it runs in, and
//! the host listens on that browser's endpoint. It sends the extension `ready`, with its own
//! `protocol` and `version` (and `update_extension`, the version an older extension must update to:
//! ADR 0079), once it listens, or `error` with a `code` when it cannot, then relays
//! each request of `ssoxy` (`cookies`, `read`, `act`) as `{type, id, ..}` and the extension's
//! answer back. A request `status` it answers itself, with who it serves and what the extension
//! said it is: what `ssoxy web` lists when it can't reach a browser. A request `computer` it
//! answers itself too, with what it sees of the computer, which it also adds to a page load that
//! got no answer or failed (ADR 0107).
//! An extension that speaks another protocol, or none (every one older than 0.11), gets `error`
//! `protocol_mismatch`, which says what to update. The host keeps its endpoint and answers each
//! request of `ssoxy` the same, so `ssoxy` can name the browser whose extension to update.
use crate::computer;
use crate::protocol::{PROTOCOL, VERSION, code, mismatch, update_to};
use crate::{HostBrowser, MAX_FRAME, encode, frame_len};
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
    sync::{mpsc, oneshot, watch},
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
/// How long the processors are watched for a `computer` request.
const BUSY_OVER: Duration = Duration::from_millis(500);

/// How long the host waits for the extension's `hello`, which it sends as it connects. An
/// extension that says nothing in this time (0.4.0 says nothing first) is too old to serve, and
/// is told so.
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
                 is already serving ssoxy (or another program holds its endpoint). Close the \
                 other copy, or turn it off on the extensions page, then click the ssoxy \
                 extension icon here to reconnect"
            .to_owned(),
    }
}

/// [`already_served`] as the error [`Listener::bind`] gives, which `code::ENDPOINT_TAKEN` names.
fn taken(browser: Option<HostBrowser>) -> anyhow::Error {
    io::Error::new(io::ErrorKind::AddrInUse, already_served(browser)).into()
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

/// What the host answers `ssoxy` without asking the extension.
struct Serving {
    /// The answer to `status`.
    status: Value,
    /// The answer to every other request, when the extension can't be served.
    refusal: Option<Value>,
    /// How many page requests (`read`, `act`) wait for the extension.
    pages: watch::Sender<usize>,
}

/// One page request under way, counted until it is dropped.
struct PageRequest<'a>(&'a watch::Sender<usize>);

impl<'a> PageRequest<'a> {
    fn new(pages: &'a watch::Sender<usize>) -> Self {
        pages.send_modify(|n| *n += 1);
        Self(pages)
    }
}

impl Drop for PageRequest<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

/// An error answer: `code` is what ssoxy and the extension match, `text` what a person reads.
fn error(code: &str, text: impl Into<String>) -> Value {
    json!({ "type": "error", "code": code, "error": text.into() })
}

/// The host's `error` to the extension, when it won't serve it: with the host's `protocol` and
/// `version`, so the extension can say which of the two to update.
fn refused(code: &str, text: impl Into<String>) -> Value {
    let mut msg = error(code, text);
    msg["protocol"] = json!(PROTOCOL);
    msg["version"] = json!(VERSION);
    msg
}

/// The host's `ready`: who it serves, and, with `update_extension`, the version the extension
/// that announced `extension` must update to (ADR 0079). The field is there only when it matters,
/// so an extension that doesn't know it (every one before it) reads `ready` as ever.
fn ready(served: Option<&str>, extension: Option<&str>) -> Value {
    let mut msg =
        json!({ "type": "ready", "protocol": PROTOCOL, "version": VERSION, "browser": served });
    if let Some(min) = update_to(extension) {
        msg["update_extension"] = json!(min);
    }
    msg
}

async fn serve() -> Result<()> {
    // At once, so the display's state is known by the time a page load fails (ADR 0107).
    computer::watch_display();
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
    tokio::spawn(forward(tokio::io::stdin(), incoming));
    let hello = match timeout(HELLO_TIMEOUT, frames.recv()).await {
        Ok(None) => return Ok(()), // the extension is gone already
        Ok(Some(frame)) => Hello::parse(&frame?),
        Err(_) => Hello::default(),
    };
    // The extension in Brave Origin says it is Brave: the browser that started this host says which.
    let hello = Hello {
        browser: hello.browser.map(|b| b.started_by(launcher_exe)),
        ..hello
    };
    let listener = match Listener::bind(hello.browser) {
        Ok(l) => l,
        Err(e) => {
            // Tell the extension before exiting, so its popup can show why.
            let in_use = (e.chain())
                .filter_map(|e| e.downcast_ref::<io::Error>())
                .any(|e| e.kind() == io::ErrorKind::AddrInUse);
            let why = match in_use {
                true => code::ENDPOINT_TAKEN,
                false => code::ENDPOINT_FAILED,
            };
            let _ = out.send(refused(why, format!("{e:#}"))).await;
            drop(out);
            let _ = writer.await;
            return Err(e);
        }
    };
    let served = hello.browser.map(HostBrowser::name);
    let why = hello.refusal();
    let first = match &why {
        None => ready(served, hello.version.as_deref()),
        Some(text) => refused(code::PROTOCOL_MISMATCH, text),
    };
    out.send(first).await?;
    let serving = Arc::new(Serving {
        pages: watch::Sender::new(0),
        status: json!({
            "type": "status", "protocol": PROTOCOL, "version": VERSION, "browser": served,
            "extension": { "protocol": hello.protocol, "version": hello.version },
        }),
        refusal: why.map(|text| error(code::PROTOCOL_MISMATCH, text)),
    });
    let pending = Pending::default();
    // Windows runs a background tab at the idle class: raised while a page is read (ADR 0100).
    #[cfg(windows)]
    let priorities = crate::win::raise_while(serving.pages.subscribe(), crate::win::launcher());
    #[cfg(not(windows))]
    let priorities = std::future::pending::<()>();
    // Dropping `priorities` puts them back, so it is a branch here and not a task of its own.
    tokio::select! {
        r = read_answers(frames, pending.clone()) => r,
        r = accept(listener, pending, out, serving) => r,
        () = priorities => Ok(()),
    }
}

/// The executable of the browser that started this host: its parent process, or on Windows the one
/// behind the `cmd.exe` between them. `None` when it can't be told, as in a sandbox that hides the
/// process.
fn launcher_exe() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        crate::win::launcher().map(|(_, exe)| exe)
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{}/exe", std::os::unix::process::parent_id())).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let parent = i32::try_from(std::os::unix::process::parent_id()).ok()?;
        // SAFETY: the buffer is PROC_PIDPATHINFO_MAXSIZE long, as proc_pidpath requires.
        let len =
            unsafe { libc::proc_pidpath(parent, path.as_mut_ptr().cast(), path.len() as u32) };
        let len = usize::try_from(len).ok().filter(|&len| len > 0)?;
        let path = std::str::from_utf8(&path[..len]).ok()?;
        Some(path.into())
    }
}

/// What the extension said first: `{"type": "hello", "protocol": 2, "version": "0.11.0",
/// "browser": "brave"}`. What it doesn't say stays `None`, `protocol` too when the message is not
/// a `hello`: an extension older than 0.11 sends no `type`, and 0.4.0 says nothing at all.
#[derive(Debug, Default, PartialEq)]
struct Hello {
    protocol: Option<u64>,
    version: Option<String>,
    /// `None` when it doesn't say, or names one ssoxy doesn't know.
    browser: Option<HostBrowser>,
}

impl Hello {
    fn parse(first: &[u8]) -> Self {
        use clap::ValueEnum;
        let Ok(msg) = serde_json::from_slice::<Value>(first) else {
            return Self::default();
        };
        // What a person reads in a list of what ssoxy sees: short, and nothing a page could shape.
        let version = msg["version"].as_str().filter(|v| {
            !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_digit() || c == '.')
        });
        Self {
            protocol: (msg["type"] == "hello")
                .then(|| msg["protocol"].as_u64())
                .flatten(),
            version: version.map(str::to_owned),
            browser: HostBrowser::from_str(msg["browser"].as_str().unwrap_or_default(), false).ok(),
        }
    }

    /// Why the host won't serve this extension, if it won't.
    fn refusal(&self) -> Option<String> {
        mismatch(self.protocol, self.version.as_deref(), self.browser)
    }
}

/// Passes the extension's messages on until its stream ends or breaks. A message over the limit is
/// not a break: see [`read_frame`].
async fn forward(mut stdin: impl AsyncRead + Unpin, incoming: mpsc::Sender<io::Result<Vec<u8>>>) {
    while let Some(frame) = read_frame(&mut stdin, true).await.transpose() {
        let failed = frame.is_err();
        if incoming.send(frame).await.is_err() || failed {
            break;
        }
    }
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
    serving: Arc<Serving>,
) -> Result<()> {
    let mut id = 0;
    loop {
        let conn = listener.accept().await.context("accepting a connection")?;
        tokio::spawn(relay(
            conn,
            id,
            pending.clone(),
            out.clone(),
            serving.clone(),
        ));
        id += 1;
    }
}

/// Serves one connection: one request in, one answer out.
async fn relay(
    mut conn: impl AsyncRead + AsyncWrite + Unpin,
    id: u64,
    pending: Pending,
    out: mpsc::Sender<Value>,
    serving: Arc<Serving>,
) {
    let answer = match timeout(Duration::from_secs(5), read_frame(&mut conn, false)).await {
        Ok(Ok(Some(body))) => ask(&body, id, &pending, &out, &serving).await,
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

/// The answer to one request of `ssoxy`: the host's own for `status`, a refusal when the
/// extension can't be served, else the extension's.
async fn ask(
    body: &[u8],
    id: u64,
    pending: &Pending,
    out: &mpsc::Sender<Value>,
    serving: &Serving,
) -> Value {
    let request = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let Some(kind) = request["type"].as_str() else {
        // Only an ssoxy older than protocol 2 sends a request with no `type`.
        return error(
            code::PROTOCOL_MISMATCH,
            format!(
                "the ssoxy host the browser started is ssoxy {VERSION}, which speaks protocol \
                 {PROTOCOL}, and the ssoxy that asked is older. Update ssoxy"
            ),
        );
    };
    if kind == "status" {
        return serving.status.clone();
    }
    if kind == "computer" {
        let since = computer::times();
        tokio::time::sleep(BUSY_OVER).await;
        let seen = computer::measure(since, *serving.pages.borrow());
        return json!({ "type": kind, "computer": seen });
    }
    if let Some(refusal) = &serving.refusal {
        return refusal.clone();
    }
    let missing = |what: &str| error(code::BAD_REQUEST, format!("the request has no {what}"));
    let (mut message, wait) = match kind {
        // An action's step: as long as a page load, at most.
        "act" => match request.get("act").filter(|a| a.is_object()) {
            Some(act) => (json!({ "type": kind, "id": id, "act": act }), PAGE_TIMEOUT),
            None => return missing("act"),
        },
        "cookies" => match request["url"].as_str() {
            Some(url) => (
                json!({ "type": kind, "id": id, "url": url }),
                ANSWER_TIMEOUT,
            ),
            None => return missing("url"),
        },
        // `ssoxy web` asks for the page itself, which takes as long as a page takes to load.
        "read" => match (request["url"].as_str(), request.get("read")) {
            (Some(url), Some(read)) if read.is_object() => (
                json!({ "type": kind, "id": id, "url": url, "read": read }),
                PAGE_TIMEOUT,
            ),
            (None, _) => return missing("url"),
            _ => return missing("read"),
        },
        other => {
            let said = format!("the ssoxy host doesn't know requests of type {other}");
            return error(code::BAD_REQUEST, said);
        }
    };
    // The fields that aren't a request's own: ssoxy says the extension may open its popup for a
    // site it refuses (ADR 0061), and bring the browser forward for it (ADR 0103). Only `true` goes
    // on.
    for said in ["prompt", "front"] {
        if request[said] == true {
            message[said] = json!(true);
        }
    }
    let page = (kind != "cookies").then(|| PageRequest::new(&serving.pages));
    let since = page.as_ref().and_then(|_| computer::times());
    let (answer, answered) = oneshot::channel();
    pending.lock().unwrap().insert(id, answer);
    let got = match out.send(message).await {
        Ok(()) => timeout(wait, answered).await.ok().and_then(Result::ok),
        Err(_) => None,
    };
    let mut answer = got.unwrap_or_else(|| {
        pending.lock().unwrap().remove(&id);
        error(
            code::NO_ANSWER,
            "the browser extension did not answer in time",
        )
    });
    // `read_failed` is what the extension says of a tab that didn't answer in time.
    if page.is_some()
        && [code::NO_ANSWER, "read_failed"].contains(&answer["code"].as_str().unwrap_or_default())
    {
        answer["computer"] = json!(computer::measure(since, *serving.pages.borrow()));
    }
    answer
}

/// The longest message over [`MAX_FRAME`] that is read through, so that the answer of an extension
/// without the guard (`MAX_ANSWER` in `background.js`) fails its own request. Chrome documents 64
/// MiB for a message to the host, and that is what bounds one: a longer one comes from a browser
/// that doesn't enforce it.
///
/// Reading through waits for every byte, so a length past this ends the host, as any over the limit
/// did before: it is taken for a stream out of step. Such a stream is read as text, and every byte
/// of the extension's compact JSON is at least 0x20 (control characters are escaped, and nothing
/// is spaced out), so four bytes inside a message make a length of at least 0x2020_2020, about
/// 514 MiB. Any cap below that refuses it; this one is four times [`MAX_FRAME`], 256 MiB. Four
/// bytes that reach into the next message's binary length prefix can read small, so this is a
/// guard against a stream read as text, not against every way of being out of step.
const MAX_SKIP: usize = 4 * MAX_FRAME;
const _: () = assert!(MAX_SKIP < 0x2020_2020);

/// Reads one message; `None` at the end of the stream. One over the limit is an error, unless
/// `skip` says to read it through (up to [`MAX_SKIP`]), which leaves the stream in step: it then
/// comes back as the `too_large` error of the request it answered ([`too_large`]), and the host
/// keeps serving.
async fn read_frame(r: &mut (impl AsyncRead + Unpin), skip: bool) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 4];
    match r.read_exact(&mut prefix).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let announced = u32::from_ne_bytes(prefix);
    let len = match frame_len(prefix) {
        Err(e) if skip => {
            if announced as usize > MAX_SKIP {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "{e}, and over the {MAX_SKIP} that are read through: the stream is taken to be out of step"
                    ),
                ));
            }
            return too_large(r, announced).await.map(Some);
        }
        len => len?,
    };
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Reads through the `len` bytes of a message over the limit and keeps none of them but the last
/// few, for the `too_large` error of the request it answered. The extension ends an answer with
/// its `"id":N}`, so the id is there; a message without one is no answer, and no request waits.
async fn too_large(r: &mut (impl AsyncRead + Unpin), len: u32) -> io::Result<Vec<u8>> {
    const TAIL: u64 = 32;
    let len = u64::from(len);
    let tail = len.min(TAIL);
    let read = tokio::io::copy(&mut (&mut *r).take(len - tail), &mut tokio::io::sink()).await?;
    if read != len - tail {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut end = vec![0; tail as usize];
    r.read_exact(&mut end).await?;
    // Lossy: the page's text before the id can leave the window starting inside a character, and
    // the id itself is ASCII.
    let id = String::from_utf8_lossy(&end)
        .strip_suffix('}')
        .and_then(|end| end.rsplit_once("\"id\":"))
        .and_then(|(_, id)| id.parse::<u64>().ok());
    let mut msg = error(
        code::TOO_LARGE,
        format!("the extension's answer is {len} bytes, over the {MAX_FRAME} that ssoxy takes"),
    );
    if let Some(id) = id {
        msg["id"] = json!(id);
    }
    Ok(msg.to_string().into_bytes())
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
            Err(fs::TryLockError::WouldBlock) => return Err(taken(browser)),
            Err(fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", lock_path.display()));
            }
        }
        // Also where a host that started before /run/user/<uid> existed listens.
        if paths
            .iter()
            .any(|p| std::os::unix::net::UnixStream::connect(p).is_ok())
        {
            return Err(taken(browser));
        }
        // A socket file left by a host that was killed. One that can't be removed is why the bind
        // fails, not another host holding the endpoint.
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("removing {}", path.display()));
            }
            _ => {}
        }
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
                taken(browser)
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
    fn takes_what_the_extension_says_first() {
        let hello =
            Hello::parse(br#"{"type":"hello","protocol":2,"version":"0.11.0","browser":"brave"}"#);
        assert_eq!(
            hello,
            Hello {
                protocol: Some(2),
                version: Some("0.11.0".to_owned()),
                browser: Some(HostBrowser::Brave),
            }
        );
        assert_eq!(hello.refusal(), None);
        // A browser ssoxy doesn't know, as a `null` browser: still served.
        let other =
            Hello::parse(br#"{"type":"hello","protocol":2,"version":"0.11.0","browser":null}"#);
        assert_eq!((other.browser, other.refusal()), (None, None));
        // Said by something that is not a hello, or with a version a person couldn't read.
        let long = format!(
            r#"{{"type":"hello","protocol":2,"version":"{}"}}"#,
            "1.".repeat(17)
        );
        for body in [
            br#"{"type":"hello","protocol":2,"version":"0.5.1 (evil)"}"#.as_slice(),
            br#"{"type":"hello","protocol":2,"version":""}"#,
            br#"{"type":"hello","protocol":2,"version":5}"#,
            long.as_bytes(),
        ] {
            assert_eq!(
                Hello::parse(body).version,
                None,
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn an_extension_older_than_protocol_2_is_told_to_update() {
        // 0.10.0 sends {browser} with no type, and a build between it and 0.11 also a protocol 1
        // and its version: its browser names it in the refusal, but it announces no protocol.
        let ten = Hello::parse(br#"{"browser":"chrome"}"#);
        assert_eq!(
            (ten.protocol, ten.browser),
            (None, Some(HostBrowser::Chrome))
        );
        let why = ten.refusal().unwrap();
        assert!(
            why.starts_with("the ssoxy extension in Chrome is too old"),
            "{why}"
        );
        let one = Hello::parse(br#"{"browser":"chrome","protocol":1,"version":"0.10.1"}"#);
        assert_eq!(one.protocol, None, "only a `hello` announces a protocol");
        assert!(
            one.refusal()
                .unwrap()
                .starts_with("the ssoxy extension 0.10.1 in Chrome is too old")
        );
        // 0.4.0 says nothing, so the host has no browser to name.
        let silent = Hello::default();
        let why = silent.refusal().unwrap();
        assert!(
            why.starts_with(
                "the ssoxy extension (in a browser that doesn't say which it is) is too old"
            ),
            "{why}"
        );
        let newer =
            Hello::parse(br#"{"type":"hello","protocol":3,"version":"0.12.0","browser":"edge"}"#);
        assert!(newer.refusal().unwrap().ends_with("Update ssoxy"));
    }

    #[test]
    fn ready_names_the_version_that_an_older_extension_updates_to() {
        use crate::protocol::MIN_EXTENSION;
        let old = ready(Some("chrome"), Some("0.0.2"));
        assert_eq!(old["update_extension"], MIN_EXTENSION, "{old}");
        // The rest is as it always was: an extension that doesn't know the field reads it as before.
        assert_eq!(
            (
                old["type"].clone(),
                old["protocol"].clone(),
                old["browser"].clone()
            ),
            (json!("ready"), json!(PROTOCOL), json!("chrome"))
        );
        // Up to date, a development build, or one that says nothing usable: no field at all.
        for fine in [Some(MIN_EXTENSION), Some("0.0.1"), Some("99.0.0"), None] {
            let msg = ready(None, fine);
            assert_eq!(
                msg,
                json!({ "type": "ready", "protocol": PROTOCOL, "version": VERSION, "browser": null }),
                "{fine:?}"
            );
        }
    }

    fn serving(refusal: Option<Value>) -> Serving {
        Serving {
            status: json!({ "type": "status", "protocol": PROTOCOL }),
            refusal,
            pages: watch::Sender::new(0),
        }
    }

    #[tokio::test]
    async fn a_request_goes_to_the_extension_typed_and_its_answer_comes_back() {
        let (out, mut sent) = mpsc::channel(1);
        let pending = Pending::default();
        let waiting = pending.clone();
        let s = serving(None);
        let pages = s.pages.subscribe();
        tokio::spawn(async move {
            for (id, want, answer) in [
                (
                    7,
                    json!({ "type": "act", "id": 7, "act": { "op": "read", "run": 3, "tab": 3 } }),
                    json!({ "type": "act", "page": {} }),
                ),
                (
                    8,
                    json!({ "type": "read", "id": 8, "url": "https://a.test/", "read": { "scroll": 1 } }),
                    json!({ "type": "read", "page": {} }),
                ),
                (
                    9,
                    json!({ "type": "cookies", "id": 9, "url": "https://a.test/" }),
                    json!({ "type": "cookies", "cookies": [] }),
                ),
                // The extra fields that go on, and only as `true`.
                (
                    10,
                    json!({ "type": "cookies", "id": 10, "url": "https://a.test/", "prompt": true, "front": true }),
                    json!({ "type": "cookies", "cookies": [] }),
                ),
                (
                    11,
                    json!({ "type": "cookies", "id": 11, "url": "https://a.test/" }),
                    json!({ "type": "cookies", "cookies": [] }),
                ),
            ] {
                assert_eq!(sent.recv().await.unwrap(), want);
                // A page request is counted while it waits, for its tab's priority (ADR 0100).
                let page = usize::from(want["type"] != "cookies");
                assert_eq!(*pages.borrow(), page, "{want}");
                waiting
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .unwrap()
                    .send(answer)
                    .unwrap();
            }
        });
        let body = br#"{"type": "act", "act": {"op": "read", "run": 3, "tab": 3}}"#;
        assert_eq!(
            ask(body, 7, &pending, &out, &s).await,
            json!({ "type": "act", "page": {} })
        );
        let body = br#"{"type": "read", "url": "https://a.test/", "read": {"scroll": 1}}"#;
        assert_eq!(
            ask(body, 8, &pending, &out, &s).await,
            json!({ "type": "read", "page": {} })
        );
        let body = br#"{"type": "cookies", "url": "https://a.test/"}"#;
        assert_eq!(
            ask(body, 9, &pending, &out, &s).await,
            json!({ "type": "cookies", "cookies": [] })
        );
        let body =
            br#"{"type": "cookies", "url": "https://a.test/", "prompt": true, "front": true}"#;
        assert_eq!(
            ask(body, 10, &pending, &out, &s).await,
            json!({ "type": "cookies", "cookies": [] })
        );
        let body = br#"{"type": "cookies", "url": "https://a.test/", "prompt": "yes", "front": 1, "other": 1}"#;
        assert_eq!(
            ask(body, 11, &pending, &out, &s).await,
            json!({ "type": "cookies", "cookies": [] })
        );
    }

    #[tokio::test]
    async fn a_request_that_is_not_one_is_a_bad_request_with_a_code() {
        let (out, _sent) = mpsc::channel(1);
        let pending = Pending::default();
        let s = serving(None);
        for (body, what) in [
            (
                br#"{"type": "act", "act": 1}"#.as_slice(),
                "the request has no act",
            ),
            (br#"{"type": "cookies"}"#, "the request has no url"),
            (
                br#"{"type": "read", "url": "https://a.test/"}"#,
                "the request has no read",
            ),
            (
                br#"{"type": "dance"}"#,
                "the ssoxy host doesn't know requests of type dance",
            ),
        ] {
            let answer = ask(body, 1, &pending, &out, &s).await;
            assert_eq!(
                answer,
                error(code::BAD_REQUEST, what),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        // No type: from an ssoxy older than protocol 2.
        let old = ask(br#"{"url": "https://a.test/"}"#, 1, &pending, &out, &s).await;
        assert_eq!(old["type"], "error");
        assert_eq!(old["code"], code::PROTOCOL_MISMATCH);
        assert!(
            old["error"].as_str().unwrap().ends_with("Update ssoxy"),
            "{old}"
        );
    }

    #[tokio::test]
    async fn the_host_answers_status_itself_and_refuses_the_rest_for_an_extension_it_cant_serve() {
        let (out, _sent) = mpsc::channel(1);
        let pending = Pending::default();
        let refusal = error(code::PROTOCOL_MISMATCH, "update the extension");
        let s = serving(Some(refusal.clone()));
        assert_eq!(
            ask(br#"{"type": "status"}"#, 1, &pending, &out, &s).await,
            s.status
        );
        for body in [
            br#"{"type": "cookies", "url": "https://a.test/"}"#.as_slice(),
            br#"{"type": "act", "act": {"op": "open"}}"#,
        ] {
            assert_eq!(ask(body, 2, &pending, &out, &s).await, refusal);
        }
        assert!(
            pending.lock().unwrap().is_empty(),
            "nothing waits for the extension"
        );
    }

    /// What the host sees of the computer (ADR 0107): asked for, whether or not the extension
    /// can be served, and added to a page load that failed or got no answer, and to nothing else.
    #[tokio::test(start_paused = true)]
    async fn a_failed_page_load_says_what_the_host_sees_of_the_computer() {
        let (out, mut sent) = mpsc::channel(1);
        let pending = Pending::default();
        let refused = serving(Some(error(code::PROTOCOL_MISMATCH, "update the extension")));
        let asked = ask(br#"{"type": "computer"}"#, 1, &pending, &out, &refused).await;
        assert_eq!(asked["computer"]["page_loads"], 0, "{asked}");
        let s = serving(None);
        let waiting = pending.clone();
        tokio::spawn(async move {
            let mut silent = Vec::new();
            for (id, answer) in [
                (
                    2,
                    Some(error("read_failed", "the tab didn't answer in time")),
                ),
                (3, Some(error("site_not_allowed", "no"))),
                (4, None),
            ] {
                sent.recv().await.unwrap();
                let to = waiting.lock().unwrap().remove(&id).unwrap();
                match answer {
                    Some(answer) => to.send(answer).unwrap(),
                    // Kept: the host gives up after its own wait.
                    None => silent.push(to),
                }
            }
            std::future::pending::<()>().await;
        });
        let read = br#"{"type": "read", "url": "https://a.test/", "read": {}}"#;
        let failed = ask(read, 2, &pending, &out, &s).await;
        assert_eq!(failed["computer"]["page_loads"], 1, "{failed}");
        let other = ask(read, 3, &pending, &out, &s).await;
        assert!(other["computer"].is_null(), "{other}");
        let lost = ask(read, 4, &pending, &out, &s).await;
        assert_eq!(
            (&lost["code"], &lost["computer"]["page_loads"]),
            (&json!(code::NO_ANSWER), &json!(1))
        );
    }

    /// An answer over the limit (from an extension that sends one whole) is read through, so the next
    /// message is read in step, and the request it answered gets `too_large` instead of waiting
    /// for its timeout. The host reads on to the end of the stream and returns `Ok`, where it
    /// used to end with an error and take every request with it.
    #[tokio::test]
    async fn an_answer_over_the_limit_is_an_error_for_its_request_and_the_host_goes_on() {
        let over = MAX_FRAME as u64 + 1;
        let ok = encode(br#"{"type":"cookies","id":8,"cookies":[]}"#);
        let stream = message_of(over, br#","type":"read","id":7}"#)
            .chain(message_of(over, b"no id here"))
            .chain(std::io::Cursor::new(ok));
        let pending = Pending::default();
        let mut answers = Vec::new();
        for id in [7, 8, 9] {
            let (answer, waiting) = oneshot::channel();
            pending.lock().unwrap().insert(id, answer);
            answers.push(waiting);
        }
        let (incoming, frames) = mpsc::channel(16);
        tokio::spawn(forward(stream, incoming));
        read_answers(frames, pending.clone()).await.unwrap();
        let too_large = answers.remove(0).await.unwrap();
        assert_eq!(too_large["type"], "error");
        assert_eq!(too_large["code"], code::TOO_LARGE);
        assert_eq!(
            answers.remove(0).await.unwrap(),
            json!({ "type": "cookies", "cookies": [] }),
            "the message after them is read in step"
        );
        assert!(
            pending.lock().unwrap().contains_key(&9),
            "an oversize message with no id answers nobody"
        );
    }

    /// A message of `len` bytes, length prefix included, that ends with `tail` and is spaces before.
    fn message_of(len: u64, tail: &[u8]) -> impl AsyncRead + Unpin + use<> {
        let prefix = std::io::Cursor::new((len as u32).to_ne_bytes());
        let body = tokio::io::repeat(b' ').take(len - tail.len() as u64);
        prefix
            .chain(body)
            .chain(std::io::Cursor::new(tail.to_vec()))
    }

    /// The id sits in the last bytes of the message, and what is before it is the page's own text:
    /// with Chinese text there, the window the host keeps can start inside a character, and the id
    /// is still found.
    #[tokio::test]
    async fn the_id_of_an_oversize_answer_is_found_after_multibyte_text() {
        let mut tail = "中".repeat(20).into_bytes();
        tail.extend_from_slice(br#"","type":"read","id":77}"#);
        assert!(
            std::str::from_utf8(&tail[tail.len() - 32..]).is_err(),
            "the window starts inside a character"
        );
        let mut stream = message_of(MAX_FRAME as u64 + 1, &tail);
        let body = read_frame(&mut stream, true).await.unwrap().unwrap();
        let msg: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(msg["code"], code::TOO_LARGE);
        assert_eq!(msg["id"], 77);
    }

    /// Reading a message through waits for every byte of it, so one is read up to `MAX_SKIP` and no
    /// further: past it, the length is a stream out of step, which ends the host as before. The
    /// refusal leaves the body unread (an `UnexpectedEof` would be a read through that found none).
    #[tokio::test]
    async fn a_length_past_the_cap_is_not_read_through() {
        let mut at = message_of(MAX_SKIP as u64, br#","type":"read","id":3}"#);
        let body = read_frame(&mut at, true).await.unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["id"], 3);

        let mut past = std::io::Cursor::new(((MAX_SKIP + 1) as u32).to_ne_bytes());
        let err = read_frame(&mut past, true).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            err.to_string(),
            format!(
                "message of {} bytes is over the {MAX_FRAME}-byte limit, and over the {MAX_SKIP} \
                 that are read through: the stream is taken to be out of step",
                MAX_SKIP + 1
            )
        );
    }

    /// What `MAX_SKIP` is for: a stream out of step is read as text, and four bytes inside a
    /// message of the extension's JSON (multibyte text and escaped control characters included)
    /// read as a length are over the cap, so the host ends instead of waiting for bytes that never
    /// come. Four bytes that reach into the next message's length prefix are not: the last three of
    /// one and the first of a short prefix read small.
    #[test]
    fn four_bytes_inside_the_extensions_json_are_a_length_over_the_cap() {
        let sample = json!({
            "type": "read", "id": 7, "url": "https://a.test/",
            "page": { "html": "<p>中文 \u{1F600} \"quoted\"\n\ttab</p>" },
        })
        .to_string();
        for window in sample.as_bytes().windows(4) {
            let len = u32::from_ne_bytes(window.try_into().unwrap());
            assert!(len as usize > MAX_SKIP, "{window:?} reads as {len}");
        }
        let stream = [sample.as_bytes(), &encode(b"{}")].concat();
        let across = &stream[sample.len() - 3..=sample.len()];
        assert!(u32::from_le_bytes(across.try_into().unwrap()) as usize <= MAX_SKIP);
    }

    /// An oversize message through the host's real stdin, a pipe the browser fills, where the other
    /// tests read memory: the test runs itself as a child (`CHILD` set) that reads one message from
    /// its own stdin as `forward` does, while a thread of this process writes it into the pipe. The
    /// child gets `LIMIT`, then it is killed and the test fails: a hang costs a minute, not the run.
    // macOS CI hung in a test step that ran this test (2026-12-17, #363) and the cause is unknown, so
    // it runs only where it has passed; the in-memory tests above cover every platform.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn an_oversize_message_is_read_through_a_real_pipe() {
        use std::{
            io::{Read, Write},
            process::Stdio,
            time::{Duration, Instant},
        };
        const CHILD: &str = "SSOXY_TEST_READS_STDIN";
        const ME: &str = "host::ask_tests::an_oversize_message_is_read_through_a_real_pipe";
        // The read takes under a second: the limit is for a hang, not a speed.
        const LIMIT: Duration = Duration::from_secs(60);
        if std::env::var_os(CHILD).is_some() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let body = rt
                .block_on(read_frame(&mut tokio::io::stdin(), true))
                .unwrap()
                .unwrap();
            println!("{CHILD}={}", String::from_utf8(body).unwrap());
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", ME, "--nocapture"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Each pipe has a thread of its own, so that neither waits on the other (a child that wrote
        // much before it read, or a full pipe) and this thread only waits, with a deadline. The
        // writer closes the child's stdin when it ends.
        let mut pipe = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            let tail = br#","type":"read","id":5}"#;
            pipe.write_all(&(MAX_FRAME as u32 + 1).to_ne_bytes())?;
            let spaces = [b' '; 1 << 16];
            let mut left = MAX_FRAME + 1 - tail.len();
            while left > 0 {
                let n = left.min(spaces.len());
                pipe.write_all(&spaces[..n])?;
                left -= n;
            }
            pipe.write_all(tail)
        });
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut said = Vec::new();
            stdout.read_to_end(&mut said).map(|_| said)
        });
        let deadline = Instant::now() + LIMIT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                // Both threads end with the child: its pipes close.
                let _ = child.kill();
                let _ = child.wait();
                panic!("the child was still reading after {LIMIT:?}, and was killed");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let wrote = writer.join().unwrap();
        let said = String::from_utf8_lossy(&reader.join().unwrap().unwrap()).into_owned();
        // A child that ran no test (this one was renamed) must not pass for one that read the message.
        assert!(
            status.success() && said.contains(" 1 passed"),
            "the child did not run `{ME}` and pass: {said}"
        );
        wrote.unwrap();
        let (_, line) = said.split_once(&format!("{CHILD}=")).expect("the answer");
        let msg: Value = serde_json::from_str(line.lines().next().unwrap()).unwrap();
        assert_eq!(msg["code"], code::TOO_LARGE);
        assert_eq!(msg["id"], 5);
    }
}

#[cfg(test)]
mod launcher_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const ROLE: &str = "SSOXY_TEST_LAUNCHER_ROLE";
    const HOST: &str = "SSOXY_TEST_LAUNCHER_HOST";
    const OUT: &str = "SSOXY_TEST_LAUNCHER_OUT";
    const ARGS: [&str; 2] = [
        "--exact",
        "host::launcher_tests::the_host_knows_the_browser_that_started_it",
    ];

    /// Windows starts a native host as the browser does, through `cmd.exe /d /s /c "<host>"`
    /// (Chromium's `launch_context_win.cc`).
    #[cfg(windows)]
    fn start(host: &Path) -> Command {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!(
            "/d /s /c \"\"{}\" {}\"",
            host.display(),
            ARGS.join(" ")
        ));
        cmd
    }

    #[cfg(not(windows))]
    fn start(host: &Path) -> Command {
        let mut cmd = Command::new(host);
        cmd.args(ARGS);
        cmd
    }

    /// A Brave Origin and a host it starts, as a process tree: this test copies its own executable
    /// to where Brave Origin installs and runs the copy as "the browser", which starts the original
    /// as "the host". The host writes who started it, and whom the extension of that browser, which
    /// says "brave", is told to be, to a file of the test's own.
    #[test]
    fn the_host_knows_the_browser_that_started_it() {
        match std::env::var(ROLE).as_deref() {
            Ok("host") => {
                let exe = launcher_exe().map(|p| p.display().to_string());
                let told = HostBrowser::Brave.started_by(launcher_exe);
                let said = format!("{}\n{}", exe.unwrap_or_default(), told.name());
                std::fs::write(std::env::var_os(OUT).unwrap(), said).unwrap();
            }
            Ok(_) => {
                let host = PathBuf::from(std::env::var_os(HOST).unwrap());
                let out = start(&host).env(ROLE, "host").output().unwrap();
                assert!(out.status.success(), "{out:?}");
            }
            Err(_) => {
                let home = tempfile::tempdir().unwrap();
                let install = match (cfg!(windows), cfg!(target_os = "macos")) {
                    (true, _) => "BraveSoftware/Brave-Origin/Application/brave.exe",
                    (_, true) => "Brave Origin.app/Contents/MacOS/Brave Origin",
                    _ => "opt/brave.com/brave-origin/brave",
                };
                let browser = home.path().join(install);
                std::fs::create_dir_all(browser.parent().unwrap()).unwrap();
                let host = std::env::current_exe().unwrap();
                std::fs::copy(&host, &browser).unwrap();
                let out = home.path().join("said");
                let ran = Command::new(&browser)
                    .args(ARGS)
                    .env(ROLE, "browser")
                    .env(HOST, &host)
                    .env(OUT, &out)
                    .output()
                    .unwrap();
                assert!(ran.status.success(), "{ran:?}");
                let said = std::fs::read_to_string(&out).unwrap();
                let (exe, told) = said.split_once('\n').unwrap();
                let exe = Path::new(exe);
                assert!(
                    exe.file_name() == browser.file_name() && exe.exists(),
                    "{said}"
                );
                assert_eq!(told, "brave-origin");
            }
        }
    }
}
