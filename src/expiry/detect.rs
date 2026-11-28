//! Generic expiry detection. OWNER: expiry worker.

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
pub fn is_expired(_o: &Observed) -> bool {
    false
}
