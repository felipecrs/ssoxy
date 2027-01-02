//! The quiet tier: a page fetched over HTTP with Chrome's TLS and HTTP/2 fingerprint, in place of
//! a browser that starts, renders and is read back (ADR 0058).
//!
//! Under the methods `cookies` and `capture` it is the first try for a page whose content is in the
//! response ([`Quiet::fetch`]). Under `extension` the user's browser loads every page it may, and
//! this client only ever asks with no session at all ([`Anonymous`]): where an address leads, so
//! that no file lands in the user's downloads (ADR 0096), and for a page after the extension
//! refused the site (ADR 0066). [`crate::browser::Browser`] is the only caller, and the
//! source test `tests/no_fallback.rs` keeps it so. It never answers a captcha, a bot check, a
//! sign-in or a consent page: it returns the page as it came, and the tools judge it as they judge
//! a browser's, so those stay `needs_user`. When a response says in its markup that it needs its
//! scripts, the tools load it again in ssoxy's own browser ([`crate::page::needs_scripts`]), or
//! ask the user to allow the site in the extension.
//!
//! One page load per host every 1.5 s and four at a time, as the browser has them; no proxy, no
//! rotation of anything.
use crate::browser::{Load, PACE, Scope, pace};
use crate::page::{Page, Tier};
use anyhow::{Context, Result, anyhow, bail};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};
use futures_util::StreamExt;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::{Host, Url};
use wreq::cookie::Jar;
use wreq::dns::{Addrs, Name, Resolve, Resolving};
use wreq::header::{ACCEPT_LANGUAGE, CONTENT_DISPOSITION, HeaderValue, LOCATION};
use wreq::tls::trust::CertStore;
use wreq_util::{Emulation, Platform, Profile};

/// How many redirects one load follows.
pub(crate) const HOPS: usize = 10;
/// The most of a response's body that is read, as the client hands it over: decoded, so a small
/// archive that unpacks to more stops here. A page past it is no page to parse.
pub(crate) const MAX_BODY: usize = 8 << 20;
/// How much of a page is read for its title, which is in its head.
const TITLE_WITHIN: usize = 64 << 10;
/// How long a connection has to be made.
const CONNECT: Duration = Duration::from_secs(10);
/// How long a page has to arrive, as the browser's own [`LOAD`](crate::browser).
pub(crate) const TOTAL: Duration = Duration::from_secs(25);
/// How long [`Anonymous::landing`] has for all it asks before a tab of the user's browser, which
/// waits for it: it reads headers only (ADR 0096). Once the tab is gone it has [`TOTAL`].
pub(crate) const LOOK: Duration = Duration::from_secs(5);

/// The Chrome versions to send, from wreq-util's profiles. Older than the first is no browser a
/// site still serves, and newer than the last is sent as the last: Chrome's TLS and HTTP/2
/// fingerprint changes rarely, so the nearest profile below the installed version is the nearest
/// match there is (ADR 0058).
const PROFILES: [(u32, Profile); 24] = [
    (126, Profile::Chrome126),
    (127, Profile::Chrome127),
    (128, Profile::Chrome128),
    (129, Profile::Chrome129),
    (130, Profile::Chrome130),
    (131, Profile::Chrome131),
    (132, Profile::Chrome132),
    (133, Profile::Chrome133),
    (134, Profile::Chrome134),
    (135, Profile::Chrome135),
    (136, Profile::Chrome136),
    (137, Profile::Chrome137),
    (138, Profile::Chrome138),
    (139, Profile::Chrome139),
    (140, Profile::Chrome140),
    (141, Profile::Chrome141),
    (142, Profile::Chrome142),
    (143, Profile::Chrome143),
    (144, Profile::Chrome144),
    (145, Profile::Chrome145),
    (146, Profile::Chrome146),
    (147, Profile::Chrome147),
    (148, Profile::Chrome148),
    (149, Profile::Chrome149),
];

/// The profile for a browser at `installed`: the newest that is not newer than it, the oldest when
/// it is older than all, and the newest when its version is unknown.
fn choose(installed: Option<u32>) -> (u32, Profile) {
    let Some(installed) = installed else {
        return PROFILES[PROFILES.len() - 1];
    };
    (PROFILES.iter().rev())
        .find(|(major, _)| *major <= installed)
        .copied()
        .unwrap_or(PROFILES[0])
}

/// The major version of the browser `kind`, as the `Last Version` file of its user data folder
/// says: Chrome writes it there at every start, without ssoxy starting anything. `None` when the
/// file isn't there or isn't a version.
fn installed(kind: BrowserKind) -> Option<u32> {
    let dir = ssoxy_core::browser::default_user_data_dir(kind)?;
    let text = std::fs::read_to_string(dir.join("Last Version")).ok()?;
    text.trim().split('.').next()?.parse().ok()
}

/// What the quiet client trusts: the Mozilla roots wreq bundles, and every root the machine
/// trusts (ADR 0064), so a company's TLS inspection that the browser accepts is accepted here.
/// The machine's store is read as the proxy's client reads it (`SSL_CERT_FILE` and `SSL_CERT_DIR`
/// replace it). Never fewer than the bundled roots: when the store can't be read, a line says so
/// and the client keeps what it had. Verification is never off.
fn platform_roots() -> Option<CertStore> {
    let native = rustls_native_certs::load_native_certs();
    if let Some(first) = native.errors.first() {
        ssoxy_core::eprintln!(
            "ssoxy web: the system's trusted certificates were not all read ({} problems, the first: \
             {first}), so the quiet fetch may not trust a network that inspects TLS",
            native.errors.len()
        );
    }
    match roots_with(native.certs.iter().map(|c| &**c)) {
        Ok(store) => Some(store),
        Err(e) => {
            ssoxy_core::eprintln!("ssoxy web: the quiet fetch uses its bundled certificates: {e}");
            None
        }
    }
}

/// The bundled roots and `extra`, one store.
fn roots_with<'a>(extra: impl Iterator<Item = &'a [u8]>) -> wreq::Result<CertStore> {
    CertStore::from_der_certs(
        (webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter())
            .map(|c| &**c)
            .chain(extra),
    )
}

/// The HTTP client of the quiet tier, and the session cookies it sends.
pub(crate) struct Quiet {
    /// With the jar: for the pages of the hosts that may see the user's session.
    session: wreq::Client,
    /// Without any cookie: for the rest, as the browser's private context has none.
    bare: wreq::Client,
    /// Without any cookie, and unable to reach this machine or its network: for the pages the
    /// user's browser refused (ADR 0066).
    anonymous: wreq::Client,
    /// Without any cookie, and kept off this machine and its network too: for a host outside
    /// `allow` in a load kept public (ADR 0094), where a fake-IP VPN's addresses count as public.
    outside: wreq::Client,
    /// The hosts the anonymous client may reach whatever their address: only a test's, whose server
    /// is on the loopback.
    reachable: Vec<String>,
    jar: Arc<Jar>,
    /// `Accept-Language` for the browser's `--lang`, when the config sets one.
    language: Option<HeaderValue>,
    /// The Chrome major version it sends, and why that one.
    major: u32,
}

impl Quiet {
    /// A client that sends the Chrome nearest to `kind` as installed, in the language the config
    /// asks for.
    pub(crate) fn new(kind: BrowserKind, lang: Option<&str>) -> Result<Quiet> {
        Quiet::on_platform_roots(kind, lang)
    }

    /// The client of a run: trusts the bundled roots and the system's.
    fn on_platform_roots(kind: BrowserKind, lang: Option<&str>) -> Result<Quiet> {
        Quiet::build(kind, lang, platform_roots())
    }

    /// A client that uses wreq's bundled roots, or trusts only the DER certificate `root` when
    /// given: a test's server.
    #[cfg(test)]
    fn with(kind: BrowserKind, lang: Option<&str>, root: Option<&[u8]>) -> Result<Quiet> {
        let roots = match root {
            Some(der) => Some(wreq::tls::trust::CertStore::from_der_certs([der])?),
            None => None,
        };
        Quiet::build(kind, lang, roots)
    }

    /// [`Quiet::with`] whose anonymous client may reach the hosts `reachable` names (such as
    /// `127.0.0.1`) whatever their address: a test's servers on the loopback.
    #[cfg(test)]
    pub(crate) fn with_reachable(kind: BrowserKind, reachable: &[&str]) -> Result<Quiet> {
        Quiet::lab(kind, None, reachable)
    }

    /// [`Quiet::with_reachable`] that, given the DER certificate `root`, trusts only it.
    #[cfg(test)]
    pub(crate) fn lab(kind: BrowserKind, root: Option<&[u8]>, reachable: &[&str]) -> Result<Quiet> {
        let roots = root.map(|der| CertStore::from_der_certs([der]));
        let reachable = reachable.iter().map(|h| (*h).to_owned()).collect();
        Quiet::build_with(kind, None, roots.transpose()?, reachable)
    }

    fn build(kind: BrowserKind, lang: Option<&str>, roots: Option<CertStore>) -> Result<Quiet> {
        Quiet::build_with(kind, lang, roots, Vec::new())
    }

    fn build_with(
        kind: BrowserKind,
        lang: Option<&str>,
        roots: Option<CertStore>,
        reachable: Vec<String>,
    ) -> Result<Quiet> {
        let (major, profile) = choose(installed(kind));
        let platform = match () {
            _ if cfg!(windows) => Platform::Windows,
            _ if cfg!(target_os = "macos") => Platform::MacOS,
            _ => Platform::Linux,
        };
        let jar = Arc::new(Jar::default());
        let build = |cookies: Option<&Arc<Jar>>, resolver: Option<PublicOnly>| {
            let emulation = Emulation::builder()
                .profile(profile)
                .platform(platform)
                .build();
            let mut client = wreq::Client::builder()
                .emulation(emulation)
                // Followed by hand, so a hop out of the session's hosts loses the session.
                .redirect(wreq::redirect::Policy::none())
                // The proxy of a corporate network is the browser's to use: `web.quiet: false`.
                .no_proxy()
                // A refused stream or a GOAWAY is not sent again by the client, outside the pacing.
                .retry(wreq::retry::Policy::never())
                .connect_timeout(CONNECT);
            if let Some(roots) = &roots {
                client = client.tls_cert_store(roots.clone());
            }
            if let Some(resolver) = resolver {
                client = client.dns_resolver(resolver);
            }
            match cookies {
                Some(jar) => client.cookie_provider(jar.clone()),
                None => client,
            }
            .build()
            .context("building the quiet client")
        };
        let public_only = |fake_ip| PublicOnly {
            reachable: reachable.clone(),
            fake_ip,
        };
        Ok(Quiet {
            session: build(Some(&jar), None)?,
            bare: build(None, None)?,
            anonymous: build(None, Some(public_only(false)))?,
            outside: build(None, Some(public_only(true)))?,
            reachable,
            jar,
            // The config's `--lang`, else the machine's own, as the browser's default is.
            language: lang
                .map(str::to_owned)
                .or_else(|| sys_locale::get_locale().filter(|l| real_locale(l)))
                .and_then(|l| accept_language(&l)),
            major,
        })
    }

    /// The Chrome version it sends.
    pub(crate) fn major(&self) -> u32 {
        self.major
    }

    /// Adds `cookies`, the user's session on `host`, to what the session client sends. Cookies
    /// that don't belong to `host`, are partitioned or have expired are left out, as the browser's
    /// copy leaves them out.
    pub(crate) fn seed(&self, host: &str, cookies: &[Cookie]) {
        for c in cookies {
            if c.partition_key.is_some() || !crate::browser::belongs(c, host) {
                continue;
            }
            let Some(line) = set_cookie(c) else { continue };
            let at = format!(
                "{}://{}/",
                if c.secure { "https" } else { "http" },
                c.domain.trim_start_matches('.')
            );
            self.jar.add(line.as_str(), at.as_str());
        }
    }

    /// Deletes every cookie `host` would be sent: the ones [`Quiet::seed`] added and those its
    /// pages set since.
    pub(crate) fn forget(&self, host: &str) {
        let applies = |c: &wreq::cookie::Cookie<'_>| match c.domain() {
            Some(d) => {
                let d = d.trim_start_matches('.');
                host == d || host.ends_with(&format!(".{d}"))
            }
            None => c.host().is_some_and(|h| h.to_string() == host),
        };
        for c in self.jar.get_all().filter(|c| applies(c)) {
            let scope = c.domain().or(Some(host)).unwrap_or_default();
            let at = format!(
                "https://{}{}",
                scope.trim_start_matches('.'),
                c.path().unwrap_or("/")
            );
            self.jar.remove(c.name().to_owned(), at.as_str());
        }
    }

    /// Whether the jar holds a cookie, for tests.
    #[cfg(test)]
    pub(crate) fn cookies(&self) -> usize {
        self.jar.get_all().count()
    }

    /// Loads `url` as `load` says, pacing each host it reaches as the browser does. The page comes
    /// back as the site sent it, whatever its status: judging it is the tools' job. An error is a
    /// failure of the connection (or a body past [`MAX_BODY`]), with no response to judge. The
    /// whole load, redirects and body included, has [`TOTAL`].
    pub(crate) async fn fetch(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
    ) -> Result<Page> {
        self.fetch_within(url, load, paced, TOTAL, false).await
    }

    /// The client as the extension's path may hold it: it loads a page with no session and does
    /// nothing else ([`Anonymous`]).
    pub(crate) fn anonymous(&self) -> Anonymous<'_> {
        Anonymous(self)
    }

    /// [`Quiet::fetch`] with no session at all, for a site the user's browser refused (ADR 0066):
    /// the client has no jar, whatever `load` says, and it refuses the ranges reserved for this
    /// machine and its network, as the extension's gate used to keep it from a page of them. A name
    /// that resolves only to such addresses, or a redirect there, fails the load.
    async fn fetch_anonymous(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
    ) -> Result<Page> {
        self.fetch_within(url, load, paced, TOTAL, true).await
    }

    /// [`Quiet::fetch`] with `total` for the whole load, `anonymous` as [`Quiet::fetch_anonymous`].
    async fn fetch_within(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
        total: Duration,
        anonymous: bool,
    ) -> Result<Page> {
        match tokio::time::timeout(total, self.follow(url, load, paced, anonymous)).await {
            Ok(page) => page,
            Err(_) => Err(anyhow!(
                "{} timed out for the quiet client after {:?} ({HINT_REACH})",
                short(url),
                total
            )),
        }
    }

    async fn follow(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
        anonymous: bool,
    ) -> Result<Page> {
        let mut at = url.clone();
        // The session goes only to the hosts that may see it, and stops at the first that may not.
        let mut bare = load.isolated;
        let mut host = at.host_str().unwrap_or_default().to_owned();
        for hop in 0..=HOPS {
            // A redirect inside a host is the same page load; only a new host is paced, as the
            // caller paced the first.
            let there = at.host_str().unwrap_or_default();
            let kept_public = !anonymous && load.public_outside_scope && !load.scope.allows(there);
            if kept_public && crate::guard::private(&at).await {
                return Err(crate::guard::not_allowed_here(&at));
            }
            if hop > 0 && there != host {
                host = there.to_owned();
                pace(paced, &host, PACE).await;
                bare |= !load.scope.allows(&host);
            }
            let client = match (anonymous, bare) {
                (true, _) => {
                    reach(&at, &self.reachable)?;
                    &self.anonymous
                }
                // Its resolver too: the name may answer differently than it just did.
                (false, _) if kept_public => &self.outside,
                (false, true) => &self.bare,
                (false, false) => &self.session,
            };
            let response = self.send(client, &at).await?;
            if let Some(to) = location(&response, &at)? {
                at = to;
                continue;
            }
            return page(response, at).await;
        }
        bail!(too_many(url))
    }

    /// One request of a download (ADR 0099): with the session client where the user's session
    /// may go, else with no cookie and, as [`Quiet::follow`] keeps such a hop, off this machine and
    /// its network.
    pub(crate) async fn get(&self, at: &Url, session: bool) -> Result<wreq::Response> {
        let client = if session {
            &self.session
        } else {
            let host = at.host_str().unwrap_or_default();
            if !self.reachable.iter().any(|r| r == host) && crate::guard::private(at).await {
                return Err(crate::guard::not_allowed_here(at));
            }
            &self.outside
        };
        // Its own words: `web.quiet`, which a page's failure names, does nothing for a download.
        self.request(client, at).send().await.map_err(|e| {
            let mut cause: &dyn std::error::Error = &e;
            while let Some(next) = cause.source() {
                cause = next;
            }
            let cause = cause.to_string().replace(at.as_str(), "");
            anyhow!(
                "{} could not be requested ({}). ssoxy asks for it directly, with no proxy",
                short(at),
                crate::page::cut(&cause, 200)
            )
        })
    }

    fn request(&self, client: &wreq::Client, at: &Url) -> wreq::RequestBuilder {
        let request = client.get(at.as_str());
        match &self.language {
            Some(language) => request.header(ACCEPT_LANGUAGE, language.clone()),
            None => request,
        }
    }

    async fn send(&self, client: &wreq::Client, at: &Url) -> Result<wreq::Response> {
        let request = self.request(client, at);
        request.send().await.map_err(|e| failed(at, &e))
    }

    /// [`Anonymous::landing`], with `within` for the whole of it.
    async fn land_anonymous(
        &self,
        url: &Url,
        scope: &Scope,
        walled: &Scope,
        paced: &Mutex<HashMap<String, Instant>>,
        within: Duration,
    ) -> Result<Landing> {
        let follow = async {
            let mut at = url.clone();
            // The look is part of the load of a tab that the caller has paced the first host for.
            let mut host = url.host_str().unwrap_or_default().to_owned();
            for _ in 0..=HOPS {
                reach(&at, &self.reachable)?;
                let there = at.host_str().unwrap_or_default();
                if there != host {
                    host = there.to_owned();
                    pace(paced, &host, PACE).await;
                }
                let response = self.send(&self.anonymous, &at).await?;
                let Some(to) = location(&response, &at)? else {
                    let ok = response.status().is_success();
                    // With no type, one with no `/` or `*/*`, a browser sniffs the body and shows
                    // what looks like a page (Chromium's `IsUnknownMimeType`).
                    let kind = content_type(response.headers())
                        .map(|v| media_type(&v))
                        .filter(|k| k.contains('/') && k != "*/*");
                    // A `.pdf` address has a page of its own only where HTML is said to be there:
                    // not where it sends a visitor (a sign-in), nor with no known type.
                    let paged = !pdf_path(url) || kind.is_some() && pdf_path(&at);
                    let kind = kind.unwrap_or_else(|| "text/html".to_owned());
                    return Ok(match response.status().as_u16() {
                        204 | 205 => Landing::NoPage,
                        _ if ok && kind.ends_with("pdf") => Landing::Pdf,
                        _ if is_attachment(&response) || ok && !shown(&kind) => Landing::NoPage,
                        _ if at.host_str() != url.host_str() => {
                            // Such as `www` for the bare domain: the `.pdf` address has its page.
                            let page = ok && pdf_path(url) && paged && kind.contains("html");
                            match page && !response.headers().contains_key("refresh") {
                                true => Landing::Moved(at),
                                false => Landing::At(at),
                            }
                        }
                        // A `Refresh` header moves the page on, as a redirect would.
                        _ if ok && paged && kind.contains("html") => {
                            if response.headers().contains_key("refresh") {
                                bail!("{} moves on by itself", short(&at));
                            }
                            Landing::Here
                        }
                        _ => bail!("{} gave the quiet client no web page", short(&at)),
                    });
                };
                if !scope.allows(to.host_str().unwrap_or_default()) {
                    // Never named when it is on this machine or its network: a page must not have
                    // the user asked to allow one (ADR 0066).
                    reach(&to, &self.reachable)?;
                    if let Some(Host::Domain(name)) = to.host() {
                        let found = tokio::net::lookup_host((name, 0))
                            .await?
                            .collect::<Vec<_>>();
                        let all = found.len();
                        if only_public(found, name, &self.reachable).len() < all {
                            bail!("{} is a name of this machine or its network", short(&to));
                        }
                    }
                    return Ok(Landing::At(to));
                }
                // A site only the user's browser opens is never requested from here (ADR 0085).
                if walled.allows(to.host_str().unwrap_or_default()) {
                    bail!("{} is a page only the user's browser opens", short(&to));
                }
                at = to;
            }
            bail!(too_many(url))
        };
        match tokio::time::timeout(within, follow).await {
            Ok(found) => found,
            Err(_) => Err(anyhow!("{} timed out for the quiet client", short(url))),
        }
    }
}

/// Where a 3xx response sends the client, resolved against `at`.
pub(crate) fn location(response: &wreq::Response, at: &Url) -> Result<Option<Url>> {
    if !response.status().is_redirection() {
        return Ok(None);
    }
    let Some(to) = response.headers().get(LOCATION) else {
        return Ok(None);
    };
    let to = to.to_str().ok().and_then(|to| at.join(to).ok());
    let to = to.filter(|to| matches!(to.scheme(), "http" | "https"));
    to.map(Some)
        .with_context(|| format!("{} sent the quiet client to no address", short(at)))
}

pub(crate) fn is_attachment(response: &wreq::Response) -> bool {
    (response.headers().get(CONTENT_DISPOSITION))
        .is_some_and(|v| v.as_bytes().to_ascii_lowercase().starts_with(b"attachment"))
}

/// The media type of a `Content-Type` header, without its parameters. Of several in one header
/// (`application/octet-stream,application/pdf`), the last, as a browser takes it (the Fetch
/// standard's "extract a MIME type"). A comma inside quotes, as in a file's name, separates nothing.
pub(crate) fn media_type(header: &str) -> String {
    let mut quoted = false;
    let values = header.split(|c| {
        quoted ^= c == '"';
        c == ',' && !quoted
    });
    let kinds: Vec<&str> = values
        .map(|v| v.split(';').next().unwrap_or_default().trim())
        .collect();
    let last = kinds.iter().rfind(|k| k.contains('/') && **k != "*/*");
    (last.or(kinds.first())).map_or_else(String::new, |k| k.to_ascii_lowercase())
}

/// Every `Content-Type` of a response as one value: sent on several lines, they are one list.
fn content_type(headers: &wreq::header::HeaderMap) -> Option<String> {
    let lines: Vec<&str> = (headers.get_all(wreq::header::CONTENT_TYPE).iter())
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

/// Whether a tab shows a response of this media type as a page, and no download follows: what
/// Chromium shows (`blink::IsSupportedMimeType`), less a PDF, sound and video, which its tab shows
/// but a download manager takes.
fn shown(kind: &str) -> bool {
    match kind.split_once('/') {
        // Text, but what Chromium saves (`kUnsupportedTextTypes`).
        Some(("text", name)) => ![
            "calendar",
            "comma-separated-values",
            "csv",
            "directory",
            "ldif",
            "ofx",
            "qif",
            "rtf",
            "tab-separated-values",
            "tsv",
            "vcalendar",
            "vcard",
            "vnd.sun.j2me.app-descriptor",
            "x-calendar",
            "x-csv",
            "x-ms-contact",
            "x-ms-iqy",
            "x-ms-odc",
            "x-ms-rqy",
            "x-qif",
            "x-vcalendar",
            "x-vcard",
            "x-vcf",
        ]
        .contains(&name),
        Some(("image", name)) => [
            "apng",
            "avif",
            "bmp",
            "gif",
            "jpeg",
            "jpg",
            "jxl",
            "pjpeg",
            "png",
            "svg+xml",
            "vnd.microsoft.icon",
            "webp",
            "x-icon",
            "x-png",
            "x-xbitmap",
        ]
        .contains(&name),
        Some(("application", name)) => {
            name.ends_with("+json")
                || [
                    "atom+xml",
                    "ecmascript",
                    "javascript",
                    "json",
                    "rss+xml",
                    "x-ecmascript",
                    "x-javascript",
                    "xhtml+xml",
                    "xml",
                ]
                .contains(&name)
        }
        _ => false,
    }
}

/// Whether `url`'s path ends in `.pdf`.
pub(crate) fn pdf_path(url: &Url) -> bool {
    url.path().to_ascii_lowercase().ends_with(".pdf")
}

fn too_many(url: &Url) -> String {
    format!(
        "{} redirected the quiet client more than {HOPS} times",
        short(url)
    )
}

/// What a request with no session finds out about where an address goes ([`Anonymous::landing`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Landing {
    /// It goes to this address on another host.
    At(Url),
    /// As `At`, for an address whose path ends in `.pdf`: the target was asked and has HTML at
    /// such a path.
    Moved(Url),
    /// It answers with a PDF.
    Pdf,
    /// It answers with another file to download, or with nothing: a browser shows no page of it.
    NoPage,
    /// A page on its own host. At an address whose path ends in `.pdf`, HTML at such a path.
    Here,
}

/// The quiet client as the user's-browser path may hold it (ADR 0066): it loads a page, or follows
/// an address, with no cookie, and the client's session, its jar and its seeding are out of its
/// reach. The compiler keeps that path to these two.
pub(crate) struct Anonymous<'a>(&'a Quiet);

impl Anonymous<'_> {
    /// Where `url` goes, with no session: before a tab of the user's browser opens an address a
    /// caller gave, so that no file lands in their downloads (ADR 0096), and for a tab the
    /// extension closed at an address it wouldn't give (ADR 0066, amended). A redirect that leaves
    /// `scope` is not followed: its target is the answer, and no page is read.
    pub(crate) async fn landing(
        &self,
        url: &Url,
        scope: &Scope,
        walled: &Scope,
        paced: &Mutex<HashMap<String, Instant>>,
        within: Duration,
    ) -> Result<Landing> {
        self.0
            .land_anonymous(url, scope, walled, paced, within)
            .await
    }

    /// [`Quiet::fetch_anonymous`].
    pub(crate) async fn fetch(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
    ) -> Result<Page> {
        self.0.fetch_anonymous(url, load, paced).await
    }
}

/// Whether `ip` is outside every range reserved for this machine or a private network: not the
/// loopback, a private range, link-local (where cloud metadata services listen), carrier-grade NAT
/// or any other range that is never a site's. An IPv4 address inside an IPv6 one counts as the
/// IPv4 address. It does not know the machine's own global addresses, or those of its LAN with
/// IPv6, which are public ranges.
pub(crate) fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => {
            let [a0, a1, a2, _] = a.octets();
            !(a.is_unspecified()
                || a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_broadcast()
                || a.is_multicast()
                || a0 == 0
                || a0 >= 240
                // 100.64.0.0/10 (carrier-grade NAT), 192.0.0.0/24, 198.18.0.0/15 (benchmarking)
                || (a0 == 100 && a1 & 0xc0 == 64)
                || (a0 == 192 && a1 == 0 && a2 == 0)
                || (a0 == 198 && a1 & 0xfe == 18))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            // 64:ff9b::/96 carries an IPv4 address in its last 32 bits.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public(IpAddr::V4(std::net::Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                )));
            }
            !(a.is_unspecified()
                || a.is_loopback()
                || a.is_multicast()
                // ::/96 (the deprecated IPv4-compatible form, `::127.0.0.1`, and `::` and `::1`)
                || s[..6] == [0; 6]
                // fc00::/7 (unique local), fe80::/10 (link-local), fec0::/10 (site-local)
                || s[0] & 0xfe00 == 0xfc00
                || s[0] & 0xffc0 == 0xfe80
                || s[0] & 0xffc0 == 0xfec0
                // 2001:db8::/32 (documentation), 64:ff9b:1::/48 (local-use NAT64)
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1))
        }
    }
}

/// Fails when `url` names an address that is not the public internet's, unless its host is one of
/// `reachable` (a test's). A name is not looked at here: [`PublicOnly`] filters what it resolves
/// to, as the client connects.
pub(crate) fn reach(url: &Url, reachable: &[String]) -> Result<()> {
    let ip = match url.host() {
        Some(Host::Ipv4(a)) => Some(IpAddr::V4(a)),
        Some(Host::Ipv6(a)) => Some(IpAddr::V6(a)),
        _ => None,
    };
    let named = |host: &str| reachable.iter().any(|r| r == host);
    match ip {
        Some(ip) if !named(url.host_str().unwrap_or_default()) && !public(ip) => bail!(
            "{} is an address on this machine or its network, which ssoxy's quiet client does not \
             load for a site the user hasn't allowed",
            short(url)
        ),
        _ => Ok(()),
    }
}

/// What a name resolved to, less every address that is not the public internet's, unless the name
/// is one of `reachable` (a test's).
pub(crate) fn only_public(
    found: Vec<SocketAddr>,
    name: &str,
    reachable: &[String],
) -> Vec<SocketAddr> {
    let named = reachable.iter().any(|r| r == name);
    found
        .into_iter()
        .filter(|a| named || public(a.ip()))
        .collect()
}

/// The resolver of the clients kept off private addresses: the system's, minus every address that
/// is not the public internet's. What the client connects to is what this returned, so a name that
/// resolves to a private address, and a name that resolves to one only on the second look, never
/// reach it.
struct PublicOnly {
    /// The names let through whatever their address: a test's.
    reachable: Vec<String>,
    /// Lets [`crate::guard::fake_ip`] addresses through too.
    fake_ip: bool,
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let (reachable, fake_ip) = (self.reachable.clone(), self.fake_ip);
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            let public = match fake_ip {
                true => found
                    .into_iter()
                    .filter(|a| public(a.ip()) || crate::guard::fake_ip(a.ip()))
                    .collect(),
                false => only_public(found, name.as_str(), &reachable),
            };
            if public.is_empty() {
                return Err(std::io::Error::other(format!(
                    "{name} resolves only to addresses on this machine or its network"
                ))
                .into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// The [`Page`] a response is: the HTML as sent, or no HTML for a response that isn't a web page.
pub(crate) async fn page(response: wreq::Response, url: Url) -> Result<Page> {
    let status = response.status().as_u16();
    let raw = content_type(response.headers()).unwrap_or_else(|| "text/html".to_owned());
    let content_type = media_type(&raw);
    let html = content_type.contains("html");
    // Its bytes are kept for its text (ADR 0098); `ssoxy pdf-text` reads them.
    let is_pdf = content_type.ends_with("pdf");
    let cap = if is_pdf {
        crate::pdf::MAX_PDF
    } else {
        MAX_BODY
    };
    let headers = signals(response.headers());
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(too_large(&url, cap));
    }
    // Not read when it is neither a page nor a PDF: the browser shows it its own way.
    let (text, pdf) = match (html, is_pdf) {
        (true, _) => (decode(&body(response, &url, cap).await?, &raw), None),
        // shortcut: within the load's `TOTAL`, so a large file from a slow server times out;
        // give it a deadline of its own if that shows up.
        (false, true) => {
            let bytes = body(response, &url, cap).await?;
            (String::new(), Some(crate::page::Pdf(Arc::new(bytes))))
        }
        (false, false) => (String::new(), None),
    };
    let title = match html {
        true => title(&text),
        false => String::new(),
    };
    Ok(Page {
        url,
        status,
        title,
        content_type,
        html: text,
        body: None,
        linked: None,
        request: None,
        probe: None,
        held: None,
        state: String::new(),
        tier: Tier::Quiet,
        headers,
        shot: None,
        pdf,
        anonymous: false,
    })
}

/// The body of `response`, as the client hands it over (decompressed), read piece by piece so that
/// it stops at `cap` of what it unpacks to, however it is sent.
async fn body(response: wreq::Response, url: &Url, cap: usize) -> Result<Vec<u8>> {
    let mut chunks = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| failed(url, &e))?;
        if body.len() + chunk.len() > cap {
            return Err(too_large(url, cap));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn too_large(url: &Url, cap: usize) -> anyhow::Error {
    anyhow!(
        "{} is larger than the quiet client reads ({} MiB)",
        short(url),
        cap >> 20
    )
}

/// What a response says of itself for [`Mark::headers`](crate::page::Mark): each header as a
/// lowercase `name: value` line, and each cookie it sets as `cookie <name>`, never its value.
fn signals(headers: &wreq::header::HeaderMap) -> String {
    let mut lines = Vec::new();
    for (name, value) in headers {
        let value = value.to_str().unwrap_or_default();
        if name == wreq::header::SET_COOKIE {
            let cookie = value.split('=').next().unwrap_or_default().trim();
            lines.push(format!("cookie {}", cookie.to_ascii_lowercase()));
        } else {
            let value = crate::page::cut(&value.to_ascii_lowercase(), 200);
            lines.push(format!("{}: {value}", name.as_str().to_ascii_lowercase()));
        }
    }
    lines.join("\n")
}

/// The text of `body` as a browser reads it: in the encoding its byte order mark names, else the
/// one the `Content-Type` header names, else the one a `<meta>` in the first 1024 bytes names, else
/// UTF-8 when the bytes are, else windows-1252, which is what a browser takes for a page that
/// names nothing. Never an encoding of 16-bit units a `<meta>` or header names: a page that is
/// readable as HTML in its first bytes is not in one.
fn decode(body: &[u8], content_type: &str) -> String {
    let named = (Encoding::for_bom(body).map(|(e, _)| e))
        .or_else(|| charset(content_type))
        .or_else(|| charset(&String::from_utf8_lossy(&body[..body.len().min(1024)])))
        .map(|e| {
            if e == UTF_16LE || e == UTF_16BE {
                UTF_8
            } else {
                e
            }
        });
    let encoding = named.unwrap_or_else(|| match std::str::from_utf8(body).is_ok() {
        true => UTF_8,
        false => WINDOWS_1252,
    });
    encoding.decode(body).0.into_owned()
}

/// The encoding `text` names with `charset=label`, in a header or a `<meta charset>` or
/// `<meta http-equiv content>`.
fn charset(text: &str) -> Option<&'static Encoding> {
    let text = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = text[from..].find("charset") {
        let at = from + i + "charset".len();
        if let Some(rest) = text[at..].trim_start().strip_prefix('=') {
            let label: String = (rest.trim_start().trim_start_matches(['"', '\'']).chars())
                .take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
                .collect();
            if let Some(e) = Encoding::for_label(label.as_bytes()) {
                return Some(e);
            }
        }
        from = at;
    }
    None
}

/// The text of the document's `<title>`, as `document.title` has it.
fn title(html: &str) -> String {
    // Its head only: not a page of megabytes parsed for a line.
    let end = (0..=html.len().min(TITLE_WITHIN))
        .rev()
        .find(|i| html.is_char_boundary(*i))
        .unwrap_or(0);
    let doc = dom_query::Document::from(&html[..end]);
    let text = doc.select("title").text();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `c` as a `Set-Cookie` line, for the jar. `None` for one that has expired.
fn set_cookie(c: &Cookie) -> Option<String> {
    let mut line = format!("{}={}; Path={}", c.name, c.value, c.path);
    if c.domain.starts_with('.') {
        line.push_str(&format!("; Domain={}", c.domain.trim_start_matches('.')));
    }
    if c.secure {
        line.push_str("; Secure");
    }
    if c.http_only {
        line.push_str("; HttpOnly");
    }
    if let Some(expires) = c.expires {
        let now = jiff::Timestamp::now().as_second();
        if expires <= now {
            return None;
        }
        line.push_str(&format!("; Max-Age={}", expires - now));
    }
    Some(line)
}

/// Whether `locale` names a language: the machine's `C` and `POSIX` locales (`LANG=C.UTF-8`) don't,
/// and the profile's own `en-US` is sent for them.
fn real_locale(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or_default().trim();
    !matches!(name.to_ascii_uppercase().as_str(), "" | "C" | "POSIX")
}

/// `Accept-Language` for the browser's `--lang`: `pt-BR` is `pt-BR,pt;q=0.9`, as Chrome sends it.
fn accept_language(lang: &str) -> Option<HeaderValue> {
    let value = match lang.split_once(['-', '_']) {
        Some((base, _)) => format!("{lang},{base};q=0.9"),
        None => lang.to_owned(),
    };
    HeaderValue::from_str(&value).ok()
}

/// What to try when the site did not answer the quiet client in time or at all.
const HINT_REACH: &str = "If the browser reaches the site where the quiet client can't, because a \
    firewall or a proxy lets only the browser through, set `web.quiet: false` in ssoxy's config";
/// What to try when a connection's TLS fails: a network that re-signs certificates with a root the
/// browser trusts and the system's store doesn't have. ssoxy never skips the check.
const HINT_TLS: &str = "The quiet client trusts the roots of the system's certificate store \
    (`SSL_CERT_FILE` or `SSL_CERT_DIR` replace it): install the root of a network that inspects \
    TLS there, or set `web.quiet: false` in ssoxy's config so that the browser loads pages; ssoxy \
    never skips the certificate check";
/// What to try when a name does not resolve.
const HINT_DNS: &str = "Check the address and the network";

/// What a failed request says, without the address a message of the client would repeat with its
/// query: the kind of failure, the deepest cause, and what to try, which is not the same for a name
/// that does not resolve, a site that does not answer and a TLS handshake that fails.
fn failed(url: &Url, e: &wreq::Error) -> anyhow::Error {
    let mut cause: &dyn std::error::Error = e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    // The TLS test reads the Debug text of BoringSSL's `ErrorStack`; `a_root_the_machine_trusts_...`
    // (quiet/fingerprint.rs) fails if a wreq or btls upgrade changes it, so the hint can't revert unseen.
    let (kind, hint) = match () {
        _ if e.is_dns() => ("could not find the host", HINT_DNS),
        // wreq files a refused certificate under `Connect`, with BoringSSL's error stack as the
        // cause; only a handshake it ran itself is `Tls`.
        _ if e.is_tls() || format!("{cause:?}").starts_with("ErrorStack(") => {
            ("failed the TLS handshake", HINT_TLS)
        }
        _ if e.is_timeout() => ("timed out", HINT_REACH),
        _ if e.is_connect() => ("could not connect", HINT_REACH),
        _ if e.is_redirect() => ("redirected too often", HINT_REACH),
        _ if e.is_body() => ("broke off", HINT_REACH),
        _ if e.is_decode() => ("sent a body it could not decode", HINT_REACH),
        _ => ("failed", HINT_REACH),
    };
    let cause = crate::page::cut(&cause.to_string().replace(url.as_str(), ""), 200);
    anyhow!(
        "{} {kind} for the quiet client ({cause}). {hint}",
        short(url)
    )
}

fn short(url: &Url) -> String {
    crate::page::short(url.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, domain: &str, secure: bool, expires: Option<i64>) -> Cookie {
        Cookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: "/".into(),
            secure,
            http_only: false,
            expires,
            partition_key: None,
        }
    }

    #[test]
    fn the_nearest_profile_below_the_installed_chrome_is_the_one_sent() {
        assert_eq!(choose(Some(138)).0, 138);
        // Newer than any profile: the newest, whose fingerprint Chrome has kept.
        assert_eq!(choose(Some(200)).0, 149);
        assert_eq!(choose(None).0, 149);
        // Older than every profile: the oldest.
        assert_eq!(choose(Some(90)).0, 126);
        // A version wreq-util has no profile for: the one below it.
        assert_eq!(choose(Some(125)).0, 126);
    }

    #[test]
    fn a_profile_listed_is_one_the_version_names() {
        for (major, profile) in &PROFILES {
            assert!(format!("{profile:?}").ends_with(&major.to_string()));
        }
    }

    #[test]
    fn the_session_seeds_only_what_belongs_to_the_host_and_has_not_expired() {
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let later = jiff::Timestamp::now().as_second() + 3600;
        q.seed(
            "shop.example.com",
            &[
                cookie("a", ".example.com", true, Some(later)),
                cookie("b", "shop.example.com", false, None),
                // Another site's, an expired one and a partitioned one stay out.
                cookie("c", ".other.test", false, None),
                cookie("d", ".example.com", false, Some(1)),
                Cookie {
                    partition_key: Some(".top.test".into()),
                    ..cookie("e", ".example.com", false, None)
                },
            ],
        );
        assert_eq!(q.cookies(), 2);
        q.forget("shop.example.com");
        assert_eq!(q.cookies(), 0);
    }

    #[test]
    fn the_language_the_browser_has_is_the_one_asked_for() {
        let say = |l| accept_language(l).unwrap();
        assert_eq!(say("pt-BR"), "pt-BR,pt;q=0.9");
        assert_eq!(say("en"), "en");
    }

    /// A plain HTTP server on the loopback address that answers each request with what `reply`
    /// makes of its path and its `Cookie` and `Accept-Language` headers, as `(status, headers,
    /// body)`, and counts the connections it got.
    async fn serve(
        reply: impl Fn(&str, &str, &str) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
    ) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (reply, count) = (
            Arc::new(reply),
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        );
        let counted = count.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let n = tcp.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = text.split(' ').nth(1).unwrap_or("/").to_owned();
                    let header = |name: &str| {
                        text.lines()
                            .find_map(|l| {
                                let (n, v) = l.split_once(':')?;
                                n.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                            })
                            .unwrap_or_default()
                    };
                    let (status, headers, body) =
                        reply(&path, &header("cookie"), &header("accept-language"));
                    let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                    for (n, v) in headers {
                        out.push_str(&format!("{n}: {v}\r\n"));
                    }
                    out.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
                    let _ = tcp.write_all(out.as_bytes()).await;
                });
            }
        });
        (port, count)
    }

    fn html(body: &str) -> (u16, Vec<(String, String)>, String) {
        let kind = (
            "Content-Type".to_owned(),
            "text/html; charset=utf-8".to_owned(),
        );
        (200, vec![kind], body.to_owned())
    }

    async fn load(q: &Quiet, url: &str, load: &Load) -> Result<Page> {
        let paced = Mutex::default();
        q.fetch(&Url::parse(url).unwrap(), load, &paced).await
    }

    #[tokio::test]
    async fn the_session_goes_to_its_host_and_stops_at_the_first_other_one() {
        let (port, _) = serve(|path, cookie, _| match path {
            "/go" => (
                302,
                vec![(
                    "Location".into(),
                    format!("http://localhost:{}/echo", PORT.get().unwrap()),
                )],
                String::new(),
            ),
            _ => html(&format!("<title>t</title><main>cookie: [{cookie}]</main>")),
        })
        .await;
        PORT.set(port).ok();
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        q.seed("127.0.0.1", &[cookie("sid", "127.0.0.1", false, None)]);
        let scope = crate::browser::Scope::new(["127.0.0.1".to_owned()]);
        let ours = Load {
            scope,
            ..Load::default()
        };
        let page = load(&q, &format!("http://127.0.0.1:{port}/echo"), &ours)
            .await
            .unwrap();
        assert_eq!((page.status, page.title.as_str()), (200, "t"));
        assert_eq!(page.tier, Tier::Quiet);
        assert!(page.html.contains("cookie: [sid=v]"), "{}", page.html);
        // Redirected to a host outside the scope: it loads there without the session.
        let page = load(&q, &format!("http://127.0.0.1:{port}/go"), &ours)
            .await
            .unwrap();
        assert_eq!(page.url.host_str(), Some("localhost"));
        assert!(page.html.contains("cookie: []"), "{}", page.html);
        // A page that isn't the session's own loads without it from the start.
        let apart = Load {
            isolated: true,
            ..ours.clone()
        };
        let page = load(&q, &format!("http://127.0.0.1:{port}/echo"), &apart)
            .await
            .unwrap();
        assert!(page.html.contains("cookie: []"), "{}", page.html);
    }

    static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

    #[tokio::test]
    async fn a_refusal_is_a_page_for_the_tools_to_judge() {
        let (port, _) = serve(|path, _, _| match path {
            "/denied" => (403, vec![], "<title>Access denied</title>".into()),
            "/data" => (
                200,
                vec![("Content-Type".into(), "application/json".into())],
                "{\"a\": 1}".into(),
            ),
            _ => html("<title>Just a moment...</title>"),
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
        let page = load(&q, &at("/denied"), &Load::default()).await.unwrap();
        assert_eq!((page.status, page.title.as_str()), (403, "Access denied"));
        let page = load(&q, &at("/check"), &Load::default()).await.unwrap();
        assert_eq!(page.title, "Just a moment...");
        // A response that is no web page comes with no HTML for the browser to read its own way.
        let page = load(&q, &at("/data"), &Load::default()).await.unwrap();
        assert_eq!(
            (page.content_type.as_str(), page.html.as_str()),
            ("application/json", "")
        );
    }

    #[tokio::test]
    async fn the_language_of_the_config_is_sent() {
        let (port, _) = serve(|_, _, language| html(&format!("<main>{language}</main>"))).await;
        let q = Quiet::with(BrowserKind::Chrome, Some("pt-BR"), None).unwrap();
        let page = load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
            .await
            .unwrap();
        assert!(page.html.contains("pt-BR,pt;q=0.9"), "{}", page.html);
    }

    #[tokio::test]
    async fn a_failure_names_the_switch_and_keeps_the_query_out() {
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let e = load(&q, "http://127.0.0.1:1/x?token=secret", &Load::default())
            .await
            .unwrap_err();
        let said = format!("{e:#}");
        assert!(said.contains("web.quiet"), "{said}");
        assert!(!said.contains("secret"), "{said}");
        // Redirects that never end stop.
        let (port, _) = serve(|_, _, _| {
            (
                302,
                vec![("Location".into(), "/again".into())],
                String::new(),
            )
        })
        .await;
        let e = load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("redirected"), "{e:#}");
    }

    /// What a raw server sends for a path.
    enum Raw {
        /// The whole response, as bytes.
        Bytes(Vec<u8>),
        /// Chunks of a page that never ends.
        Endless,
        /// A byte every 20 ms for ever: no cap is near, only the deadline.
        Drip,
    }

    async fn serve_raw(reply: impl Fn(&str) -> Raw + Send + Sync + 'static) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reply = Arc::new(reply);
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let reply = reply.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    let n = tcp.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = text.split(' ').nth(1).unwrap_or("/").to_owned();
                    match reply(&path) {
                        Raw::Bytes(bytes) => {
                            let _ = tcp.write_all(&bytes).await;
                        }
                        Raw::Drip => {
                            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                                        Transfer-Encoding: chunked\r\n\r\n";
                            let _ = tcp.write_all(head.as_bytes()).await;
                            while tcp.write_all(b"1\r\na\r\n").await.is_ok() {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                        }
                        Raw::Endless => {
                            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                                        Transfer-Encoding: chunked\r\n\r\n";
                            let _ = tcp.write_all(head.as_bytes()).await;
                            let chunk = format!("10000\r\n{}\r\n", "a".repeat(0x10000));
                            while tcp.write_all(chunk.as_bytes()).await.is_ok() {}
                        }
                    }
                });
            }
        });
        port
    }

    /// A whole response with `body` as it is, under `headers`.
    fn response(headers: &[&str], body: &[u8]) -> Vec<u8> {
        let mut out = b"HTTP/1.1 200 OK\r\nConnection: close\r\n".to_vec();
        for h in headers {
            out.extend_from_slice(format!("{h}\r\n").as_bytes());
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn a_page_is_read_in_the_encoding_a_browser_would_take_for_it() {
        let say = |body: &[u8], header: &str| decode(body, header);
        // A byte order mark first.
        assert_eq!(say(b"\xEF\xBB\xBFcaf\xC3\xA9", "text/html"), "café");
        // The header, which wins over a `<meta>`.
        assert_eq!(say(b"caf\xE9", "text/html; charset=iso-8859-1"), "café");
        let both = b"<meta charset=iso-8859-1>caf\xC3\xA9";
        assert_eq!(
            say(both, "text/html; charset=utf-8"),
            "<meta charset=iso-8859-1>café"
        );
        // A `<meta charset>`, quoted or not, and an `http-equiv` one.
        assert_eq!(
            say(b"<meta charset=\"windows-1252\">caf\xE9", "text/html"),
            "<meta charset=\"windows-1252\">café"
        );
        assert_eq!(
            say(b"<meta charset = iso-8859-1>caf\xE9", "text/html"),
            "<meta charset = iso-8859-1>café"
        );
        let equiv =
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-1\">\xE7";
        assert!(say(equiv, "text/html").ends_with('ç'));
        // Nothing named: UTF-8 when the bytes are, else windows-1252, as a browser reads a page
        // that says nothing (0x93 is a curly quote there, never U+FFFD).
        assert_eq!(say(b"caf\xC3\xA9", "text/html"), "café");
        assert_eq!(say(b"\x93hi\x94", "text/html"), "\u{201c}hi\u{201d}");
        // A `<meta>` past the first 1024 bytes names nothing.
        let late = [
            vec![b' '; 1100],
            b"<meta charset=iso-8859-1>caf\xE9".to_vec(),
        ]
        .concat();
        assert!(say(&late, "text/html").ends_with("caf\u{e9}"));
        // A page that names UTF-16 and is read as HTML in its first bytes is not in it.
        assert_eq!(
            say(b"<meta charset=utf-16>caf\xC3\xA9", "text/html"),
            "<meta charset=utf-16>café"
        );
    }

    #[tokio::test]
    async fn an_old_shops_page_with_only_a_meta_charset_keeps_its_accents() {
        let page = b"<meta charset=iso-8859-1><title>Caf\xE9</title><main>Pre\xE7o: caf\xE9</main>";
        let port =
            serve_raw(move |_| Raw::Bytes(response(&["Content-Type: text/html"], page))).await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let got = load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
            .await
            .unwrap();
        assert_eq!(got.title, "Café");
        assert!(got.html.contains("Preço: café"), "{}", got.html);
    }

    #[tokio::test]
    async fn a_pdf_is_kept_up_to_its_own_cap() {
        for (header, kind) in [
            (
                "application/octet-stream,application/pdf",
                "application/pdf",
            ),
            ("text/plain, application/zip; name=a", "application/zip"),
            ("text/html; x=\"a,b\"", "text/html"),
            ("application/pdf, */*", "application/pdf"),
            (
                "application/pdf; name=\"Fatura, 01/2027.pdf\"",
                "application/pdf",
            ),
            ("*/*", "*/*"),
        ] {
            assert_eq!(media_type(header), kind, "{header}");
        }
        let big = vec![b'a'; MAX_BODY + 1];
        let port = serve_raw(move |path| match path {
            "/huge" => Raw::Bytes(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: 70000000\r\n\r\n"
                    .to_vec(),
            ),
            "/twice" => Raw::Bytes(response(
                &["Content-Type: text/html", "Content-Type: application/pdf"],
                b"%PDF-1.7",
            )),
            _ => Raw::Bytes(response(&["Content-Type: application/pdf"], &big)),
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
        let got = load(&q, &at("/doc"), &Load::default()).await.unwrap();
        assert_eq!(got.pdf.unwrap().0.len(), MAX_BODY + 1);
        let got = load(&q, &at("/twice"), &Load::default()).await.unwrap();
        assert_eq!(got.content_type, "application/pdf");
        let e = load(&q, &at("/huge"), &Load::default()).await.unwrap_err();
        assert!(format!("{e:#}").contains("(64 MiB)"), "{e:#}");
    }

    #[tokio::test]
    async fn a_body_stops_at_the_cap_of_what_it_unpacks_to() {
        use std::io::Write;
        // 64 MiB of one byte, in a few kilobytes of gzip.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        for _ in 0..64 {
            gz.write_all(&vec![b'a'; 1 << 20]).unwrap();
        }
        let bomb = gz.finish().unwrap();
        assert!(bomb.len() < 200_000, "{}", bomb.len());
        let port = serve_raw(move |path| match path {
            "/endless" => Raw::Endless,
            _ => Raw::Bytes(response(
                &["Content-Type: text/html", "Content-Encoding: gzip"],
                &bomb,
            )),
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let at = |p: &str| format!("http://127.0.0.1:{port}{p}");
        let said = format!(
            "{:#}",
            load(&q, &at("/bomb"), &Load::default()).await.unwrap_err()
        );
        assert!(
            said.contains("larger than the quiet client reads"),
            "{said}"
        );
        // A page that never ends is stopped by the cap as well, in no time at all.
        let start = Instant::now();
        let said = format!(
            "{:#}",
            load(&q, &at("/endless"), &Load::default())
                .await
                .unwrap_err()
        );
        assert!(
            said.contains("larger than the quiet client reads"),
            "{said}"
        );
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn the_whole_load_has_a_deadline_and_a_redirect_inside_a_host_is_not_paced() {
        // A chain on one host is one page load: no wait between its hops.
        let (port, _) = serve(|path, _, _| match path {
            "/a" => (302, vec![("Location".into(), "/b".into())], String::new()),
            "/b" => (302, vec![("Location".into(), "/c".into())], String::new()),
            _ => html("<main>done</main>"),
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let start = Instant::now();
        let page = load(&q, &format!("http://127.0.0.1:{port}/a"), &Load::default())
            .await
            .unwrap();
        assert!(page.html.contains("done"));
        assert!(start.elapsed() < PACE, "{:?}", start.elapsed());
        // A page that never ends ends with the deadline of the whole load.
        let port = serve_raw(|_| Raw::Drip).await;
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let said = q
            .fetch_within(
                &url,
                &Load::default(),
                &Mutex::default(),
                Duration::from_millis(100),
                false,
            )
            .await
            .map(drop)
            .unwrap_err();
        let said = format!("{said:#}");
        // The deadline, not the cap: a drip is nowhere near it.
        assert!(
            said.contains("timed out for the quiet client after"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn what_a_response_says_of_itself_is_kept_without_a_cookie_value() {
        let (port, _) = serve(|_, _, _| {
            (
                403,
                vec![
                    ("Content-Type".into(), "text/html".into()),
                    ("CF-Mitigated".into(), "challenge".into()),
                    ("Set-Cookie".into(), "_abck=topsecret; Path=/".into()),
                ],
                "<p>Blocked</p>".into(),
            )
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let page = load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
            .await
            .unwrap();
        assert!(
            page.headers.contains("cf-mitigated: challenge"),
            "{}",
            page.headers
        );
        assert!(page.headers.contains("cookie _abck"), "{}", page.headers);
        assert!(!page.headers.contains("topsecret"), "{}", page.headers);
    }

    #[test]
    fn only_an_address_of_the_public_internet_is_public() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for s in [
            "8.8.8.8",
            "93.184.216.34",
            "172.32.0.1",
            "100.128.0.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert!(public(ip(s)), "{s}");
        }
        for s in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            // Where cloud metadata services listen.
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "198.18.0.1",
            "192.0.0.1",
            "::1",
            "::",
            // The deprecated IPv4-compatible form.
            "::127.0.0.1",
            "::10.0.0.1",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "64:ff9b:1::1",
            // An IPv4 address inside an IPv6 one is the IPv4 address.
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
        ] {
            assert!(!public(ip(s)), "{s}");
        }
    }

    #[test]
    fn an_address_in_the_url_is_refused_however_it_is_written() {
        let refused = |url: &str| reach(&Url::parse(url).unwrap(), &[]).is_err();
        // The url crate reads these as the loopback and the private addresses they are.
        for url in [
            "http://127.0.0.1/",
            "http://127.1/",
            "http://0x7f.1/",
            "http://2130706433/",
            "http://0177.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:7f00:1]/",
            "http://10.0.0.1:8080/",
            "http://192.168.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00::1]/",
        ] {
            assert!(refused(url), "{url}");
        }
        // A name is the resolver's to judge, an address on the public internet is no business of it.
        for url in [
            "http://example.com/",
            "http://8.8.8.8/",
            "http://[2606:4700::1]/",
        ] {
            assert!(!refused(url), "{url}");
        }
        // Unless a test names the host.
        let named = ["127.0.0.1".to_owned()];
        assert!(reach(&Url::parse("http://127.0.0.1/").unwrap(), &named).is_ok());
        assert!(reach(&Url::parse("http://10.0.0.1/").unwrap(), &named).is_err());
    }

    #[test]
    fn a_name_that_resolves_to_both_keeps_only_the_public_address() {
        let addr = |s: &str| SocketAddr::new(s.parse().unwrap(), 443);
        let found = vec![addr("10.0.0.7"), addr("93.184.216.34"), addr("::1")];
        let kept = only_public(found.clone(), "rebinding.example", &[]);
        assert_eq!(kept, vec![addr("93.184.216.34")]);
        // Only private ones: nothing is left to connect to.
        let none = only_public(vec![addr("127.0.0.1"), addr("fd00::1")], "x.example", &[]);
        assert!(none.is_empty());
        // A name a test lists keeps what it resolved to.
        assert_eq!(
            only_public(found.clone(), "x.test", &["x.test".into()]),
            found
        );
    }

    /// A redirect is checked at each hop, not only at the first address: the first host is
    /// reachable, the one it sends the client to is not.
    #[tokio::test]
    async fn a_redirect_to_a_private_address_is_refused_at_its_hop() {
        let (inside, hits) = serve(|_, _, _| html("<main>inside</main>")).await;
        let (port, _) = serve(move |path, _, _| match path {
            "/metadata" => (
                302,
                vec![(
                    "Location".into(),
                    format!("http://169.254.169.254:{inside}/latest"),
                )],
                String::new(),
            ),
            "/name" => (
                302,
                vec![("Location".into(), format!("http://localhost:{inside}/"))],
                String::new(),
            ),
            _ => html("<main>start</main>"),
        })
        .await;
        let q = Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]).unwrap();
        // The first host loads, as a test's server is named.
        let url = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        let fetch = |path: &'static str| {
            let q = &q;
            let at = url(path);
            async move {
                q.fetch_anonymous(&at, &Load::default(), &Mutex::default())
                    .await
            }
        };
        assert!(fetch("/").await.unwrap().html.contains("start"));
        for path in ["/metadata", "/name"] {
            let e = fetch(path).await.map(drop).unwrap_err();
            let said = format!("{e:#}");
            assert!(said.contains(" machine or its network"), "{path}: {said}");
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    /// ADR 0094: a load that may carry the session reaches this machine only for a host in its
    /// scope, at each redirect hop.
    #[tokio::test]
    async fn a_load_kept_public_reaches_this_machine_only_for_a_host_in_scope() {
        let (inside, hits) = serve(|_, _, _| html("<main>inside</main>")).await;
        let (port, _) = serve(move |path, _, _| match path {
            "/go" => (
                302,
                vec![("Location".into(), format!("http://127.0.0.1:{inside}/"))],
                String::new(),
            ),
            _ => html("<main>start</main>"),
        })
        .await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let load = |allow: &[&str]| Load {
            public_outside_scope: true,
            scope: crate::browser::Scope::new(allow.iter().map(|h| (*h).to_owned())),
            ..Load::default()
        };
        let url =
            |host: &str, path: &str| Url::parse(&format!("http://{host}:{port}{path}")).unwrap();
        let paced = Mutex::default();
        for (allow, at) in [
            (&[][..], url("127.0.0.1", "/")),
            (&["localhost"][..], url("localhost", "/go")),
        ] {
            let e = q.fetch(&at, &load(allow), &paced).await.map(drop);
            let said = format!("{:#}", e.unwrap_err());
            assert!(said.contains(" machine or its network"), "{at}: {said}");
        }
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);
        let both = load(&["localhost", "127.0.0.1"]);
        let page = q.fetch(&url("localhost", "/go"), &both, &paced).await;
        assert!(page.unwrap().html.contains("inside"));
    }

    /// A name can answer a public address when it is checked and a private one when the client
    /// looks again (DNS rebinding), so the client for a host kept public resolves for itself.
    #[tokio::test]
    async fn the_client_for_a_host_kept_public_connects_to_no_private_address() {
        let (port, hits) = serve(|_, _, _| html("<main>inside</main>")).await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        let sent = q.outside.get(format!("http://localhost:{port}/")).send();
        let said = format!("{:?}", sent.await.unwrap_err());
        assert!(said.contains("this machine or its network"), "{said}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn an_anonymous_load_reaches_neither_this_machine_nor_its_network() {
        let (port, count) = serve(|_, _, _| html("<main>inside</main>")).await;
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        // An address, and a name that resolves to one: stopped before a connection is made.
        for url in [
            format!("http://127.0.0.1:{port}/"),
            format!("http://[::1]:{port}/"),
            format!("http://localhost:{port}/"),
            format!("http://169.254.169.254:{port}/"),
        ] {
            let at = Url::parse(&url).unwrap();
            let e = q
                .fetch_anonymous(&at, &Load::default(), &Mutex::default())
                .await
                .map(drop)
                .unwrap_err();
            let said = format!("{e:#}");
            assert!(said.contains(" machine or its network"), "{url}: {said}");
        }
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 0);
        // The same load, through the client that has no such limit, reads it.
        assert!(
            load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
                .await
                .unwrap()
                .html
                .contains("inside")
        );
    }

    #[tokio::test]
    async fn an_anonymous_load_sends_no_session_to_any_host() {
        let (port, _) =
            serve(|_, cookie, _| html(&format!("<main>cookie: [{cookie}]</main>"))).await;
        let q = Quiet::with_reachable(BrowserKind::Chrome, &["127.0.0.1"]).unwrap();
        q.seed("127.0.0.1", &[cookie("sid", "127.0.0.1", false, None)]);
        // The load is of a host in the session's scope and not isolated: the session client would
        // send the cookie.
        let ours = Load {
            scope: crate::browser::Scope::new(["127.0.0.1".to_owned()]),
            ..Load::default()
        };
        let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let sent = q.fetch(&url, &ours, &Mutex::default()).await.unwrap();
        assert!(sent.html.contains("cookie: [sid=v]"), "{}", sent.html);
        let page = q
            .fetch_anonymous(&url, &ours, &Mutex::default())
            .await
            .unwrap();
        assert!(page.html.contains("cookie: []"), "{}", page.html);
        assert_eq!(page.tier, Tier::Quiet);
    }

    #[tokio::test]
    async fn a_failure_says_what_to_try_by_what_failed() {
        let q = Quiet::with(BrowserKind::Chrome, None, None).unwrap();
        // A name that does not resolve: the address and the network, not a switch.
        let e = load(&q, "http://no-such-host.invalid/", &Load::default())
            .await
            .unwrap_err();
        let said = format!("{e:#}");
        assert!(said.contains("Check the address"), "{said}");
        assert!(!said.contains("web.quiet"), "{said}");
    }

    #[test]
    fn the_machines_c_locale_is_no_language() {
        for c in ["C", "POSIX", "C.UTF-8", "POSIX.UTF-8", "", " "] {
            assert!(!real_locale(c), "{c:?}");
        }
        for l in ["en-US", "pt-BR", "de_DE.UTF-8", "fr"] {
            assert!(real_locale(l), "{l:?}");
        }
    }

    #[test]
    fn a_title_reads_as_the_document_has_it() {
        assert_eq!(
            title("<title>\n Just  a moment... </title><p>x"),
            "Just a moment..."
        );
        assert_eq!(title("<p>no title"), "");
    }
}

#[cfg(test)]
mod fingerprint;
