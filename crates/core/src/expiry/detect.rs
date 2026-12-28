//! Generic expiry detection. OWNER: expiry worker.
use std::borrow::Cow;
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
    /// Is the answer a sign-in form served in the place of what was asked for
    /// ([`has_sign_in_form`] for an [`is_api_path`])? The proxy reads the body for it only for an
    /// MCP server that named no type (`untyped_mcp`).
    pub sign_in_form: bool,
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
///   is an expired session, as is a sign-in form (`Observed::sign_in_form`) served so to an MCP
///   server. SSO gateways answer an expired session that way: Google IAP sends 401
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
                    || is_login_path(to.path(), false)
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
                    && is_login_path(to.path(), !o.write)
                    && !is_login_path(o.path, true) =>
            {
                Verdict::Expired
            }
            _ => Verdict::Fine,
        },
        403 if !json => Verdict::Suspect,
        200..=299 if (o.client_accepts_json || o.sign_in_form) && html => {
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
        && is_login_path(path, true)
}

/// Whether `path` is a login page's: one of its segments is `login`, `signin`, `sign-in`,
/// `sign_in`, `log-in` or `logon`, or it ends in `oauth2/start`, which is how an app, or the gateway
/// in front of it, sends a visitor without a session to sign in. With `pages`, a segment with a
/// page's extension (`login.aspx`, `login.jsp`) is one too. A write is judged without: the site may
/// have handled it, and [`Verdict::Expired`] sends it again.
fn is_login_path(path: &str, pages: bool) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with("/oauth2/start")
        || path.split('/').any(|segment| {
            let name = match segment.rsplit_once('.') {
                Some((
                    name,
                    "action" | "aspx" | "do" | "htm" | "html" | "jsp" | "jspa" | "php",
                )) if pages => name,
                _ => segment,
            };
            matches!(
                name,
                "login" | "signin" | "sign-in" | "sign_in" | "log-in" | "logon"
            )
        })
}

/// Whether `path` is an API's, where data is asked for and not a page: one of its segments is
/// `api`, `apis`, `rest` or `graphql`.
pub fn is_api_path(path: &str) -> bool {
    path.split('/').any(|segment| {
        ["api", "apis", "rest", "graphql"]
            .iter()
            .any(|name| segment.eq_ignore_ascii_case(name))
    })
}

/// How much of an answer [`has_sign_in_form`] looks through: a sign-in page is a small one.
pub const SIGN_IN_READ: usize = 256 * 1024;

/// Whether the HTML `body`, as sent with `content_encoding`, holds a form to sign in with: a
/// password field, or a SAML request to post to the identity provider ([SAML bindings, 3.5]). What
/// a comment, script, style or template holds is no field the page shows, such as the sign-in
/// dialog a single-page app builds later.
///
/// [SAML bindings, 3.5]: https://docs.oasis-open.org/security/saml/v2.0/saml-bindings-2.0-os.pdf
pub fn has_sign_in_form(body: &[u8], content_encoding: Option<&str>) -> bool {
    let Some(html) = decoded(body, content_encoding, SIGN_IN_READ) else {
        return false;
    };
    let html = String::from_utf8_lossy(&html).to_ascii_lowercase();
    let mut rest = html.as_str();
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let hidden = [
            ("<!--", "-->"),
            ("<script", "</script"),
            ("<style", "</style"),
            ("<template", "</template"),
        ];
        if let Some((open, close)) = hidden.iter().find(|(open, _)| rest.starts_with(open)) {
            rest = rest[open.len()..]
                .split_once(close)
                .map_or("", |(_, after)| after);
            continue;
        }
        rest = &rest[1..];
        let Some(input) = rest.strip_prefix("input") else {
            continue;
        };
        // To the next tag at most, so that a page of unclosed ones is read once.
        let input = input.split(['>', '<']).next().unwrap_or_default();
        let signs_in = input
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .any(|attribute| {
                let attribute = attribute.replace(['"', '\''], "");
                attribute == "type=password" || attribute == "name=samlrequest"
            });
        if signs_in {
            return true;
        }
    }
    false
}

/// `body` without its `content_encoding`, at most `max` bytes of it, or `None` for an encoding
/// ssoxy doesn't decode. A body cut short decodes as far as it goes.
fn decoded<'a>(
    body: &'a [u8],
    content_encoding: Option<&str>,
    max: usize,
) -> Option<Cow<'a, [u8]>> {
    match content_encoding.map(str::to_ascii_lowercase).as_deref() {
        None | Some("identity") => Some(Cow::Borrowed(&body[..body.len().min(max)])),
        // Gzip is what a client such as Go's mcp-grafana takes.
        Some("gzip" | "x-gzip") => {
            use std::io::Read;
            let mut plain = Vec::new();
            let mut unzip = flate2::read::GzDecoder::new(body).take(max as u64);
            let _ = unzip.read_to_end(&mut plain);
            Some(Cow::Owned(plain))
        }
        // shortcut: gzip is all Grafana and Go's client use; decode others if a front end sends
        // them.
        Some(_) => None,
    }
}

/// Whether a 401's body, as sent with `content_encoding`, is Grafana's `session.token.rotate`: the
/// session is valid, but its token is due for rotation, which only Grafana's web page does
/// (`public/app/core/services/backend_srv.ts`, `rotateToken()`).
pub fn grafana_wants_rotation(body: &[u8], content_encoding: Option<&str>) -> bool {
    decoded(body, content_encoding, 64 * 1024)
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
        .is_some_and(|v| v["messageId"] == "session.token.rotate")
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
