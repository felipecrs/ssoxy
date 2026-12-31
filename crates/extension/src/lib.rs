//! ssoxy, extension method: cookies from the running browser, through the ssoxy browser extension
//! (`extension/`). See docs/adr/0002-browser-extension.md.
//!
//! The browser starts `ssoxy chrome-extension://<id>/` as the extension's native
//! messaging host ([`host`]). The extension says hello, with the browser it runs in, and the host
//! listens on that browser's local endpoint, which only the current user can open: a Unix socket in
//! a 0700 directory, or a named pipe whose ACL names only that user
//! (docs/adr/0028-one-endpoint-per-browser.md). `ssoxy run` connects to the endpoint of the
//! browser `--browser` names, or of the only one connected, with the target URL; the host asks the
//! extension, and relays the extension's `chrome.cookies.getAll` answer back. One request per
//! connection. Every message has a `type` and the two sides must speak the same `protocol`
//! ([`protocol`], docs/adr/0036-extension-protocol-v2.md).
//!
//! Both hops use the native messaging framing: a 32-bit length in native byte order, then that
//! many bytes of UTF-8 JSON. The cookies are replayed through core's
//! [`ssoxy_core::upstream::CookieReplayUpstream`] via [`ExtensionSource`]. Cookie values pass
//! through memory only; nothing here logs them.
pub mod computer;
pub mod host;
mod install;
mod policy;
pub mod protocol;
mod setup;
#[doc(hidden)]
pub mod store;
#[cfg(windows)]
mod win;

pub use computer::Computer;
pub use install::{Changes, HostBrowser, Installed, SetupArgs, UninstallArgs, Uninstalled};
pub use protocol::{MIN_EXTENSION, PROTOCOL, code};
pub use setup::{BrowserStatus, HostManifest, Setup, WebUse, browsers, setup, uninstall};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use ssoxy_core::cookie::{
    Cookie, CookieSource, Found, NoCookies, NotConnected, NotReady, select_cookies,
};
use std::io::{self, Read, Write};
use std::sync::{Mutex, PoisonError};
use url::Url;

/// The native messaging host name the extension connects to.
pub const HOST_NAME: &str = "io.github.felipecrs.ssoxy";
/// The ID of the extension loaded unpacked, derived from the `key` in `extension/manifest.json`.
pub const EXTENSION_ID: &str = "mgdfnbnppokoknjioeopghebffgomfjk";
/// The extension's ID in the Chrome Web Store, which Chrome, Brave, Brave Origin and Chromium add it
/// from. The host accepts it before the listing is public, so the store's reviewers can test the
/// extension against a release.
pub const CHROME_WEB_STORE_ID: &str = "bmebbacmkblggiimciojidobpipgoedi";
/// The extension's ID in Edge Add-ons (its CRX ID), which Edge adds it from.
pub const EDGE_ADD_ONS_ID: &str = "jiblljakhldaophnamgbdkkalifdfgnj";
/// Largest message the host reads from the extension: what Chrome documents towards a host
/// (64 MiB; towards the browser it takes 1 MiB, so that is no limit of this one). The extension
/// sends an `error` instead of a longer answer (`MAX_ANSWER` in `background.js`).
const MAX_FRAME: usize = 64 * 1024 * 1024;

/// The browser whose extension ssoxy asks: `--browser`, or `browser` in the config file. `None`
/// asks the only one connected. One per process, set by the subcommand before its first request,
/// so the calls that reach the extension don't each carry it.
static BROWSER: Mutex<Option<HostBrowser>> = Mutex::new(None);

/// Asks the extension in `browser` from now on, or with `None` the only one connected.
pub fn use_browser(browser: Option<HostBrowser>) {
    *BROWSER.lock().unwrap_or_else(PoisonError::into_inner) = browser;
}

/// Whether a site the user hasn't allowed in the extension is [`NotReady`] instead of
/// [`NotAllowed`], and an extension ssoxy can't use for what the user puts right outside ssoxy
/// [`NotConnected`] instead of [`Unavailable`]: for an MCP server, which its host can't restart
/// after the user clicks Allow or starts the browser. One per process, set before the first
/// read, as [`use_browser`] is.
static START_UNALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on [`ExtensionSource`] starts the command even while the extension may not read the
/// site, or can't be reached, answering each request with what to do (the click to make, the
/// browser to start) until a later read works (ADR 0043).
pub fn start_unallowed() {
    START_UNALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The extension method as a [`CookieSource`]: ask the running browser's ssoxy extension.
pub struct ExtensionSource;

/// `e`, a failed read, as the command should take it: a command that `starts` anyway (an MCP
/// server) turns what the user fixes outside ssoxy into [`NotReady`] or [`NotConnected`], and one
/// that stops only so for a browser that isn't running ([`Unavailable::soft`]).
fn starts_with(e: anyhow::Error, starts: bool) -> anyhow::Error {
    if starts && let Some(refused) = e.downcast_ref::<NotAllowed>() {
        return NotReady(refused.0.clone()).into();
    }
    match e.downcast_ref::<Unavailable>() {
        // Always typed, so that a later read of a command that started says `ask`, not `why`.
        Some(u) => NotConnected {
            why: u.why.clone(),
            ask: u.ask.clone(),
            stops: !(starts || u.soft),
            unasked: u.soft || u.ask.starts_with(NO_ANSWER_ASK),
        }
        .into(),
        None => e,
    }
}

impl CookieSource for ExtensionSource {
    fn load(&self, target: &Url) -> Result<Found> {
        let starts = START_UNALLOWED.load(std::sync::atomic::Ordering::Relaxed);
        load_for(target).map_err(|e| starts_with(e, starts))
    }

    /// A command that starts though refused ([`start_unallowed`]) waits for nothing, so it brings
    /// nothing forward.
    fn load_in_front(&self, target: &Url) -> Result<Found> {
        let starts = START_UNALLOWED.load(std::sync::atomic::Ordering::Relaxed);
        cookies_of(target, !starts).map_err(|e| starts_with(e, starts))
    }

    /// The running browser's extension answers with `chrome.cookies.getAll`, which shows nothing.
    fn reads_silently(&self) -> bool {
        true
    }

    fn refused_until_allowed(&self, e: &anyhow::Error) -> bool {
        e.is::<NotAllowed>()
    }

    /// In the browser the extension runs in, not the system's default one: signing in or allowing a
    /// site anywhere else could not help.
    fn open_login(&self, login_url: &Url) {
        match login_browser(chosen()) {
            Some(kind) => ssoxy_core::browser::open(kind, login_url, None),
            None => {
                let _ = ssoxy_core::browser::open_default(login_url);
            }
        }
    }

    fn sign_in(&self) -> ssoxy_core::expiry::login::SignIn {
        sign_in_in(chosen())
    }
}

/// The browser to open a page in for the user: the one the extension runs in, if known, else the
/// system's default.
fn login_browser(browser: Option<HostBrowser>) -> Option<ssoxy_core::config::BrowserKind> {
    browser.map(HostBrowser::kind)
}

/// How the user signs in or allows a site, with the browser's name when the extension's is known.
fn sign_in_in(browser: Option<HostBrowser>) -> ssoxy_core::expiry::login::SignIn {
    let mut how = ssoxy_core::expiry::login::SignIn::default();
    if let Some(kind) = login_browser(browser) {
        how.browser = kind.name().to_owned();
    }
    how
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

/// The extension's answer to `cookies`, relayed by the host.
#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    cookies: Vec<ExtCookie>,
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

/// The `cookies` request for `target`. With `front`, the extension brings its browser forward when
/// it refuses the site, where it may open its popup (ADR 0103).
fn cookies_request(target: &Url, front: bool) -> serde_json::Value {
    let mut request = serde_json::json!({ "type": "cookies", "url": target.as_str() });
    if front {
        request["front"] = true.into();
    }
    request
}

/// Asks the extension for the cookies it would send to `target`, then applies the same RFC 6265
/// selection as the cookie-database path. Blocking; call from `spawn_blocking`.
pub fn load_for(target: &Url) -> Result<Found> {
    cookies_of(target, false)
}

/// [`load_for`], with the browser brought forward when `front` and refused.
fn cookies_of(target: &Url, front: bool) -> Result<Found> {
    let host = target.host_str().context("target URL has no host")?;
    let (said, browser) = exchange(&cookies_request(target, front))?;
    let reply: Reply = match said {
        Said::Answer(reply) => serde_json::from_value(reply)
            .context("the ssoxy native host sent a malformed answer")?,
        Said::Error { code: c, text, .. } => {
            return Err(read_error(&c, text, browser, || policy_blocks(host)));
        }
    };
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
            }) => return Err(policy_stops(&why)),
            Some(Blocked { why, .. }) => format!(" {why}."),
            None => String::new(),
        };
        return Err(NoCookies(no_cookies(host, target, &also)).into());
    }
    Ok(Found {
        warnings: Vec::new(),
        profile: "the ssoxy browser extension".to_owned(),
        cookies: selected,
    })
}

/// What [`load_for`] says when the extension is allowed for `host` and has no cookies for it: log
/// in first, the likeliest cause. A site may keep its session on the domain above
/// (`parent_domain`), which the popup then offers as a button: `*.domain`, or the domain alone
/// where it has public suffixes under it. ssoxy can't see what the popup has granted, so the
/// sentence says what to do in each case.
fn no_cookies(host: &str, target: &Url, also: &str) -> String {
    let parent = ssoxy_core::allow::parent_domain(host).map_or_else(String::new, |d| {
        let p = match has_suffixes_under(&d) {
            true => d.clone(),
            false => format!("*.{d}"),
        };
        format!(
            " If you are signed in and the site keeps its session cookie on {d}, allow `{p}` in \
             the ssoxy popup (\"Also allow {p}\" next to the host, or \"Allow {p} instead\"; it \
             covers every cookie of {d} in that profile). If `{p}` is already allowed, the cookie \
             is not there: log in."
        )
    });
    format!(
        "the browser has no cookies for {host}. Log in to {target} in the browser that runs the \
         ssoxy extension, then try again.{parent}{also}"
    )
}

/// Whether the public suffix list has a rule under `domain` (`my.salesforce.com` under
/// `salesforce.com`), which makes the popup offer it as a host alone (`wide` in scopes.js). The
/// `psl` crate can't say, as it doesn't list its rules, so this reads the popup's copy (ADR 0047).
fn has_suffixes_under(domain: &str) -> bool {
    // The one quoted string of suffixes.js is a trie, `a(,b,c(d))`: a label opens `(` when rules
    // are under it (gen-suffixes.mjs).
    let trie = install::SUFFIXES.split('"').nth(1).unwrap_or_default();
    let mut path = Vec::new();
    for part in trie.split_inclusive(['(', ',', ')']) {
        if let Some(label) = part.strip_suffix('(') {
            path.push(label);
            if path.iter().rev().copied().eq(domain.split('.')) {
                return true;
            }
        } else if part.ends_with(')') {
            path.pop();
        }
    }
    false
}

/// [`load_for`]'s error for the extension's error answer `code` with `text`. `policy` finds the
/// browser policy that keeps the extension from the site, and is asked only where it matters.
fn read_error(
    code: &str,
    text: String,
    browser: Option<HostBrowser>,
    policy: impl FnOnce() -> Option<Blocked>,
) -> anyhow::Error {
    // The extension is too old to answer, or can't be served: no browser policy is the cause.
    if code == code::PROTOCOL_MISMATCH || code == code::UNSUPPORTED {
        // Its words say what is old and which side updates, and hold no path.
        let words = format!(
            "{:#}",
            refusal(code, text, "read the cookies", browser, None)
        );
        return Unavailable::hard(words.clone(), sentence(&words));
    }
    let blocked = policy();
    // The user hasn't allowed the site in the extension, unless a browser policy keeps the
    // extension from the site at all: then the policy is what to tell them. Where it is in some
    // browsers only, the click is still the step in this one: the policy is told beside it.
    match (code == code::SITE_NOT_ALLOWED, &blocked) {
        (true, None) => return refusal(code, text, "read the cookies", browser, None),
        (
            true,
            Some(Blocked {
                everywhere: false,
                why,
            }),
        ) => return NotAllowed(format!("{text} {why}.")).into(),
        _ => {}
    }
    // What the user does, by what the answer was: nothing came back, or the extension said no.
    let ask = match code {
        code::NO_ANSWER => NO_ANSWER_ASK.to_owned(),
        code => format!("The ssoxy extension failed to read the session ({code})"),
    };
    match blocked {
        Some(Blocked {
            everywhere: true,
            why,
        }) => policy_stops(&why),
        Some(Blocked { why, .. }) => Unavailable::hard(
            format!("the ssoxy browser extension could not read the cookies: {text}. {why}."),
            format!(
                "{ask}, and your organization's browser policies may stop it: see {}",
                policy::DOC
            ),
        ),
        None => Unavailable::hard(
            format!("the ssoxy browser extension could not read the cookies: {text}"),
            ask,
        ),
    }
}

/// What the user does when the browser answered nothing, or not in time: it may be starting.
const NO_ANSWER_ASK: &str = "The browser's ssoxy extension did not answer. If the browser is \
    starting, try again in a moment; if it keeps failing, click the extension's icon";

/// A policy that surely keeps the extension from the site, as the cause why it can't be used.
fn policy_stops(why: &str) -> anyhow::Error {
    Unavailable::hard(format!("{why}."), blocked_ask())
}

fn blocked_ask() -> String {
    format!(
        "Your organization's browser policies stop the ssoxy extension: see {}",
        policy::DOC
    )
}

/// What the user does when nothing listens where the host of `start` would (`e` is why): start
/// the browser, or, when another user owns the endpoint, run ssoxy as the one who runs it.
fn closed_ask(e: &io::Error, start: &str) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => "Another user owns the extension's endpoint, so ssoxy \
             won't use it: run ssoxy as the user who runs the browser"
            .to_owned(),
        _ => format!(
            "Start {start}, and if it is running, click the ssoxy extension's icon: it \
             reconnects. If ssoxy isn't set up there, `ssoxy setup` says how"
        ),
    }
}

/// What a refusal of [`may_read`] does to tell the user. The extension always lists the site and
/// counts it on its icon's badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tell {
    /// Nothing more.
    Badge,
    /// The popup also opens, when the browser's window is the active one (ADR 0061).
    Popup,
    /// The browser also comes to the front first, for a wait the user is told of (ADR 0103).
    Front,
}

/// Whether the extension in the browser [`use_browser`] named may read `target`: how many cookies
/// it would send (none is kept), or `None` when the user hasn't allowed the site. Blocking.
pub fn may_read(target: &Url, tell: Tell) -> Result<Option<usize>> {
    let mut request = cookies_request(target, tell == Tell::Front);
    // Without it, `exchange` decides whether a refusal opens the popup (ADR 0061).
    if tell == Tell::Badge {
        request["prompt"] = false.into();
    }
    let (said, browser) = exchange(&request)?;
    match said {
        Said::Answer(reply) => {
            let reply: Reply = serde_json::from_value(reply)
                .context("the ssoxy native host sent a malformed answer")?;
            Ok(Some(reply.cookies.len()))
        }
        Said::Error { code: c, .. } if c == code::SITE_NOT_ALLOWED => Ok(None),
        Said::Error { code: c, text, .. } => {
            Err(refusal(&c, text, "read the cookies", browser, None))
        }
    }
}

/// Whether that extension may read `target`, found out without loading it, opening the popup or
/// listing a refusal there: a `read` of a tab it keeps no record of, which it answers `tab_gone`
/// only once past its permission check. (An extension before 0.18.0 ignores `listed` and lists the
/// refusal.) Blocking.
pub fn permitted(target: &Url) -> Result<bool> {
    let look = serde_json::json!({ "tab": 0, "listed": false, "prompt": false });
    match exchange(&read_request(target, &look))? {
        (Said::Error { code: c, .. }, _) if c == code::TAB_GONE => Ok(true),
        (Said::Error { code: c, .. }, _) if c == code::SITE_NOT_ALLOWED => Ok(false),
        (Said::Error { code: c, text, .. }, browser) => {
            Err(refusal(&c, text, "read the page", browser, None))
        }
        (Said::Answer(_), _) => anyhow::bail!("the ssoxy extension read a tab it doesn't keep"),
    }
}

/// How long to wait for the host's answer before giving up, so a wedged host never hangs ssoxy
/// forever. The Unix socket enforces it with a read timeout; the Windows named-pipe client has no
/// read timeout, so [`read_answer`] bounds the read itself.
const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the host of the extension ssoxy would ask is listening. Asks it nothing.
pub fn reachable() -> Result<()> {
    open().map(drop)
}

/// Whether `e`, from [`reachable`], may be only a browser that isn't running. Not so when
/// `ssoxy setup` or a choice of browser has to come first.
pub fn not_running(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Unavailable>().is_some_and(|u| u.soft)
}

/// An extension connected now, as its host says: the browser it runs in, and what the extension
/// announced of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    /// `None` for one that doesn't say which browser (a browser ssoxy doesn't know, or an
    /// extension too old to say).
    pub browser: Option<HostBrowser>,
    /// `None` for one that announced none.
    pub version: Option<String>,
    /// `None` for one that announced none (older than 0.11), or when the host is older than
    /// protocol 2 and says nothing of the extension.
    pub protocol: Option<u64>,
}

/// Each ssoxy extension connected now: the host of each browser answers who it serves, asking
/// the extension nothing. Blocking; call from `spawn_blocking`.
pub fn connected() -> Vec<Connected> {
    let status = encode(br#"{"type":"status"}"#);
    serving()
        .filter_map(|browser| {
            let said = from_host(browser, &status)?;
            // A host that answers at all is connected; one older than protocol 2 doesn't know
            // `status`, and says nothing of its extension.
            let ext = &said["extension"];
            Some(Connected {
                browser,
                version: ext["version"].as_str().map(str::to_owned),
                protocol: ext["protocol"].as_u64(),
            })
        })
        .collect()
}

/// What the host of `browser` answered to `request`, one it answers itself, if it answered.
fn from_host(browser: Option<HostBrowser>, request: &[u8]) -> Option<serde_json::Value> {
    let mut conn = connect(browser).ok()?;
    conn.write_all(request).ok()?;
    serde_json::from_slice(&read_answer(conn).ok()?).ok()
}

/// What the hosts see of the computer (ADR 0107), with the page loads of all their browsers.
/// `None` when none says: no host listens, or each was started by an older ssoxy. Each takes half
/// a second to look, so they are asked at once. Blocking; call from `spawn_blocking`.
pub fn computer() -> Option<Computer> {
    let request = &encode(br#"{"type":"computer"}"#);
    std::thread::scope(|threads| {
        let asked: Vec<_> = serving()
            .map(|browser| threads.spawn(move || seen_in(&from_host(browser, request)?)))
            .collect();
        (asked.into_iter())
            .filter_map(|one| one.join().ok()?)
            .reduce(|all, one| Computer {
                page_loads: all.page_loads.zip(one.page_loads).map(|(a, b)| a + b),
                ..all
            })
    })
}

/// What a host's `reply` says it sees of the computer.
fn seen_in(reply: &serde_json::Value) -> Option<Computer> {
    use serde::Deserialize as _;
    Computer::deserialize(reply.get("computer")?).ok()
}

/// What ssoxy can see of the extension, as a sentence to tell the user when it can't reach it: the
/// browsers `up` ([`connected`]) has it in, with their extension versions, and where its native
/// messaging host is registered. With it they can tell which cause applies (the browser is
/// closed, the extension is old, another browser answers instead). Blocking: it reads the
/// registrations; call from `spawn_blocking`.
pub fn sees(up: &[Connected]) -> String {
    let up: Vec<_> = up
        .iter()
        .map(|c| {
            let name = c
                .browser
                .map_or("a browser that doesn't say which it is", |b| {
                    b.kind().name()
                });
            let version = c.version.as_deref().unwrap_or("of unknown version");
            match c.protocol {
                Some(PROTOCOL) => match protocol::update_to(c.version.as_deref()) {
                    None => format!("{name} (extension {version})"),
                    Some(min) => format!(
                        "{name} (extension {version}, older than the {min} that this ssoxy needs: update it)"
                    ),
                },
                // Its protocol isn't ssoxy's: the extension is older (or newer) than this ssoxy,
                // or the host that answered was started by an ssoxy older than this one.
                _ => format!(
                    "{name} (extension {version}, which doesn't speak ssoxy's protocol {PROTOCOL}: update it, \
                     or restart the browser if ssoxy was just updated)"
                ),
            }
        })
        .collect();
    let connected = match up.is_empty() {
        true => "the ssoxy extension is connected in no browser".to_owned(),
        false => format!("the ssoxy extension is connected in {}", join(&up)),
    };
    let mut browsers: Vec<_> = install::registered().iter().map(|r| r.browser).collect();
    browsers.dedup();
    let registered = match browsers.is_empty() {
        true => "its native messaging host is registered for no browser".to_owned(),
        false => {
            let names: Vec<_> = browsers
                .iter()
                .map(|b| b.kind().name().to_owned())
                .collect();
            format!(
                "its native messaging host is registered for {}",
                join(&names)
            )
        }
    };
    format!("What ssoxy sees: {connected}; {registered}.")
}

/// "a", "a and b", "a, b and c".
fn join(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// The browser whose extension ssoxy asks, when [`use_browser`] named one.
pub fn chosen() -> Option<HostBrowser> {
    *BROWSER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the extension to load `target` in a background tab of the user's browser, wait and read
/// it as `read` says (`{ready, scroll, state, linked, stop, body}`, see `ssoxy web`), and close the
/// tab, or keep it with `keep` (the page then has its `tab`). With `tab` and `op` (`front`, `read`
/// or `close`), acts on a tab it keeps instead. The page as `{url, title, html, status, type,
/// state, linked, body}`. Only for a site the user allowed in the extension. Blocking; call from
/// `spawn_blocking`.
pub fn read_page(target: &Url, read: &serde_json::Value) -> Result<serde_json::Value> {
    let mut reply = ask_extension(&read_request(target, read), "read the page")?;
    match reply.get_mut("page").map(serde_json::Value::take) {
        Some(page) if page.is_object() => Ok(page),
        _ => bail!("the ssoxy browser extension sent no page"),
    }
}

/// The request for [`read_page`]. A `prompt` and a `front` in `read` are the request's own: the
/// caller says whether a refusal may open the popup (ADR 0066) and bring the browser forward (ADR
/// 0103), which the extension reads at the top.
fn read_request(target: &Url, read: &serde_json::Value) -> serde_json::Value {
    let mut request = serde_json::json!({ "type": "read", "url": target.as_str(), "read": read });
    for own in ["prompt", "front"] {
        if let Some(said) = read.get(own) {
            request[own] = said.clone();
        }
    }
    request
}

/// Runs one step of an action in the user's browser through the extension: `op` is
/// `{op, run, tab, ...}` as docs/adr/0022-extension-actions.md describes, and the answer is the
/// step's own (`{run, tab}`, `{page}`, ...). Blocking; call from `spawn_blocking`.
pub fn act(op: &serde_json::Value) -> Result<serde_json::Value> {
    ask_extension(&serde_json::json!({ "type": "act", "act": op }), "act")
}

/// What the extension, or its host, answered: the payload, or the error it refused with.
enum Said {
    Answer(serde_json::Value),
    Error {
        code: String,
        text: String,
        /// What the host saw of the computer, with a page load that failed or got no answer.
        computer: Option<Computer>,
    },
}

/// Whether the extension may open its popup for a site it refuses (ADR 0061): dialogs are on (so
/// not under `--ask never`, `CI`, or a process that never started them), and ssoxy may open things
/// on the desktop (not under `--no-open` or `SSOXY_NO_OPEN`, which tests and agents set).
fn may_prompt() -> bool {
    prompts(ssoxy_core::ask::on(), ssoxy_core::browser::no_open())
}

fn prompts(dialogs_on: bool, no_open: bool) -> bool {
    dialogs_on && !no_open
}

/// `request` with `"prompt": true` when `prompt`. The extension opens its popup only when told so,
/// so an extension that doesn't know the field, and an ssoxy that doesn't send it, show only the
/// badge. Nothing is added otherwise: the protocol is unchanged (ADR 0036).
fn prompting(request: &serde_json::Value, prompt: bool) -> serde_json::Value {
    let mut request = request.clone();
    if prompt {
        request["prompt"] = serde_json::json!(true);
    }
    request
}

/// [`prompting`], unless the caller already said whether to: the first look at a site tries it with
/// no session before anyone waits (ADR 0066), and the popup is for the call that waits.
fn with_prompt(request: &serde_json::Value, may: bool) -> serde_json::Value {
    match request.get("prompt") {
        Some(_) => request.clone(),
        None => prompting(request, may),
    }
}

/// Sends `request` to the host of the extension and gives what it answered, and the browser it
/// answered in.
fn exchange(request: &serde_json::Value) -> Result<(Said, Option<HostBrowser>)> {
    let (mut conn, browser) = open()?;
    let request = with_prompt(request, may_prompt());
    conn.write_all(&encode(request.to_string().as_bytes()))
        .map_err(|e| {
            Unavailable::hard(
                format!("sending the request to the ssoxy native host: {e}"),
                NO_ANSWER_ASK,
            )
        })?;
    Ok((answer_of(read_answer(conn)), browser))
}

/// What the host's reply said, or `no_answer` when none was read, or none that can be ([`lost`]).
fn answer_of(read: Result<Vec<u8>>) -> Said {
    let reply = read.and_then(|body| {
        serde_json::from_slice(&body).context("the ssoxy native host sent a malformed answer")
    });
    match reply {
        Ok(reply) => said(reply),
        Err(e) => lost(&e),
    }
}

/// The answer of a request that went out and got none (a host that died, a connection that
/// closed, no word in time, words that aren't an answer): `no_answer`, as the host's own timeout is. The extension may have
/// done what was asked, so whoever asked must end it (ADR 0043).
fn lost(e: &anyhow::Error) -> Said {
    Said::Error {
        code: code::NO_ANSWER.to_owned(),
        text: format!("{e:#}"),
        computer: None,
    }
}

/// `reply` as the extension or the host meant it: an `error` carries a `code`.
fn said(reply: serde_json::Value) -> Said {
    let text = reply["error"].as_str().map(str::to_owned);
    match (reply["type"].as_str(), text) {
        (Some("error"), text) => Said::Error {
            code: reply["code"].as_str().unwrap_or("failed").to_owned(),
            text: text.unwrap_or_else(|| "the ssoxy extension failed".to_owned()),
            computer: seen_in(&reply),
        },
        // An error with no type or `code` is a plain failure.
        (None, Some(text)) => Said::Error {
            code: "failed".to_owned(),
            text,
            computer: None,
        },
        _ => Said::Answer(reply),
    }
}

/// Sends `request` to the host and gives the extension's answer, or the error it refused with, by
/// its `code`: [`NotAllowed`] for a site the user hasn't allowed, [`ExtensionFailed`] otherwise.
fn ask_extension(request: &serde_json::Value, what: &str) -> Result<serde_json::Value> {
    let (said, browser) = exchange(request)?;
    settled(said, what, browser)
}

/// `reply`, what the host answered to a request to `what`, as [`act`] and [`read_page`] give it:
/// the payload, or the error its `code` makes. For a fake host in a test.
pub fn answered(reply: serde_json::Value, what: &str) -> Result<serde_json::Value> {
    settled(said(reply), what, None)
}

fn settled(said: Said, what: &str, browser: Option<HostBrowser>) -> Result<serde_json::Value> {
    match said {
        Said::Answer(reply) => Ok(reply),
        Said::Error {
            code,
            text,
            computer,
        } => Err(refusal(&code, text, what, browser, computer)),
    }
}

/// The error for the answer `code` with `text`, to a request to `what`, asked of the extension in
/// `browser`.
fn refusal(
    code: &str,
    text: String,
    what: &str,
    browser: Option<HostBrowser>,
    computer: Option<Computer>,
) -> anyhow::Error {
    match code {
        code::SITE_NOT_ALLOWED => NotAllowed(text).into(),
        // The host's words already name the browser and which side updates.
        code::PROTOCOL_MISMATCH => anyhow::anyhow!("{text}"),
        code::UNSUPPORTED => anyhow::anyhow!(
            "the ssoxy extension in {} is too old to {what}: update it ({text})",
            browser.map_or("a browser that doesn't say which it is", |b| b
                .kind()
                .name())
        ),
        _ => ExtensionFailed {
            code: code.to_owned(),
            message: text,
            what: what.to_owned(),
            computer,
        }
        .into(),
    }
}

/// [`read_page`]'s, [`act`]'s and [`load_for`]'s error for a site the user hasn't allowed in the
/// extension: the extension's own text, which names what to click (the site, or a parent domain).
/// ssoxy's commands report it as `site_not_allowed`, the user's to fix (ADR 0038).
#[derive(Debug)]
pub struct NotAllowed(pub String);

impl std::fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotAllowed {}

/// ssoxy can't use the extension for now, and the user puts it right outside ssoxy: the host is
/// not installed or its registration is broken, a policy stops the extension, several browsers
/// are connected, the extension is old, or the browser didn't answer. A command stops with it
/// (`soft` ones, a browser that isn't running, start it anyway); an MCP server starts anyway, as
/// [`NotConnected`] ([`start_unallowed`]).
#[derive(Debug)]
pub(crate) struct Unavailable {
    /// Its own words, with the endpoint and the OS's error where there are some.
    why: String,
    /// What the user does about it, in fixed words with neither: what a host is told.
    ask: String,
    /// A command that is not an MCP server starts anyway: the browser isn't running yet.
    soft: bool,
}

impl Unavailable {
    /// A cause that stops a command: `why` in its own words, `ask` what to do.
    fn hard(why: impl Into<String>, ask: impl Into<String>) -> anyhow::Error {
        Unavailable {
            why: why.into(),
            ask: ask.into(),
            soft: false,
        }
        .into()
    }

    /// A cause that doesn't: the browser isn't running yet, as at the start of a desktop session.
    fn soft(why: impl Into<String>, ask: impl Into<String>) -> anyhow::Error {
        Unavailable {
            why: why.into(),
            ask: ask.into(),
            soft: true,
        }
        .into()
    }
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Unavailable {}

/// `sentence` as a sentence of its own: capital first, no full stop.
fn sentence(sentence: &str) -> String {
    let mut chars = sentence.trim().trim_end_matches('.').chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// Any other error answer of the extension or its host: its stable `code` (see [`code`]) and its
/// text. Match `code`, never `message`.
#[derive(Debug)]
pub struct ExtensionFailed {
    pub code: String,
    pub message: String,
    /// What was asked, as a verb phrase: `read the page`, `act`.
    pub what: String,
    /// What the host saw of the computer, with a page load that failed or got no answer.
    pub computer: Option<Computer>,
}

impl std::fmt::Display for ExtensionFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the ssoxy browser extension could not {}: {}",
            self.what, self.message
        )
    }
}

impl std::error::Error for ExtensionFailed {}

#[cfg(unix)]
fn read_answer(mut conn: std::os::unix::net::UnixStream) -> Result<Vec<u8>> {
    match read_frame(&mut conn) {
        // The read timeout `connect` set, said as the Windows side says it.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            anyhow::bail!(
                "the ssoxy native host did not answer within {}s",
                ANSWER_TIMEOUT.as_secs()
            )
        }
        read => read
            .context("reading the answer of the ssoxy native host")?
            .context("the ssoxy native host closed the connection without answering"),
    }
}

#[cfg(windows)]
fn read_answer(conn: std::fs::File) -> Result<Vec<u8>> {
    // A std File on a named pipe has no read timeout, so read on a worker thread and give up after
    // the same window the Unix socket uses, rather than hanging forever on a host that never
    // answers or closes. Then cancel the worker's read, so a long-lived caller (the
    // `ssoxy web` MCP server) doesn't collect blocked threads.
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

#[cfg(unix)]
type Conn = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Conn = std::fs::File;

/// Connects to the host of the extension in the browser [`use_browser`] named, else of the only
/// one connected, and says which browser that is. Never picks one of several: it says how to.
fn open() -> Result<(Conn, Option<HostBrowser>)> {
    let chosen = *BROWSER.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(b) = chosen {
        return match connect(chosen) {
            Ok(conn) => Ok((conn, chosen)),
            Err(e) => Err({
                let others: Vec<_> = serving()
                    .filter(|o| *o != chosen && connect(*o).is_ok())
                    .collect();
                // The one that doesn't say which browser it is may be this one's extension, too old
                // to say (the store's 0.4.0): the host that answers for it knows its protocol.
                let too_old = others.contains(&None)
                    && connected()
                        .iter()
                        .any(|c| c.browser.is_none() && c.protocol != Some(PROTOCOL));
                match others.is_empty() {
                    true => not_connected(e, chosen),
                    false => {
                        let words = elsewhere(b, &others, too_old);
                        Unavailable::soft(words.clone(), sentence(&words))
                    }
                }
            }),
        };
    }
    let (mut up, mut first) = (Vec::new(), None);
    for b in serving() {
        match connect(b) {
            Ok(conn) => up.push((b, conn)),
            // The first error says where a host started now would listen; another user's endpoint
            // is the one to tell, wherever it is.
            Err(e) => {
                if first.is_none() || e.kind() == io::ErrorKind::PermissionDenied {
                    first = Some(e);
                }
            }
        }
    }
    match up.len() {
        0 => Err(not_connected(first.expect("serving() is not empty"), None)),
        1 => {
            let (browser, conn) = up.swap_remove(0);
            Ok((conn, browser))
        }
        _ => {
            let words = several(&up.iter().map(|(b, _)| *b).collect::<Vec<_>>());
            Err(Unavailable::hard(words.clone(), sentence(&words)))
        }
    }
}

/// Each extension that may serve ssoxy: one per browser, then one in a browser ssoxy doesn't
/// recognize (it says `"browser": null`), which has an endpoint of its own.
fn serving() -> impl Iterator<Item = Option<HostBrowser>> {
    use clap::ValueEnum;
    let browsers = HostBrowser::value_variants().iter().copied();
    browsers.map(Some).chain([None])
}

/// `browsers` for a message: "Chrome", "Chrome and Brave", "Chrome, Edge and Brave".
fn list(browsers: &[Option<HostBrowser>]) -> String {
    let names: Vec<_> = browsers
        .iter()
        .map(|b| {
            b.map_or(
                "a browser whose ssoxy extension doesn't say which browser it is (one too old to say, \
                 which an update fixes, or a browser ssoxy doesn't recognize)",
                |b| b.kind().name(),
            )
        })
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// What `--browser` takes to pick one of `browsers`: `chrome` or `--browser chrome|brave`.
fn ids(browsers: &[Option<HostBrowser>]) -> String {
    let ids: Vec<_> = browsers.iter().flatten().map(|b| b.name()).collect();
    ids.join("|")
}

/// Why ssoxy won't pick one of the extensions connected in `up`, more than one.
fn several(up: &[Option<HostBrowser>]) -> String {
    let pick = match ids(up) {
        ids if ids.contains('|') => format!(
            ": pick one with --browser {ids}, or with \"browser\" in the config file (for all \
             sites, or one)"
        ),
        ids => format!(", and ssoxy won't pick one by itself: pass --browser {ids}"),
    };
    format!("the ssoxy extension is connected in {}{pick}", list(up))
}

/// Why the extension in `chosen` can't be asked, when it is connected in `others`.
fn elsewhere(chosen: HostBrowser, others: &[Option<HostBrowser>], too_old: bool) -> String {
    let name = chosen.kind().name();
    let old = match too_old {
        true => format!(
            ". That extension is too old for ssoxy {}, which is why it doesn't say its browser: \
             if it is {name}'s, update it (one from a store updates by itself)",
            protocol::VERSION
        ),
        false => String::new(),
    };
    let instead = match ids(others) {
        ids if ids.is_empty() => String::new(),
        ids => format!(", or pass --browser {ids} to use another"),
    };
    format!(
        "the ssoxy extension is not connected in {name}, only in {}{old}. Start {name} if it has \
         the extension{instead}",
        list(others)
    )
}

/// Why nothing is listening for `browser` (any, with `None`), as precisely as ssoxy can tell from
/// outside the browser.
fn not_connected(e: io::Error, browser: Option<HostBrowser>) -> anyhow::Error {
    use clap::ValueEnum;
    let registered = install::registered();
    if registered.is_empty() {
        let browsers: Vec<_> = install::HostBrowser::value_variants()
            .iter()
            .map(|b| b.name())
            .collect();
        return Unavailable::hard(
            format!(
                "the ssoxy native messaging host is not installed. Run `ssoxy setup \
                 --browser <{}>` once, add the extension to the browser as it says (it is at {}), \
                 then try again. To read the browser's cookie store instead, set \"method\": \
                 \"cookies\" and a \"browser\" in the config file, or pass `--method cookies \
                 --browser <name>` to `ssoxy run`, `mcp`, `request` or `cookies`; Firefox works \
                 only that way ({e})",
                browsers.join("|"),
                store::Store::ChromeWebStore.page()
            ),
            format!(
                "ssoxy isn't set up in a browser yet: run `ssoxy setup --browser <{}>` once, and \
                 add the extension to the browser as it says",
                browsers.join("|")
            ),
        );
    }
    let gone: Vec<_> = registered
        .iter()
        .filter_map(|r| {
            let host = r.host.as_ref().filter(|h| !h.exists())?;
            let system = if r.system { " --system" } else { "" };
            Some(format!(
                "the ssoxy native messaging host registered for {} starts {}, which no longer \
                 exists (it moved, or an upgrade removed that version). Run `ssoxy \
                 setup --browser {0}{system}` to register this one; the extension reconnects \
                 within a minute",
                r.browser.name(),
                host.display()
            ))
        })
        .collect();
    // With every registration broken, that is the cause. Otherwise the browser may just be closed.
    if gone.len() == registered.len() {
        let mut names: Vec<_> = registered.iter().map(|r| r.browser.name()).collect();
        names.dedup();
        return Unavailable::hard(
            gone.join(". "),
            format!(
                "ssoxy's registration in the browser points at a file that no longer exists: run \
                 `ssoxy setup --browser <{}>` again",
                names.join("|")
            ),
        );
    }
    let at = match browser {
        Some(b) => endpoint(browser).map_or_else(
            |_| format!(" in {}", b.kind().name()),
            |p| format!(" in {} at {}", b.kind().name(), p.display()),
        ),
        None => String::new(),
    };
    let unreachable = format!("could not reach the ssoxy browser extension{at} ({e})");
    let start = browser.map_or("the browser that has the ssoxy extension", |b| {
        b.kind().name()
    });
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
        Err(cause) => return Unavailable::hard(cause, blocked_ask()),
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
    // `setup` adds one that way, and only from the browser's own store.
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
    Unavailable::soft(
        format!(
            "{unreachable}. Start {start}. If it is already running, click the ssoxy extension's \
             icon: it reconnects and shows what went wrong{}{}{}{}{blocked}",
            off.unwrap_or_default(),
            gone.collect::<String>(),
            cloud.unwrap_or_default(),
            unread.map(|u| format!(". {u}")).collect::<String>(),
        ),
        closed_ask(&e, start),
    )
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

/// Where the host for `browser` listens: the first of [`endpoints`].
fn endpoint(browser: Option<HostBrowser>) -> io::Result<std::path::PathBuf> {
    Ok(endpoints(browser)?.swap_remove(0))
}

/// The test hook `SSOXY_ENDPOINT`. Only a build with the `test-hooks` feature reads it: a shipped
/// binary can't be pointed at another host through its environment.
fn endpoint_override() -> Option<std::ffi::OsString> {
    cfg!(feature = "test-hooks")
        .then(|| std::env::var_os("SSOXY_ENDPOINT"))
        .flatten()
}

/// Where the host of the extension in `browser` may listen, best first: the host takes the first,
/// and `run` tries each in turn. `None` is the endpoint of an extension in a browser ssoxy doesn't
/// recognize.
/// `SSOXY_ENDPOINT` replaces them, so tests can run their own hosts: `<it>-<browser>`, and itself
/// for `None`.
fn endpoints(browser: Option<HostBrowser>) -> io::Result<Vec<std::path::PathBuf>> {
    if let Some(mut p) = endpoint_override() {
        if let Some(b) = browser {
            p.push(format!("-{}", b.name()));
        }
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
            .map(|d| d.join("ssoxy-extension").join(socket(browser)))
            .collect())
    }
    #[cfg(windows)]
    {
        // Pipe names are global to the machine; the SID keeps each user's apart.
        let browser = browser.map(|b| format!("-{}", b.name()));
        Ok(vec![
            format!(
                r"\\.\pipe\ssoxy-extension-{}{}",
                win::UserSid::current()?.string()?,
                browser.unwrap_or_default()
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

/// The socket's file name for `browser`'s host: `chrome.sock`, or `host.sock` for an extension in
/// a browser ssoxy doesn't recognize.
#[cfg(unix)]
fn socket(browser: Option<HostBrowser>) -> String {
    format!("{}.sock", browser.map_or("host", HostBrowser::name))
}

/// Where the host of `browser`'s extension listens when a sandboxed browser started it, seen from
/// outside: the browser snap's runtime directory, and the browser Flatpak's, which the app sees as
/// `run` itself. Only browsers': any other snap or Flatpak app of this user could listen in its own
/// and pose as the host. `None`, an extension in a browser ssoxy doesn't recognize, may be in any.
// shortcut: a parallel snap instance (snap.chromium_<key>) isn't looked in; list `run` if one shows up.
#[cfg(unix)]
fn sandboxed(run: &std::path::Path, browser: Option<HostBrowser>) -> Vec<std::path::PathBuf> {
    use clap::ValueEnum;
    let browsers: Vec<_> = HostBrowser::value_variants()
        .iter()
        .filter(|b| browser.is_none_or(|o| o == **b))
        .collect();
    let snaps = browsers
        .iter()
        .filter_map(|b| Some(run.join(format!("snap.{}", b.snap()?))));
    let flatpaks = browsers
        .iter()
        .filter_map(|b| Some(run.join(".flatpak").join(b.flatpak()?.0).join("xdg-run")));
    snaps
        .chain(flatpaks)
        .map(|d| d.join("ssoxy-extension").join(socket(browser)))
        .collect()
}

#[cfg(unix)]
fn connect(browser: Option<HostBrowser>) -> io::Result<std::os::unix::net::UnixStream> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut paths = endpoints(browser)?;
    if endpoint_override().is_none() {
        paths.extend(sandboxed(format!("/run/user/{uid}").as_ref(), browser));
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
        if ssoxy_endpoint::peer_uid(&conn)? != uid {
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

#[cfg(windows)]
fn connect(browser: Option<HostBrowser>) -> io::Result<std::fs::File> {
    let name = endpoint(browser)?;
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
    fn the_page_for_the_user_opens_in_the_browser_the_extension_runs_in() {
        use ssoxy_core::config::BrowserKind;
        assert_eq!(
            login_browser(Some(HostBrowser::Brave)),
            Some(BrowserKind::Brave)
        );
        assert_eq!(sign_in_in(Some(HostBrowser::Brave)).browser, "Brave");
        // Unknown: the system's default browser, and the generic name.
        assert_eq!(login_browser(None), None);
        assert_eq!(sign_in_in(None).browser, "your browser");
    }

    #[test]
    fn the_no_cookies_hint_names_the_parent_domain_to_allow_or_none() {
        // The host, then the parent domain and the pattern its button in the popup names.
        for (host, parent) in [
            ("a.example.org", Some(("example.org", "*.example.org"))),
            ("a.b.example.org", Some(("example.org", "*.example.org"))),
            ("example.org", None),
            (
                "a.b.example.co.uk",
                Some(("example.co.uk", "*.example.co.uk")),
            ),
            ("example.co.uk", None),
            // Suffixes by explicit rules under the parent, which only the popup's list shows: it
            // offers the parent as a host alone.
            (
                "login.salesforce.com",
                Some(("salesforce.com", "salesforce.com")),
            ),
            ("a.amazonaws.com", Some(("amazonaws.com", "amazonaws.com"))),
            ("a.windows.net", Some(("windows.net", "windows.net"))),
            // A trailing dot names the same host: the popup offers no parent for `example.org`.
            ("example.org.", None),
            ("a.example.org.", Some(("example.org", "*.example.org"))),
            ("localhost", None),
            ("127.0.0.1", None),
        ] {
            let target = Url::parse(&format!("https://{host}/")).unwrap();
            let said = no_cookies(host, &target, " A policy.");
            assert!(said.starts_with(&format!("the browser has no cookies for {host}. ")));
            assert!(said.ends_with(" A policy."), "{said}");
            match parent {
                Some((d, p)) => assert!(
                    said.contains(&format!(
                        "allow `{p}` in the ssoxy popup (\"Also allow {p}\" next to the host, or \"Allow {p} instead\"; it covers every cookie of {d}"
                    )),
                    "{host}: {said}"
                ),
                None => assert!(!said.contains("Also allow"), "{host}: {said}"),
            }
        }
    }

    #[test]
    fn what_ssoxy_sees_names_each_browser_and_its_extension() {
        let up = |browser, version: Option<&str>, protocol| Connected {
            browser,
            version: version.map(str::to_owned),
            protocol,
        };
        let brave = HostBrowser::Brave.kind().name();
        let none = sees(&[]);
        assert!(
            none.starts_with("What ssoxy sees: the ssoxy extension is connected in no browser; "),
            "{none}"
        );
        let two = sees(&[
            up(
                Some(HostBrowser::Brave),
                Some(MIN_EXTENSION),
                Some(PROTOCOL),
            ),
            up(None, None, None),
        ]);
        let want = format!(
            "What ssoxy sees: the ssoxy extension is connected in {brave} (extension {MIN_EXTENSION}) and "
        ) + &format!(
            "a browser that doesn't say which it is (extension of unknown version, which doesn't speak ssoxy's protocol {PROTOCOL}: update it, or restart the browser if ssoxy was just updated); "
        );
        assert!(two.starts_with(&want), "{two}");
        assert!(two.ends_with('.'), "{two}");
        // One older than this ssoxy needs says so, and which version to update to.
        let edge = HostBrowser::Edge.kind().name();
        let old = sees(&[up(Some(HostBrowser::Edge), Some("0.0.2"), Some(PROTOCOL))]);
        let want = format!(
            "What ssoxy sees: the ssoxy extension is connected in {edge} (extension 0.0.2, older \
             than the {MIN_EXTENSION} that this ssoxy needs: update it); "
        );
        assert!(old.starts_with(&want), "{old}");
        assert_eq!(join(&["a".into()]), "a");
        assert_eq!(join(&["a".into(), "b".into()]), "a and b");
        assert_eq!(join(&["a".into(), "b".into(), "c".into()]), "a, b and c");
    }

    #[test]
    fn frames_round_trip_with_a_native_endian_length() {
        let framed = encode(br#"{"a":1}"#);
        assert_eq!(&framed[..4], &7u32.to_ne_bytes());
        let mut r = &framed[..];
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_frame(&mut r).unwrap(), None, "clean end of stream");
    }

    #[test]
    fn a_request_asks_for_the_popup_only_when_it_may() {
        let cookies = serde_json::json!({ "type": "cookies", "url": "https://a.example/" });
        assert_eq!(
            prompting(&cookies, false),
            cookies,
            "nothing is added when ssoxy may not ask"
        );
        let asking = prompting(&cookies, true);
        assert_eq!(asking["prompt"], true);
        assert_eq!(asking["type"], "cookies");
        assert_eq!(asking["url"], "https://a.example/");
        // Only with dialogs on and ssoxy allowed to open things.
        assert!(prompts(true, false));
        assert!(
            !prompts(false, false),
            "--ask never, CI, or a command that starts no dialogs"
        );
        assert!(!prompts(true, true), "--no-open or SSOXY_NO_OPEN");
        assert!(!prompts(false, true));
        // Dialogs start off in a process that never called `ask::init`, as these tests are.
        assert!(!may_prompt());
    }

    /// ADR 0066: the first look at a site, which may load with no session, never opens the popup;
    /// a request that doesn't say asks as before.
    #[test]
    fn a_request_that_says_no_popup_keeps_it() {
        let read = serde_json::json!({ "type": "read", "prompt": false });
        for may in [true, false] {
            assert_eq!(with_prompt(&read, may)["prompt"], false);
        }
        let plain = serde_json::json!({ "type": "read" });
        assert_eq!(with_prompt(&plain, true)["prompt"], true);
        assert_eq!(with_prompt(&plain, false), plain);
        // A read carries it to the top of the request, where the extension looks.
        let url = Url::parse("https://a.example/").unwrap();
        let said = read_request(&url, &serde_json::json!({ "keep": false, "prompt": false }));
        assert_eq!(said["prompt"], false);
        assert_eq!(said["type"], "read");
        let silent = read_request(&url, &serde_json::json!({ "keep": false }));
        assert!(silent.get("prompt").is_none() && silent.get("front").is_none());
        // So does the look that brings the browser forward (ADR 0103), and the cookies' one.
        let front = read_request(&url, &serde_json::json!({ "front": true }));
        assert_eq!(front["front"], true);
        assert_eq!(cookies_request(&url, true)["front"], true);
        assert!(cookies_request(&url, false).get("front").is_none());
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

    /// A `site_not_allowed` answer for a host that a browser policy keeps from the extension tells
    /// the user the policy, not "click Allow": the click can't help (`policy_blocks` comes first).
    #[test]
    fn a_blocking_policy_comes_before_the_click_that_allows_the_site() {
        let click = || "allow ci.example.com in the extension".to_owned();
        let policy = |everywhere| {
            Some(Blocked {
                everywhere,
                why: "your organization keeps browser extensions away from ci.example.com".into(),
            })
        };
        // No policy: it is the user's click, and the answer is `NotAllowed`.
        let e = read_error(code::SITE_NOT_ALLOWED, click(), None, || None);
        assert!(e.downcast_ref::<NotAllowed>().is_some(), "{e:#}");
        // A policy in every browser: that alone, with no click and not `NotAllowed`.
        let e = read_error(code::SITE_NOT_ALLOWED, click(), None, || policy(true));
        assert!(e.downcast_ref::<NotAllowed>().is_none(), "{e:#}");
        assert_eq!(
            e.to_string(),
            "your organization keeps browser extensions away from ci.example.com."
        );
        // A policy in some: the click is still the step in the browser without it, and the policy
        // is told beside it, so an MCP server's host is told to click Allow.
        let e = read_error(code::SITE_NOT_ALLOWED, click(), None, || policy(false));
        assert!(e.downcast_ref::<NotAllowed>().is_some(), "{e:#}");
        assert!(
            e.to_string()
                .starts_with("allow ci.example.com in the extension")
                && e.to_string().ends_with("away from ci.example.com."),
            "{e:#}"
        );
        assert!(starts_with(e, true).is::<NotReady>());
        // An extension too old to answer says so, and no policy is looked for.
        let e = read_error(code::UNSUPPORTED, "no".into(), None, || {
            panic!("a policy is no cause of an old extension")
        });
        assert!(e.to_string().contains("update it"), "{e:#}");
    }

    /// What an MCP server's host is told, by cause: each has its own fixed words, which name the
    /// step and hold no path, endpoint or OS text.
    #[test]
    fn every_cause_the_user_fixes_has_words_of_its_own() {
        let ask = |e: &anyhow::Error| e.downcast_ref::<Unavailable>().unwrap().ask.clone();
        // The browser didn't answer: try again, as at the start of a desktop session.
        let e = read_error(
            code::NO_ANSWER,
            "the ssoxy native host closed the connection without answering".into(),
            None,
            || None,
        );
        assert!(
            ask(&e).contains("did not answer") && ask(&e).contains("try again"),
            "{e:#}"
        );
        assert!(!ask(&e).contains("closed the connection"), "{e:#}");
        // An old extension, and a version the two sides can't talk in: what to update.
        let e = read_error(code::UNSUPPORTED, "no such type".into(), None, || {
            panic!("a policy is no cause of an old extension")
        });
        assert!(
            ask(&e).contains("too old") && ask(&e).contains("update it"),
            "{e:#}"
        );
        let e = read_error(
            code::PROTOCOL_MISMATCH,
            "the extension in Chrome speaks protocol 3: update ssoxy".into(),
            None,
            || None,
        );
        assert!(
            ask(&e).starts_with("The extension in Chrome speaks protocol 3"),
            "{e:#}"
        );
        // A policy that surely keeps the extension from the site.
        let policy = || {
            Some(Blocked {
                everywhere: true,
                why: "your organization keeps browser extensions away from ci.example.com".into(),
            })
        };
        let e = read_error(code::NO_ANSWER, "gone".into(), None, policy);
        assert!(ask(&e).contains("browser policies stop"), "{e:#}");
        assert!(ask(&e).contains(policy::DOC), "{e:#}");
        // Anything else the extension says: its code, and its text for stderr.
        let e = read_error("failed", "boom at /home/someone".into(), None, || None);
        assert!(
            ask(&e).contains("(failed)") && !ask(&e).contains("someone"),
            "{e:#}"
        );
        assert!(e.to_string().contains("boom at /home/someone"), "{e:#}");
        // Several browsers: the names to pass, with no browser to start.
        let words = several(&[Some(HostBrowser::Chrome), Some(HostBrowser::Edge)]);
        assert!(
            sentence(&words).starts_with("The ssoxy extension is connected in Chrome and Edge")
        );
        assert!(sentence(&words).contains("--browser chrome|edge"));
        // Nothing listens: the browser to start, or another user's endpoint.
        let gone = io::Error::from(io::ErrorKind::NotFound);
        assert!(closed_ask(&gone, "Chrome").starts_with("Start Chrome"));
        let theirs = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(closed_ask(&theirs, "Chrome").starts_with("Another user owns"));
    }

    /// An MCP server starts for what the user fixes outside ssoxy; a command stops, except for a
    /// browser that isn't running yet.
    #[test]
    fn a_command_stops_where_an_mcp_server_starts() {
        let hard = || Unavailable::hard("its own words", "What to do");
        let soft = || Unavailable::soft("its own words", "What to do");
        let allow = || anyhow::Error::from(NotAllowed("click Allow".into()));
        assert!(not_running(&soft()));
        assert!(!not_running(&hard()), "not a closed browser");
        let class = |e: anyhow::Error| {
            (
                e.is::<NotReady>(),
                e.downcast_ref::<NotConnected>()
                    .map(|n| (n.ask.clone(), n.stops)),
                e.is::<NotAllowed>(),
            )
        };
        let (not_ready, connected, plain) = class(starts_with(hard(), true));
        assert!(!not_ready && !plain, "an MCP server starts");
        assert_eq!(connected, Some(("What to do".into(), false)));
        // A command stops, but the error is typed all the same: a read after a start says `ask`.
        let (_, connected, _) = class(starts_with(hard(), false));
        assert_eq!(
            connected,
            Some(("What to do".into(), true)),
            "a command stops"
        );
        let (_, connected, _) = class(starts_with(soft(), false));
        assert_eq!(
            connected,
            Some(("What to do".into(), false)),
            "a closed browser starts it"
        );
        assert!(
            class(starts_with(allow(), true)).0,
            "not allowed starts too"
        );
        assert!(class(starts_with(allow(), false)).2, "and stops a command");
        // `download` goes on with no session only where the browser couldn't be asked (ADR 0106).
        let unasked = |e| {
            let e = starts_with(e, true);
            e.downcast_ref::<NotConnected>().unwrap().unasked
        };
        assert!(unasked(soft()));
        assert!(unasked(Unavailable::hard("its own words", NO_ANSWER_ASK)));
        assert!(!unasked(hard()), "something to fix first");
        // Anything else is as it was.
        let other = anyhow::anyhow!("a malformed answer");
        assert_eq!(starts_with(other, true).to_string(), "a malformed answer");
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
        let sock = |d: &str, f: &str| run.join(d).join("ssoxy-extension").join(f);
        let found = sandboxed(run, None);
        assert!(found.contains(&sock("snap.chromium", "host.sock")));
        assert!(found.contains(&sock("snap.brave", "host.sock")));
        assert!(found.contains(&sock(".flatpak/org.chromium.Chromium/xdg-run", "host.sock")));
        assert!(found.contains(&sock(".flatpak/com.google.Chrome/xdg-run", "host.sock")));
        assert_eq!(found.len(), 6, "two snaps and four Flatpaks: {found:?}");
        // A browser's own host listens only in that browser's sandbox.
        assert_eq!(
            sandboxed(run, Some(HostBrowser::Brave)),
            [
                sock("snap.brave", "brave.sock"),
                sock(".flatpak/com.brave.Browser/xdg-run", "brave.sock")
            ]
        );
        assert_eq!(
            sandboxed(run, Some(HostBrowser::Chrome)),
            [sock(".flatpak/com.google.Chrome/xdg-run", "chrome.sock")]
        );
        // Brave Origin has no snap or Flatpak (Snap Store and Flathub, 2026-12-17).
        assert!(sandboxed(run, Some(HostBrowser::BraveOrigin)).is_empty());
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
    fn says_how_to_pick_one_of_several_extensions() {
        use HostBrowser::*;
        assert_eq!(
            several(&[Some(Chrome), Some(Edge), Some(Brave)]),
            "the ssoxy extension is connected in Chrome, Edge and Brave: pick one with --browser \
             chrome|edge|brave, or with \"browser\" in the config file (for all sites, or one)"
        );
        let old = several(&[Some(Chrome), None]);
        assert!(
            old.starts_with("the ssoxy extension is connected in Chrome and a browser whose")
                && old.ends_with("and ssoxy won't pick one by itself: pass --browser chrome"),
            "{old}"
        );
        assert_eq!(
            elsewhere(Edge, &[Some(Chrome)], false),
            "the ssoxy extension is not connected in Edge, only in Chrome. Start Edge if it has \
             the extension, or pass --browser chrome to use another"
        );
        let only_old = elsewhere(Edge, &[None], false);
        assert!(
            only_old.ends_with("Start Edge if it has the extension"),
            "{only_old}"
        );
        let too_old = elsewhere(Edge, &[None], true);
        assert!(
            too_old.contains("is too old for ssoxy ")
                && too_old.contains(
                    "which is why it doesn't say its browser: if it is Edge's, update it"
                ),
            "{too_old}"
        );
    }

    #[test]
    fn an_answer_that_never_came_is_no_answer_for_whoever_asked() {
        let e = anyhow::anyhow!("the ssoxy native host closed the connection without answering");
        // The way `exchange` reads what the connection gave: nothing is `no_answer`.
        let got = settled(answer_of(Err(e)), "act", None).unwrap_err();
        let failed = got.downcast_ref::<ExtensionFailed>().expect("typed");
        assert_eq!(failed.code, code::NO_ANSWER);
        assert_eq!(failed.what, "act");
        assert!(failed.message.contains("closed the connection"), "{failed}");
        // Nor does one that can't be read say what the extension did.
        let got = settled(answer_of(Ok(b"{".to_vec())), "act", None).unwrap_err();
        let failed = got.downcast_ref::<ExtensionFailed>().expect("typed");
        assert_eq!(failed.code, code::NO_ANSWER);
        assert!(failed.message.contains("malformed"), "{failed}");
    }

    #[test]
    fn an_error_answer_is_known_by_its_code_never_its_text() {
        let error = |code: &str, text: &str| {
            let reply = serde_json::json!({ "type": "error", "code": code, "error": text });
            match said(reply) {
                Said::Error { code, text, .. } => (code, text),
                Said::Answer(a) => panic!("answered {a}"),
            }
        };
        assert_eq!(
            error(code::SITE_NOT_ALLOWED, "anything at all"),
            (
                code::SITE_NOT_ALLOWED.to_owned(),
                "anything at all".to_owned()
            )
        );
        // A text that reads like a refusal, under another code, is not one.
        let (c, _) = error(
            "tab_gone",
            "the ssoxy extension is not allowed to read pages for a.test",
        );
        assert_eq!(c, "tab_gone");
        let e = refusal(
            code::SITE_NOT_ALLOWED,
            "allow it".to_owned(),
            "read the page",
            None,
            None,
        );
        assert!(e.is::<NotAllowed>(), "{e:#}");
        assert_eq!(e.to_string(), "allow it");
        let e = refusal(code::TAB_GONE, "gone".to_owned(), "act", None, None);
        let failed = e.downcast_ref::<ExtensionFailed>().unwrap();
        assert_eq!(
            (failed.code.as_str(), failed.message.as_str()),
            ("tab_gone", "gone")
        );
        assert_eq!(
            e.to_string(),
            "the ssoxy browser extension could not act: gone"
        );
        // What the extension doesn't know names the browser to update it in.
        let e = refusal(
            code::UNSUPPORTED,
            "no such type".to_owned(),
            "act",
            Some(HostBrowser::Edge),
            None,
        );
        assert_eq!(
            e.to_string(),
            "the ssoxy extension in Edge is too old to act: update it (no such type)"
        );
        // The host's own words already say who updates.
        let e = refusal(
            code::PROTOCOL_MISMATCH,
            "update ssoxy".to_owned(),
            "act",
            None,
            None,
        );
        assert_eq!(e.to_string(), "update ssoxy");
    }

    /// What the host saw comes with the error; an older host's reply says nothing.
    #[test]
    fn what_the_host_saw_of_the_computer_comes_with_the_error() {
        let failed = |reply| {
            let e = answered(reply, "read the page").unwrap_err();
            e.downcast_ref::<ExtensionFailed>().unwrap().computer
        };
        let mut reply = serde_json::json!({
            "type": "error", "code": code::NO_ANSWER, "error": "did not answer",
        });
        assert_eq!(failed(reply.clone()), None);
        reply["computer"] = serde_json::json!({ "locked": true, "page_loads": 3, "new": 1 });
        let seen = failed(reply).unwrap();
        assert_eq!(
            (seen.locked, seen.page_loads, seen.display_off),
            (Some(true), Some(3), None)
        );
    }

    #[test]
    fn an_answer_without_a_type_is_an_answer_and_an_untyped_error_a_failure() {
        let answer = said(serde_json::json!({ "cookies": [] }));
        assert!(matches!(answer, Said::Answer(_)));
        // Its text is not read, even when it reads like a refusal.
        let refused = said(serde_json::json!({
            "error": "the ssoxy extension is not allowed to read cookies for a.test"
        }));
        assert!(matches!(&refused, Said::Error { code, .. } if code == "failed"));
    }

    #[test]
    fn parses_a_cookies_answer() {
        let r: Reply = serde_json::from_str(r#"{"type":"cookies","cookies":[]}"#).unwrap();
        assert!(r.cookies.is_empty());
    }
}
