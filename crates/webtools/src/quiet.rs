//! The quiet tier of ssoxy's own browser: a page fetched over HTTP with Chrome's TLS and HTTP/2
//! fingerprint, in place of a browser that starts, renders and is read back (ADR 0058).
//!
//! It exists under the methods `cookies` and `capture` only: [`crate::browser::Browser`] holds one
//! only in its own-browser state, and nothing else reaches this module, so a run under `extension`
//! has no client to fall back to (ADR 0030). Within those methods it is the first try for a page
//! whose content is in the response. It never answers a captcha, a bot check, a sign-in or a consent
//! page: it returns the page as it came, and the tools judge it as they judge a browser's, so those
//! stay `needs_user`. When a response only lacks the content because the page needs its scripts,
//! the tools load it again in ssoxy's own browser ([`crate::page::lacks_content`]).
//!
//! One page load per host every 1.5 s and four at a time, as the browser has them; no proxy, no
//! rotation of anything.
use crate::browser::{Load, PACE, pace};
use crate::page::{Page, Tier};
use anyhow::{Context, Result, anyhow, bail};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;
use wreq::cookie::Jar;
use wreq::header::{ACCEPT_LANGUAGE, HeaderValue, LOCATION};
use wreq_util::{Emulation, Platform, Profile};

/// How many redirects one load follows.
const HOPS: usize = 10;
/// The most of a response's body that is read. A page past it is no page to parse.
const MAX_BODY: usize = 16 << 20;
/// How long a connection has to be made.
const CONNECT: Duration = Duration::from_secs(10);
/// How long a page has to arrive, as the browser's own [`LOAD`](crate::browser).
const TOTAL: Duration = Duration::from_secs(25);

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

/// The HTTP client of the quiet tier, and the session cookies it sends.
pub(crate) struct Quiet {
    /// With the jar: for the pages of the hosts that may see the user's session.
    session: wreq::Client,
    /// Without any cookie: for the rest, as the browser's private context has none.
    bare: wreq::Client,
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
        Quiet::with(kind, lang, None)
    }

    /// [`Quiet::new`] that trusts only the DER certificate `root`, when given: a test's server.
    fn with(kind: BrowserKind, lang: Option<&str>, root: Option<&[u8]>) -> Result<Quiet> {
        let (major, profile) = choose(installed(kind));
        let roots = match root {
            Some(der) => Some(wreq::tls::trust::CertStore::from_der_certs([der])?),
            None => None,
        };
        let platform = match () {
            _ if cfg!(windows) => Platform::Windows,
            _ if cfg!(target_os = "macos") => Platform::MacOS,
            _ => Platform::Linux,
        };
        let jar = Arc::new(Jar::default());
        let build = |cookies: Option<&Arc<Jar>>| {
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
                .connect_timeout(CONNECT)
                .timeout(TOTAL);
            if let Some(roots) = &roots {
                client = client.tls_cert_store(roots.clone());
            }
            match cookies {
                Some(jar) => client.cookie_provider(jar.clone()),
                None => client,
            }
            .build()
            .context("building the quiet client")
        };
        Ok(Quiet {
            session: build(Some(&jar))?,
            bare: build(None)?,
            jar,
            language: lang.and_then(accept_language),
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
    /// failure of the connection (or a body past [`MAX_BODY`]), with no response to judge.
    pub(crate) async fn fetch(
        &self,
        url: &Url,
        load: &Load,
        paced: &Mutex<HashMap<String, Instant>>,
    ) -> Result<Page> {
        let mut at = url.clone();
        // The session goes only to the hosts that may see it, and stops at the first that may not.
        let mut bare = load.isolated;
        for hop in 0..=HOPS {
            let host = at.host_str().unwrap_or_default().to_owned();
            // The first host was paced by the caller.
            if hop > 0 {
                pace(paced, &host, PACE).await;
                bare |= !load.scope.allows(&host);
            }
            let client = if bare { &self.bare } else { &self.session };
            let mut request = client.get(at.as_str());
            if let Some(language) = &self.language {
                request = request.header(ACCEPT_LANGUAGE, language.clone());
            }
            let response = request.send().await.map_err(|e| failed(&at, &e))?;
            if response.status().is_redirection()
                && let Some(to) = response.headers().get(LOCATION)
            {
                let to = to.to_str().ok().and_then(|to| at.join(to).ok());
                let to = to.filter(|to| matches!(to.scheme(), "http" | "https"));
                at = to.with_context(|| {
                    format!("{} sent the quiet client to no address", short(&at))
                })?;
                continue;
            }
            return page(response, at).await;
        }
        bail!(
            "{} redirected the quiet client more than {HOPS} times",
            short(url)
        )
    }
}

/// The [`Page`] a response is: the HTML as sent, or no HTML for a response that isn't a web page.
async fn page(response: wreq::Response, url: Url) -> Result<Page> {
    let status = response.status().as_u16();
    let content_type = (response.headers().get(wreq::header::CONTENT_TYPE))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map_or("text/html", str::trim)
        .to_ascii_lowercase();
    let html = content_type.contains("html");
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        bail!("{} is larger than the quiet client reads", short(&url));
    }
    // Not read when it isn't a page: the browser shows it its own way.
    let text = match html {
        true => {
            let body = response.text().await.map_err(|e| failed(&url, &e))?;
            if body.len() > MAX_BODY {
                bail!("{} is larger than the quiet client reads", short(&url));
            }
            body
        }
        false => String::new(),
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
        linked: None,
        request: None,
        probe: None,
        held: None,
        state: String::new(),
        tier: Tier::Quiet,
    })
}

/// The text of the document's `<title>`, as `document.title` has it.
fn title(html: &str) -> String {
    let doc = dom_query::Document::from(html);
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

/// `Accept-Language` for the browser's `--lang`: `pt-BR` is `pt-BR,pt;q=0.9`, as Chrome sends it.
fn accept_language(lang: &str) -> Option<HeaderValue> {
    let value = match lang.split_once(['-', '_']) {
        Some((base, _)) => format!("{lang},{base};q=0.9"),
        None => lang.to_owned(),
    };
    HeaderValue::from_str(&value).ok()
}

/// What a failed request says, without the address a message of the client would repeat with its
/// query: the kind of failure, and the deepest cause. The failure tells the user how to turn the
/// quiet tier off, for a network that only the browser gets through (a proxy, a TLS inspection).
fn failed(url: &Url, e: &wreq::Error) -> anyhow::Error {
    let mut cause: &dyn std::error::Error = e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    let kind = match () {
        _ if e.is_timeout() => "timed out",
        _ if e.is_connect() => "could not connect",
        _ if e.is_redirect() => "redirected too often",
        _ if e.is_body() => "broke off",
        _ if e.is_decode() => "sent a body it could not decode",
        _ => "failed",
    };
    let cause = crate::page::cut(&cause.to_string().replace(url.as_str(), ""), 200);
    anyhow!(
        "{} {kind} for the quiet client ({cause}). A network that only a browser gets through, \
         such as a proxy or a TLS inspection, needs `web.quiet: false` in ssoxy's config",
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
        let q = Quiet::new(BrowserKind::Chrome, None).unwrap();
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
        let q = Quiet::new(BrowserKind::Chrome, None).unwrap();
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
        let q = Quiet::new(BrowserKind::Chrome, None).unwrap();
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
        let q = Quiet::new(BrowserKind::Chrome, Some("pt-BR")).unwrap();
        let page = load(&q, &format!("http://127.0.0.1:{port}/"), &Load::default())
            .await
            .unwrap();
        assert!(page.html.contains("pt-BR,pt;q=0.9"), "{}", page.html);
    }

    #[tokio::test]
    async fn a_failure_names_the_switch_and_keeps_the_query_out() {
        let q = Quiet::new(BrowserKind::Chrome, None).unwrap();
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
