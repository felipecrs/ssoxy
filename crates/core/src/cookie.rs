//! Method-independent cookie types and RFC 6265 request-selection.
//!
//! A cookie-extracting method (reading the browser store, DevTools, ...) supplies cookies through
//! the [`CookieSource`] seam; core replays them with [`crate::upstream::CookieReplayUpstream`].
//! Cookie values must never reach logs, `Debug` output, errors or disk.
use anyhow::Result;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

/// A cookie as stored by a browser. `Debug` redacts `value`.
#[derive(Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// As stored: a leading '.' means a domain cookie, otherwise host-only.
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix seconds; None = session cookie.
    pub expires: Option<i64>,
    /// CHIPS: the top-level site the cookie is partitioned under, if any, stored in the same form
    /// as `domain` — a leading '.' domain-matches that site and its subdomains, otherwise it is
    /// host-only. The cookie is sent only when the target top-level site matches it.
    pub partition_key: Option<String>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({} @ {}{})", self.name, self.domain, self.path)
    }
}

/// The cookies to send, and the profile they came from.
pub struct Found {
    /// A human label for the source, for the message ssoxy prints at startup (e.g.
    /// `<browser> <profile path>`). Never contains cookie values.
    pub profile: String,
    pub cookies: Vec<Cookie>,
}

/// What `ssoxy cookies` answers (`data`): the names, never the values.
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Names {
    /// The site the cookies are for.
    pub target: String,
    /// Where they were read from, such as a browser and its profile.
    pub from: String,
    /// Each cookie's name, in the order ssoxy would send them.
    pub names: Vec<String>,
}

impl Found {
    /// What a method's `cookies` subcommand prints: the profile on stderr, then each cookie's name
    /// (never its value) on stdout, or the envelope with `--json`.
    pub fn print_names(&self, target: &Url, json: crate::output::Json) {
        eprintln!("ssoxy: from {}", self.profile);
        let names = Names {
            target: target.as_str().to_owned(),
            from: self.profile.clone(),
            names: self.cookies.iter().map(|c| c.name.clone()).collect(),
        };
        let data = serde_json::to_value(&names).unwrap_or_default();
        let text = crate::output::printable(&names.names.join("\n"));
        crate::output::emit(json, true, &data, &[], &text);
    }
}

/// A method that supplies the cookies to send to a target. Implemented per method (method 1 reads
/// the browser store; method 3 will read DevTools); core replays whatever it returns. Blocking
/// (DB read + decryption): core calls it from a blocking thread. Return a [`NoCookies`] error when
/// there is simply no session yet, so core can open the login page instead of failing hard, and a
/// [`NotReady`] one when the browser it reads through is not running.
pub trait CookieSource: Send + Sync + 'static {
    fn load(&self, target: &Url) -> Result<Found>;

    /// Open `login_url` so the user can re-authenticate. Core dedupes the call across wrappers;
    /// this only performs the open. The default opens the system's default browser; a method that
    /// owns a dedicated browser profile opens that instead.
    fn open_login(&self, login_url: &Url) {
        let _ = crate::browser::open_default(login_url);
    }
    /// How the user signs in, for the sign-in dialog: in which browser, and what to do after.
    fn sign_in(&self) -> crate::expiry::login::SignIn {
        crate::expiry::login::SignIn::default()
    }

    /// Whether core starts the command when the first read finds no session, answering 401 until a
    /// later read finds one. A source whose every read is a burden on the user can stop instead.
    fn start_logged_out(&self) -> bool {
        true
    }

    /// Whether core reads the session before it starts the command. A source whose read asks the
    /// user first can leave it to the first request instead: an MCP host gives a server about 30
    /// seconds to start, and the question can wait longer.
    fn read_at_start(&self) -> bool {
        true
    }

    /// The least time between two reads, the one at startup included: within it, core reuses the
    /// last read's outcome, except that a session read before the failed request went out counts
    /// as logged out. A source whose read costs the user something asks for more.
    fn reread_after(&self) -> Duration {
        REREAD_AFTER
    }

    /// Whether a read shows the user nothing and starts nothing they could see: no dialog, prompt,
    /// window or browser process. Only such a source is read for a request a page sent, which may
    /// come in a loop ([`crate::proxy`]'s quiet requests).
    fn reads_silently(&self) -> bool {
        false
    }
}

/// The least time between two session reads for a source that asks for no more: enough for a
/// burst of failures to share one read.
pub(crate) const REREAD_AFTER: Duration = Duration::from_secs(3);

/// No profile had cookies for the target and nothing failed to read: the user is not logged in.
/// Core treats this specially (open the login page) rather than as a plain error.
#[derive(Debug)]
pub struct NoCookies(pub String);

impl std::fmt::Display for NoCookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoCookies {}

/// The source cannot read yet, though nothing is set up wrong: the browser it reads through is not
/// running, as when ssoxy starts with the desktop session before the browser. Core starts the
/// command anyway and reads again on a request, as for [`NoCookies`], but opens no login page.
#[derive(Debug)]
pub struct NotReady(pub String);

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotReady {}

/// RFC 6265 request-selection over an arbitrary cookie set: the cookies the browser would attach to
/// a top-level request to `target`. Pure and deterministic — the unit-tested core of every cookie
/// source (sources that read a real browser cannot themselves be fixture-tested; see
/// `tests/cookie_selection.rs`).
pub fn select_cookies(target: &Url, cookies: Vec<Cookie>) -> Vec<Cookie> {
    let host = target.host_str().unwrap_or_default().to_ascii_lowercase();
    let path = match target.path() {
        "" => "/",
        p => p,
    };
    let secure_req = matches!(target.scheme(), "https" | "wss");
    let now = now_unix();

    cookies
        .into_iter()
        .filter(|c| {
            if let Some(exp) = c.expires
                && exp <= now
            {
                return false; // expired; session cookies (None) stay
            }
            if c.secure && !secure_req {
                return false;
            }
            if !domain_match(&host, &c.domain) {
                return false;
            }
            if !path_match(path, &c.path) {
                return false;
            }
            // CHIPS: a partitioned cookie is only sent when the top-level site matches its
            // partition. ssoxy proxies `target` as the top-level site, so compare against `host`.
            if let Some(pk) = &c.partition_key
                && !domain_match(&host, site_host(pk))
            {
                return false;
            }
            true
        })
        .collect()
}

/// RFC 6265 domain-match. `cookie_domain` keeps its stored form: a leading '.' marks a domain
/// (subdomain) cookie, otherwise it is host-only (exact host only).
fn domain_match(host: &str, cookie_domain: &str) -> bool {
    let host_only = !cookie_domain.starts_with('.');
    let dom = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    if host_only {
        return host == dom;
    }
    host == dom || (host.len() > dom.len() && host.ends_with(&format!(".{dom}")))
}

/// RFC 6265 path-match of a request path against a cookie's Path.
fn path_match(req_path: &str, cookie_path: &str) -> bool {
    let cp = if cookie_path.is_empty() {
        "/"
    } else {
        cookie_path
    };
    if req_path == cp {
        return true;
    }
    if let Some(rest) = req_path.strip_prefix(cp) {
        return cp.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// Host portion of a CHIPS partition site, e.g. "https://sub.example.com" → "sub.example.com".
fn site_host(site: &str) -> &str {
    site.rsplit("://")
        .next()
        .unwrap_or(site)
        .split('/')
        .next()
        .unwrap_or(site)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
