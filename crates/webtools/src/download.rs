//! `download`: one file to disk, by ssoxy's own request (ADR 0099): with the user's session on a
//! host of `allow`, else with none and kept to public addresses. Never a tab or a download in
//! their browser, and the file is never opened or run.

use crate::browser::Scope;
use crate::failure::{Code, Failure, Reason};
use crate::page::{asks_for_password, short};
use crate::quiet::{HOPS, Quiet, is_attachment, location, media_type};
use crate::tools::loads_by;
use anyhow::{Context as _, Result, anyhow, bail};
use futures_util::StreamExt as _;
use serde::Serialize;
use ssoxy_core::allow::{Allow, load_waiting};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::{CookieSource, NoCookies, NotConnected};
use ssoxy_core::limits::Limits;
use ssoxy_core::log::redact_url;
use ssoxy_core::settings::Config;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// The largest file it saves.
const MAX: u64 = 1 << 30;
/// The longest the server may say nothing.
const IDLE: Duration = Duration::from_secs(60);
/// The longest file name it writes, in bytes: under every file system's limit, ` (999)` included.
const NAME_MAX: usize = 150;

/// What a download needs to know of this run.
pub struct Downloads {
    /// The config file, read at each call: the user can add to `allow` while a server runs.
    pub(crate) config: PathBuf,
    /// Where the MCP tool saves.
    pub(crate) folder: PathBuf,
    /// Where the user's cookies are read. `None` under `capture`, which would take a tab.
    pub(crate) cookies: Option<Arc<dyn CookieSource>>,
    /// The browser whose Chrome version the request says it is.
    pub(crate) browser: BrowserKind,
    /// The sites only the user's browser may request (ADR 0085).
    pub(crate) walled: Scope,
    /// Wait for the user's **Allow** in the extension, as `ssoxy run` does (ADR 0049). Not over
    /// MCP, whose `request_access` asks.
    pub(crate) attended: bool,
    /// The local log.
    pub(crate) log: PathBuf,
    /// The addresses a request with no session may reach whatever their range: a test's server.
    #[cfg(test)]
    pub(crate) reachable: &'static [&'static str],
    /// The DER certificate to trust, of a test's TLS server.
    #[cfg(test)]
    pub(crate) root: Option<Vec<u8>>,
}

/// Where the file goes. No existing file is ever written over.
pub(crate) enum Dest {
    /// Into this folder, under the file's own name.
    In(PathBuf),
    /// Into this folder, under the end of the address given, as `curl -O` names it: a name the
    /// server chose could plant a `CLAUDE.md` or a `Makefile` where the user works.
    Typed(PathBuf),
    /// As exactly this new file.
    As(PathBuf),
}

/// A file on disk.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Saved {
    /// Where it is on this machine.
    pub path: String,
    /// Its size in bytes.
    pub size: u64,
    /// What the server says it is, such as `application/pdf`: not checked.
    #[serde(rename = "type")]
    pub kind: String,
    /// The host it came from, after redirects.
    pub host: String,
    /// Whether the user's cookies went with the request that got it.
    pub session: bool,
    /// Something to know about this file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// The last request of a download.
struct Asked<'a> {
    given: &'a Url,
    at: Url,
    /// Whether `allow` lists the host of the address given.
    mine: bool,
    /// The first host on the way that `allow` lacks: no session went there or after.
    outside: Option<String>,
    /// A redirect went from https to http: no session went there or after.
    plain: bool,
    session: bool,
}

impl Downloads {
    pub(crate) async fn save(&self, url: &str, dest: Dest) -> Result<Saved> {
        // Set when the browser couldn't be asked for the session and the request goes on without
        // it (ADR 0106): how the call fails if that request gives no file.
        let mut unasked = None;
        let got = self.get(url, dest, &mut unasked);
        // An MCP host gives a call up after a while (ADR 0091).
        let got = match loads_by() {
            Some(at) => tokio::time::timeout_at(at, got).await.unwrap_or_else(|_| {
                Err(Failure::new(
                    Code::TimedOut,
                    "the download didn't finish while the call could wait, and nothing was kept",
                )
                .agent("Ask the user to run `ssoxy web download URL`, which has no such limit.")
                .into())
            }),
            None => got.await,
        };
        let Some(mut f) = unasked else {
            return got;
        };
        match got {
            Ok(mut saved) => {
                saved.warnings.push(format!(
                    "{}: saved without the user's session, as ssoxy couldn't ask their browser. \
                     If it should be the file they get signed in, download it again once this is \
                     done: {}",
                    saved.host,
                    f.user.unwrap_or_default()
                ));
                Ok(saved)
            }
            Err(e) => {
                let without = Failure::of(&e);
                f.message = format!(
                    "{}. Without their session it could not be downloaded: {}",
                    f.message.trim_end_matches('.'),
                    without.message
                );
                // What the server said holds whoever asked: a 404, or how long to leave it.
                f.status = without.status;
                f.retry_after_s = without.retry_after_s;
                Err(f.into())
            }
        }
    }

    async fn get(&self, url: &str, dest: Dest, unasked: &mut Option<Failure>) -> Result<Saved> {
        let given = Url::parse(url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .ok_or_else(|| {
                Failure::new(
                    Code::InvalidInput,
                    "ssoxy downloads only http and https addresses",
                )
            })?;
        if let Dest::As(path) = &dest {
            // Before any request: a one-time link is not spent on a path that can't take it.
            if path.symlink_metadata().is_ok() {
                return Err(exists(path));
            }
            let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
            if let Some(folder) = folder.filter(|p| !p.is_dir()) {
                let message = format!("`{}` is not a folder", folder.display());
                return Err(Failure::new(Code::InvalidInput, message).into());
            }
        }
        let config = Config::load(&self.config)?;
        let allow = Allow::of(&config)?;
        let limits = Limits::of(&config);
        #[cfg(not(test))]
        let quiet = Quiet::new(self.browser, config.lang.as_deref())?;
        #[cfg(test)]
        let quiet = Quiet::lab(self.browser, self.root.as_deref(), self.reachable)?;
        let mine = allow.allows(given.host_str().unwrap_or_default());
        let mut at = given.clone();
        // The session stops at the first host outside `allow`, and does not come back after it.
        let mut outside = None;
        // Nor after a redirect from https to http, where anyone on the way reads it.
        let mut plain = false;
        let mut read: HashMap<String, bool> = HashMap::new();
        for _ in 0..=HOPS {
            let host = at.host_str().unwrap_or_default().to_owned();
            if self.walled.allows(&host) {
                return Err(Failure::new(
                    Code::Unsupported,
                    format!("{host} turns automated clients away, so ssoxy requests nothing there"),
                )
                .host(&host)
                .agent("Ask the user to download it in their browser, or use another source.")
                .into());
            }
            if outside.is_none() && !allow.allows(&host) {
                outside = Some(host.clone());
            }
            let with_session = outside.is_none() && !plain;
            let mut session = false;
            if with_session {
                limits.check("GET", &at)?;
                if let Some(source) = &self.cookies
                    && unasked.is_none()
                {
                    session = match read.get(&host) {
                        Some(had) => *had,
                        None => {
                            let had = match load_waiting(source, &at, self.attended).await {
                                Ok(found) => {
                                    quiet.seed(&host, &found.cookies);
                                    !found.cookies.is_empty()
                                }
                                Err(e) if e.is::<NoCookies>() => false,
                                Err(e) => {
                                    let may = e.downcast_ref::<NotConnected>();
                                    let may = may.is_some_and(|n| n.unasked);
                                    let e = unread(e, &host);
                                    if !may {
                                        return Err(e);
                                    }
                                    *unasked = Some(Failure::of(&e));
                                    false
                                }
                            };
                            read.insert(host, had);
                            had
                        }
                    };
                }
            }
            // Without the session read, as a host outside `allow`: public addresses only.
            let signed = with_session && unasked.is_none();
            let response = tokio::time::timeout(IDLE, quiet.get(&at, signed))
                .await
                .map_err(|_| silent(&at))?;
            let response = match response {
                // Not the guard's own words, which point to `allow`: this host is in it.
                Err(e)
                    if with_session && !signed && Failure::of(&e).code == Code::SiteNotAllowed =>
                {
                    bail!(
                        "{} is an address on this machine or its network, and without their \
                         session ssoxy reaches public addresses only",
                        at.host_str().unwrap_or_default()
                    )
                }
                response => response?,
            };
            if let Some(to) = location(&response, &at)? {
                plain |= at.scheme() == "https" && to.scheme() == "http";
                at = to;
                continue;
            }
            let asked = Asked {
                given: &given,
                at,
                mine,
                outside,
                plain,
                session,
            };
            let saved = keep(response, asked, dest).await?;
            self.record(&given, &saved);
            return Ok(saved);
        }
        bail!(
            "{} redirected more than {HOPS} times",
            short(given.as_str())
        )
    }

    /// The `download` line of the local log (ADR 0044): the address redacted, never the file's
    /// name or a cookie.
    fn record(&self, given: &Url, saved: &Saved) {
        let line = serde_json::json!({
            "at": jiff::Timestamp::now(),
            "url": redact_url(given.as_str()),
            "host": saved.host,
            "size": saved.size,
            "session": saved.session,
        });
        if let Err(e) = ssoxy_core::log::append(&self.log, "download", &line) {
            ssoxy_core::eprintln!("ssoxy: could not write the log: {e:#}");
        }
    }
}

/// Writes the body of `response` where `dest` says, or says why it is no file.
async fn keep(response: wreq::Response, asked: Asked<'_>, dest: Dest) -> Result<Saved> {
    let status = response.status().as_u16();
    if !response.status().is_success() || matches!(status, 204 | 205) {
        return Err(refused(&response, &asked).into());
    }
    let header = |name: wreq::header::HeaderName| {
        let value = response.headers().get(name)?;
        Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
    };
    let kind = header(wreq::header::CONTENT_TYPE)
        .map(|v| media_type(&v))
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    if kind.contains("html") && !is_attachment(&response) {
        return Err(web_page(response, &asked).await);
    }
    let disposition = header(wreq::header::CONTENT_DISPOSITION);
    let host = asked.at.host_str().unwrap_or_default().to_owned();
    let too_large = || {
        let message = format!(
            "{} is larger than ssoxy downloads ({} MiB)",
            short(asked.at.as_str()),
            MAX >> 20
        );
        Failure::new(Code::Unsupported, message).host(&host)
    };
    if response.content_length().is_some_and(|n| n > MAX) {
        return Err(too_large().into());
    }
    let (mut file, path) = match &dest {
        Dest::In(folder) => create_in(folder, &file_name(disposition.as_deref(), &asked.at))?,
        Dest::Typed(folder) => create_in(folder, &file_name(None, asked.given))?,
        Dest::As(path) => (create(path)?.ok_or_else(|| exists(path))?, path.clone()),
    };
    // Gone again unless the whole body lands: on an error, and when the call is dropped.
    let mut partial = Partial(Some(path.clone()));
    let mut chunks = response.bytes_stream();
    let mut size = 0u64;
    while let Some(chunk) = tokio::time::timeout(IDLE, chunks.next())
        .await
        .map_err(|_| silent(&asked.at))?
    {
        // Not the error's words: they may name the address, query and all.
        let chunk = chunk.map_err(|_| {
            anyhow!(
                "{} broke off before the end, and nothing was kept",
                short(asked.at.as_str())
            )
        })?;
        size += chunk.len() as u64;
        if size > MAX {
            return Err(too_large().into());
        }
        file.write_all(&chunk)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    drop(file);
    partial.0 = None;
    // Windows warns before it runs a file marked as from the internet, as a browser marks it.
    #[cfg(windows)]
    {
        let mut mark = path.clone().into_os_string();
        mark.push(":Zone.Identifier");
        let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    Ok(Saved {
        path: std::path::absolute(&path)?.display().to_string(),
        size,
        kind,
        host,
        session: asked.session,
        warnings: Vec::new(),
    })
}

/// An answer that gave no file.
fn refused(response: &wreq::Response, asked: &Asked<'_>) -> Failure {
    let status = response.status().as_u16();
    let at = short(asked.at.as_str());
    let host = asked.at.host_str().unwrap_or_default();
    let answered = format!("{at} answered HTTP {status}");
    if matches!(status, 401 | 403) {
        let mut f = match &asked.outside {
            Some(outside) => not_sent(&answered, outside),
            None if asked.plain => left_https(&answered, host),
            None => Failure::needs_user(
                Reason::SignIn,
                match asked.session {
                    true => format!("{answered}: your session doesn't open it"),
                    false => format!("{answered}, and ssoxy found no session to send it"),
                },
            )
            .host(host)
            .agent("Ask the user (see `user`), then call again.")
            .user(format!(
                "sign in to {host} in your browser, with an account that may get the file."
            )),
        };
        f.status = Some(status);
        return f;
    }
    let mut f = match status {
        404 | 410 => Failure::new(Code::NotFound, answered),
        429 => {
            let mut f = Failure::new(Code::RateLimited, answered)
                .agent("Leave the site alone for `retry_after_s` seconds.");
            f.retry_after_s = (response.headers().get(wreq::header::RETRY_AFTER))
                .and_then(|v| v.to_str().ok()?.parse().ok())
                .or(Some(60));
            f
        }
        _ => Failure::new(Code::HttpStatus, answered),
    };
    // A private file often answers 404 to a visitor with no session.
    let why = match &asked.outside {
        Some(outside) => Some(format!("`allow` lacks {outside}")),
        None => asked.plain.then(|| LEFT_HTTPS.to_owned()),
    };
    if let Some(why) = why {
        f.message = format!("{}. ssoxy sent no session: {why}", f.message);
    }
    f.status = Some(status);
    f.host(host)
}

/// What needs the session, past `host`, which `allow` doesn't list.
fn not_sent(what: &str, host: &str) -> Failure {
    Failure::new(
        Code::SiteNotAllowed,
        format!("{what}, and ssoxy sent no session: `allow` lacks {host}"),
    )
    .host(host)
    .agent("Ask the user with `request_access`, then call again, or use another source.")
    .user(format!(
        "should ssoxy use your browser session for {host}? If so, run `{}`",
        ssoxy_core::allow::add_command(host)
    ))
}

const LEFT_HTTPS: &str = "a redirect went from https to http";

/// What needs the session, past a redirect that left https: signing in again would not help.
fn left_https(what: &str, host: &str) -> Failure {
    Failure::new(
        Code::Unsupported,
        format!("{what}, and ssoxy sent no session: {LEFT_HTTPS}"),
    )
    .host(host)
    .agent("Download the file's https address, or ask the user to get it in their browser.")
}

/// HTML that is not an attachment is a page, never saved: a sign-in page would pass for the file.
async fn web_page(response: wreq::Response, asked: &Asked<'_>) -> anyhow::Error {
    let at = short(asked.at.as_str());
    let read = crate::quiet::page(response, asked.at.clone());
    let read = tokio::time::timeout(IDLE, read).await;
    let page = match read.unwrap_or_else(|_| Err(silent(&asked.at))) {
        Ok(page) => page,
        Err(e) => return e,
    };
    // An address of the user's site that led to another site led to where they sign in.
    let host = asked.at.host_str().unwrap_or_default();
    let signs_in = asks_for_password(&page) || asked.mine && !Scope::site(asked.given).allows(host);
    if !signs_in {
        return Failure::new(
            Code::WrongTool,
            format!("{at} is a web page, not a file: nothing was saved"),
        )
        .host(host)
        .agent("Read it with `fetch`; if it links to the file, download that address.")
        .into();
    }
    let what = format!("{at} is a sign-in page, not a file");
    match &asked.outside {
        Some(outside) if !asked.mine => not_sent(&what, outside).into(),
        _ if asked.plain => left_https(&what, host).into(),
        _ => {
            let site = asked.given.host_str().unwrap_or_default();
            Failure::needs_user(Reason::SignIn, what)
                .host(site)
                .agent("Ask the user (see `user`), then call again.")
                .user(format!("sign in to {site} in your browser."))
                .into()
        }
    }
}

/// The cookies of `host` could not be read.
fn unread(e: anyhow::Error, host: &str) -> anyhow::Error {
    match e.downcast_ref::<NotConnected>() {
        Some(n) => Failure::new(Code::ExtensionNotConnected, n.ask.clone())
            .host(host)
            .user(n.ask.clone())
            .into(),
        None => e,
    }
}

fn silent(at: &Url) -> anyhow::Error {
    Failure::timed_out(format!(
        "{} sent nothing for {} s",
        short(at.as_str()),
        IDLE.as_secs()
    ))
    .into()
}

fn exists(path: &Path) -> anyhow::Error {
    let message = format!(
        "`{}` exists, and ssoxy never writes over a file",
        path.display()
    );
    Failure::new(Code::InvalidInput, message).into()
}

/// A new file at `path`; `None` where something is there already, a link included.
fn create(path: &Path) -> Result<Option<File>> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => Err(e).with_context(|| format!("creating {}", path.display())),
    }
}

/// A new file in `folder` called `name`, or `name (1)` and so on where that is taken.
fn create_in(folder: &Path, name: &str) -> Result<(File, PathBuf)> {
    std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    let (stem, ending) = split(name);
    for n in 0..1000 {
        let path = folder.join(match n {
            0 => name.to_owned(),
            n => format!("{stem} ({n}){ending}"),
        });
        if let Some(file) = create(&path)? {
            return Ok((file, path));
        }
    }
    bail!("{} holds too many files called {name}", folder.display())
}

/// `name` before its ending, and the ending with its dot.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 20 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// The name of the file: what `Content-Disposition` says, else the end of the address.
fn file_name(disposition: Option<&str>, url: &Url) -> String {
    let decoded = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8_lossy()
            .into_owned()
    };
    let said = disposition.and_then(|d| {
        // RFC 6266: `filename*` (RFC 8187, `charset'language'value`) wins.
        let extended = param(d, "filename*").and_then(|v| Some(decoded(v.splitn(3, '\'').nth(2)?)));
        extended.or_else(|| param(d, "filename"))
    });
    let last = || {
        let segment = url.path_segments()?.rfind(|s| !s.is_empty())?;
        Some(decoded(segment))
    };
    clean(&said.or_else(last).unwrap_or_default())
}

/// The value of the parameter `name` of a header, quotes and their escapes removed.
fn param(header: &str, name: &str) -> Option<String> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    let mut chars = header.chars();
    while let Some(c) = chars.next() {
        let part = parts.last_mut()?;
        match c {
            '"' => quoted = !quoted,
            // Only of a quote or a backslash: servers send a Windows path's as it is.
            '\\' if quoted => match chars.next()? {
                c @ ('"' | '\\') => part.push(c),
                c => part.extend(['\\', c]),
            },
            ';' if !quoted => parts.push(String::new()),
            c => part.push(c),
        }
    }
    parts.iter().skip(1).find_map(|part| {
        let (key, value) = part.split_once('=')?;
        let value = value.trim();
        (key.trim().eq_ignore_ascii_case(name) && !value.is_empty()).then(|| value.to_owned())
    })
}

/// `name` as a plain file name: no folder, nothing a file system refuses or hides, no character
/// that could pass for another ending or run in a shell's double quotes, and not too long.
fn clean(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '$' | '`' => '_',
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => '_',
            '\u{feff}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Not hidden, and never read as a flag.
    let name = name.trim_start_matches(['.', ' ', '-']);
    let (stem, ending) = split(name);
    let mut cut = (NAME_MAX - ending.len()).min(stem.len());
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    let name = format!("{}{ending}", &stem[..cut]);
    let name = name.trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return "download".to_owned();
    }
    // Windows takes these for a device, whatever the ending.
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_ascii_uppercase();
    let numbered = (device
        .strip_prefix("COM")
        .or_else(|| device.strip_prefix("LPT")))
    .is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric));
    match numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&device.as_str()) {
        true => format!("_{name}"),
        false => name.to_owned(),
    }
}

/// A file being written, deleted when dropped with its path still set.
struct Partial(Option<PathBuf>);

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::golden;
    use ssoxy_core::cookie::{Cookie, Found};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[test]
    fn a_name_from_a_server_is_only_ever_a_plain_file_name() {
        let url = Url::parse("https://a.example/files/r%C3%A9sum%C3%A9.pdf?token=1").unwrap();
        let named = |d: &str| file_name(Some(d), &url);
        assert_eq!(file_name(None, &url), "résumé.pdf");
        assert_eq!(named("attachment; filename=\"a; b.zip\""), "a; b.zip");
        assert_eq!(
            named("attachment; filename=x.zip; filename*=UTF-8''%E2%82%AC%20rates.csv"),
            "€ rates.csv"
        );
        assert_eq!(
            named(r#"attachment; filename="..\..\evil.exe""#),
            "evil.exe"
        );
        assert_eq!(
            named("attachment; filename*=UTF-8''..%2F..%2F.bashrc"),
            "bashrc"
        );
        assert_eq!(named("inline; filename=-rf"), "rf");
        assert_eq!(named("inline; filename=\"a\u{202e}fdp.exe\""), "a_fdp.exe");
        assert_eq!(named("inline; filename=\"$x `y`.txt\""), "_x _y_.txt");
        assert_eq!(named("inline; filename=\"c:d?.txt. \""), "c_d_.txt");
        assert_eq!(named("inline; filename=con.txt"), "_con.txt");
        assert_eq!(named("inline; filename=Lpt1"), "_Lpt1");
        assert_eq!(named("inline; filename=\"..\""), "download");
        let root = Url::parse("https://a.example/").unwrap();
        assert_eq!(file_name(None, &root), "download");
        let long = named(&format!("inline; filename={}.tar.gz", "é".repeat(200)));
        assert!(long.len() <= NAME_MAX && long.ends_with(".gz"), "{long}");
    }

    /// The session of whoever is signed in: the cookie `sid=s3cret`, on the host asked for.
    struct Session;

    impl CookieSource for Session {
        fn load(&self, target: &Url) -> Result<Found> {
            Ok(Found {
                profile: "test".into(),
                cookies: vec![Cookie {
                    name: "sid".into(),
                    value: "s3cret".into(),
                    domain: target.host_str().unwrap_or_default().into(),
                    path: "/".into(),
                    secure: false,
                    http_only: true,
                    expires: None,
                    partition_key: None,
                }],
                warnings: Vec::new(),
            })
        }
    }

    /// The extension of a browser that can't be asked: closed, or, with `unasked` false, with
    /// something to fix first.
    struct NoBrowser {
        unasked: bool,
    }

    impl CookieSource for NoBrowser {
        fn load(&self, _: &Url) -> Result<Found> {
            Err(NotConnected {
                why: "nothing listens at /home/someone/host.sock".into(),
                ask: "Start Chrome".into(),
                stops: false,
                unasked: self.unasked,
            }
            .into())
        }
    }

    /// What a request asked for, and whether it carried the cookie.
    type Seen = Arc<Mutex<Vec<(String, bool)>>>;

    /// A site on the loopback with a file that is the signed-in user's alone.
    async fn lab(seen: Seen) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0; 8192];
                let n = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let signed_in = request.contains("sid=s3cret");
                seen.lock().unwrap().push((path.to_owned(), signed_in));
                let reply = |status: &str, headers: &str, body: &str| {
                    format!(
                        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\
                         {headers}\r\n{body}",
                        body.len()
                    )
                };
                let file = "Content-Type: application/pdf\r\n\
                            Content-Disposition: attachment; filename=\"report.pdf\"\r\n";
                let html = "Content-Type: text/html\r\n";
                let said = match path.split('?').next().unwrap_or_default() {
                    "/open" => reply("200 OK", "Content-Type: application/zip\r\n", "PK open"),
                    "/go" => reply("302 Found", "Location: /report\r\n", ""),
                    // Out of `allow`, and straight back.
                    "/there" => {
                        let to = format!("Location: http://127.0.0.1:{port}/back\r\n");
                        reply("302 Found", &to, "")
                    }
                    "/back" => {
                        let to = format!("Location: http://localhost:{port}/report\r\n");
                        reply("302 Found", &to, "")
                    }
                    "/away" => {
                        let to = format!("Location: http://localhost:{port}/open\r\n");
                        reply("302 Found", &to, "")
                    }
                    "/report" if signed_in => reply("200 OK", file, "%PDF secret"),
                    "/report" => reply("401 Unauthorized", "", ""),
                    "/expired" => reply("302 Found", "Location: /login\r\n", ""),
                    "/login" => reply("200 OK", html, "<form><input type=password></form>"),
                    "/page" => reply("200 OK", html, "<p>Hello</p>"),
                    // Says more than it sends.
                    "/cut" => format!("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n{file}\r\nhalf"),
                    _ => reply("404 Not Found", "", ""),
                };
                let _ = stream.write_all(said.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        port
    }

    fn downloads(dir: &Path, allow: &str) -> Downloads {
        let config = dir.join("config.jsonc");
        std::fs::write(&config, format!("{{\"allow\": [{allow}]}}")).unwrap();
        Downloads {
            config,
            folder: dir.join("downloads"),
            cookies: Some(Arc::new(Session)),
            browser: BrowserKind::Chrome,
            walled: Scope::default(),
            attended: false,
            log: dir.join("log.jsonl"),
            reachable: &["127.0.0.1"],
            root: None,
        }
    }

    /// An https server that sends its one visitor on to `to`, and the certificate to trust.
    async fn https_redirect(to: String) -> (u16, Vec<u8>) {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let config = rustls::ServerConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let mut stream = acceptor.accept(tcp).await.unwrap();
            let _ = stream.read(&mut [0; 8192]).await;
            let said = format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nConnection: close\r\n\
                 Content-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(said.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
        (port, cert.der().to_vec())
    }

    async fn failed(d: &Downloads, url: &str) -> Failure {
        let got = d.save(url, Dest::In(d.folder.clone())).await;
        Failure::of(&got.expect_err(url))
    }

    fn files(d: &Downloads) -> usize {
        std::fs::read_dir(&d.folder).map_or(0, |f| f.count())
    }

    #[tokio::test]
    async fn a_file_behind_a_sign_in_is_saved_with_the_session_of_an_allowed_site() {
        let port = lab(Seen::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let d = downloads(dir.path(), r#""127.0.0.1""#);
        let url = format!("http://127.0.0.1:{port}/go?token=hunter2");
        let got = d.save(&url, Dest::In(d.folder.clone())).await.unwrap();
        assert_eq!(std::fs::read(&got.path).unwrap(), b"%PDF secret");
        assert_eq!(Path::new(&got.path), d.folder.join("report.pdf"));
        assert_eq!((got.size, got.kind.as_str()), (11, "application/pdf"));
        assert!(got.session);
        #[cfg(windows)]
        {
            let mark = std::fs::read_to_string(format!("{}:Zone.Identifier", got.path));
            assert!(mark.unwrap().contains("ZoneId=3"));
        }
        // A second one gets a name of its own.
        let again = d.save(&url, Dest::In(d.folder.clone())).await.unwrap();
        assert_eq!(Path::new(&again.path), d.folder.join("report (1).pdf"));
        let log = std::fs::read_to_string(&d.log).unwrap();
        assert!(log.contains(r#""event":"download""#), "{log}");
        assert!(log.contains("/go?\u{2026}"), "{log}");
        assert!(!log.contains("hunter2") && !log.contains("s3cret"), "{log}");
        let path = "report.pdf".to_owned();
        golden("web_download", true, &Saved { path, ..got }, &[]);
    }

    #[tokio::test]
    async fn the_session_stops_at_a_host_outside_allow() {
        let seen = Seen::default();
        let port = lab(seen.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        // Nothing allowed: a public file loads with no cookie, a private one says what to do.
        let d = downloads(dir.path(), "");
        let open = format!("http://127.0.0.1:{port}/open");
        let got = d.save(&open, Dest::In(d.folder.clone())).await.unwrap();
        assert!(!got.session);
        let f = failed(&d, &format!("http://127.0.0.1:{port}/report")).await;
        assert_eq!((f.code, f.status), (Code::SiteNotAllowed, Some(401)), "{f}");
        assert!(f.user.unwrap().contains("allow add 127.0.0.1"));
        assert!(seen.lock().unwrap().iter().all(|(_, signed_in)| !signed_in));
        // A redirect from an allowed host to this machine by another name is refused.
        let d = downloads(dir.path(), r#""127.0.0.1""#);
        let f = failed(&d, &format!("http://127.0.0.1:{port}/away")).await;
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        assert_eq!(seen.lock().unwrap().last().unwrap().0, "/away");
    }

    /// ADR 0106: with the browser closed, a public file of an allowed site is saved all the same.
    #[tokio::test]
    async fn a_closed_browser_costs_a_public_file_only_the_session() {
        let seen = Seen::default();
        let port = lab(seen.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let mut d = downloads(dir.path(), r#""127.0.0.1""#);
        d.cookies = Some(Arc::new(NoBrowser { unasked: true }));
        let at = |path: &str| format!("http://127.0.0.1:{port}{path}");
        let got = d.save(&at("/open"), Dest::In(d.folder.clone())).await;
        let got = got.unwrap();
        assert!(!got.session);
        let warned = got.warnings.join(" ");
        assert!(warned.contains("without the user's session"), "{warned}");
        assert!(
            warned.contains("Start Chrome") && !warned.contains("someone"),
            "{warned}"
        );
        // A file that takes the session fails as without the fallback, with why.
        let f = failed(&d, &at("/go")).await;
        assert_eq!(f.code, Code::ExtensionNotConnected, "{f}");
        assert!(f.message.contains("HTTP 401"), "{f}");
        assert_eq!(f.status, Some(401), "{f}");
        assert!(seen.lock().unwrap().iter().all(|(_, signed_in)| !signed_in));
        // What has to be fixed first fails at once, with nothing requested.
        d.cookies = Some(Arc::new(NoBrowser { unasked: false }));
        let before = seen.lock().unwrap().len();
        let f = failed(&d, &at("/open")).await;
        assert_eq!(f.code, Code::ExtensionNotConnected, "{f}");
        assert_eq!(seen.lock().unwrap().len(), before);
        // Without the session an allowed host is reached only at a public address (ADR 0099).
        let mut d = downloads(dir.path(), r#""localhost""#);
        d.cookies = Some(Arc::new(NoBrowser { unasked: true }));
        let f = failed(&d, &format!("http://localhost:{port}/open")).await;
        assert_eq!(f.code, Code::ExtensionNotConnected, "{f}");
        assert!(f.message.contains("public addresses only"), "{f}");
        assert!(!f.message.contains("`allow`"), "{f}");
        assert_eq!(seen.lock().unwrap().len(), before);
        assert_eq!(files(&d), 1);
    }

    #[tokio::test]
    async fn the_session_does_not_come_back_after_leaving_allow() {
        let seen = Seen::default();
        let port = lab(seen.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        // `localhost` is allowed and 127.0.0.1 is not. Back at `localhost` with no session, the
        // request is refused as any anonymous one to this machine is.
        let d = downloads(dir.path(), r#""localhost""#);
        let f = failed(&d, &format!("http://localhost:{port}/there")).await;
        assert_eq!(f.code, Code::SiteNotAllowed, "{f}");
        let asked = [("/there", true), ("/back", false)];
        let asked = asked.map(|(path, signed_in)| (path.to_owned(), signed_in));
        assert_eq!(*seen.lock().unwrap(), asked);
        assert_eq!(files(&d), 0);
    }

    #[tokio::test]
    async fn a_redirect_from_https_to_http_drops_the_session() {
        let seen = Seen::default();
        let plain = lab(seen.clone()).await;
        let (port, root) = https_redirect(format!("http://127.0.0.1:{plain}/report")).await;
        let dir = tempfile::tempdir().unwrap();
        let mut d = downloads(dir.path(), r#""127.0.0.1""#);
        d.root = Some(root);
        let f = failed(&d, &format!("https://127.0.0.1:{port}/file")).await;
        assert_eq!((f.code, f.status), (Code::Unsupported, Some(401)), "{f}");
        assert!(f.message.contains("from https to http"), "{f}");
        assert_eq!(*seen.lock().unwrap(), [("/report".to_owned(), false)]);
        assert_eq!(files(&d), 0);
    }

    #[tokio::test]
    async fn what_is_no_file_leaves_nothing_on_disk() {
        let port = lab(Seen::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let d = downloads(dir.path(), r#""127.0.0.1""#);
        let at = |path: &str| format!("http://127.0.0.1:{port}{path}");
        // A sign-in page where the file should be is the user's to answer.
        let f = failed(&d, &at("/expired")).await;
        let signs_in = (Code::NeedsUser, Some(Reason::SignIn));
        assert_eq!((f.code, f.reason), signs_in, "{f}");
        assert_eq!(failed(&d, &at("/page")).await.code, Code::WrongTool);
        assert_eq!(failed(&d, &at("/gone")).await.code, Code::NotFound);
        let cut = failed(&d, &at("/cut")).await;
        assert!(cut.message.contains("broke off"), "{cut}");
        assert_eq!(files(&d), 0);
        // An existing file is never written over.
        let kept = dir.path().join("kept.pdf");
        std::fs::write(&kept, "mine").unwrap();
        let got = d.save(&at("/report"), Dest::As(kept.clone())).await;
        assert_eq!(Failure::of(&got.unwrap_err()).code, Code::InvalidInput);
        assert_eq!(std::fs::read(&kept).unwrap(), b"mine");
    }

    #[tokio::test]
    async fn a_site_only_the_users_browser_opens_is_never_requested() {
        let seen = Seen::default();
        let port = lab(seen.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let mut d = downloads(dir.path(), r#""127.0.0.1""#);
        d.walled = Scope::new(["127.0.0.1".to_owned()]);
        let f = failed(&d, &format!("http://127.0.0.1:{port}/open")).await;
        assert_eq!(f.code, Code::Unsupported, "{f}");
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_taken_name_gets_a_number_and_nothing_is_written_over() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.pdf"), "old").unwrap();
        let (_, path) = create_in(dir.path(), "a.pdf").unwrap();
        assert_eq!(path, dir.path().join("a (1).pdf"));
        assert!(create(&dir.path().join("a.pdf")).unwrap().is_none());
        assert_eq!(std::fs::read(dir.path().join("a.pdf")).unwrap(), b"old");
    }
}
