//! Tests for session-expiry detection and the login dedupe.
use ssoxy::expiry::detect::{Observed, is_expired};
use ssoxy::expiry::login::{Opener, open_once};
use url::Url;

fn obs<'a>(
    status: u16,
    location: Option<&'a str>,
    content_type: Option<&'a str>,
    client_accepts_json: bool,
    target_host: &'a str,
) -> Observed<'a> {
    Observed {
        status,
        location,
        content_type,
        client_accepts_json,
        target_host,
    }
}

#[test]
fn is_expired_table() {
    // 200 JSON -> not expired.
    assert!(!is_expired(&obs(
        200,
        None,
        Some("application/json"),
        true,
        "app.example.com"
    )));
    // 401 / 403 -> expired.
    assert!(is_expired(&obs(401, None, None, false, "app.example.com")));
    assert!(is_expired(&obs(403, None, None, false, "app.example.com")));
    // 302 to same host -> not expired.
    assert!(!is_expired(&obs(
        302,
        Some("https://app.example.com/dashboard"),
        None,
        false,
        "app.example.com"
    )));
    // 302 to a different host (SSO) -> expired.
    assert!(is_expired(&obs(
        302,
        Some("https://sso.example.com/login"),
        None,
        false,
        "app.example.com"
    )));
    // 200 text/html while client asked for JSON -> expired.
    assert!(is_expired(&obs(
        200,
        None,
        Some("text/html; charset=utf-8"),
        true,
        "app.example.com"
    )));
    // 200 text/html but client did not ask for JSON -> not expired.
    assert!(!is_expired(&obs(
        200,
        None,
        Some("text/html"),
        false,
        "app.example.com"
    )));
    // Relative Location -> same host -> not expired.
    assert!(!is_expired(&obs(
        302,
        Some("/login"),
        None,
        false,
        "app.example.com"
    )));
}

#[test]
fn login_open_once_dedupes_within_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let target = Url::parse("https://app.example.com/").unwrap();
    let login = Url::parse("https://sso.example.com/login").unwrap();

    // First wins, immediate second loses.
    assert!(open_once(
        &target,
        &login,
        Some(dir.path()),
        Opener::Nowhere
    ));
    assert!(!open_once(
        &target,
        &login,
        Some(dir.path()),
        Opener::Nowhere
    ));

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
    assert!(open_once(
        &target,
        &login,
        Some(dir.path()),
        Opener::Nowhere
    ));
}
