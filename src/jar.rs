//! In-memory per-run cookie jar. OWNER: cookies worker.
//! Seeded from the browser, updated from upstream Set-Cookie, re-seedable after a browser re-read.
use crate::cookies::Cookie;
use cookie_store::CookieStore;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

#[derive(Default)]
pub struct Jar {
    store: CookieStore,
    /// Every upstream `Set-Cookie` (header value + the URL it came from), replayed on `reseed` so
    /// session changes survive a fresh browser read.
    /// shortcut: this log grows for the life of the run (one entry per upstream Set-Cookie); fine
    /// for a session, revisit if a run sees unbounded Set-Cookie churn.
    upstream: Vec<(String, Url)>,
}

impl Jar {
    pub fn new(seed: Vec<Cookie>) -> Self {
        let mut jar = Self::default();
        jar.seed(&seed);
        jar
    }

    /// `Cookie` header value for a request to `url`, or None. cookie_store applies RFC 6265
    /// send-time matching (domain/path/secure/http-only/expiry).
    pub fn header_for(&self, url: &Url) -> Option<String> {
        let pairs: Vec<String> = self
            .store
            .get_request_values(url)
            .map(|(n, v)| format!("{n}={v}"))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    /// Apply one upstream `Set-Cookie` header received from `url` (handles deletion via expiry/Max-Age=0).
    pub fn store_set_cookie(&mut self, url: &Url, set_cookie: &str) {
        let _ = self.store.parse(set_cookie, url);
        self.upstream.push((set_cookie.to_owned(), url.clone()));
    }

    /// Replace browser-originated cookies after a re-read. Rebuild by replaying the upstream
    /// Set-Cookie log, then seed `fresh` on top: upstream-learned cookies survive, and the fresh
    /// browser value wins for any cookie the browser also provides.
    pub fn reseed(&mut self, fresh: Vec<Cookie>) {
        self.store = CookieStore::default();
        for (sc, url) in &self.upstream {
            let _ = self.store.parse(sc, url);
        }
        self.seed(&fresh);
    }

    /// Names only, for logging.
    pub fn names(&self) -> Vec<String> {
        self.store
            .iter_unexpired()
            .map(|c| c.name().to_owned())
            .collect()
    }

    /// Inserts browser cookies by formatting each as a Set-Cookie string and parsing it from a URL
    /// synthesized from its own domain/scheme — reusing cookie_store's RFC 6265 storage model
    /// (and the same code path as `store_set_cookie`), so host-only vs domain cookies are preserved.
    fn seed(&mut self, cookies: &[Cookie]) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        for c in cookies {
            let host = c.domain.trim_start_matches('.');
            let scheme = if c.secure { "https" } else { "http" };
            let Ok(url) = Url::parse(&format!("{scheme}://{host}/")) else {
                continue; // unparseable host (e.g. raw IPv6 without brackets) — skip
            };
            let mut sc = format!("{}={}; Path={}", c.name, c.value, c.path);
            if c.domain.starts_with('.') {
                sc.push_str(&format!("; Domain={host}"));
            }
            if c.secure {
                sc.push_str("; Secure");
            }
            if c.http_only {
                sc.push_str("; HttpOnly");
            }
            if let Some(exp) = c.expires {
                // Expired-at-seed cookies become Max-Age<=0, which cookie_store drops.
                sc.push_str(&format!("; Max-Age={}", exp - now));
            }
            let _ = self.store.parse(&sc, &url);
        }
    }
}
