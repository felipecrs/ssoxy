//! RFC 6265 request-selection and in-memory jar behavior.
//!
//! These exercise the pure, deterministic core: `select_cookies` and `Jar`. `load_for` itself is
//! not tested here — it reads the running user's real browser stores via rookie, and `SourceArgs`
//! exposes no cookie-DB path to point at a fixture. A fixture Chromium DB would also be
//! OS-specific (Windows requires a Local State key even for the plaintext read path), so per the
//! task we factor selection into `select_cookies` and test that directly; there is no
//! `tests/fixtures/`.
use ssoxy_core::cookie::{Cookie, select_cookies};
use ssoxy_core::jar::Jar;
use url::Url;

const FAR_FUTURE: i64 = 4_102_444_800; // 2100-01-01

fn c(name: &str, domain: &str, path: &str) -> Cookie {
    Cookie {
        name: name.into(),
        value: format!("val-{name}"),
        domain: domain.into(),
        path: path.into(),
        secure: false,
        http_only: false,
        expires: None,
        partition_key: None,
    }
}

fn selected_names(target: &str, cookies: Vec<Cookie>) -> Vec<String> {
    let url = Url::parse(target).unwrap();
    let mut names: Vec<String> = select_cookies(&url, cookies)
        .into_iter()
        .map(|c| c.name)
        .collect();
    names.sort();
    names
}

#[test]
fn debug_never_leaks_value() {
    let cookie = Cookie {
        value: "super-secret-token".into(),
        ..c("sid", "example.com", "/")
    };
    let dbg = format!("{cookie:?}");
    assert!(
        !dbg.contains("super-secret-token"),
        "Debug leaked the value: {dbg}"
    );
    assert!(dbg.contains("sid") && dbg.contains("example.com"));
}

#[test]
fn host_only_matches_exact_host_not_subdomain() {
    let cookies = vec![c("host_only", "example.com", "/")];
    assert_eq!(
        selected_names("https://example.com/", cookies.clone()),
        ["host_only"]
    );
    assert!(selected_names("https://api.example.com/", cookies).is_empty());
}

#[test]
fn domain_cookie_matches_host_and_subdomains() {
    let cookies = vec![c("dom", ".example.com", "/")];
    assert_eq!(
        selected_names("https://example.com/", cookies.clone()),
        ["dom"]
    );
    assert_eq!(
        selected_names("https://api.example.com/", cookies.clone()),
        ["dom"]
    );
    assert!(selected_names("https://notexample.com/", cookies.clone()).is_empty());
    assert!(selected_names("https://example.org/", cookies).is_empty());
}

#[test]
fn path_prefix_matching() {
    let cookies = vec![c("p", "example.com", "/app")];
    assert_eq!(
        selected_names("https://example.com/app", cookies.clone()),
        ["p"]
    );
    assert_eq!(
        selected_names("https://example.com/app/sub", cookies.clone()),
        ["p"]
    );
    assert!(selected_names("https://example.com/application", cookies.clone()).is_empty());
    assert!(selected_names("https://example.com/other", cookies).is_empty());
}

#[test]
fn secure_cookies_require_https_target() {
    let cookies = vec![Cookie {
        secure: true,
        ..c("s", "example.com", "/")
    }];
    assert_eq!(
        selected_names("https://example.com/", cookies.clone()),
        ["s"]
    );
    assert!(selected_names("http://example.com/", cookies).is_empty());
}

#[test]
fn expiry_is_enforced_and_session_cookies_kept() {
    let cookies = vec![
        Cookie {
            expires: Some(1),
            ..c("expired", "example.com", "/")
        },
        Cookie {
            expires: Some(FAR_FUTURE),
            ..c("future", "example.com", "/")
        },
        Cookie {
            expires: None,
            ..c("session", "example.com", "/")
        },
    ];
    assert_eq!(
        selected_names("https://example.com/", cookies),
        ["future", "session"]
    );
}

#[test]
fn chips_partitioned_cookie_requires_matching_top_level_site() {
    // Stored like `domain`: the dotted form DevTools produces. The extension, the cookie store and
    // the seed leave partition_key empty (None), so only DevTools cookies are ever partition-matched.
    let under_target = Cookie {
        partition_key: Some(".example.com".into()),
        ..c("chips_here", "example.com", "/")
    };
    let under_other = Cookie {
        partition_key: Some(".other.com".into()),
        ..c("chips_elsewhere", "example.com", "/")
    };
    let cookies = vec![under_target, under_other];
    // Top-level site is the target: only the cookie partitioned under example.com is sent.
    assert_eq!(
        selected_names("https://example.com/", cookies),
        ["chips_here"]
    );
}

// ---- Jar ----

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn jar_header_includes_and_excludes_by_match() {
    let jar = Jar::new(vec![Cookie {
        secure: true,
        expires: Some(FAR_FUTURE),
        ..c("sid", "example.com", "/")
    }]);
    assert_eq!(
        jar.header_for(&url("https://example.com/")),
        Some("sid=val-sid".into())
    );
    // Secure cookie not sent over http, and not to an unrelated host.
    assert_eq!(jar.header_for(&url("http://example.com/")), None);
    assert_eq!(jar.header_for(&url("https://other.com/")), None);
    assert_eq!(jar.names(), ["sid"]);
}

#[test]
fn jar_stores_and_deletes_upstream_set_cookie() {
    let mut jar = Jar::new(vec![]);
    let u = url("https://example.com/");

    jar.store_set_cookie(&u, "new=1; Path=/");
    assert_eq!(jar.header_for(&u), Some("new=1".into()));

    // Max-Age=0 deletes it.
    jar.store_set_cookie(&u, "new=; Path=/; Max-Age=0");
    assert_eq!(jar.header_for(&u), None);
}

#[test]
fn reseed_refreshes_browser_cookies_but_keeps_upstream() {
    let mut jar = Jar::new(vec![
        c("sid", "example.com", "/"),
        c("stale", "example.com", "/"), // present now, gone after re-read
    ]);
    let u = url("https://example.com/");
    jar.store_set_cookie(&u, "csrf=upstream; Path=/");

    // Browser re-read: sid changed, stale is gone, csrf was never a browser cookie.
    jar.reseed(vec![Cookie {
        value: "refreshed".into(),
        ..c("sid", "example.com", "/")
    }]);

    let header = jar.header_for(&u).unwrap();
    assert!(
        header.contains("sid=refreshed"),
        "fresh browser value should win: {header}"
    );
    assert!(
        header.contains("csrf=upstream"),
        "upstream cookie should survive reseed: {header}"
    );
    assert!(
        !header.contains("stale"),
        "removed browser cookie should be gone: {header}"
    );
}
