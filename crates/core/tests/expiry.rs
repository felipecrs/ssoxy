//! Tests for session-expiry detection and the login dedupe.
use ssoxy_core::expiry::detect::{
    Observed, SIGN_IN_READ, Verdict, has_sign_in_form, is_api_path, is_login_page, judge,
};
use ssoxy_core::expiry::login::open_once;
use std::time::Duration;
use url::Url;

/// The verdict on a response with `status`, `location` and `content_type`, to a client that asked
/// for JSON when `json` is set, from a target at `https://app.example.com`.
fn verdict(status: u16, location: Option<&str>, content_type: Option<&str>, json: bool) -> Verdict {
    judge(&Observed {
        status,
        location,
        content_type,
        client_accepts_json: json,
        untyped_mcp: false,
        sign_in_form: false,
        own_authorization: false,
        path: "/api/data",
        target: &Url::parse("https://app.example.com/").unwrap(),
        write: false,
        login: None,
    })
}

#[test]
fn a_401_to_the_command_s_own_credentials_is_not_taken_for_an_expired_session() {
    let target = Url::parse("https://app.example.com/").unwrap();
    let judged = |own_authorization| {
        judge(&Observed {
            status: 401,
            location: None,
            content_type: Some("application/json"),
            client_accepts_json: true,
            untyped_mcp: false,
            sign_in_form: false,
            own_authorization,
            path: "/api/data",
            target: &target,
            write: false,
            login: None,
        })
    };
    assert_eq!(judged(true), Verdict::Suspect);
    assert_eq!(judged(false), Verdict::Expired);
}

#[test]
fn judges_what_a_response_says_about_the_session() {
    use Verdict::*;
    let html = Some("text/html; charset=utf-8");
    let json = Some("application/json");
    #[rustfmt::skip]
    let table = [
        // Ordinary answers.
        (200, None, json, true, Fine),
        (200, None, html, false, Fine),
        (302, Some("https://app.example.com/dashboard"), None, false, Fine),
        (302, Some("/login"), None, false, Fine),
        (302, Some("/login"), None, true, Expired),
        (302, Some("https://app.example.com/users/sign_in"), None, true, Expired),
        (302, Some("/oauth2/start?rd=%2Fapi"), None, true, Expired),
        (302, Some("/grafana/login/generic_oauth"), None, true, Expired),
        (302, Some("/Login"), None, true, Expired),
        // A sign-in page named as a page: ASP.NET's, Jira's, Confluence's, PHP's.
        (302, Some("/Account/Login.aspx?ReturnUrl=%2Fapi"), None, true, Expired),
        (302, Some("/login.jsp?permissionViolation=true"), None, true, Expired),
        (302, Some("/login.action?os_destination=%2Fx"), None, true, Expired),
        (302, Some("/signin.php"), None, true, Expired),
        // Files a page loads, and a page only named after the word.
        (302, Some("/static/login.js"), None, true, Fine),
        (302, Some("/img/login.png"), None, true, Fine),
        (302, Some("/login-help.html"), None, true, Fine),
        (302, Some("/dashboard"), None, true, Fine),
        (302, Some("/loginfo"), None, true, Fine),
        (302, Some("/docs?next=/login"), None, true, Fine),
        // An expired session: 401 (IAP and oauth2-proxy answer XHR and JSON clients that way), a
        // bounce to the SSO host, or a login page served as 200 to a JSON client.
        (401, None, None, false, Expired),
        (401, None, json, true, Expired),
        (302, Some("https://sso.example.com/login"), None, false, Expired),
        (302, Some("//sso.example.com/login"), None, false, Expired),
        (302, Some("//app.example.com/home"), None, false, Fine),
        (200, None, html, true, Expired),
        (200, None, Some("TEXT/HTML"), true, Expired),
        // A 403 page might be a sign-in page; a JSON 403 is the API refusing a permission.
        (403, None, html, true, Suspect),
        (403, None, None, false, Suspect),
        (403, None, json, true, Fine),
        (403, None, Some("application/problem+json"), true, Fine),
        // Error pages are not login pages, whatever the client asked for.
        (404, None, html, true, Fine),
        (502, None, html, true, Fine),
        (500, None, html, true, Fine),
    ];
    for (status, location, content_type, accepts_json, want) in table {
        assert_eq!(
            verdict(status, location, content_type, accepts_json),
            want,
            "{status} {location:?} {content_type:?} json={accepts_json}"
        );
    }
}

#[test]
fn a_login_page_sent_on_to_another_is_no_expired_session() {
    let target = Url::parse("https://app.example.com/").unwrap();
    let on = |path| {
        judge(&Observed {
            status: 301,
            location: Some("/login/"),
            content_type: None,
            client_accepts_json: true,
            untyped_mcp: false,
            sign_in_form: false,
            own_authorization: false,
            path,
            target: &target,
            write: false,
            login: None,
        })
    };
    assert_eq!(on("/login"), Verdict::Fine);
    assert_eq!(on("/api/data"), Verdict::Expired);
}

#[test]
fn a_write_is_only_unsure_of_an_answer_that_says_nothing_about_the_login() {
    use Verdict::*;
    let target = Url::parse("https://app.example.com/").unwrap();
    let login = Url::parse("https://idp.example.org/authorize").unwrap();
    let html = Some("text/html");
    // (status, location, content type, write, verdict). The client asks for JSON.
    for (status, location, content_type, write, want) in [
        // A gateway's redirect to a login page, on the site's host or another, and a 401.
        (
            302,
            Some("https://team.example.org/cdn-cgi/access/login/app"),
            None,
            true,
            Expired,
        ),
        (302, Some("/login?next=%2Fapi"), None, true, Expired),
        // A name with a page's extension says so for a read only: a write would be sent again.
        (302, Some("/login.jsp"), None, false, Expired),
        (302, Some("/login.jsp"), None, true, Fine),
        (
            302,
            Some("https://pay.example.org/login.do"),
            None,
            true,
            Unsure,
        ),
        (
            302,
            Some("https://pay.example.org/Login.aspx"),
            None,
            true,
            Unsure,
        ),
        (
            302,
            Some("https://idp.example.org/authorize?x=1"),
            None,
            true,
            Expired,
        ),
        (401, None, None, true, Expired),
        // A write the site may have handled: on to a payment page (`login-help` is no login
        // segment), or a page.
        (
            302,
            Some("https://pay.example.org/done"),
            None,
            true,
            Unsure,
        ),
        (
            303,
            Some("https://pay.example.org/login-help"),
            None,
            true,
            Unsure,
        ),
        (200, None, html, true, Unsure),
        // The same answers to a read are expired, and a normal redirect or a JSON answer is fine.
        (
            302,
            Some("https://pay.example.org/done"),
            None,
            false,
            Expired,
        ),
        (200, None, html, false, Expired),
        (302, Some("/new"), None, true, Fine),
        (200, None, Some("application/json"), true, Fine),
    ] {
        let got = judge(&Observed {
            status,
            location,
            content_type,
            client_accepts_json: true,
            untyped_mcp: false,
            sign_in_form: false,
            own_authorization: false,
            path: "/api/data",
            target: &target,
            write,
            login: Some(&login),
        });
        assert_eq!(
            got, want,
            "{status} {location:?} {content_type:?} write={write}"
        );
    }
}

#[test]
fn a_login_page_is_a_2xx_html_answer_to_a_login_path() {
    let html = Some("text/html; charset=UTF-8");
    for (status, content_type, path, is) in [
        (200, html, "/login", true),
        (200, html, "/grafana/login/generic_oauth", true),
        (200, html, "/users/sign_in", true),
        (200, Some("TEXT/HTML"), "/Login", true),
        // Not HTML, not a success, or not a login path.
        (200, Some("application/json"), "/login", false),
        (200, None, "/login", false),
        (404, html, "/login", false),
        (302, html, "/login", false),
        (200, html, "/dashboard", false),
        (200, html, "/loginfo", false),
    ] {
        assert_eq!(
            is_login_page(status, content_type, path),
            is,
            "{status} {content_type:?} {path}"
        );
    }
}

#[test]
fn login_open_once_dedupes_within_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let target = Url::parse("https://app.example.com/").unwrap();

    // First wins, immediate second loses.
    assert!(open_once(&target, Some(dir.path()), true, || {}));
    assert!(!open_once(&target, Some(dir.path()), true, || {}));

    // Backdate the timestamp file past the cooldown -> wins again.
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "login"))
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    std::fs::write(&file, (now - 120).to_string()).unwrap();
    assert!(open_once(&target, Some(dir.path()), true, || {}));
}

#[test]
fn grafana_s_rotation_answer_and_where_to_rotate() {
    use ssoxy_core::expiry::detect::{grafana_rotate_path, grafana_wants_rotation};
    // Grafana 13's answer to an API call whose session token is due for rotation.
    let rotate = br#"{"extra":null,"message":"Unauthorized","messageId":"session.token.rotate","statusCode":401,"traceID":""}"#;
    assert!(grafana_wants_rotation(rotate, None));
    assert!(grafana_wants_rotation(rotate, Some("identity")));
    // Gzipped, as Grafana sends it to a client that takes gzip.
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gzip, rotate).unwrap();
    let gzip = gzip.finish().unwrap();
    assert!(grafana_wants_rotation(&gzip, Some("GZIP")));
    assert!(!grafana_wants_rotation(&gzip, None));
    assert!(!grafana_wants_rotation(rotate, Some("br")), "not brotli");
    for other in [&br#"{"message":"Unauthorized"}"#[..], b"Unauthorized", b""] {
        assert!(!grafana_wants_rotation(other, None), "{other:?}");
    }
    // Under the sub path the call was made at: everything before its first `api` or `apis` segment.
    for (call, want) in [
        ("/api/search?query=x", "/api/user/auth-tokens/rotate"),
        (
            "/grafana/api/search",
            "/grafana/api/user/auth-tokens/rotate",
        ),
        (
            "/grafana/apis/dashboard.grafana.app/v1/x",
            "/grafana/api/user/auth-tokens/rotate",
        ),
        (
            "/g/api/datasources/proxy/uid/p/api/v1/query",
            "/g/api/user/auth-tokens/rotate",
        ),
        ("/apiary/api/user", "/apiary/api/user/auth-tokens/rotate"),
        (
            "/tools/grafana/api",
            "/tools/grafana/api/user/auth-tokens/rotate",
        ),
    ] {
        assert_eq!(grafana_rotate_path(call), want, "{call}");
    }
}

#[test]
fn a_page_of_unclosed_inputs_is_read_once() {
    // 256 KiB of `<input `, which gzips to a few hundred bytes: a scan to the next `>` from each
    // one takes minutes.
    let page = "<input ".repeat(SIGN_IN_READ / 7);
    let (done, scanned) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(has_sign_in_form(page.as_bytes(), None)));
    assert_eq!(scanned.recv_timeout(Duration::from_secs(10)), Ok(false));
}

#[test]
fn a_sign_in_form_is_a_password_field_or_a_saml_request_that_the_page_shows() {
    for (html, is) in [
        (r#"<input type="password" name="p">"#, true),
        ("<INPUT\n  NAME=p TYPE=Password>", true),
        ("<input type='password'/>", true),
        (
            r#"<input type="hidden" name="SAMLRequest" value="fZ"/>"#,
            true,
        ),
        ("<input name=a <input type=password>", true),
        // No field, or one the page does not show.
        (r#"<input type="text" data-type="password">"#, false),
        (r#"<label>type=password</label>"#, false),
        (r#"<!-- <input type="password"> -->"#, false),
        (r#"<script>a = '<input type="password">';</script>"#, false),
        (r#"<template><input type="password"></template>"#, false),
        (
            r#"<script type="text/x-template"><input type="password">"#,
            false,
        ),
    ] {
        assert_eq!(has_sign_in_form(html.as_bytes(), None), is, "{html}");
    }
    // An encoding ssoxy doesn't decode says nothing.
    assert!(!has_sign_in_form(b"<input type=password>", Some("br")));
    for (path, is) in [
        ("/api/x", true),
        ("/grafana/apis/y", true),
        ("/app/rest/builds", true),
        ("/GraphQL", true),
        ("/apidocs", false),
        ("/account/password", false),
    ] {
        assert_eq!(is_api_path(path), is, "{path}");
    }
}
