//! Generic expiry detection. OWNER: expiry worker.
use url::Url;

/// What the proxy knows about one upstream response.
pub struct Observed<'a> {
    pub status: u16,
    /// `Location` header, if any (absolute or relative).
    pub location: Option<&'a str>,
    pub content_type: Option<&'a str>,
    /// Did the client send `Accept: application/json`?
    pub client_accepts_json: bool,
    /// Host (with port if non-default) of the target, to spot cross-host SSO redirects.
    pub target_host: &'a str,
}

/// 401/403, redirect to a different host, or HTML when the client asked for JSON.
pub fn is_expired(o: &Observed) -> bool {
    if o.status == 401 || o.status == 403 {
        return true;
    }
    if (300..400).contains(&o.status) {
        // Cross-host redirect = SSO login bounce. Relative/unparsable Location = same host.
        return match o.location.and_then(redirect_host) {
            Some(host) => host != o.target_host,
            None => false,
        };
    }
    // Client asked for JSON but got an HTML login/error page.
    o.client_accepts_json
        && o.content_type.is_some_and(|ct| {
            ct.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/html")
        })
}

/// Absolute `Location` host, with port if non-default; `None` for relative or unparsable.
fn redirect_host(location: &str) -> Option<String> {
    let u = Url::parse(location).ok()?;
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}
