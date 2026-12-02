//! In-memory per-run cookie jar. OWNER: cookies worker.
//! Seeded from the browser, updated from upstream Set-Cookie, re-seedable after a browser re-read.
use crate::cookie::Cookie;
use cookie_store::CookieStore;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

/// A stored cookie's identity: domain, path and name (RFC 6265 section 5.3, step 11).
type Key = (String, String, String);

fn key(c: &cookie_store::Cookie) -> Key {
    (
        String::from(&c.domain),
        String::from(&c.path),
        c.name().to_owned(),
    )
}

#[derive(Default)]
pub struct Jar {
    store: CookieStore,
    /// The cookies upstream `Set-Cookie` headers stored, kept across `reseed` so session changes
    /// survive a fresh browser read. One entry per cookie, however often the site sets it.
    learned: HashSet<Key>,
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
            .sent_to(url)
            .iter()
            .map(|c| format!("{}={}", c.name(), c.value()))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    /// The value of the cookie `name` that a request to `url` carries first, which is the one a
    /// page's script reading `document.cookie` finds first.
    pub fn value_for(&self, url: &Url, name: &str) -> Option<String> {
        let sent = self.sent_to(url);
        sent.iter()
            .find(|c| c.name() == name)
            .map(|c| c.value().to_owned())
    }

    /// The cookies a request to `url` carries, in the order it sends them.
    fn sent_to(&self, url: &Url) -> Vec<&cookie_store::Cookie<'static>> {
        let mut cookies = self.store.matches(url);
        // RFC 6265 section 5.4 sends longer paths first, so a server that reads the first of two
        // same-name cookies gets the more specific one. Its tie-break, the creation time, is not
        // known for browser cookies, so the more specific domain goes first instead.
        cookies.sort_by_key(|&c| {
            let domain = c.domain.as_cow().map_or(0, |d| d.len());
            (Reverse(c.path.len()), Reverse(domain), c.name())
        });
        cookies
    }

    /// Apply one upstream `Set-Cookie` header received from `url` (handles deletion via expiry/Max-Age=0).
    pub fn store_set_cookie(&mut self, url: &Url, set_cookie: &str) {
        if let Ok(c) = cookie_store::Cookie::parse(set_cookie, url) {
            let k = key(&c);
            if self.store.insert(c.into_owned(), url).is_ok() {
                self.learned.insert(k);
            }
        }
    }

    /// Replace browser-originated cookies after a re-read. Keep the unexpired cookies upstream
    /// set, with the expiry they were given, then seed `fresh` on top: upstream-learned cookies
    /// survive, and the fresh browser value wins for any cookie the browser also provides.
    pub fn reseed(&mut self, fresh: Vec<Cookie>) {
        let kept = self
            .store
            .iter_unexpired()
            .filter(|c| self.learned.contains(&key(c)))
            .map(|c| Ok::<_, std::convert::Infallible>(c.clone()));
        let Ok(store) = CookieStore::from_cookies(kept, false);
        self.store = store;
        self.seed(&fresh);
    }

    /// No unexpired cookie: no session to send.
    pub fn is_empty(&self) -> bool {
        self.store.iter_unexpired().next().is_none()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, path: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            domain: "app.test".into(),
            path: path.into(),
            secure: false,
            http_only: false,
            expires: None,
            partition_key: None,
        }
    }

    #[test]
    fn same_name_cookies_go_longest_path_first() {
        let paths = ["/", "/a", "/a/b", "/a/b/c", "/a/b/c/d"];
        let jar = Jar::new(paths.iter().map(|p| cookie("s", p, p)).collect());
        let url = Url::parse("http://app.test/a/b/c/d/e").unwrap();
        assert_eq!(
            jar.header_for(&url).unwrap(),
            "s=/a/b/c/d; s=/a/b/c; s=/a/b; s=/a; s=/"
        );
    }

    #[test]
    fn a_reseed_keeps_what_upstream_set_without_reviving_it() {
        let url = Url::parse("http://app.test/").unwrap();
        let mut jar = Jar::new(vec![cookie("sid", "old", "/")]);
        for _ in 0..100 {
            jar.store_set_cookie(&url, "pref=1; Path=/");
        }
        jar.store_set_cookie(&url, "short=1; Path=/; Max-Age=1");
        assert_eq!(
            jar.learned.len(),
            2,
            "one entry per cookie, not per Set-Cookie"
        );
        std::thread::sleep(std::time::Duration::from_millis(1500));

        jar.reseed(vec![cookie("sid", "new", "/")]);
        let sent = jar.header_for(&url).unwrap();
        assert!(
            sent.contains("pref=1") && sent.contains("sid=new"),
            "{sent}"
        );
        assert!(
            !sent.contains("short"),
            "an expired upstream cookie came back: {sent}"
        );
    }
}
