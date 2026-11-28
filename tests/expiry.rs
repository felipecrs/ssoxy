//! Tests for session-expiry detection, status file, login dedupe, and app adapters.
use bytes::Bytes;
use ssoxy::expiry::adapters::{Adapter, Upstream};
use ssoxy::expiry::detect::{Observed, is_expired};
use ssoxy::expiry::login::open_once;
use ssoxy::expiry::status::{State, write};
use std::sync::Mutex;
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
fn status_write_roundtrip_and_no_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let target = Url::parse("https://app.example.com/grafana").unwrap();
    let path = write(&target, State::Expired, Some(dir.path())).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["target"], "https://app.example.com/grafana");
    assert_eq!(v["state"], "expired");
    assert!(v["since_unix"].as_i64().unwrap() > 0);
    assert!(v["pid"].as_u64().unwrap() > 0);
    // No cookie-like content leaked.
    let lower = text.to_ascii_lowercase();
    assert!(!lower.contains("cookie"));
    assert!(!lower.contains("set-cookie"));
    assert!(!lower.contains("session="));

    // A second distinct target produces a second file.
    let other = Url::parse("https://other.example.com/").unwrap();
    let path2 = write(&other, State::Ok, Some(dir.path())).unwrap();
    assert_ne!(path, path2);
    let count = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(count, 2);
}

#[test]
fn login_open_once_dedupes_within_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let target = Url::parse("https://app.example.com/").unwrap();
    let login = Url::parse("https://sso.example.com/login").unwrap();

    // First wins, immediate second loses.
    assert!(open_once(&target, &login, Some(dir.path()), true));
    assert!(!open_once(&target, &login, Some(dir.path()), true));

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
    assert!(open_once(&target, &login, Some(dir.path()), true));
}

#[test]
fn grafana_detect() {
    let g = Adapter::Grafana;
    assert!(g.detect(401, br#"{"messageId":"session.token.rotate"}"#));
    assert!(!g.detect(401, br#"{"message":"Unauthorized"}"#));
    assert!(!g.detect(200, br#"{"messageId":"session.token.rotate"}"#));
}

#[test]
fn adapter_all_and_name() {
    assert_eq!(Adapter::all(), &[Adapter::Grafana]);
    assert_eq!(Adapter::Grafana.name(), "grafana");
}

/// Records the method+path of the last request and returns a canned (status, body).
struct MockUpstream {
    status: u16,
    seen: Mutex<Option<(String, String)>>,
}

impl Upstream for MockUpstream {
    async fn request(
        &self,
        method: &str,
        path: &str,
        _headers: &[(&str, &str)],
        _body: Bytes,
    ) -> anyhow::Result<(u16, Bytes)> {
        *self.seen.lock().unwrap() = Some((method.to_string(), path.to_string()));
        Ok((self.status, Bytes::from_static(b"{}")))
    }
}

#[tokio::test]
async fn grafana_refresh_rotates() {
    let target = Url::parse("https://app.example.com/").unwrap();

    let ok = MockUpstream {
        status: 200,
        seen: Mutex::new(None),
    };
    assert!(Adapter::Grafana.refresh(&target, &ok).await.unwrap());
    assert_eq!(
        *ok.seen.lock().unwrap(),
        Some(("POST".into(), "/api/user/auth-tokens/rotate".into()))
    );

    let bad = MockUpstream {
        status: 401,
        seen: Mutex::new(None),
    };
    assert!(!Adapter::Grafana.refresh(&target, &bad).await.unwrap());
}
