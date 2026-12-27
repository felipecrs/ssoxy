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
    /// Is the command a stdio MCP server (`--mcp`), and did this request name no type? It reads
    /// data all the same: mcp-grafana's Loki and Prometheus calls send no `Accept`.
    pub untyped_mcp: bool,
    /// Did the command's own `Authorization` go to the site, beside ssoxy's token in
    /// `Proxy-Authorization`?
    pub own_authorization: bool,
    /// The request's path, without its query.
    pub path: &'a str,
    /// The target, to resolve `location` against and spot cross-host SSO redirects.
    pub target: &'a Url,
    /// Is the request a write (a method that is not safe)? The site may have handled one, so an
    /// answer that only looks like an expiry is [`Verdict::Unsure`].
    pub write: bool,
    /// The login page the user is sent to (`--login-url`), whose host a redirect may name.
    pub login: Option<&'a Url>,
}

/// What one upstream response says about the session.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// An ordinary answer, errors included: pass it through.
    Fine,
    /// The session is gone: re-read it and retry once, then ask the user to log in.
    Expired,
    /// A non-JSON 403, which is a sign-in page (oauth2-proxy's, Jenkins') as often as a denied
    /// permission, or a 401 to the command's own credentials, which may be what the site refuses:
    /// re-read the session and retry once, then pass the answer through. Never opens the login
    /// page.
    Suspect,
    /// A write the site may have handled, answered with a redirect to a place that is no login
    /// page, or with HTML to a client that asked for JSON: a gateway in front of the site says an
    /// expired session so, but so does a site that took the write and sent the client on to pay, or
    /// showed a confirmation. Pass the answer on and say so; never send the write again.
    Unsure,
}

/// Judges one upstream response.
///
/// - 401, a redirect to another host, or an HTML page answering a JSON client's request with 2xx
///   is an expired session. SSO gateways answer an expired session that way: Google IAP sends 401
///   to XHR, oauth2-proxy sends it to clients that accept `application/json` (and on its API
///   routes), others redirect to their login host, and an app that redirects to its own `/login`
///   serves that page as 200.
/// - For a write (`Observed::write`), a redirect to another host and an HTML page are
///   [`Verdict::Unsure`] unless the redirect goes to a login page ([`is_login_path`], or the host
///   of `--login-url`): the site may have handled the write and sent the client on to pay. An auth
///   layer in front of the site answers before the site handles it, and says so with a 401 or a
///   redirect to its login page, which stay expired.
/// - A redirect to the site's own login page ([`is_login_path`]) is one too, for a client that asked
///   for JSON, and for an MCP server that asked for no type (`Observed::untyped_mcp`): an app with a
///   stale session behind a gateway that still lets requests through answers an API call that way,
///   and the client follows it by itself to a `200` page it cannot read. A request to a login page
///   that is sent on to another (`/login` to `/login/`) is not, and neither is a page load of any
///   other client that did not ask for JSON: that is the site's own business, and passes through.
/// - A 401 to a request with the command's own `Authorization` is [`Verdict::Suspect`]: the site
///   may be refusing those credentials, not the session.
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
        401 if o.own_authorization => Verdict::Suspect,
        401 => Verdict::Expired,
        // Resolved against the target, so a relative `Location` is the same host and a
        // scheme-relative one (`//sso.example.com/login`) is not. Unparsable = same host.
        300..=399 => match o.location.and_then(|l| o.target.join(l).ok()) {
            Some(to) if to.has_host() && host_of(&to) != host_of(o.target) => {
                let to_login = !o.write
                    || is_login_path(to.path())
                    || o.login.is_some_and(|login| host_of(login) == host_of(&to));
                if to_login {
                    Verdict::Expired
                } else {
                    Verdict::Unsure
                }
            }
            // The client would follow it by itself and take the login page for the answer.
            Some(to)
                if (o.client_accepts_json || o.untyped_mcp)
                    && is_login_path(to.path())
                    && !is_login_path(o.path) =>
            {
                Verdict::Expired
            }
            _ => Verdict::Fine,
        },
        403 if !json => Verdict::Suspect,
        200..=299 if o.client_accepts_json && html => {
            if o.write {
                Verdict::Unsure
            } else {
                Verdict::Expired
            }
        }
        _ => Verdict::Fine,
    }
}

/// Whether an answer is the site's login page: HTML served with `2xx` to a request for a login
/// page's `path` ([`is_login_path`]). [`judge`] takes it for an expiry only when the client asked
/// for JSON. A client that asked for no type in particular may have fetched it on purpose, so the
/// proxy only says so ([`Verdict::Fine`] is unchanged).
pub fn is_login_page(status: u16, content_type: Option<&str>, path: &str) -> bool {
    (200..300).contains(&status)
        && content_type.map(media_type).as_deref() == Some("text/html")
        && is_login_path(path)
}

/// Whether `path` is a login page's: one of its segments is `login`, `signin`, `sign-in`,
/// `sign_in`, `log-in`, `logon`, or it ends in `oauth2/start`, which is how an app, or the gateway
/// in front of it, sends a visitor without a session to sign in.
fn is_login_path(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with("/oauth2/start")
        || path.split('/').any(|segment| {
            matches!(
                segment,
                "login" | "signin" | "sign-in" | "sign_in" | "log-in" | "logon"
            )
        })
}

/// Whether a 401's body, as sent with `content_encoding`, is Grafana's `session.token.rotate`: the
/// session is valid, but its token is due for rotation, which only Grafana's web page does
/// (`public/app/core/services/backend_srv.ts`, `rotateToken()`).
pub fn grafana_wants_rotation(body: &[u8], content_encoding: Option<&str>) -> bool {
    let mut plain = Vec::new();
    let body = match content_encoding.map(str::to_ascii_lowercase).as_deref() {
        None | Some("identity") => body,
        // Grafana gzips its answers for a client that takes gzip, as Go's mcp-grafana does.
        Some("gzip" | "x-gzip") => {
            use std::io::Read;
            let mut unzip = flate2::read::GzDecoder::new(body).take(64 * 1024);
            let _ = unzip.read_to_end(&mut plain);
            &plain
        }
        // shortcut: gzip is all Grafana and Go's client use; decode others if a front end sends them.
        Some(_) => return false,
    };
    serde_json::from_slice::<serde_json::Value>(body)
        .is_ok_and(|v| v["messageId"] == "session.token.rotate")
}

/// Where Grafana rotates the session token for a request to `path_and_query`: under the same sub
/// path (`root_url`), which is everything before the request's first `api` or `apis` segment, since
/// Grafana answers `session.token.rotate` only to those and redirects page loads instead.
pub fn grafana_rotate_path(path_and_query: &str) -> String {
    let path = path_and_query.split('?').next().unwrap_or_default();
    let api = path.match_indices('/').map(|(i, _)| i).find(|&i| {
        let segment = path[i + 1..].split('/').next().unwrap_or_default();
        segment == "api" || segment == "apis"
    });
    format!("{}/api/user/auth-tokens/rotate", &path[..api.unwrap_or(0)])
}

/// The media type of a `Content-Type`, lowercased, without parameters.
pub fn media_type(content_type: &str) -> String {
    let media = content_type.split(';').next().unwrap_or_default();
    media.trim().to_ascii_lowercase()
}

/// `host[:port]` of `u`, with the port only when it is not the scheme's default, so a same-host
/// redirect that names no port matches a default-port target.
pub fn host_of(u: &Url) -> String {
    match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    }
}
