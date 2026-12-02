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

/// What one upstream response says about the session.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// An ordinary answer, errors included: pass it through.
    Fine,
    /// The session is gone: re-read it and retry once, then ask the user to log in.
    Expired,
    /// A non-JSON 403, which is a sign-in page (oauth2-proxy's, Jenkins') as often as a denied
    /// permission: re-read the session and retry once, then pass the answer through. Never opens
    /// the login page.
    Suspect,
}

/// Judges one upstream response.
///
/// - 401, a redirect to another host, or an HTML page answering a JSON client's request with 2xx
///   is an expired session. SSO gateways answer an expired session that way: Google IAP and
///   oauth2-proxy send 401 to XHR and JSON clients, others redirect to their login host, and an
///   app that redirects to its own `/login` serves that page as 200.
/// - A 403 that is not JSON is [`Verdict::Suspect`]. A 403 with a JSON body is the API's own
///   answer (a missing permission), and every other status (404, 5xx gateway pages) is too.
pub fn judge(o: &Observed) -> Verdict {
    let media = o.content_type.map(media_type);
    let html = media.as_deref() == Some("text/html");
    // `application/json`, or a `+json` type such as `application/problem+json`.
    let json = media
        .as_deref()
        .is_some_and(|m| m == "application/json" || m.ends_with("+json"));
    match o.status {
        401 => Verdict::Expired,
        // Relative or unparsable Location = same host.
        300..=399 => match o.location.and_then(redirect_host) {
            Some(host) if host != o.target_host => Verdict::Expired,
            _ => Verdict::Fine,
        },
        403 if !json => Verdict::Suspect,
        200..=299 if o.client_accepts_json && html => Verdict::Expired,
        _ => Verdict::Fine,
    }
}

/// The media type of a `Content-Type`, lowercased, without parameters.
fn media_type(content_type: &str) -> String {
    let media = content_type.split(';').next().unwrap_or_default();
    media.trim().to_ascii_lowercase()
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
