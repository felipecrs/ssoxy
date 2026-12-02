//! Session-bound CSRF tokens. Some sites refuse a write that comes with the session cookie but
//! without a token tied to that session, and their own pages fetch the token from an endpoint of the
//! site, then send it in a header:
//!
//! - Jenkins: `GET /crumbIssuer/api/json` gives the crumb and the header to send it in,
//!   `Jenkins-Crumb`. The crumb holds the web session ID
//!   (<https://www.jenkins.io/doc/book/security/csrf-protection/>).
//! - TeamCity: `GET /authenticationTest.html?csrf` gives the token for `X-TC-CSRF-Token`, which must
//!   match the one in the user's session
//!   (<https://www.jetbrains.com/help/teamcity/csrf-protection.html>).
//!
//! The proxy asks for one on a 403 to a write, and retries once with it unless the write already
//! carried it. A site that has no issuer is not asked again until the session is read again.
use crate::upstream::{Upstream, UpstreamRequest};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{
    Method, StatusCode,
    header::{self, HeaderName, HeaderValue},
};

/// A token and the header it goes in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Token {
    pub name: HeaderName,
    pub value: HeaderValue,
}

/// Reads a token from an issuer's answer.
type Parse = fn(&[u8]) -> Option<Token>;

/// Where a site hands out its token, under the site's root, and how to read the answer.
const ISSUERS: [(&str, Parse); 2] = [
    ("/crumbIssuer/api/json", jenkins),
    ("/authenticationTest.html?csrf", teamcity),
];

/// How many roots to try: the origin's, then the first directories of the request's path.
/// shortcut: a site served three or more directories deep is not found; take the root from the
/// target URL if one turns up.
const DEPTH: usize = 3;

/// What the proxy knows of the site's token in the current session.
#[derive(Debug, Default)]
pub(super) struct Known {
    /// The token the site handed out, which every write carries.
    pub token: Option<Token>,
    /// The site has no issuer: a refused write does not ask again until the session is read again.
    pub none: bool,
}

/// What the site's issuers answered.
#[derive(Debug)]
pub(super) enum Fetched {
    Token(Token),
    /// Each said it is none: a `404`, or a whole `200` that is no token, such as a page.
    NoIssuer,
    /// Some could not say: no answer, an error status, a redirect, or a body cut short.
    Unknown,
}

/// Asks the site for its token through `upstream`, with `request`'s session and headers, and
/// returns the first one found.
pub(super) async fn fetch<U: Upstream>(upstream: &U, request: &UpstreamRequest) -> Fetched {
    let mut headers = request.headers.clone();
    // A GET has no body, the client's Accept-Encoding would get the token compressed, and the
    // write's conditions are not the token's.
    for h in [
        header::CONTENT_TYPE,
        header::CONTENT_ENCODING,
        header::ACCEPT,
        header::ACCEPT_ENCODING,
        header::IF_MATCH,
        header::IF_NONE_MATCH,
        header::IF_MODIFIED_SINCE,
        header::IF_UNMODIFIED_SINCE,
        header::IF_RANGE,
    ] {
        headers.remove(h);
    }
    let mut known = true;
    for root in roots(&request.path_and_query) {
        for (path, parse) in ISSUERS {
            let get = UpstreamRequest {
                method: Method::GET,
                path_and_query: format!("{root}{path}"),
                headers: headers.clone(),
                body: Bytes::new(),
            };
            let mut resp = match upstream.send(get).await {
                Ok(resp) if resp.status == StatusCode::OK => resp,
                Ok(resp) if resp.status == StatusCode::NOT_FOUND => continue,
                _ => {
                    known = false;
                    continue;
                }
            };
            // A token is short: a longer answer is a page.
            // TODO: use `Limited::new(resp.body, MAX_TOKEN).collect()` once
            // https://github.com/rust-lang/rust/issues/110338 is fixed: on this boxed body it fails
            // to compile with "implementation of `From` is not general enough" in the proxy's task.
            let mut body = Vec::new();
            let page = loop {
                match resp.body.frame().await {
                    None => break false,
                    Some(Ok(frame)) => body.extend(frame.into_data().unwrap_or_default()),
                    Some(Err(_)) => {
                        known = false;
                        break true;
                    }
                }
                if body.len() > MAX_TOKEN {
                    break true;
                }
            };
            if !page && let Some(token) = parse(&body) {
                return Fetched::Token(token);
            }
        }
    }
    if known {
        Fetched::NoIssuer
    } else {
        Fetched::Unknown
    }
}

/// The longest answer read as a token.
const MAX_TOKEN: usize = 4096;

/// The roots a site may be served under, for a request to `path_and_query`: the origin's root
/// first, then the path's first directories, as for a Jenkins under `/jenkins`.
fn roots(path_and_query: &str) -> impl Iterator<Item = &str> {
    let path = path_and_query.split('?').next().unwrap_or_default();
    let dirs = path.match_indices('/').skip(1).map(|(i, _)| &path[..i]);
    std::iter::once("").chain(dirs).take(DEPTH)
}

/// Jenkins' `{"crumbRequestField": "Jenkins-Crumb", "crumb": "..."}`.
fn jenkins(body: &[u8]) -> Option<Token> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let name = v["crumbRequestField"].as_str()?;
    let crumb = v["crumb"].as_str().filter(|c| !c.is_empty())?;
    // Only a crumb's field, never a header that steers the request, such as Host or Cookie.
    if !name.to_ascii_lowercase().contains("crumb") {
        return None;
    }
    Some(Token {
        name: HeaderName::from_bytes(name.as_bytes()).ok()?,
        value: HeaderValue::from_str(crumb).ok()?,
    })
}

/// TeamCity's token, a bare UUID. Its docs give no format; TeamCity 2026.2 hands out a random
/// (version 4) one. Anything else, such as the login page a logged-out session gets, is not one.
fn teamcity(body: &[u8]) -> Option<Token> {
    let token = body.trim_ascii();
    let uuid = token.len() == 36
        && token.iter().enumerate().all(|(i, &b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    if !uuid {
        return None;
    }
    Some(Token {
        name: HeaderName::from_static("x-tc-csrf-token"),
        value: HeaderValue::from_bytes(token).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_are_the_origin_s_then_the_path_s_first_directories() {
        let roots = |p| roots(p).collect::<Vec<_>>();
        assert_eq!(roots("/mcp-server/mcp"), ["", "/mcp-server"]);
        assert_eq!(
            roots("/jenkins/job/a/build?delay=0"),
            ["", "/jenkins", "/jenkins/job"]
        );
        assert_eq!(roots("/"), [""]);
        assert_eq!(
            roots("/x?a=/b/c"),
            [""],
            "a slash in the query is no directory"
        );
    }

    #[test]
    fn only_a_token_is_taken_for_one() {
        let crumb = br#"{"_class":"hudson.security.csrf.DefaultCrumbIssuer","crumb":"c1","crumbRequestField":"Jenkins-Crumb"}"#;
        assert_eq!(
            jenkins(crumb),
            Some(Token {
                name: HeaderName::from_static("jenkins-crumb"),
                value: HeaderValue::from_static("c1"),
            })
        );
        for steer in ["Host", "Cookie", "Authorization"] {
            let body = format!(r#"{{"crumb":"x","crumbRequestField":"{steer}"}}"#);
            assert_eq!(jenkins(body.as_bytes()), None, "{steer}");
        }
        assert_eq!(
            jenkins(br#"{"crumb":"","crumbRequestField":"Jenkins-Crumb"}"#),
            None
        );
        assert_eq!(jenkins(b"<html>log in</html>"), None);

        let token = teamcity(b"3f6a1c2e-9b7d-4e5f-8a90-b1c2d3e4f5a6\n").unwrap();
        assert_eq!(token.name, "x-tc-csrf-token");
        assert_eq!(token.value, "3f6a1c2e-9b7d-4e5f-8a90-b1c2d3e4f5a6");
        for page in [
            &b"<!DOCTYPE html><title>Log in</title>"[..],
            b"",
            b"{\"a\":1}",
            b"OK",
            b"null",
            b"healthy",
            b"3f6a1c2e9b7d4e5f8a90b1c2d3e4f5a6",
            b"3f6a1c2e-9b7d-4e5f-8a90-b1c2d3e4f5a6 and more",
        ] {
            assert_eq!(teamcity(page), None, "{}", String::from_utf8_lossy(page));
        }
    }
}
