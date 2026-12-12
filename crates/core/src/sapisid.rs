//! Google's signed session header, `Authorization: SAPISIDHASH <time>_<hash>`.
//!
//! Google's web apps call their API hosts (`clients6.google.com`, `*-pa.clients6.google.com`) with
//! the session cookies and this header, which proves the page could read the `SAPISID` cookie:
//! the hash is SHA-1 of `<unix seconds> <cookie value> <origin of the web app>`. A call with the
//! cookies alone answers `401`. The proxy derives the header, so the command never sees the cookie
//! value, only a hash of it that is good for the app's origin and about a day.
//!
//! yt-dlp (`_make_sid_authorization`) and YouTube.js (`generateSidAuth`) build the same header for
//! YouTube. Google sends one hash per cookie, `SAPISID`, `__Secure-1PAPISID` and
//! `__Secure-3PAPISID`, space-joined: a session may hold any of them.
use crate::jar::Jar;
use hyper::header::HeaderValue;
use sha1::{Digest, Sha1};
use url::Url;

/// The header's scheme for each cookie that holds the secret.
const COOKIES: [(&str, &str); 3] = [
    ("SAPISIDHASH", "SAPISID"),
    ("SAPISID1PHASH", "__Secure-1PAPISID"),
    ("SAPISID3PHASH", "__Secure-3PAPISID"),
];

/// The `Authorization` value for a request to `url` from the web app at `origin` (such as
/// `https://calendar.google.com`), or `None` when the session holds none of the three cookies.
pub fn authorization(jar: &Jar, url: &Url, origin: &str, unix_seconds: u64) -> Option<HeaderValue> {
    let hashes: Vec<String> = COOKIES
        .iter()
        .filter_map(|(scheme, cookie)| {
            let secret = jar.value_for(url, cookie)?;
            let digest = Sha1::digest(format!("{unix_seconds} {secret} {origin}"));
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            Some(format!("{scheme} {unix_seconds}_{hex}"))
        })
        .collect();
    let value = HeaderValue::from_str(&hashes.join(" ")).ok()?;
    (!hashes.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookie::Cookie;

    fn cookie(name: &str, value: &str) -> Cookie {
        Cookie {
            domain: ".google.com".into(),
            name: name.into(),
            value: value.into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires: None,
            partition_key: None,
        }
    }

    const ORIGIN: &str = "https://calendar.google.com";

    #[test]
    fn hashes_time_cookie_and_origin_with_sha1() {
        // sha1("1700000000 abc https://calendar.google.com"), from Python's hashlib.
        let jar = Jar::new(vec![cookie("SAPISID", "abc")]);
        let url = Url::parse("https://clients6.google.com/calendar/v3/x").unwrap();
        let got = authorization(&jar, &url, ORIGIN, 1_700_000_000).unwrap();
        assert_eq!(
            got,
            "SAPISIDHASH 1700000000_3289299a820553dd01b1a7a5628b67ae9f0082d5"
        );
    }

    #[test]
    fn sends_one_hash_per_cookie_the_session_holds() {
        let jar = Jar::new(vec![
            cookie("SAPISID", "abc"),
            cookie("__Secure-1PAPISID", "def"),
            cookie("__Secure-3PAPISID", "ghi"),
        ]);
        let url = Url::parse("https://clients6.google.com/").unwrap();
        let got = authorization(&jar, &url, ORIGIN, 1_700_000_000).unwrap();
        assert_eq!(
            got,
            "SAPISIDHASH 1700000000_3289299a820553dd01b1a7a5628b67ae9f0082d5 \
             SAPISID1PHASH 1700000000_d645ec1881373b0b60a90e0cde8847971cbe6ace \
             SAPISID3PHASH 1700000000_5de9be5cfc4c1add5fc176cb1bc4c71b8a120f46"
        );
    }

    #[test]
    fn a_session_without_the_cookies_gets_no_header() {
        let jar = Jar::new(vec![cookie("SID", "abc")]);
        let url = Url::parse("https://clients6.google.com/").unwrap();
        assert!(authorization(&jar, &url, ORIGIN, 1).is_none());
    }

    #[test]
    fn a_cookie_of_another_site_is_not_used() {
        let mut other = cookie("SAPISID", "abc");
        other.domain = ".example.org".into();
        let jar = Jar::new(vec![other]);
        let url = Url::parse("https://clients6.google.com/").unwrap();
        assert!(authorization(&jar, &url, ORIGIN, 1).is_none());
    }
}
