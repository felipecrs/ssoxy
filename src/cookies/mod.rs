//! Browser cookie extraction. OWNER: cookies worker.
//! `load_for` reads+decrypts the browser store (blocking; call from spawn_blocking) and returns exactly
//! the cookies the browser would send to `target` (RFC 6265 selection, incl. CHIPS partitioned).
//! Cookie values must never reach logs/Debug output/errors/disk.
use crate::config::SourceArgs;
use anyhow::Result;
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
    /// CHIPS: top-level site the cookie is partitioned under, if any.
    pub partition_key: Option<String>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({} @ {}{})", self.name, self.domain, self.path)
    }
}

pub fn load_for(_target: &Url, _src: &SourceArgs) -> Result<Vec<Cookie>> {
    anyhow::bail!("cookies::load_for not implemented yet")
}
