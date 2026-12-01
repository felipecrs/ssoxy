//! Parse the text DevTools puts on the clipboard for "Copy as cURL (bash)" and turn its `Cookie`
//! header into cookies for core's jar. Pure, so it is unit-tested without a browser.
//!
//! DevTools builds the command from the request headers the network stack actually sent, which is
//! why the `Cookie` header in it carries `HttpOnly` cookies too: `HttpOnly` hides a cookie from page
//! script, not from the request or from DevTools. Current DevTools writes `curl --url '<url>'` and
//! puts the cookies in `-b '<header>'`; older versions wrote `curl '<url>'` and `-H 'cookie: ...'`.
//! Both forms are accepted. See `NetworkLogView.generateCurlCommand` in the DevTools frontend.
use anyhow::{Result, bail};
use ssoxy_core::cookie::Cookie;
use url::Url;

/// What one copied request says: where it went and the cookies it carried. No `Debug`: it holds
/// cookie values, which must never reach logs or error messages.
pub struct CopiedRequest {
    pub url: Url,
    /// The raw `Cookie` header value, or `None` when the request carried no cookies.
    pub cookie_header: Option<String>,
}

/// The `curl` options DevTools (or a hand-written command) may give that take a value, so their
/// value is never mistaken for the URL.
const VALUE_OPTIONS: &[&str] = &[
    "-H",
    "--header",
    "-b",
    "--cookie",
    "-X",
    "--request",
    "-d",
    "--data",
    "--data-raw",
    "--data-binary",
    "--data-urlencode",
    "-A",
    "--user-agent",
    "-e",
    "--referer",
    "-u",
    "--user",
    "--url",
];

/// Parse a "Copy as cURL (bash)" command. Fails when the text is not a `curl` command or names no
/// URL, so whatever else happens to be on the clipboard is rejected, never half-trusted.
pub fn parse(text: &str) -> Result<CopiedRequest> {
    let words = split_posix(text)?;
    let mut words = words.into_iter();
    if words.next().as_deref() != Some("curl") {
        bail!("the clipboard does not hold a curl command");
    }
    let (mut url, mut cookie) = (None, None);
    while let Some(word) = words.next() {
        if VALUE_OPTIONS.contains(&word.as_str()) {
            let Some(value) = words.next() else {
                bail!("the curl command ends after {word}");
            };
            match word.as_str() {
                "--url" => url = Some(value),
                "-b" | "--cookie" => cookie = Some(value),
                "-H" | "--header" => {
                    if let Some((name, v)) = value.split_once(':')
                        && name.trim().eq_ignore_ascii_case("cookie")
                    {
                        cookie = Some(v.trim().to_owned());
                    }
                }
                _ => {}
            }
        } else if !word.starts_with('-') && url.is_none() {
            url = Some(word);
        }
    }
    let Some(url) = url else {
        bail!("the curl command names no URL");
    };
    // DevTools backslash-escapes []{} in the URL against curl's globbing; inside single quotes the
    // shell keeps the backslash, and curl removes it. Do what curl does.
    let url = url
        .replace("\\[", "[")
        .replace("\\]", "]")
        .replace("\\{", "{")
        .replace("\\}", "}");
    let url = Url::parse(&url).map_err(|e| anyhow::anyhow!("the curl command's URL: {e}"))?;
    Ok(CopiedRequest {
        url,
        cookie_header: cookie.filter(|c| !c.trim().is_empty()),
    })
}

/// Whether the copied request went to the capture URL's site (same scheme, host and port). The
/// capture reloads whatever page the capture URL led to, so after a same-site redirect the copied
/// request is that page's, carrying the cookies the browser sends there. A request on another
/// origin means the site sent the browser away, to a login page, so its cookies are not the site's.
pub fn is_same_origin(copied: &CopiedRequest, capture_url: &Url) -> bool {
    copied.url.origin() == capture_url.origin()
}

/// The cookies of a `Cookie` header, host-scoped to `target` for replay. The header carries only
/// names and values, so every cookie is replayed host-only on `/`: the browser chose them for
/// `target`, and ssoxy sends them only to `target`'s origin. When a name repeats (cookies of the same
/// name scoped to different paths or domains), the first one wins: browsers list the most specific
/// first (RFC 6265, section 5.4) and servers read the first, while the jar would keep the last.
pub fn cookies_from_header(header: &str, target: &Url) -> Vec<Cookie> {
    let host = target.host_str().unwrap_or_default().to_owned();
    let secure = target.scheme() == "https";
    let mut seen = std::collections::HashSet::new();
    header
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| !name.is_empty() && seen.insert(*name))
        .map(|(name, value)| Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: host.clone(),
            path: "/".to_owned(),
            secure,
            http_only: false,
            expires: None,
            partition_key: None,
        })
        .collect()
}

/// Split a bash command line the way bash would for the quoting DevTools emits: single quotes,
/// `$'...'` (ANSI-C) quotes, backslash escapes and `\`-newline continuations.
fn split_posix(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => bail!("unterminated quote in the curl command"),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_word = true;
                ansi_c(&mut chars, &mut cur)?;
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                            cur.push(chars.next().unwrap_or_default())
                        }
                        Some(ch) => cur.push(ch),
                        None => bail!("unterminated quote in the curl command"),
                    }
                }
            }
            '\\' => match chars.next() {
                // A line continuation joins the lines; it is not part of any word.
                Some('\n') => {}
                Some('\r') if chars.peek() == Some(&'\n') => {
                    chars.next();
                }
                Some(ch) => {
                    in_word = true;
                    cur.push(ch);
                }
                None => {}
            },
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// The body of a `$'...'` string, after the opening quote. DevTools uses it when a value has a
/// quote, `!` or a control character, escaping them as `\'`, `\\`, `\n`, `\r` and `\uXXXX`.
fn ansi_c(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut String) -> Result<()> {
    loop {
        match chars.next() {
            Some('\'') => return Ok(()),
            Some('\\') => match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| anyhow::anyhow!("bad \\u escape in the curl command"))?;
                    out.push(code);
                }
                Some(ch) => out.push(ch),
                None => bail!("unterminated quote in the curl command"),
            },
            Some(ch) => out.push(ch),
            None => bail!("unterminated quote in the curl command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parses_current_devtools_output() {
        // As Chrome 15x writes it for a document request: --url first, cookies in -b.
        let text = "curl --url 'https://app.example.org/api/me?x=1' \\\n  -H 'accept: text/html' \\\n  -b 'sid=abc.def-ghi_jkl|1%2F; keep=k=v' \\\n  -H 'user-agent: Mozilla/5.0'";
        let got = parse(text).unwrap();
        assert_eq!(got.url, url("https://app.example.org/api/me?x=1"));
        assert_eq!(
            got.cookie_header.as_deref(),
            Some("sid=abc.def-ghi_jkl|1%2F; keep=k=v")
        );
    }

    #[test]
    fn parses_the_older_positional_url_and_cookie_header() {
        let text =
            "curl 'http://127.0.0.1:5000/echo' \\\n  -H 'Cookie: sid=1; keep=2' \\\n  --compressed";
        let got = parse(text).unwrap();
        assert_eq!(got.url, url("http://127.0.0.1:5000/echo"));
        assert_eq!(got.cookie_header.as_deref(), Some("sid=1; keep=2"));
    }

    #[test]
    fn handles_ansi_c_quotes_and_crlf_continuations() {
        // DevTools switches to $'...' when a value has a quote or `!`.
        let text = "curl --url 'https://a.test/' \r\n  -b $'a=it\\'s; b=x\\u0021y'\r\n";
        let got = parse(text).unwrap();
        assert_eq!(got.cookie_header.as_deref(), Some("a=it's; b=x!y"));
    }

    #[test]
    fn unescapes_url_glob_brackets() {
        let got = parse("curl --url 'https://a.test/q?f\\[0\\]=1'").unwrap();
        assert_eq!(got.url, url("https://a.test/q?f[0]=1"));
    }

    #[test]
    fn a_request_without_cookies_has_none() {
        let got = parse("curl --url 'https://a.test/' -H 'accept: */*'").unwrap();
        assert_eq!(got.cookie_header, None);
        // An empty header counts as none too.
        let got = parse("curl --url 'https://a.test/' -b ''").unwrap();
        assert_eq!(got.cookie_header, None);
    }

    #[test]
    fn rejects_anything_that_is_not_a_curl_command() {
        assert!(parse("").is_err());
        assert!(parse("ssoxy-cookie-capture-pending-1").is_err());
        assert!(parse("fetch('https://a.test/', {})").is_err());
        assert!(parse("curl -H 'accept: */*'").is_err()); // no URL
        assert!(parse("curl --url 'https://a.test/").is_err()); // unterminated
        assert!(parse("curl --url").is_err()); // option without value
    }

    #[test]
    fn checks_the_request_stayed_on_the_capture_url_site() {
        let copied = parse("curl --url 'https://a.test/app/home' -b 'sid=1'").unwrap();
        // The capture URL itself, or the page it redirected to on the same site.
        assert!(is_same_origin(&copied, &url("https://a.test/app/home")));
        assert!(is_same_origin(&copied, &url("https://a.test/")));
        // A login page elsewhere, or the same host on another scheme or port, is not the site.
        assert!(!is_same_origin(&copied, &url("https://sso.a.test/")));
        assert!(!is_same_origin(&copied, &url("http://a.test/")));
        assert!(!is_same_origin(&copied, &url("https://a.test:8443/")));
    }

    #[test]
    fn cookie_header_becomes_host_scoped_cookies() {
        let target = url("https://app.example.org/");
        let cookies = cookies_from_header("sid=a=b; keep=2;  ; =x; flag", &target);
        let pairs: Vec<_> = cookies
            .iter()
            .map(|c| (c.name.as_str(), c.value.as_str()))
            .collect();
        assert_eq!(pairs, [("sid", "a=b"), ("keep", "2")]);
        // Same-name cookies: the first (most specific) is the one replayed.
        let twins = cookies_from_header("JSESSIONID=app; JSESSIONID=root; x=1", &target);
        let pairs: Vec<_> = twins
            .iter()
            .map(|c| (c.name.as_str(), c.value.as_str()))
            .collect();
        assert_eq!(pairs, [("JSESSIONID", "app"), ("x", "1")]);
        assert!(cookies.iter().all(|c| c.domain == "app.example.org"
            && c.path == "/"
            && c.secure
            && c.expires.is_none()));
        // The jar selects them for the target, as the replay will.
        let selected = ssoxy_core::cookie::select_cookies(&target, cookies);
        assert_eq!(selected.len(), 2);
    }
}
