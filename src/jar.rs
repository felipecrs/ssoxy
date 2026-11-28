//! In-memory per-run cookie jar. OWNER: cookies worker.
//! Seeded from the browser, updated from upstream Set-Cookie, re-seedable after a browser re-read.
use crate::cookies::Cookie;
use url::Url;

#[derive(Default)]
pub struct Jar {}

impl Jar {
    pub fn new(_seed: Vec<Cookie>) -> Self {
        Self {}
    }
    /// `Cookie` header value for a request to `url`, or None.
    pub fn header_for(&self, _url: &Url) -> Option<String> {
        None
    }
    /// Apply one upstream `Set-Cookie` header received from `url`.
    pub fn store_set_cookie(&mut self, _url: &Url, _set_cookie: &str) {}
    /// Replace browser-originated cookies after a re-read.
    pub fn reseed(&mut self, _fresh: Vec<Cookie>) {}
    /// Names only, for logging.
    pub fn names(&self) -> Vec<String> {
        vec![]
    }
}
