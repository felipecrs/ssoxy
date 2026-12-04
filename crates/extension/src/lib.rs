//! ssoxy, extension method: cookies from the running browser, through the ssoxy browser extension
//! (`extension/`). See docs/adr/0002-browser-extension.md.
//!
//! The browser starts `ssoxy-extension chrome-extension://<id>/` as the extension's native
//! messaging host ([`host`]). The host listens on a local endpoint only the current user can open:
//! a Unix socket in a 0700 directory, or a named pipe whose ACL names only that user. `ssoxy run`
//! connects there with the target URL; the host asks the extension, and relays the extension's
//! `chrome.cookies.getAll` answer back. One request per connection.
//!
//! Both hops use the native messaging framing: a 32-bit length in native byte order, then that
//! many bytes of UTF-8 JSON. The cookies are replayed through core's
//! [`ssoxy_core::upstream::CookieReplayUpstream`] via [`ExtensionSource`]. Cookie values pass
//! through memory only; nothing here logs them.
pub mod host;
mod install;
mod policy;
#[doc(hidden)]
pub mod store;
#[cfg(windows)]
mod win;

pub use install::{HostArgs, HostBrowser, InstallArgs, actions_manifest, install, uninstall};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use ssoxy_core::cookie::{Cookie, CookieSource, Found, NoCookies, NotReady, select_cookies};
use std::io::{self, Read, Write};
use url::Url;

/// The native messaging host name the extension connects to.
pub const HOST_NAME: &str = "io.github.felipecrs.ssoxy";
/// The ID of the extension loaded unpacked, derived from the `key` in `extension/manifest.json`.
pub const EXTENSION_ID: &str = "mgdfnbnppokoknjioeopghebffgomfjk";
/// The extension's ID in the Chrome Web Store, which Chrome, Brave and Chromium add it from. The
/// host accepts it before the listing is public, so the store's reviewers can test the extension
/// against a release.
pub const CHROME_WEB_STORE_ID: &str = "bmebbacmkblggiimciojidobpipgoedi";
/// The extension's ID in Edge Add-ons (its CRX ID), which Edge adds it from.
pub const EDGE_ADD_ONS_ID: &str = "jiblljakhldaophnamgbdkkalifdfgnj";
/// Whether `install` has the browser add the extension from its store, rather than writing it for
/// the user to load unpacked.
// TODO: turn on once both stores list the extension publicly:
// https://github.com/felipecrs/ssoxy/blob/master/docs/web-store.md#extension-ids
pub const INSTALL_FROM_STORE: bool = false;
/// "ssoxy actions", the extension with the `debugger` permission: derived from its own key
/// (`install::actions_manifest`).
pub const ACTIONS_EXTENSION_ID: &str = "baneiplmhonhoeajeailgiljfpmmemcd";
/// Largest message accepted in either direction (what Chrome allows towards a host).
const MAX_FRAME: usize = 64 * 1024 * 1024;

/// The extension method as a [`CookieSource`]: ask the running browser's ssoxy extension.
pub struct ExtensionSource;

impl CookieSource for ExtensionSource {
    fn load(&self, target: &Url) -> Result<Found> {
        load_for(target)
    }

    /// The running browser's extension answers with `chrome.cookies.getAll`, which shows nothing.
    fn reads_silently(&self) -> bool {
        true
    }
}

/// Frames `msg` as one native messaging message.
pub fn encode(msg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + msg.len());
    out.extend_from_slice(&(msg.len() as u32).to_ne_bytes());
    out.extend_from_slice(msg);
    out
}

/// The body length a 4-byte prefix announces, refusing anything over [`MAX_FRAME`].
pub fn frame_len(prefix: [u8; 4]) -> io::Result<usize> {
    let len = u32::from_ne_bytes(prefix) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message of {len} bytes is over the {MAX_FRAME}-byte limit"),
        ));
    }
    Ok(len)
}

/// Reads one message. `None` when the stream ends before a new message starts.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut prefix = [0; 4];
    match r.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut body = vec![0; frame_len(prefix)?];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

/// The extension's answer, relayed by the host. The host's own errors use the same shape.
#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    cookies: Vec<ExtCookie>,
    error: Option<String>,
}

/// A `chrome.cookies.Cookie`, with the fields ssoxy uses. No `Debug`: it holds the value.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtCookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    expiration_date: Option<f64>,
    partition_key: Option<PartitionKey>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartitionKey {
    top_level_site: Option<String>,
    #[serde(default)]
    has_cross_site_ancestor: bool,
}

/// Asks the extension for the cookies it would send to `target`, then applies the same RFC 6265
/// selection as the cookie-database path. Blocking; call from `spawn_blocking`.
pub fn load_for(target: &Url) -> Result<Found> {
    let host = target.host_str().context("target URL has no host")?;
    let reply = ask(target)?;
    if let Some(e) = reply.error {
        match policy_blocks(host) {
            Some(Blocked {
                everywhere: true,
                why,
            }) => bail!("{why}."),
            Some(Blocked { why, .. }) => {
                bail!("the ssoxy browser extension could not read the cookies: {e}. {why}.")
            }
            None => bail!("the ssoxy browser extension could not read the cookies: {e}"),
        }
    }
    let mapped = reply
        .cookies
        .into_iter()
        .filter_map(|c| map(host, c))
        .collect();
    let selected = select_cookies(target, mapped);
    if selected.is_empty() {
        let also = match policy_blocks(host) {
            Some(Blocked {
                everywhere: true,
                why,
            }) => bail!("{why}."),
            Some(Blocked { why, .. }) => format!(" {why}."),
            None => String::new(),
        };
        return Err(NoCookies(format!(
            "the browser has no cookies for {host}. Log in to {target} in the browser that runs \
             the ssoxy extension, then try again. If the site keeps its session cookie on a \
             parent domain, allow that domain in the extension too.{also}"
        ))
        .into());
    }
    Ok(Found {
        profile: "the ssoxy browser extension".to_owned(),
        cookies: selected,
    })
}

/// How long to wait for the host's answer before giving up, so a wedged host never hangs ssoxy
/// forever. The Unix socket enforces it with a read timeout; the Windows named-pipe client has no
/// read timeout, so [`read_answer`] bounds the read itself.
const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

fn ask(target: &Url) -> Result<Reply> {
    let mut conn = connect().map_err(not_connected)?;
    let request = serde_json::json!({ "url": target.as_str() }).to_string();
    conn.write_all(&encode(request.as_bytes()))
        .context("sending the request to the ssoxy native host")?;
    let body = read_answer(conn)?;
    serde_json::from_slice(&body).context("the ssoxy native host sent a malformed answer")
}

/// Whether the host of a running browser with the extension is listening. Asks it nothing.
pub fn reachable() -> Result<()> {
    connect().map(drop).map_err(not_connected)
}

/// Asks the extension to load `target` in a background tab of the user's browser, wait and read
/// it as `read` says (`{ready, scroll, state, linked, stop}`, see ssoxy-webtools), and close the
/// tab, or keep it with `keep` (the page then has its `tab`). With `tab` and `op` (`front`, `read`
/// or `close`), acts on a tab it keeps instead. The page as `{url, title, html, status, type,
/// state, linked}`. Only for a site the user allowed in the extension. Blocking; call from
/// `spawn_blocking`.
pub fn read_page(target: &Url, read: &serde_json::Value) -> Result<serde_json::Value> {
    let mut conn = connect().map_err(not_connected)?;
    let request = serde_json::json!({ "url": target.as_str(), "read": read }).to_string();
    conn.write_all(&encode(request.as_bytes()))
        .context("sending the request to the ssoxy native host")?;
    let mut reply: serde_json::Value = serde_json::from_slice(&read_answer(conn)?)
        .context("the ssoxy native host sent a malformed answer")?;
    if let Some(e) = reply.get("error").and_then(|e| e.as_str()) {
        bail!("the ssoxy browser extension could not read the page: {e}");
    }
    match reply.get_mut("page").map(serde_json::Value::take) {
        Some(page) if page.is_object() => Ok(page),
        _ => bail!("the ssoxy browser extension sent no page"),
    }
}

/// DevTools messages to the browser, as JSON text.
pub type DevtoolsOut = tokio::sync::mpsc::UnboundedSender<String>;
/// Replies and events from the browser, then `Err` with why the extension ended the connection.
pub type DevtoolsIn = tokio::sync::mpsc::UnboundedReceiver<Result<String, String>>;

/// How long the extension has to say whether it can drive the browser.
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Opens a DevTools connection to the user's browser through "ssoxy actions", the extension with
/// the `debugger` permission (docs/adr/0020-extension-debugger.md). It drives only tabs it opens
/// for the connection, on sites the user allowed. Fails when no host listens, or with the
/// extension's reason when it can't drive the browser. The connection ends when `DevtoolsOut` is
/// dropped.
pub async fn devtools() -> Result<(DevtoolsOut, DevtoolsIn)> {
    use tokio::io::AsyncWriteExt;
    let conn = connect_async().await.map_err(not_connected)?;
    let (mut r, mut w) = tokio::io::split(conn);
    w.write_all(&encode(br#"{"cdp":"open"}"#))
        .await
        .context("sending the request to the ssoxy native host")?;
    let first = tokio::time::timeout(OPEN_TIMEOUT, host::read_frame(&mut r))
        .await
        .context("the ssoxy native host did not answer in time")?
        .context("reading the answer of the ssoxy native host")?
        .context("the ssoxy native host closed the connection without answering")?;
    let first: serde_json::Value =
        serde_json::from_slice(&first).context("the ssoxy native host sent a malformed answer")?;
    if let Some(why) = first["closed"].as_str() {
        bail!("{why}");
    }
    if first["opened"] != true {
        bail!("the ssoxy native host sent a malformed answer");
    }
    let (out, mut queue) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (tx, incoming) = tokio::sync::mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        while let Ok(Some(body)) = host::read_frame(&mut r).await {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
                continue;
            };
            let m = match v["closed"].as_str() {
                Some(why) => Err(why.to_owned()),
                None => Ok(String::from_utf8_lossy(&body).into_owned()),
            };
            let end = m.is_err();
            if tx.send(m).is_err() || end {
                return;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(m) = queue.recv().await {
            if w.write_all(&encode(m.as_bytes())).await.is_err() {
                break;
            }
        }
        // Dropping both halves closes the connection, and the host ends it in the browser.
        reader.abort();
    });
    Ok((out, incoming))
}

#[cfg(unix)]
async fn connect_async() -> io::Result<tokio::net::UnixStream> {
    let conn = connect()?;
    conn.set_read_timeout(None)?;
    conn.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(conn)
}

/// The pipe opened for overlapped I/O: a synchronous handle serializes a read and a write, and
/// a stream reads and writes at once.
#[cfg(windows)]
async fn connect_async() -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let name = endpoint()?;
    let mut tries = 0;
    let pipe = loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
            // ERROR_PIPE_BUSY: the host is between two pipe instances.
            Err(e) if e.raw_os_error() == Some(231) && tries < 20 => tries += 1,
            r => break r?,
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    win::check_owner(&pipe)?;
    Ok(pipe)
}

#[cfg(unix)]
fn read_answer(mut conn: std::os::unix::net::UnixStream) -> Result<Vec<u8>> {
    read_frame(&mut conn)
        .context("reading the answer of the ssoxy native host")?
        .context("the ssoxy native host closed the connection without answering")
}

#[cfg(windows)]
fn read_answer(conn: std::fs::File) -> Result<Vec<u8>> {
    // A std File on a named pipe has no read timeout, so read on a worker thread and give up after
    // the same window the Unix socket uses, rather than hanging forever on a host that never
    // answers or closes. Then cancel the worker's read, so a long-lived caller (the
    // ssoxy-webtools MCP server) doesn't collect blocked threads.
    use std::os::windows::io::AsRawHandle;
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut conn = conn;
        let _ = tx.send(read_frame(&mut conn));
    });
    let got = rx.recv_timeout(ANSWER_TIMEOUT);
    if got.is_err() {
        // The worker may not be in its read yet when first cancelled: try a few times.
        for _ in 0..20 {
            // SAFETY: the handle is the worker's, alive until it is joined below.
            unsafe {
                windows_sys::Win32::System::IO::CancelSynchronousIo(worker.as_raw_handle());
            }
            if rx
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_ok()
            {
                let _ = worker.join();
                break;
            }
        }
    }
    match got {
        Ok(Ok(Some(body))) => Ok(body),
        Ok(Ok(None)) => {
            anyhow::bail!("the ssoxy native host closed the connection without answering")
        }
        Ok(Err(e)) => {
            Err(anyhow::Error::new(e)).context("reading the answer of the ssoxy native host")
        }
        Err(_) => anyhow::bail!(
            "the ssoxy native host did not answer within {}s",
            ANSWER_TIMEOUT.as_secs()
        ),
    }
}

/// A policy that keeps the extension away from a site.
#[derive(Debug, PartialEq)]
struct Blocked {
    /// In every browser the host is registered for, so it is surely why the cookies didn't come.
    everywhere: bool,
    /// Which policy, said as a sentence without its final period.
    why: String,
}

/// The policy of a registered browser that keeps the extension from `host`'s cookies. The
/// extension's answer cannot tell that apart from a site the user has not allowed, or one without
/// cookies, nor say which browser it came from.
fn policy_blocks(host: &str) -> Option<Blocked> {
    let mut browsers: Vec<_> = install::registered().iter().map(|r| r.browser).collect();
    browsers.dedup();
    let rules: Vec<_> = browsers
        .iter()
        .map(|b| {
            let p = ssoxy_core::policy::Policies::read(b.kind());
            let id = b.store_copy().map_or(EXTENSION_ID, store::Store::id);
            (b.kind().name(), policy::blocked_host(&p, host, id))
        })
        .collect();
    blocked(host, &rules)
}

/// [`policy_blocks`] from each registered browser's name and the rule that blocks `host` there,
/// with its fix.
fn blocked(host: &str, rules: &[(&str, Option<String>)]) -> Option<Blocked> {
    let blocking: Vec<_> = rules
        .iter()
        .filter_map(|(name, why)| Some((name, why.as_ref()?)))
        .collect();
    let (name, why) = blocking.first()?;
    let everywhere = blocking.len() == rules.len();
    let lead = if everywhere {
        "your organization".to_owned()
    } else {
        format!("If the ssoxy extension runs in {name}, your organization")
    };
    Some(Blocked {
        everywhere,
        why: format!(
            "{lead} keeps browser extensions away from {host}: {name}'s {why}. See {}",
            policy::DOC
        ),
    })
}

/// Why nothing is listening, as precisely as ssoxy can tell from outside the browser.
fn not_connected(e: io::Error) -> anyhow::Error {
    use clap::ValueEnum;
    let registered = install::registered();
    if registered.is_empty() {
        let browsers: Vec<_> = install::HostBrowser::value_variants()
            .iter()
            .map(|b| b.name())
            .collect();
        return anyhow::anyhow!(
            "the ssoxy native messaging host is not installed. Run `ssoxy-extension install \
             --browser <{}>` once, add the extension to the browser as it says, then try again \
             ({e})",
            browsers.join("|")
        );
    }
    let gone: Vec<_> = registered
        .iter()
        .filter_map(|r| {
            let host = r.host.as_ref().filter(|h| !h.exists())?;
            let system = if r.system { " --system" } else { "" };
            Some(format!(
                "the ssoxy native messaging host registered for {} starts {}, which no longer \
                 exists (it moved, or an upgrade removed that version). Run `ssoxy-extension \
                 install --browser {0}{system}` to register this one; the extension reconnects \
                 within a minute",
                r.browser.name(),
                host.display()
            ))
        })
        .collect();
    // With every registration broken, that is the cause. Otherwise the browser may just be closed.
    if gone.len() == registered.len() {
        return anyhow::anyhow!("{}", gone.join(". "));
    }
    let at = endpoint().map_or_else(|_| String::new(), |p| format!(" at {}", p.display()));
    let unreachable = format!("could not reach the ssoxy browser extension{at} ({e})");
    let mut browsers: Vec<_> = registered.iter().map(|r| r.browser).collect();
    browsers.dedup();
    let read: Vec<_> = browsers
        .iter()
        .map(|&b| {
            (
                b,
                ssoxy_core::policy::Policies::read(b.kind()),
                b.store_copy(),
            )
        })
        .collect();
    let problems: Vec<_> = read
        .iter()
        .map(|(b, p, copy)| b.policy_problems(p, *copy, false))
        .collect();
    let blocked = match policy_verdict(&unreachable, &problems) {
        Ok(blocked) => blocked,
        Err(cause) => return anyhow::anyhow!("{cause}"),
    };
    let stale = registered.iter().filter_map(|r| {
        let (.., copy) = read.iter().find(|(b, ..)| *b == r.browser)?;
        r.rejects(copy.map_or(EXTENSION_ID, store::Store::id))
    });
    let gone = gone
        .iter()
        .cloned()
        .chain(stale)
        .map(|g| format!(". Also, {g}"));
    // Windows and macOS add a store copy turned off, with no icon until the user enables it. Only
    // `install` adds one that way, and only from the browser's own store.
    let off = read
        .iter()
        .filter(|_| !cfg!(target_os = "linux"))
        .find_map(|(b, _, copy)| Some((b, copy.filter(|c| *c == b.store())?)))
        .map(|(b, copy)| {
            format!(
                ". If {0} shows no ssoxy icon, the extension it added from {1} may still be off: \
                 open {0}'s menu and click \"New extension added (ssoxy)\"",
                b.kind().name(),
                copy.name()
            )
        });
    let cloud = read
        .iter()
        .any(|(b, p, _)| ssoxy_core::policy::cloud_enrolled(b.kind(), p))
        .then_some(
            ". Chrome is enrolled in Chrome Enterprise Core, whose policies ssoxy can't read: \
             chrome://policy lists them",
        );
    let unread = read.iter().filter_map(|(b, p, _)| b.unread_policies(p));
    NotReady(format!(
        "{unreachable}. Start the browser that has the ssoxy extension. If it is already running, \
         click the extension's icon: it reconnects and shows what went wrong{}{}{}{}{blocked}",
        off.unwrap_or_default(),
        gone.collect::<String>(),
        cloud.unwrap_or_default(),
        unread.map(|u| format!(". {u}")).collect::<String>(),
    ))
    .into()
}

/// What the policies of the browsers the host is registered for, one set of problems per browser,
/// say about an extension ssoxy couldn't reach. When they surely block it in every one, they are
/// the cause: `Err` with the whole message. Otherwise a browser that works may just not be
/// running: what to add to that message, if they may block it in some.
fn policy_verdict(unreachable: &str, problems: &[policy::Problems]) -> Result<String, String> {
    let list = problems
        .iter()
        .flat_map(|p| p.sure.iter().chain(&p.maybe))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n- ");
    if !problems.is_empty() && problems.iter().all(|p| !p.sure.is_empty()) {
        return Err(format!(
            "{unreachable}, and your organization's browser policies stop it from working:\n- \
             {list}\nSee {}.",
            policy::DOC
        ));
    }
    Ok(if list.is_empty() {
        String::new()
    } else {
        format!(
            ". Your organization's browser policies may stop it:\n- {list}\nSee {}",
            policy::DOC
        )
    })
}

/// Where the host listens: the first of [`endpoints`].
fn endpoint() -> io::Result<std::path::PathBuf> {
    Ok(endpoints()?.swap_remove(0))
}

/// Where the host may listen, best first: the host takes the first, and `run` tries each in turn.
/// `SSOXY_ENDPOINT` replaces them, so tests can run their own host.
fn endpoints() -> io::Result<Vec<std::path::PathBuf>> {
    if let Some(p) = std::env::var_os("SSOXY_ENDPOINT") {
        return Ok(vec![p.into()]);
    }
    #[cfg(unix)]
    {
        // Not XDG_RUNTIME_DIR or XDG_CACHE_HOME: the browser that starts the host and the program
        // that runs ssoxy can have different environments (a cron job, an IDE's server, `env -i`),
        // and both must pick the same path. logind makes /run/user/<uid> for each logged-in user,
        // which is where XDG_RUNTIME_DIR points. macOS and systems without logind use the cache
        // directory under HOME, which login, cron and systemd all set from the user database (and
        // which `dirs` reads from there when it is unset). A host started before /run/user/<uid>
        // existed listens there too, so `run` tries it second.
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        #[cfg(target_os = "macos")]
        let cache = dirs::home_dir().map(|h| h.join("Library/Caches"));
        #[cfg(not(target_os = "macos"))]
        let cache = dirs::home_dir().map(|h| h.join(".cache"));
        let run = std::path::PathBuf::from(format!("/run/user/{uid}"));
        // A snap's browser starts the host inside the snap, which may only write to the snap's own
        // runtime directory, /run/user/<uid>/snap.<instance name>
        // (https://snapcraft.io/docs/explanation/how-snaps-work/parallel-installs/).
        let snap = std::env::var_os("SNAP_INSTANCE_NAME")
            .map(|name| run.join(format!("snap.{}", name.to_string_lossy())));
        let bases: Vec<_> = snap
            .into_iter()
            .chain(socket_dirs(run, uid, cache))
            .collect();
        if bases.is_empty() {
            return Err(io::Error::other(
                "no runtime or home directory for this user",
            ));
        }
        Ok(bases
            .into_iter()
            .map(|d| d.join("ssoxy-extension").join("host.sock"))
            .collect())
    }
    #[cfg(windows)]
    {
        // Pipe names are global to the machine; the SID keeps each user's apart.
        Ok(vec![
            format!(
                r"\\.\pipe\ssoxy-extension-{}",
                win::UserSid::current()?.string()?
            )
            .into(),
        ])
    }
}

/// The directories the host's socket may go in, best first: `run` when `uid` owns it, as the XDG
/// spec requires of a runtime directory (older WSL versions mounted one owned by UID 1000 at
/// /run/user/<uid> for every user, https://github.com/microsoft/WSL/issues/9025), then `cache`.
#[cfg(unix)]
fn socket_dirs(
    run: std::path::PathBuf,
    uid: u32,
    cache: Option<std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let ours = std::fs::metadata(&run).is_ok_and(|m| m.is_dir() && m.uid() == uid);
    ours.then_some(run).into_iter().chain(cache).collect()
}

/// Where hosts that sandboxed browsers started listen, seen from outside: a browser snap's runtime
/// directory, and a browser Flatpak's, which the app sees as `run` itself. Only browsers': any other
/// snap or Flatpak app of this user could listen in its own and pose as the host.
// shortcut: a parallel snap instance (snap.chromium_<key>) isn't looked in; list `run` if one shows up.
#[cfg(unix)]
fn sandboxed(run: &std::path::Path) -> Vec<std::path::PathBuf> {
    use clap::ValueEnum;
    let browsers = install::HostBrowser::value_variants();
    let snaps = browsers
        .iter()
        .filter_map(|b| Some(run.join(format!("snap.{}", b.snap()?))));
    let flatpaks = browsers
        .iter()
        .map(|b| run.join(".flatpak").join(b.flatpak().0).join("xdg-run"));
    snaps
        .chain(flatpaks)
        .map(|d| d.join("ssoxy-extension").join("host.sock"))
        .collect()
}

#[cfg(unix)]
fn connect() -> io::Result<std::os::unix::net::UnixStream> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut paths = endpoints()?;
    if std::env::var_os("SSOXY_ENDPOINT").is_none() {
        paths.extend(sandboxed(format!("/run/user/{uid}").as_ref()));
    }
    let conn = connect_any(paths, uid)?;
    conn.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    Ok(conn)
}

/// Connects to the first of `paths` where a host of user `uid` listens. When none does, the error
/// is the first one's: that is where a host started now would listen.
#[cfg(unix)]
fn connect_any(
    paths: Vec<std::path::PathBuf>,
    uid: u32,
) -> io::Result<std::os::unix::net::UnixStream> {
    let mut tries = paths.into_iter().map(|path| {
        let conn = std::os::unix::net::UnixStream::connect(path)?;
        // Another user who can write to the directory could have put their own host there.
        if peer_uid(&conn)? != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the ssoxy socket belongs to another user",
            ));
        }
        Ok(conn)
    });
    let first = tries.next().expect("endpoints returns at least one");
    first.or_else(|e| tries.find_map(Result::ok).ok_or(e))
}

/// The user that the process at the other end of `conn` runs as.
// TODO: use UnixStream::peer_cred once https://github.com/rust-lang/rust/issues/42839 is stable.
#[cfg(unix)]
fn peer_uid(conn: &std::os::unix::net::UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: SO_PEERCRED fills a ucred, and `len` is its size.
        let r = unsafe {
            libc::getsockopt(
                conn.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.uid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: getpeereid only writes the two IDs.
        if unsafe { libc::getpeereid(conn.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(uid)
    }
}

#[cfg(windows)]
fn connect() -> io::Result<std::fs::File> {
    let name = endpoint()?;
    let mut tries = 0;
    let pipe = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
        {
            // ERROR_PIPE_BUSY: the host is between two pipe instances.
            Err(e) if e.raw_os_error() == Some(231) && tries < 20 => tries += 1,
            r => break r?,
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // Another user could create the pipe name before the host does; only talk to our own.
    win::check_owner(&pipe)?;
    Ok(pipe)
}

/// Maps one extension cookie into ours, dropping partitioned cookies that a top-level visit to
/// `host` would not send.
fn map(host: &str, c: ExtCookie) -> Option<Cookie> {
    if let Some(pk) = &c.partition_key
        && let Some(site) = pk.top_level_site.as_deref().filter(|s| !s.is_empty())
    {
        // ssoxy acts as a top-level visit to the target: only same-site, first-party partitions.
        let site = site.rsplit("://").next().unwrap_or(site);
        let same_site = host == site || host.ends_with(&format!(".{site}"));
        if pk.has_cross_site_ancestor || !same_site {
            return None;
        }
    }
    // Ours marks a domain cookie with a leading dot, as browsers store them.
    let bare = c.domain.trim_start_matches('.');
    Some(Cookie {
        domain: if c.host_only {
            bare.to_owned()
        } else {
            format!(".{bare}")
        },
        name: c.name,
        value: c.value,
        path: c.path,
        secure: c.secure,
        http_only: c.http_only,
        expires: c.expiration_date.map(|d| d as i64),
        // Kept partitioned cookies belong to this site, so they select like unpartitioned ones.
        partition_key: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_with_a_native_endian_length() {
        let framed = encode(br#"{"a":1}"#);
        assert_eq!(&framed[..4], &7u32.to_ne_bytes());
        let mut r = &framed[..];
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_frame(&mut r).unwrap(), None, "clean end of stream");
    }

    #[test]
    fn rejects_truncated_and_oversized_frames() {
        let mut short = &encode(b"hello")[..6];
        assert!(read_frame(&mut short).is_err());
        let huge = ((MAX_FRAME + 1) as u32).to_ne_bytes();
        assert!(read_frame(&mut &huge[..]).is_err());
        assert_eq!(
            frame_len((MAX_FRAME as u32).to_ne_bytes()).unwrap(),
            MAX_FRAME
        );
    }

    fn cookie(json: serde_json::Value) -> ExtCookie {
        let mut base = serde_json::json!({
            "name": "s", "value": "v", "domain": "ci.example.com", "hostOnly": true,
            "path": "/", "secure": true, "httpOnly": true,
        });
        base.as_object_mut()
            .unwrap()
            .extend(json.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn maps_host_only_and_domain_cookies() {
        let host_only = map("ci.example.com", cookie(serde_json::json!({}))).unwrap();
        assert_eq!(host_only.domain, "ci.example.com");
        assert_eq!(host_only.expires, None);
        let domain = map(
            "ci.example.com",
            cookie(serde_json::json!({
                "domain": "example.com", "hostOnly": false, "expirationDate": 1999999999.5
            })),
        )
        .unwrap();
        assert_eq!(domain.domain, ".example.com");
        assert_eq!(domain.expires, Some(1999999999));
    }

    #[test]
    fn keeps_only_partitioned_cookies_of_the_target_site() {
        let pk = |site: &str, cross: bool| {
            cookie(serde_json::json!({
                "partitionKey": { "topLevelSite": site, "hasCrossSiteAncestor": cross }
            }))
        };
        assert!(map("ci.example.com", pk("https://example.com", false)).is_some());
        assert!(map("ci.example.com", pk("https://other.test", false)).is_none());
        assert!(map("ci.example.com", pk("https://example.com", true)).is_none());
        assert!(map("ci.example.com", pk("https://ample.com", false)).is_none());
    }

    #[test]
    fn blames_a_blocking_policy_alone_only_when_every_browser_has_it() {
        let rule = || Some("runtime_blocked_hosts lists *.example.com. IT can fix it".to_owned());
        let all = blocked("ci.example.com", &[("Chrome", rule()), ("Edge", rule())]).unwrap();
        assert!(all.everywhere);
        assert_eq!(
            all.why,
            format!(
                "your organization keeps browser extensions away from ci.example.com: Chrome's \
                 runtime_blocked_hosts lists *.example.com. IT can fix it. See {}",
                policy::DOC
            )
        );
        let some = blocked("ci.example.com", &[("Chrome", None), ("Edge", rule())]).unwrap();
        assert!(!some.everywhere);
        assert!(
            some.why
                .starts_with("If the ssoxy extension runs in Edge, your organization"),
            "{}",
            some.why
        );
        assert_eq!(blocked("ci.example.com", &[("Chrome", None)]), None);
        assert_eq!(blocked("ci.example.com", &[]), None);
    }

    #[test]
    fn blames_policies_alone_for_an_unreachable_extension_only_when_every_browser_has_one() {
        let problems = |p: &[&[&str]]| -> Vec<policy::Problems> {
            p.iter()
                .map(|b| policy::Problems {
                    sure: b.iter().map(|s| (*s).to_owned()).collect(),
                    maybe: Vec::new(),
                })
                .collect()
        };
        let all = policy_verdict(
            "down",
            &problems(&[&["blocked in Chrome"], &["blocked in Edge"]]),
        );
        let all = all.unwrap_err();
        assert!(
            all.starts_with("down, and your organization's browser policies stop it"),
            "{all}"
        );
        assert!(
            all.contains("- blocked in Chrome\n- blocked in Edge"),
            "{all}"
        );
        let some = policy_verdict("down", &problems(&[&["blocked in Chrome"], &[]])).unwrap();
        assert!(
            some.starts_with(
                ". Your organization's browser policies may stop it:\n- blocked in Chrome"
            ),
            "{some}"
        );
        // A policy that may not apply is never the whole cause.
        let mut maybe = problems(&[&[], &[]]);
        maybe[0]
            .maybe
            .push("needs IT's approval in Chrome".to_owned());
        maybe[1]
            .maybe
            .push("needs IT's approval in Edge".to_owned());
        let maybe = policy_verdict("down", &maybe).unwrap();
        assert!(
            maybe.contains("- needs IT's approval in Chrome\n- needs IT's approval in Edge"),
            "{maybe}"
        );
        assert_eq!(
            policy_verdict("down", &problems(&[&[], &[]])),
            Ok(String::new())
        );
        assert_eq!(policy_verdict("down", &[]), Ok(String::new()));
    }

    #[cfg(unix)]
    #[test]
    fn looks_for_hosts_only_in_browser_snaps_and_flatpaks() {
        let run = std::path::Path::new("/run/user/1000");
        let sock = |d: &str| run.join(d).join("ssoxy-extension/host.sock");
        let found = sandboxed(run);
        assert!(found.contains(&sock("snap.chromium")));
        assert!(found.contains(&sock("snap.brave")));
        assert!(found.contains(&sock(".flatpak/org.chromium.Chromium/xdg-run")));
        assert!(found.contains(&sock(".flatpak/com.google.Chrome/xdg-run")));
        assert_eq!(found.len(), 6, "two snaps and four Flatpaks: {found:?}");
    }

    #[cfg(unix)]
    #[test]
    fn puts_the_socket_in_the_runtime_directory_only_when_this_user_owns_it() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().to_owned();
        let cache = std::path::PathBuf::from("/home/u/.cache");
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let both = socket_dirs(run.clone(), uid, Some(cache.clone()));
        assert_eq!(both, [run.clone(), cache.clone()]);
        let theirs = socket_dirs(run.clone(), uid + 1, Some(cache.clone()));
        let only_cache = std::slice::from_ref(&cache);
        assert_eq!(theirs, only_cache, "as on older WSL, owned by UID 1000");
        let missing = socket_dirs(run.join("none"), uid, Some(cache.clone()));
        assert_eq!(missing, only_cache);
        assert_eq!(
            socket_dirs(run.clone(), uid, None),
            [run],
            "no home directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_tries_the_second_endpoint_when_the_first_has_no_host() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec![dir.path().join("run.sock"), dir.path().join("cache.sock")];
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let e = connect_any(paths.clone(), uid).unwrap_err();
        assert_eq!(
            e.kind(),
            io::ErrorKind::NotFound,
            "the first endpoint's error"
        );
        let _host = std::os::unix::net::UnixListener::bind(&paths[1]).unwrap();
        assert!(connect_any(paths.clone(), uid).is_ok());
        // The same host, as another user would see it.
        let e = connect_any(paths[1..].to_vec(), uid + 1).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn parses_an_error_reply() {
        let r: Reply = serde_json::from_str(r#"{"error":"not allowed"}"#).unwrap();
        assert!(r.cookies.is_empty());
        assert_eq!(r.error.as_deref(), Some("not allowed"));
    }
}
