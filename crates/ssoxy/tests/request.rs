//! `ssoxy request` through the real binary, against the fake upstream from core's shared test
//! harness. No browser is involved: the jar is seeded with `--seed-cookie`, which only a build with
//! the `test-hooks` feature has.
use ssoxy_core::testkit as common;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// The flags every request here needs: the method that reads a browser's cookie store, seeded.
const SEEDED: [&str; 7] = [
    "--method",
    "cookies",
    "--browser",
    "chrome",
    "--no-open",
    "--seed-cookie",
    "s=1",
];

struct User {
    home: tempfile::TempDir,
}

impl User {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
        }
    }

    fn request(&self, args: &[&str]) -> Output {
        self.request_with(args, |_| {})
    }

    fn request_with(&self, args: &[&str], more: impl FnOnce(&mut Command)) -> Output {
        let mut cmd = Command::new(BIN);
        cmd.arg("request")
            .args(args)
            .args(SEEDED)
            .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
            .env("SSOXY_ASK", "never") // nor dialogs
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_HOME", self.home.path())
            .env_remove("SSOXY_CONFIG")
            .stdin(Stdio::null());
        more(&mut cmd);
        cmd.output().expect("spawn ssoxy")
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_get_prints_the_body_with_the_session_attached_and_nothing_of_ssoxy_s() {
    let up = common::start();
    let out = User::new().request(&[&format!("{}/echo?x=1", up.origin())]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let echoed: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(
        echoed["cookie"], "s=1",
        "the session went to the site: {stdout}"
    );
    assert_eq!(echoed["query"], "x=1");
    // ssoxy's own token stays between the request and the proxy.
    assert_eq!(echoed["authorization"], "", "{stdout}");
    // Nothing the site could use is printed besides what the site said.
    assert!(!stderr.contains("s=1"), "{stderr}");
}

#[test]
fn json_sends_a_post_with_the_body_and_the_headers() {
    let up = common::start();
    let out = User::new().request(&[
        &format!("{}/echo", up.origin()),
        "--json",
        r#"{"q":"air fryer"}"#,
        "-H",
        "X-Thing: a b",
    ]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let echoed: serde_json::Value = serde_json::from_str(&stdout).expect(&stdout);
    assert_eq!(echoed["method"], "POST", "a body makes it a POST: {stdout}");
    assert_eq!(echoed["body"], r#"{"q":"air fryer"}"#);
    assert_eq!(echoed["cookie"], "s=1");
}

/// A server that answers 200 to every request and hands over each one, byte for byte.
fn recording() -> (String, std::sync::mpsc::Receiver<Vec<u8>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let whole = |got: &[u8]| {
        let Some(head) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
            return false;
        };
        let length = text(&got[..head])
            .lines()
            .find_map(|l| l.strip_prefix("content-length: ")?.parse().ok())
            .unwrap_or(0);
        got.len() >= head + 4 + length
    };
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let (mut got, mut buf) = (Vec::new(), [0; 4096]);
            while !whole(&got) {
                match conn.read(&mut buf).unwrap() {
                    0 => break,
                    n => got.extend_from_slice(&buf[..n]),
                }
            }
            conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .unwrap();
            tx.send(got).unwrap();
        }
    });
    (origin, rx)
}

/// Runs `request`, which must succeed, and returns what the [`recording`] server got.
fn sent(user: &User, seen: &std::sync::mpsc::Receiver<Vec<u8>>, args: &[&str]) -> Vec<u8> {
    let out = user.request(args);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    seen.recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
}

/// A header given with `-H` goes to the site as written, also one that ssoxy sets itself; for one
/// not given, ssoxy sets its own.
#[test]
fn a_header_given_with_dash_h_goes_as_written() {
    const GIVEN: [(&str, &str); 7] = [
        ("origin", "https://elsewhere.test"),
        ("referer", "https://elsewhere.test/page"),
        ("x-requested-with", "mine"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-mode", "navigate"),
        ("sec-fetch-dest", "document"),
        ("sec-fetch-user", "?1"),
    ];
    let (origin, seen) = recording();
    let user = User::new();
    let headers = GIVEN.map(|(name, value)| format!("{name}: {value}"));
    let mut args = vec![origin.as_str()];
    for header in &headers {
        args.extend(["-H", header]);
    }
    let got = text(&sent(&user, &seen, &args));
    for (name, header) in GIVEN.map(|(name, _)| name).into_iter().zip(&headers) {
        let lines: Vec<_> = got.lines().filter(|l| l.starts_with(name)).collect();
        assert_eq!(lines, [header], "{got}");
    }

    let got = text(&sent(&user, &seen, &[&origin]));
    for header in [
        format!("origin: {origin}"),
        format!("referer: {origin}/"),
        "x-requested-with: XMLHttpRequest".to_owned(),
    ] {
        assert!(got.contains(&format!("\r\n{header}\r\n")), "{got}");
    }
    assert!(!got.contains("sec-fetch-"), "{got}");

    // `--sapisid-origin` signs for its origin, which therefore wins.
    let signing = ["--sapisid-origin", "https://app.test", "-H", &headers[0]];
    let got = text(&sent(&user, &seen, &[&[&*origin], &signing[..]].concat()));
    assert!(got.contains("\r\norigin: https://app.test\r\n"), "{got}");
    assert!(!got.contains("elsewhere"), "{got}");
}

/// ssoxy's placeholders are text in what the user sends: the site gets them as written, not the
/// proxy's address, the per-run token or the CA's path.
#[test]
fn what_is_sent_reaches_the_site_as_written() {
    const TEXT: &str = "{url} {token} {proxy} {ca} %7Btoken%7D";
    let (origin, seen) = recording();
    let user = User::new();
    let sent = |args: &[&str]| sent(&user, &seen, args);

    let got = text(&sent(&[
        &format!("{origin}/{{url}}?a={{url}}&b={{token}}&c={{proxy}}&d={{ca}}&e=%7Btoken%7D"),
        "-H",
        &format!("X-Text: {TEXT}"),
        "--data",
        TEXT,
    ]));
    // The `url` crate escapes braces in a path and leaves them in a query.
    assert_eq!(
        got.lines().next().unwrap(),
        "POST /%7Burl%7D?a={url}&b={token}&c={proxy}&d={ca}&e=%7Btoken%7D HTTP/1.1"
    );
    assert!(got.contains(&format!("x-text: {TEXT}\r\n")), "{got}");
    assert!(got.ends_with(&format!("\r\n\r\n{TEXT}")), "{got}");

    // A file whose name has placeholders, holding bytes that are no text.
    let file = user.home.path().join("{url}{token}.bin");
    let bytes = b"\x00\xff\r\n{token}{url}\x80";
    std::fs::write(&file, bytes).unwrap();
    let got = sent(&[&origin, "--data", &format!("@{}", file.display())]);
    assert!(got.ends_with(bytes), "{}", text(&got));
}

#[test]
fn a_body_comes_from_a_file_and_the_method_from_dash_x() {
    let up = common::start();
    let user = User::new();
    let file = user.home.path().join("body.json");
    std::fs::write(&file, r#"{"from":"file"}"#).unwrap();
    let out = user.request(&[
        &format!("{}/echo", up.origin()),
        "--data",
        &format!("@{}", file.display()),
        "-X",
        "POST",
    ]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stdout.contains(r#"{\"from\":\"file\"}"#), "{stdout}");
}

#[test]
fn an_http_error_exits_22_and_include_shows_the_status_and_headers() {
    let up = common::start();
    let out = User::new().request(&[&format!("{}/no-such-page", up.origin()), "-i"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(22), "{stdout}{stderr}");
    assert!(stdout.starts_with("HTTP/1.1 404"), "{stdout}");
    assert!(stderr.contains("the server answered 404"), "{stderr}");
}

#[test]
fn a_site_s_name_stands_for_its_url_and_the_flags_come_before_or_after() {
    let up = common::start();
    let user = User::new();
    let config = user.home.path().join("config.jsonc");
    std::fs::write(
        &config,
        format!(
            r#"{{"sites": {{"api": {{"url": "{}/echo"}}}}}}"#,
            up.origin()
        ),
    )
    .unwrap();
    for args in [&["-i", "api"][..], &["api", "-i"]] {
        let out = user.request_with(args, |cmd| {
            cmd.env("SSOXY_CONFIG", &config);
        });
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert_eq!(out.status.code(), Some(0), "{args:?}: {stderr}");
        assert!(stdout.starts_with("HTTP/1.1 200"), "{args:?}: {stdout}");
        assert!(stdout.contains(r#""cookie":"s=1""#), "{args:?}: {stdout}");
    }
}

#[test]
fn a_read_only_host_takes_a_get_and_exits_1_for_a_write() {
    let up = common::start();
    let user = User::new();
    let config = user.home.path().join("config.jsonc");
    std::fs::write(&config, r#"{"limits": {"*": {"read-only": true}}}"#).unwrap();
    let url = format!("{}/echo", up.origin());
    let limited = |args: &[&str]| {
        user.request_with(args, |cmd| {
            cmd.env("SSOXY_CONFIG", &config);
        })
    };

    let out = limited(&[&url]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let out = limited(&[&url, "-X", "DELETE"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("ssoxy: not_permitted: "), "{stderr}");
    assert!(
        out.stdout.is_empty(),
        "the site answered: {}",
        text(&out.stdout)
    );
}

#[test]
fn what_cannot_be_sent_is_refused_before_anything_starts() {
    let up = common::start();
    let user = User::new();
    let url = format!("{}/echo", up.origin());
    for (args, why) in [
        (
            &[&url, "-H", "Cookie: a=b"][..],
            "your session is the credential",
        ),
        (
            &[&url, "-H", "Authorization: Bearer x"],
            "ssoxy sets that one",
        ),
        (&[&url, "-H", "no colon"], "write it as 'Name: value'"),
        (&[&url, "-X", "not a method"], "not an HTTP method"),
    ] {
        let out = user.request(args);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(70), "{args:?}: {stderr}");
        assert!(stderr.contains(why), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing was sent");
    }
    // Text and a file for the body at once, or capture, which takes the screen, are not choices.
    for args in [
        &[&url, "--data", "a", "--json", "b"][..],
        &[&url, "--method", "capture"],
    ] {
        let out = Command::new(BIN)
            .arg("request")
            .args(args)
            .env("SSOXY_HOME", user.home.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn an_expired_session_exits_1_for_the_user_not_22_for_the_site() {
    let up = common::start();
    let out = User::new().request(&[&format!("{}/always401", up.origin())]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    // The site said nothing: ssoxy did, so a script reads the exit code as "sign in", not as the
    // site's refusal (22), and stdout holds nothing that looks like the site's answer.
    assert_eq!(out.status.code(), Some(1), "{stdout}{stderr}");
    assert_eq!(stdout, "", "{stderr}");
    // ssoxy's own sentence reaches stderr whole, with where to sign in: with `--notify never` and
    // no browser opened, it is the only place the user learns it.
    let origin = up.origin();
    let said = format!(
        "ssoxy: the session for {origin} expired; log in at {origin}/ in your browser, then retry"
    );
    assert!(stderr.contains(&said), "{stderr}");
}
